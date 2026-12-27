//! One serialized writer and a small, read-only snapshot pool per daemon.
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, ensure};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

const INITIAL: &str = include_str!("../migrations/0001_initial.sql");
const BUSY_TIMEOUT: Duration = Duration::from_secs(3);
const READER_COUNT: usize = 2;

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

struct Inner {
    commits: tokio::sync::watch::Sender<()>,
    jobs: Option<mpsc::SyncSender<Job>>,
    worker: Option<JoinHandle<()>>,
    readers: Vec<Mutex<Connection>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Disconnect before joining so the writer drains and closes before
        // the daemon can release its ownership lock.
        self.jobs.take();
        if let Some(thread) = self.worker.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Clone)]
pub struct Database(Arc<Inner>);

impl Database {
    /// Opens a file in the daemon's private state directory, after locking it.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        ensure!(
            !path.as_os_str().is_empty() && path != Path::new(":memory:"),
            "Meteg requires a file-backed database"
        );
        let mut conn = open_writer(path, INITIAL)?;
        let mut readers = Vec::with_capacity(READER_COUNT);
        for _ in 0..READER_COUNT {
            let reader = connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            reader.pragma_update(None, "query_only", true)?;
            readers.push(Mutex::new(reader));
        }
        let (jobs, inbox) = mpsc::sync_channel::<Job>(64);
        let worker = thread::Builder::new()
            .name("meteg-sqlite".into())
            .spawn(move || {
                for op in inbox {
                    op(&mut conn);
                }
            })?;
        Ok(Self(Arc::new(Inner {
            commits: tokio::sync::watch::channel(()).0,
            jobs: Some(jobs),
            worker: Some(worker),
            readers,
        })))
    }

    /// A coalescing notification. Readers register before selecting event_id > cursor.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<()> {
        self.0.commits.subscribe()
    }

    /// Queue one short transaction. No file, Git or network I/O in the closure.
    /// The caller only receives a successful result after COMMIT.
    pub fn write<T: Send + 'static>(
        &self,
        op: impl FnOnce(&Transaction<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let worker = self.0.worker.as_ref().context("writer shut down")?;
        ensure!(
            worker.thread().id() != thread::current().id(),
            "nested database write"
        );
        let (reply, response) = mpsc::sync_channel(1);
        let commits = self.0.commits.clone();
        let job = move |conn: &mut Connection| {
            // On unwind the transaction rolls back before the writer accepts another job.
            let result = catch_unwind(AssertUnwindSafe(|| {
                let before = conn.total_changes();
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let value = op(&tx)?;
                tx.commit()?;
                if conn.total_changes() > before {
                    let _ = commits.send(());
                }
                Ok(value)
            }))
            .unwrap_or_else(|_| Err(anyhow!("database transaction panicked")));
            let _ = reply.send(result);
        };
        self.0
            .jobs
            .as_ref()
            .context("writer shut down")?
            .send(Box::new(job))
            .map_err(|_| anyhow!("writer disconnected"))?;
        response
            .recv()
            .context("writer stopped before confirming commit")?
    }

    /// All queries in the closure see the same committed snapshot.
    pub fn read<T>(&self, op: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let readers = &self.0.readers;
        let mut reader = readers
            .iter()
            .find_map(|c| c.try_lock().ok())
            .unwrap_or_else(|| readers[0].lock().unwrap_or_else(|err| err.into_inner()));
        let tx = reader.transaction()?;
        let value = op(&tx)?;
        tx.commit()?;
        Ok(value)
    }
}

fn connect(path: &Path, flags: OpenFlags) -> Result<Connection> {
    let connection = Connection::open_with_flags(
        path,
        flags | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    connection.pragma_update(None, "foreign_keys", true)?;
    ensure!(
        connection.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0))?,
        "SQLite foreign keys are disabled"
    );
    Ok(connection)
}

fn open_writer(path: &Path, migration: &str) -> Result<Connection> {
    let conn = connect(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    // Do not even change journal mode for an unknown database.
    ensure!(
        matches!(version, 0 | 1),
        "unsupported schema version {version}"
    );
    if version == 0 {
        let empty: bool = conn.query_row(
            "SELECT NOT EXISTS (SELECT 1 FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%')",
            [],
            |r| r.get(0),
        )?;
        ensure!(
            empty,
            "refusing to migrate an unversioned nonempty database"
        );
    }

    let mode = if rusqlite::version_number() >= 3_051_003 {
        "WAL"
    } else {
        "DELETE"
    };
    let actual: String =
        conn.query_row(&format!("PRAGMA journal_mode={mode}"), [], |r| r.get(0))?;
    ensure!(
        actual.eq_ignore_ascii_case(mode),
        "could not enable {mode} journaling"
    );
    conn.pragma_update(None, "synchronous", "FULL")?;

    if version == 0 {
        // Keep the standalone migration runnable by sqlite3. Validate inside
        // its BEGIN IMMEDIATE before applying user_version and COMMIT. Any
        // error drops this private connection, rolling back partial DDL.
        let split = migration
            .find("PRAGMA user_version")
            .context("missing schema version")?;
        conn.execute_batch(&migration[..split])?;
        ensure!(!conn.is_autocommit(), "migration is not transactional");
        validate(&conn)?;
        conn.execute_batch(&migration[split..])?;
        ensure!(conn.is_autocommit(), "migration did not commit");
    } else {
        validate(&conn)?;
    }
    Ok(conn)
}

fn validate(conn: &Connection) -> Result<()> {
    let integrity: String = conn.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
    ensure!(
        integrity == "ok",
        "SQLite integrity check failed: {integrity}"
    );
    ensure!(
        !conn.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "foreign key violation"
    );
    // A dropped unique index or admission trigger can silently disable a
    // safety invariant without a foreign-key or integrity-check failure.
    let mut query = conn
        .prepare("SELECT count(*) FROM sqlite_schema WHERE type=? AND name NOT LIKE 'sqlite_%'")?;
    for (kind, expected) in [("table", 26), ("index", 20), ("view", 2), ("trigger", 4)] {
        let count: i64 = query.query_row([kind], |r| r.get(0))?;
        ensure!(count == expected, "incomplete v1 database schema ({kind})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn installs_v1_and_reopens_with_a_read_only_pool() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("meteg.sqlite3");
        let db = Database::open(&path)?;
        db.write(|conn| {
            assert_eq!(
                conn.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))?,
                2
            );
            let journal: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
            assert_eq!(
                journal,
                if rusqlite::version_number() >= 3_051_003 {
                    "wal"
                } else {
                    "delete"
                }
            );
            conn.execute("INSERT INTO daemon_epochs VALUES ('e1', 1, NULL)", [])?;
            Ok(())
        })?;
        drop(db);
        let db = Database::open(path)?;
        db.read(|conn| {
            assert_eq!(
                conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
                1
            );
            for (kind, expected) in [("table", 26), ("index", 20), ("view", 2), ("trigger", 4)] {
                let count: i64 = conn.query_row(
                    "SELECT count(*) FROM sqlite_schema WHERE type=? AND name NOT LIKE 'sqlite_%'",
                    [kind],
                    |r| r.get(0),
                )?;
                assert_eq!(count, expected, "{kind}");
            }
            assert!(conn.prepare("SELECT 1 FROM daemon_epochs")?.exists([])?);
            assert!(conn.execute("DELETE FROM daemon_epochs", []).is_err());
            Ok(())
        })?;
        for reader in &db.0.readers {
            let conn = reader.lock().unwrap();
            for pragma in ["foreign_keys", "query_only"] {
                assert!(conn.pragma_query_value(None, pragma, |r| r.get::<_, bool>(0))?);
            }
        }
        Ok(())
    }

    #[test]
    fn rejects_incompatible_or_broken_databases() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("meteg.sqlite3");
        let conn = Connection::open(&path)?;
        conn.execute_batch("PRAGMA user_version=2;")?;
        drop(conn);
        let before = std::fs::read(&path)?;
        assert!(Database::open(&path).is_err());
        assert_eq!(std::fs::read(&path)?, before);
        for v in [0, 1] {
            Connection::open(&path)?.execute_batch(&format!(
                "PRAGMA user_version={v}; CREATE TABLE IF NOT EXISTS unrelated (a TEXT);"
            ))?;
            assert!(Database::open(&path).is_err());
        }
        Ok(())
    }

    #[test]
    fn missing_admission_guards_prevent_startup() -> Result<()> {
        let dir = tempdir()?;
        for (name, sql) in [
            ("index.db", "DROP INDEX attempts_live"),
            ("trigger.db", "DROP TRIGGER calls_admit"),
        ] {
            let path = dir.path().join(name);
            drop(Database::open(&path)?);
            Connection::open(&path)?.execute(sql, [])?;
            assert!(Database::open(&path).is_err());
        }
        Ok(())
    }

    #[test]
    fn startup_failure_rolls_back_all_ddl_and_allows_retry() -> Result<()> {
        let dir = tempdir()?;
        let file = dir.path().join("meteg.sqlite3");
        let invalid = INITIAL.replace("-- schema: 04 execution", "SELECT * FROM absent;");
        assert!(open_writer(&file, &invalid).is_err());
        let conn = Connection::open(&file)?;
        assert_eq!(
            conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            0
        );
        assert!(!conn.prepare("SELECT 1 FROM sqlite_schema")?.exists([])?);
        drop(conn);
        Database::open(&file)?;
        Ok(())
    }

    #[test]
    fn rolls_back_failed_and_panicking_jobs_then_continues() -> Result<()> {
        let dir = tempdir()?;
        let db = Database::open(dir.path().join("meteg.sqlite3"))?;
        let writer = db.write(|_| Ok(thread::current().id()))?;
        assert_ne!(writer, thread::current().id());
        let other = db.clone();
        assert!(db.write(move |_| other.write(|_| Ok(()))).is_err());
        for panic in [false, true] {
            let result: Result<()> = db.write(move |t| {
                t.execute("INSERT INTO daemon_epochs VALUES ('e1', 1, NULL)", [])?;
                if panic {
                    panic!("simulated interrupted write");
                }
                anyhow::bail!("abort")
            });
            assert!(result.is_err());
        }
        db.write(move |t| {
            assert_eq!(writer, thread::current().id());
            assert!(!t.prepare("SELECT 1 FROM daemon_epochs")?.exists([])?);
            assert!(
                t.execute(
                    "INSERT INTO policies VALUES ('p','unknown',1,'{}','hash',1)",
                    []
                )
                .is_err()
            );
            Ok(())
        })
    }
}

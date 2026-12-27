//! Kill the test writer at two points on the actual create path. The parent is
//! the client that never received the response and retries after reopening.
use anyhow::Result;
use meteg_core::{Issuer, Policy, Requirement, U63};
use meteg_runtime::{
    Coordinator, CreateRun, InvestigationPlan, Principal, Project, Response, ports::Repository,
};
use meteg_store::{ArtifactStore, Database, Store};
use rusqlite::functions::FunctionFlags;
use rustix::process::{Signal, getpid, kill_process};
use std::{
    env,
    os::unix::process::ExitStatusExt,
    path::Path,
    process::{Command, Stdio},
};

struct Repo {
    expect_replay: bool,
}

impl Repository for Repo {
    fn resolve(&self, _: &Path, _: &str) -> Result<String> {
        assert!(!self.expect_replay, "a committed command must skip Git");
        Ok("a".repeat(40))
    }
}

fn create(store: &Store, expect_replay: bool, now: i64) -> Result<Response> {
    let principal = Principal {
        id: "local".into(),
        project_id: "p".into(),
        can_read: true,
        can_run: true,
    };
    let request = CreateRun {
        command_id: "retry".into(),
        project_id: "p".into(),
        policy_id: "read".into(),
        goal: "Inspect source".into(),
        base_ref: "refs/heads/main".into(),
        base_sha: "a".repeat(40),
        budget_micro_usd: U63::try_from(1000).unwrap(),
        deadline_ms: None,
    };
    Coordinator::new(store.clone()).create(
        &principal,
        request,
        &Repo { expect_replay },
        &InvestigationPlan::new(17),
        now,
    )
}

fn crash() -> ! {
    kill_process(getpid(), Signal::KILL).unwrap();
    unreachable!()
}

fn child(dir: &Path, phase: &str) -> Result<()> {
    let db = Database::open(dir.join("meteg.sqlite3"))?;
    let store = Store::new(db.clone(), ArtifactStore::open(dir)?).with_clock(|| Ok(0));
    store.start_epoch("original", 1)?;
    let project = Project {
        id: "p".into(),
        name: "Test".into(),
        git_common_dir: dir.to_owned(),
    };
    let policy = Policy {
        id: "read".into(),
        version: 1,
        read_paths: vec!["src".into()],
        write_paths: vec![],
        requirements: vec![Requirement {
            check_id: "review".into(),
            issuer: Issuer::Reviewer,
            spec: "Review".into(),
        }],
    };
    store.register_project(project, policy, 1)?;
    if phase == "during" {
        db.write(|tx| {
            // Only this disposable writer has the trigger and callback.
            tx.create_scalar_function(
                "crash",
                0,
                FunctionFlags::SQLITE_UTF8,
                |_| -> rusqlite::Result<i32> { crash() },
            )?;
            tx.execute_batch(
                "CREATE TEMP TRIGGER crash_mid_graph AFTER INSERT ON main.tasks
                 WHEN (SELECT count(*) FROM tasks) = 8 BEGIN SELECT crash(); END;",
            )?;
            Ok(())
        })?;
    }
    create(&store, false, 2)?;
    assert_eq!(phase, "after", "crash trigger did not fire");
    crash()
}

fn counts(db: &Database) -> Result<[u32; 5]> {
    db.read(|conn| {
        Ok(conn.query_row(
            "SELECT (SELECT count(*) FROM runs), (SELECT count(*) FROM tasks),
                    (SELECT count(*) FROM commands), (SELECT count(*) FROM events),
                    (SELECT count(*) FROM outbox)",
            [],
            |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?]),
        )?)
    })
}

#[test]
fn create_survives_process_death() -> Result<()> {
    if let Some(dir) = env::var_os("METEG_TEST_CRASH_DIR") {
        return child(Path::new(&dir), &env::var("METEG_TEST_CRASH_PHASE")?);
    }
    let complete = [1, 17, 1, 1, 1];
    for phase in ["during", "after"] {
        let temp = tempfile::tempdir()?;
        let status = Command::new(env::current_exe()?)
            .args(["--exact", "create_survives_process_death", "--nocapture"])
            .env("METEG_TEST_CRASH_DIR", temp.path())
            .env("METEG_TEST_CRASH_PHASE", phase)
            .stdout(Stdio::null())
            .status()?;
        assert_eq!(status.signal(), Some(Signal::KILL.as_raw()));

        let db = Database::open(temp.path().join("meteg.sqlite3"))?;
        let store = Store::new(db.clone(), ArtifactStore::open(temp.path())?).with_clock(|| Ok(0));
        store.start_epoch("restart", 3)?;
        let committed = phase == "after";
        assert_eq!(counts(&db)?, if committed { complete } else { [0; 5] });
        let response = create(&store, committed, 4)?;
        assert_eq!(response.code, 202);
        assert_eq!(counts(&db)?, complete);
        store.maintain("restart", 5)?;
        assert_eq!(create(&store, true, 6)?, response);
        store.maintain("restart", 6)?;
        assert_eq!(counts(&db)?, [1, 17, 1, 2, 1]);
        let ready: u32 = db.read(|conn| {
            Ok(conn.query_row(
                "SELECT count(*) FROM tasks WHERE run_id=? AND state='ready'",
                [response.receipt.run_id.as_str()],
                |r| r.get(0),
            )?)
        })?;
        assert_eq!(ready, 17);
        store.stop_epoch("restart", 7)?;
    }
    Ok(())
}

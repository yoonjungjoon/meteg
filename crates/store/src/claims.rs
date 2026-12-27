//! Transactional attempt ownership. Only the current, live lease can publish work.
use std::{collections::HashSet, path::Path};

use anyhow::{Context, Result, ensure};
use meteg_core::{ArtifactId, AttemptId, Contract, SessionId, TaskId, TurnId};
use meteg_runtime::ports::{ActiveTurn, AttemptStore, Claim, Lease};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{Store, artifacts::Blob, event};

type Inputs = Vec<(TaskId, AttemptId)>;

// A LEFT JOIN keeps unmet dependencies visible. Dropping them via an inner join
// would let a caller pass a partial (or empty) set and start prematurely.
fn current_inputs(conn: &Connection, run: &str, task: &str) -> Result<Inputs> {
    let mut query = conn.prepare(
        "SELECT d.parent_id, s.attempt_id FROM dependencies d
         LEFT JOIN tasks p ON p.task_id=d.parent_id AND p.state='submitted'
         LEFT JOIN attempts a ON a.attempt_id=p.current_attempt_id AND a.state='submitted'
         LEFT JOIN submissions s ON s.task_id=p.task_id AND s.attempt_id=a.attempt_id
         WHERE d.run_id=?1 AND d.task_id=?2 ORDER BY d.parent_id",
    )?;
    let mut rows = query.query([run, task])?;
    let mut inputs = Vec::new();
    while let Some(row) = rows.next()? {
        let source = row
            .get::<_, Option<String>>(1)?
            .context("parent not submitted")?;
        inputs.push((row.get::<_, String>(0)?.into(), source.into()));
    }
    Ok(inputs)
}

// Before M5 no worktree is created. The attempt itself reserves its declared
// scope, across all runs of this repository. Released leases may still leave
// behind quarantined workspaces, which count until independently reconciled.
fn reserve_scope(conn: &Connection, project: &str, attempt: &str, paths: &[String]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut query = conn.prepare(
        "SELECT a.attempt_id, json_extract(t.contract_json, '$.write_paths')
         FROM attempts a JOIN tasks t USING(task_id) JOIN runs r ON r.run_id=a.run_id
         WHERE r.project_id=?1 AND a.state IN ('leased','executing') AND a.attempt_id<>?2
           AND json_array_length(t.contract_json, '$.write_paths') > 0
         UNION ALL
         SELECT attempt_id, scope_json FROM workspaces
         WHERE project_id=?1 AND mode='write' AND state<>'released' AND attempt_id<>?2",
    )?;
    let mut rows = query.query([project, attempt])?;
    let mut writers = HashSet::new();
    while let Some(row) = rows.next()? {
        let scopes: Vec<String> = serde_json::from_str(&row.get::<_, String>(1)?)?;
        ensure!(!scopes.is_empty(), "unresolved workspace scope");
        writers.insert(row.get::<_, String>(0)?);
        ensure!(writers.len() < 2, "repository writer limit reached");
        for prior in &scopes {
            ensure!(
                !paths
                    .iter()
                    .any(|p| Path::new(p).starts_with(prior) || Path::new(prior).starts_with(p)),
                "write scope occupied"
            );
        }
    }
    Ok(())
}

struct Owner {
    state: String,
    base_sha: String,
    role: String,
    writable: bool,
}

// Called in the same IMMEDIATE transaction as the mutation. Never rely on
// the caller having checked a lease before preparing context or other files.
fn owner(conn: &Connection, lease: &Lease, now: i64) -> Result<Owner> {
    let run = lease.run_id.as_str();
    let task = lease.task_id.as_str();
    let attempt = lease.attempt_id.as_str();
    let (state, base_sha, role, project, contract): (String, String, String, String, String) = conn
        .query_row(
            "SELECT a.state, r.base_sha, t.role, r.project_id, t.contract_json
         FROM attempts a JOIN tasks t ON t.current_attempt_id=a.attempt_id
         JOIN runs r ON r.run_id=t.run_id JOIN daemon_epochs e ON e.epoch_id=a.epoch_id
         WHERE a.run_id=?1 AND a.task_id=?2 AND a.attempt_id=?3 AND a.generation=?4
           AND a.epoch_id=?5 AND a.actor_id=?6 AND e.stopped_ms IS NULL
           AND a.state IN ('leased','executing') AND t.state='running'
           AND a.heartbeat_ms<=?7 AND ?7<a.lease_until_ms
           AND (t.deadline_ms IS NULL OR ?7<t.deadline_ms)
           AND (r.deadline_ms IS NULL OR ?7<r.deadline_ms)
           AND r.state IN ('planning','running','integrating','verifying')",
            params![
                run,
                task,
                attempt,
                lease.generation,
                lease.epoch_id.as_str(),
                lease.actor_id,
                now
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?
        .context("stale or invalid lease")?;
    let mut snapshot = conn.prepare(
        "SELECT parent_id, parent_attempt_id FROM attempt_inputs
         WHERE attempt_id=?1 ORDER BY parent_id",
    )?;
    let pinned = snapshot
        .query_map([attempt], |row| {
            Ok((
                row.get::<_, String>(0)?.into(),
                row.get::<_, String>(1)?.into(),
            ))
        })?
        .collect::<rusqlite::Result<Inputs>>()?;
    ensure!(
        current_inputs(conn, run, task)? == pinned,
        "parent inputs changed"
    );
    let contract: Contract = serde_json::from_str(&contract)?;
    reserve_scope(conn, &project, attempt, &contract.write_paths)?;
    Ok(Owner {
        state,
        base_sha,
        role,
        writable: !contract.write_paths.is_empty(),
    })
}

pub(crate) fn add_artifact(
    tx: &Transaction<'_>,
    run: &str,
    kind: &str,
    blob: Blob,
    now: i64,
) -> Result<ArtifactId> {
    let id = ArtifactId::from(Uuid::new_v4().to_string());
    tx.execute(
        "INSERT INTO artifacts(artifact_id,run_id,kind,relative_path,digest,bytes,created_ms)
                VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            id.as_str(),
            run,
            kind,
            blob.relative_path,
            blob.digest,
            blob.bytes,
            now
        ],
    )?;
    Ok(id)
}

fn executing(conn: &Connection, lease: &Lease, now: i64) -> Result<Owner> {
    let current = owner(conn, lease, now)?;
    ensure!(current.state == "executing", "attempt not executing");
    Ok(current)
}

/// Model admission uses the same ownership, parent and scope fences as submission.
pub(crate) fn check_execution(conn: &Connection, lease: &Lease, now: i64) -> Result<()> {
    executing(conn, lease, now).map(|_| ())
}

fn can_open_turn(conn: &Connection, lease: &Lease, now: i64) -> Result<Owner> {
    let current = executing(conn, lease, now)?;
    let live: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns WHERE attempt_id=?1
                       AND state IN ('active','waiting','unknown'))",
        [lease.attempt_id.as_str()],
        |r| r.get(0),
    )?;
    ensure!(!live, "previous turn has not finished");
    Ok(current)
}

impl AttemptStore for Store {
    fn claim_task(&self, mut claim: Claim) -> Result<Lease> {
        let now = claim.now_ms;
        ensure!(
            now >= 0 && claim.lease_until_ms > now && !claim.actor_id.trim().is_empty(),
            "invalid lease"
        );
        let generation = claim
            .expected_generation
            .checked_add(1)
            .context("generation exhausted")?;
        let attempt = Uuid::new_v4().to_string();
        claim.parents.sort_unstable();
        self.write_at(now, move |tx, now| {
            ensure!(claim.lease_until_ms > now, "lease expired before claim");
            let run = claim.run_id.as_str();
            let task = claim.task_id.as_str();
            let epoch = claim.epoch_id.as_str();
            let (project, contract): (String, String) = tx
                .query_row(
                    "SELECT r.project_id,t.contract_json FROM tasks t JOIN runs r USING(run_id)
                 WHERE t.run_id=?1 AND t.task_id=?2 AND t.generation=?3 AND t.state='ready'
                   AND (t.ready_ms IS NULL OR t.ready_ms<=?4)
                   AND t.current_attempt_id IS NULL AND (t.deadline_ms IS NULL OR ?4<t.deadline_ms)
                   AND (r.deadline_ms IS NULL OR ?4<r.deadline_ms)
                   AND r.state IN ('planning','running','integrating','verifying')
                   AND EXISTS(SELECT 1 FROM daemon_epochs
                              WHERE epoch_id=?5 AND stopped_ms IS NULL AND started_ms<=?4)",
                    params![run, task, claim.expected_generation, now, epoch],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .context("task cannot be claimed")?;
            ensure!(current_inputs(tx, run, task)? == claim.parents, "incorrect parent inputs");
            let contract: Contract = serde_json::from_str(&contract)?;
            reserve_scope(tx, &project, &attempt, &contract.write_paths)?;
            tx.execute(
                "INSERT INTO attempts(attempt_id,run_id,task_id,generation,epoch_id,actor_id,state,lease_until_ms,heartbeat_ms,started_ms)
                        VALUES(?1,?2,?3,?4,?5,?6,'leased',?7,?8,?8)",
                params![attempt, run, task, generation, epoch, claim.actor_id, claim.lease_until_ms, now],
            )?;
            for (parent, source) in &claim.parents {
                tx.execute(
                    "INSERT INTO attempt_inputs(run_id,task_id,attempt_id,parent_id,parent_attempt_id)
                            VALUES(?1,?2,?3,?4,?5)",
                    params![run, task, attempt, parent.as_str(), source.as_str()],
                )?;
            }
            let changed = tx.execute(
                "UPDATE tasks SET state='running',generation=generation+1,current_attempt_id=?1
                 WHERE run_id=?2 AND task_id=?3 AND generation=?4 AND state='ready' AND current_attempt_id IS NULL",
                params![attempt, run, task, claim.expected_generation],
            )?;
            ensure!(changed == 1, "lost task claim");
            event(tx, run, "attempt.leased", json!({"task_id":task,"attempt_id":attempt}), now)?;
            Ok(Lease {
                run_id: claim.run_id,
                task_id: claim.task_id,
                attempt_id: attempt.into(),
                generation,
                epoch_id: claim.epoch_id,
                actor_id: claim.actor_id,
            })
        })
    }

    fn begin_execution(&self, lease: &Lease, now_ms: i64) -> Result<()> {
        let lease = lease.clone();
        self.write_at(now_ms, move |tx, now_ms| {
            ensure!(owner(tx, &lease, now_ms)?.state == "leased", "lease already started");
            let attempt = lease.attempt_id.as_str();
            let changed = tx.execute(
                "UPDATE attempts SET state='executing',heartbeat_ms=?1 WHERE attempt_id=?2 AND state='leased'",
                params![now_ms, attempt],
            )?;
            ensure!(changed == 1, "lost lease before execution");
            event(
                tx,
                lease.run_id.as_str(),
                "attempt.executing",
                json!({"task_id":lease.task_id.as_str(),"attempt_id":attempt}),
                now_ms,
            )?;
            Ok(())
        })
    }

    fn heartbeat(&self, lease: &Lease, now_ms: i64, lease_until_ms: i64) -> Result<()> {
        ensure!(lease_until_ms > now_ms, "invalid lease extension");
        let lease = lease.clone();
        self.write_at(now_ms, move |tx, now_ms| {
            owner(tx, &lease, now_ms)?;
            let changed = tx.execute(
                "UPDATE attempts SET heartbeat_ms=?1, lease_until_ms=?2
                 WHERE attempt_id=?3 AND lease_until_ms<=?2",
                params![now_ms, lease_until_ms, lease.attempt_id.as_str()],
            )?;
            ensure!(changed == 1, "lease would move backwards");
            Ok(())
        })
    }

    fn open_turn(&self, lease: &Lease, now_ms: i64, context: Value) -> Result<ActiveTurn> {
        self.db.read(|conn| can_open_turn(conn, lease, now_ms))?;
        let blob = self.artifacts.put_json(&context)?;
        let lease = lease.clone();
        self.write_at(now_ms, move |tx, now_ms| {
            let current = can_open_turn(tx, &lease, now_ms)?;
            let run = lease.run_id.as_str();
            let attempt = lease.attempt_id.as_str();
            let previous: Option<(String, i64)> = tx
                .query_row("SELECT session_id,turn_no FROM turns WHERE attempt_id=?1 ORDER BY turn_no DESC LIMIT 1", [attempt], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?;
            let (session, number) = if let Some((session, number)) = previous {
                (session, number.checked_add(1).context("turn number exhausted")?)
            } else {
                let session = Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO sessions(session_id,run_id,role,created_ms) VALUES(?1,?2,?3,?4)",
                    params![session, run, current.role, now_ms],
                )?;
                (session, 1)
            };
            let turn = Uuid::new_v4().to_string();
            let context_id = add_artifact(tx, run, "context", blob, now_ms)?;
            tx.execute(
                "INSERT INTO turns(turn_id,run_id,session_id,attempt_id,turn_no,state,context_id,created_ms)
                        VALUES(?1,?2,?3,?4,?5,'active',?6,?7)",
                params![turn, run, session, attempt, number, context_id.as_str(), now_ms],
            )?;
            event(tx, run, "turn.opened", json!({"turn_id":turn,"attempt_id":attempt}), now_ms)?;
            Ok(ActiveTurn {
                session_id: SessionId::from(session),
                turn_id: TurnId::from(turn),
                context_id,
            })
        })
    }

    fn submit(&self, lease: &Lease, now_ms: i64, manifest: Value) -> Result<ArtifactId> {
        self.db.read(|conn| can_submit(conn, lease, now_ms))?;
        let blob = self.artifacts.put_json(&manifest)?;
        let lease = lease.clone();
        self.write_at(now_ms, move |tx, now_ms| {
            let base = can_submit(tx, &lease, now_ms)?;
            let run = lease.run_id.as_str();
            let task = lease.task_id.as_str();
            let attempt = lease.attempt_id.as_str();
            let result = add_artifact(tx, run, "manifest", blob, now_ms)?;
            tx.execute(
                "UPDATE turns SET state='done',result_id=?1 WHERE attempt_id=?2 AND state='active'",
                [result.as_str(), attempt],
            )?;
            tx.execute(
                "INSERT INTO submissions(run_id,task_id,attempt_id,artifact_id,base_sha,created_ms)
                        VALUES(?1,?2,?3,?4,?5,?6)",
                params![run, task, attempt, result.as_str(), base, now_ms],
            )?;
            let changed = tx.execute(
                "UPDATE attempts SET state='submitted',ended_ms=?1
                                    WHERE attempt_id=?2 AND state='executing'",
                params![now_ms, attempt],
            )?;
            ensure!(changed == 1, "lost submitting attempt");
            let changed = tx.execute("UPDATE tasks SET state='submitted' WHERE current_attempt_id=?1 AND state='running'", [attempt])?;
            ensure!(changed == 1, "lost submitting task");
            event(tx, run, "task.submitted", json!({"task_id":task,"attempt_id":attempt}), now_ms)?;
            promote_children(tx, run, task, now_ms)?;
            Ok(result)
        })
    }
}

fn can_submit(conn: &Connection, lease: &Lease, now: i64) -> Result<String> {
    let current = executing(conn, lease, now)?;
    ensure!(!current.writable, "isolated write submission unavailable");
    let pending: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM calls JOIN turns USING(turn_id)
                       WHERE attempt_id=?1 AND calls.state IN ('queued','reserved','in_flight','unknown'))
             OR EXISTS(SELECT 1 FROM turns WHERE attempt_id=?1 AND state IN ('waiting','unknown'))
             OR EXISTS(SELECT 1 FROM tool_executions
                       WHERE attempt_id=?1 AND state IN ('prepared','running','unknown'))
             OR EXISTS(SELECT 1 FROM workspaces
                       WHERE attempt_id=?1 AND mode<>'read' AND state<>'released')",
        [lease.attempt_id.as_str()],
        |r| r.get(0),
    )?;
    ensure!(!pending, "external effects not resolved");
    Ok(current.base_sha)
}

fn promote_children(tx: &Transaction<'_>, run: &str, task: &str, now: i64) -> Result<()> {
    let mut query = tx.prepare(
        "UPDATE tasks AS child SET state='ready',ready_ms=?3
         WHERE child.run_id=?1 AND child.state='waiting' AND child.current_attempt_id IS NULL
           AND (child.deadline_ms IS NULL OR child.deadline_ms>?3)
           AND child.task_id IN (SELECT task_id FROM dependencies WHERE run_id=?1 AND parent_id=?2)
           AND NOT EXISTS (
             SELECT 1 FROM dependencies d JOIN tasks p ON p.task_id=d.parent_id
             LEFT JOIN attempts a ON a.attempt_id=p.current_attempt_id AND a.state='submitted'
             LEFT JOIN submissions s ON s.task_id=p.task_id AND s.attempt_id=a.attempt_id
             WHERE d.task_id=child.task_id AND (p.state<>'submitted' OR s.attempt_id IS NULL)
           )
         RETURNING task_id",
    )?;
    let ready = query
        .query_map(params![run, task, now], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for child in ready {
        event(tx, run, "task.ready", json!({"task_id":child}), now)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ArtifactStore, Database};
    use tempfile::{TempDir, tempdir};

    fn setup() -> Result<(TempDir, Store)> {
        let temp = tempdir()?;
        let db = Database::open(temp.path().join("state.db"))?;
        let store = Store::new(db, ArtifactStore::open(temp.path())?).with_clock(|| Ok(0));
        store.db.write(|tx| {
            tx.execute_batch(
                "INSERT INTO daemon_epochs(epoch_id,started_ms) VALUES ('owner',10);
                 INSERT INTO projects VALUES ('p', 'p', '/repo/.git', 10);
                 INSERT INTO policies VALUES ('policy','p',1,'{}','digest',10);
                 INSERT INTO requirements VALUES ('policy','build','runner','{}');
                 INSERT INTO runs(run_id,project_id,policy_id,goal,base_ref,base_sha,state,
                                  budget_micro_usd,created_ms,updated_ms)
                    VALUES ('run','p','policy','goal','main','abc','running',500,10,10);",
            )?;
            Ok(())
        })?;
        Ok((temp, store))
    }

    fn add_task(store: &Store, task: &'static str, writes: &[&str]) -> Result<Claim> {
        let contract = json!({
            "goal": "goal", "inputs": [], "read_paths": [], "write_paths": writes,
            "output": "manifest", "done_when": "tested"
        })
        .to_string();
        store.db.write(move |tx| {
            tx.execute(
                "INSERT INTO tasks(task_id,run_id,role,contract_json,state,ready_ms)
                 VALUES (?1, 'run', 'worker', ?2, 'ready', 11)",
                [task, &contract],
            )?;
            Ok(())
        })?;
        Ok(Claim {
            run_id: "run".into(),
            task_id: task.into(),
            expected_generation: 0,
            epoch_id: "owner".into(),
            actor_id: "worker-1".into(),
            parents: vec![],
            now_ms: 12,
            lease_until_ms: 20,
        })
    }

    #[test]
    fn lease_must_still_be_live_at_transaction_time() -> Result<()> {
        let (_tmp, store) = setup()?;
        let claim = add_task(&store, "queued", &[])?;
        let delayed = store.clone().with_clock(|| Ok(20));
        assert!(delayed.claim_task(claim.clone()).is_err());
        let lease = store.claim_task(claim)?;
        store.begin_execution(&lease, 13)?;
        assert!(delayed.heartbeat(&lease, 14, 50).is_err());
        assert!(delayed.open_turn(&lease, 14, json!({})).is_err());
        assert!(delayed.submit(&lease, 14, json!({})).is_err());
        store.db.read(|conn| {
            assert!(!conn.prepare("SELECT 1 FROM artifacts")?.exists([])?);
            assert!(!conn.prepare("SELECT 1 FROM submissions")?.exists([])?);
            Ok(())
        })
    }

    #[test]
    fn competing_writer_connections_commit_one_lease_and_event() -> Result<()> {
        use std::sync::Barrier;

        let (tmp, store) = setup()?;
        let other = Store::new(
            Database::open(tmp.path().join("state.db"))?,
            store.artifacts.clone(),
        )
        .with_clock(|| Ok(0));
        let claim = add_task(&store, "shared", &[])?;
        let mut competing = claim.clone();
        competing.actor_id = "worker-2".into();
        let barrier = Barrier::new(2);
        let (left, right) = std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                barrier.wait();
                other.claim_task(competing)
            });
            barrier.wait();
            (store.claim_task(claim), worker.join().unwrap())
        });
        assert_ne!(left.is_ok(), right.is_ok(), "expected one winner");
        let winner = left.or(right)?;
        store.db.read(|conn| {
            let (current, generation, leases, events): (String, i64, i64, i64) = conn.query_row(
                "SELECT current_attempt_id, generation, (SELECT count(*) FROM attempts),
                        (SELECT count(*) FROM events WHERE kind='attempt.leased')
                 FROM tasks WHERE task_id='shared'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            assert_eq!(current, winner.attempt_id.as_str());
            assert_eq!((generation, leases, events), (1, 1, 1));
            Ok(())
        })?;
        Ok(())
    }

    #[test]
    fn ownership_and_deadlines_guard_every_transition() -> Result<()> {
        let (_tmp, store) = setup()?;
        let mut c = add_task(&store, "a", &[])?;
        c.epoch_id = "stale".into();
        assert!(store.claim_task(c.clone()).is_err());
        c.epoch_id = "owner".into();
        let lease = store.claim_task(c)?;
        assert!(store.open_turn(&lease, 13, json!({})).is_err());
        assert!(store.submit(&lease, 13, json!({})).is_err());
        let mut forged = lease.clone();
        forged.actor_id = "worker-2".into();
        assert!(store.begin_execution(&forged, 13).is_err());
        store.heartbeat(&lease, 13, 25)?;
        assert!(store.heartbeat(&lease, 14, 24).is_err());
        store.begin_execution(&lease, 21)?;
        assert!(store.begin_execution(&lease, 22).is_err());
        let turn = store.open_turn(&lease, 22, json!({"input":1}))?;
        assert!(store.open_turn(&lease, 22, json!({"input":2})).is_err());
        assert!(store.submit(&forged, 23, json!({})).is_err());
        assert!(store.heartbeat(&lease, 25, 30).is_err());
        assert!(store.submit(&lease, 25, json!({})).is_err());
        store.db.read(|conn| {
            let counts: (i64, i64, i64) = conn.query_row(
                "SELECT (SELECT count(*) FROM artifacts),(SELECT count(*) FROM sessions),
                        (SELECT count(*) FROM turns WHERE context_id=?1 AND state='active')",
                [turn.context_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            assert_eq!(counts, (1, 1, 1));
            Ok(())
        })?;
        Ok(())
    }

    #[test]
    fn task_and_run_deadlines_are_independent_of_lease_expiry() -> Result<()> {
        let (_tmp, store) = setup()?;
        let blocked = add_task(&store, "a", &[])?;
        let claim = add_task(&store, "b", &[])?;
        store.db.write(|tx| {
            tx.execute("UPDATE tasks SET deadline_ms=12 WHERE task_id='a'", [])?;
            tx.execute("UPDATE runs SET deadline_ms=14", [])?;
            Ok(())
        })?;
        assert!(store.claim_task(blocked).is_err());
        let lease = store.claim_task(claim)?;
        assert!(store.begin_execution(&lease, 14).is_err());
        Ok(())
    }

    #[test]
    fn child_requires_all_current_submissions_and_pins_exact_set() -> Result<()> {
        let (_tmp, store) = setup()?;
        let mut child = add_task(&store, "c", &[])?;
        let a = store.claim_task(add_task(&store, "a", &[])?)?;
        let b = store.claim_task(add_task(&store, "b", &[])?)?;
        store.db.write(|tx| {
            tx.execute(
                "INSERT INTO dependencies VALUES('run','c','a'),('run','c','b')",
                [],
            )?;
            Ok(())
        })?;
        // Even an incorrectly ready task with no supplied parents must fail.
        assert!(store.claim_task(child.clone()).is_err());
        store.db.write(|tx| {
            tx.execute("UPDATE tasks SET state='waiting' WHERE task_id='c'", [])?;
            Ok(())
        })?;
        store.begin_execution(&a, 13)?;
        store.submit(&a, 14, json!({"file":"a"}))?;
        assert!(store.submit(&a, 14, json!({"file":"a"})).is_err());
        let child_state = || {
            store.db.read(|conn| {
                Ok(
                    conn.query_row("SELECT state FROM tasks WHERE task_id='c'", [], |r| {
                        r.get::<_, String>(0)
                    })?,
                )
            })
        };
        assert_eq!(child_state()?, "waiting");
        store.begin_execution(&b, 13)?;
        store.submit(&b, 14, json!({"file":"b"}))?;
        assert_eq!(child_state()?, "ready");
        child.now_ms = 15;
        child.parents.push((b.task_id, b.attempt_id));
        assert!(store.claim_task(child.clone()).is_err());
        child.parents.push((a.task_id, a.attempt_id));
        let lease = store.claim_task(child)?;
        store.begin_execution(&lease, 16)?;
        // Losing a dependency must invalidate the snapshot even if every
        // remaining dependency is still submitted.
        store.db.write(|tx| {
            tx.execute("DELETE FROM dependencies WHERE parent_id='b'", [])?;
            Ok(())
        })?;
        assert!(store.heartbeat(&lease, 17, 30).is_err());
        assert!(store.submit(&lease, 17, json!({})).is_err());
        Ok(())
    }

    #[test]
    fn replaced_parent_blocks_stale_child_but_not_independent_submission() -> Result<()> {
        let (_tmp, store) = setup()?;
        let mut root = add_task(&store, "root", &[])?;
        let mut child = add_task(&store, "child", &[])?;
        let independent = store.claim_task(add_task(&store, "independent", &[])?)?;
        store.db.write(|tx| {
            tx.execute("INSERT INTO dependencies VALUES ('run','child','root')", [])?;
            Ok(())
        })?;
        let old = store.claim_task(root.clone())?;
        store.begin_execution(&old, 12)?;
        store.submit(&old, 13, json!({"version":1}))?;
        child.now_ms = 13;
        child
            .parents
            .push((old.task_id.clone(), old.attempt_id.clone()));
        let dependent = store.claim_task(child)?;
        store.begin_execution(&dependent, 14)?;
        // Simulate losing the invalidation notification: the pinned inputs
        // must still protect submission, even after a new parent succeeded.
        store.db.write(|tx| {
            tx.execute(
                "UPDATE tasks SET current_attempt_id=NULL,state='ready'
                        WHERE task_id='root'",
                [],
            )?;
            Ok(())
        })?;
        root.now_ms = 15;
        root.expected_generation = 1;
        let new = store.claim_task(root)?;
        assert_eq!(new.generation, 2);
        store.begin_execution(&new, 15)?;
        store.submit(&new, 16, json!({"version":2}))?;
        assert!(store.submit(&old, 17, json!({})).is_err());
        assert!(store.submit(&dependent, 17, json!({})).is_err());
        store.begin_execution(&independent, 17)?;
        store.submit(&independent, 18, json!({}))?;
        Ok(())
    }

    #[test]
    fn unfinished_effect_blocks_submission_and_followup_turn_reuses_session() -> Result<()> {
        let (_tmp, store) = setup()?;
        let lease = store.claim_task(add_task(&store, "worker", &[])?)?;
        store.begin_execution(&lease, 13)?;
        let first = store.open_turn(&lease, 13, json!({"prompt":"a"}))?;
        store.db.write(|tx| {
            tx.execute(
                "INSERT INTO calls(call_id,run_id,turn_id,try_no,provider,account_key,model_group,
                                   model,state,queued_ms,not_before_ms)
                 SELECT 'call',run_id,turn_id,1,'mock','local','mock','fake','queued',13,13
                 FROM turns",
                [],
            )?;
            Ok(())
        })?;
        assert!(store.submit(&lease, 14, json!({})).is_err());
        store.db.write(|tx| {
            tx.execute("UPDATE calls SET state='succeeded',ended_ms=15", [])?;
            tx.execute("UPDATE turns SET state='done'", [])?;
            Ok(())
        })?;
        let next = store.open_turn(&lease, 16, json!({"prompt":"b"}))?;
        assert_eq!(first.session_id, next.session_id);
        assert_ne!(first.turn_id, next.turn_id);
        store.submit(&lease, 17, json!({"complete":true}))?;
        Ok(())
    }

    #[test]
    fn paths_conflict_by_component_and_quarantine_reserves_capacity() -> Result<()> {
        let (_tmp, store) = setup()?;
        let a = store.claim_task(add_task(&store, "a", &["src/api"])?)?;
        store.begin_execution(&a, 13)?;
        assert!(store.submit(&a, 14, json!({})).is_err());
        for (task, scope) in [("b", "src"), ("c", "src/api/lib.rs")] {
            assert!(store.claim_task(add_task(&store, task, &[scope])?).is_err());
        }
        let id = a.attempt_id;
        store.db.write(move |tx| {
            tx.execute(
                "INSERT INTO workspaces VALUES('workspace','run','p',?1,'write','/work/a',
                 'abc','quarantined',1,'[\"src/api\"]')",
                [id.as_str()],
            )?;
            tx.execute(
                "UPDATE attempts SET state='unknown' WHERE attempt_id=?1",
                [id.as_str()],
            )?;
            Ok(())
        })?;
        assert!(
            store
                .claim_task(add_task(&store, "d", &["src/api"])?)
                .is_err()
        );
        store.claim_task(add_task(&store, "e", &["src/api_v2"])?)?;
        assert!(store.claim_task(add_task(&store, "f", &["docs"])?).is_err());
        store.claim_task(add_task(&store, "reader", &[])?)?;
        Ok(())
    }
}

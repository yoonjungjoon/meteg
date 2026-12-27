use anyhow::Result;
use meteg_core::*;
use meteg_runtime::{ports::*, *};
use meteg_store::{ArtifactStore, Database, Store};
use serde_json::json;
use std::{
    path::Path,
    sync::{Arc, Barrier},
    thread,
};

/// Changes to the real Git adapter are tested separately, including common-dir aliases.
struct Head(char);
impl Repository for Head {
    fn resolve(&self, dir: &Path, name: &str) -> Result<String> {
        assert_eq!(name, "refs/heads/main");
        assert!(dir.is_absolute());
        Ok(self.0.to_string().repeat(40))
    }
}

struct Fixture {
    principal: Principal,
    cmd: CreateRun,
    db: Database,
    coordinator: Coordinator<Store>,
    dir: tempfile::TempDir,
}

fn setup() -> Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let db = Database::open(dir.path().join("db"))?;
    let store = Store::new(db.clone(), ArtifactStore::open(dir.path())?).with_clock(|| Ok(0));
    store.start_epoch("owner", 1)?;
    let project = Project {
        id: "proj".into(),
        name: "example".into(),
        git_common_dir: dir.path().join("."),
    };
    let policy = Policy {
        id: "policy".into(),
        version: 1,
        requirements: vec![Requirement {
            check_id: "typecheck".into(),
            issuer: Issuer::Runner,
            spec: "typecheck output".into(),
        }],
        read_paths: vec!["src".into()],
        write_paths: vec![],
    };
    store.register_project(project.clone(), policy.clone(), 1)?;
    let mut changed = policy;
    changed.requirements[0].spec = "bypass".into();
    assert!(store.register_project(project, changed, 1).is_err());
    Ok(Fixture {
        principal: Principal {
            id: "local".into(),
            project_id: "proj".into(),
            can_read: true,
            can_run: true,
        },
        cmd: CreateRun {
            command_id: "create".into(),
            project_id: "proj".into(),
            policy_id: "policy".into(),
            base_ref: "refs/heads/main".into(),
            base_sha: "a".repeat(40),
            budget_micro_usd: U63::try_from(i64::MAX).unwrap(),
            deadline_ms: Some(U63::try_from(1000).unwrap()),
            goal: "investigate".into(),
        },
        db,
        coordinator: Coordinator::new(store),
        dir,
    })
}

fn reject(result: Result<Response>, kind: Rejection) {
    let err = result.unwrap_err();
    assert_eq!(err.downcast_ref::<Rejection>(), Some(&kind), "{err:#}");
}

#[test]
fn replay_survives_racing_writers_head_move_and_deadline_but_not_revoked_permissions() -> Result<()>
{
    let f = setup()?;
    let barrier = Arc::new(Barrier::new(2));
    let mut workers = Vec::new();
    for _ in 0..2 {
        let b = barrier.clone();
        let principal = f.principal.clone();
        let request = f.cmd.clone();
        let service = Coordinator::new(
            Store::new(
                Database::open(f.dir.path().join("db"))?,
                ArtifactStore::open(f.dir.path())?,
            )
            .with_clock(|| Ok(0)),
        );
        workers.push(thread::spawn(move || {
            b.wait();
            service.create(
                &principal,
                request,
                &Head('a'),
                &InvestigationPlan::new(17),
                2,
            )
        }));
    }
    let a = workers.pop().unwrap().join().unwrap()?;
    let b = workers.pop().unwrap().join().unwrap()?;
    assert_eq!(a, b);
    assert_eq!(a.code, 202);
    assert_eq!(
        a.location,
        Some(format!("/api/v1/runs/{}", a.receipt.run_id))
    );
    assert_eq!(a.receipt.state, RunState::Planning);
    f.coordinator.store().maintain("owner", 3)?;
    let submit = |p: &Principal, c| {
        f.coordinator
            .create(p, c, &Head('b'), &InvestigationPlan::new(0), 2000)
    };
    for _ in 0..8 {
        assert_eq!(a, submit(&f.principal, f.cmd.clone())?)
    }
    let mut denied = f.principal.clone();
    denied.can_run = false;
    reject(submit(&denied, f.cmd.clone()), Rejection::Forbidden);
    let mut changed = f.cmd.clone();
    changed.goal.push('!');
    reject(submit(&f.principal, changed), Rejection::Conflict);
    let mut new = f.cmd.clone();
    new.command_id = "new".into();
    reject(
        f.coordinator
            .create(&f.principal, new, &Head('b'), &InvestigationPlan::new(2), 3),
        Rejection::BaseChanged,
    );
    f.db.read(|conn| {
        for (table, count) in [
            ("runs", 1),
            ("commands", 1),
            ("outbox", 1),
            ("tasks", 17),
            ("events", 2),
        ] {
            let n = conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| {
                r.get::<_, i64>(0)
            })?;
            assert_eq!(n, count, "{table}");
        }
        Ok(())
    })
}

#[test]
fn failure_during_graph_or_last_outbox_write_leaves_nothing_to_replay() -> Result<()> {
    let f = setup()?;
    let service = &f.coordinator;
    let plan = InvestigationPlan::new(17);
    for trigger in [
        "CREATE TRIGGER abort_graph BEFORE INSERT ON tasks WHEN (SELECT count(*) FROM tasks)=5
            BEGIN SELECT RAISE(ABORT,'interrupt graph'); END;",
        "CREATE TRIGGER abort_graph BEFORE INSERT ON outbox
            BEGIN SELECT RAISE(ABORT,'interrupt outbox'); END;",
    ] {
        f.db.write(move |tx| {
            tx.execute_batch(trigger)?;
            Ok(())
        })?;
        let result = service.create(&f.principal, f.cmd.clone(), &Head('a'), &plan, 2);
        assert!(result.unwrap_err().to_string().contains("interrupt"));
        f.db.write(|tx| {
            for table in [
                "runs",
                "tasks",
                "dependencies",
                "commands",
                "events",
                "outbox",
            ] {
                assert!(!tx.prepare(&format!("SELECT 1 FROM {table}"))?.exists([])?);
            }
            tx.execute_batch("DROP TRIGGER abort_graph")?;
            Ok(())
        })?;
    }
    service.create(&f.principal, f.cmd, &Head('a'), &plan, 2)?;
    Ok(())
}

struct Branches(InvestigationPlan);
impl Planner for Branches {
    fn plan(&self, request: &CreateRun) -> Result<Vec<Task>> {
        let mut tasks = self.0.plan(request)?;
        for i in 1..=2 {
            let parent = tasks[i - 1].id.clone();
            tasks[i].parents.push(parent);
        }
        Ok(tasks)
    }
}

#[test]
fn task_cancellation_revokes_submit_before_turn_cleanup_and_preserves_independent_work()
-> Result<()> {
    let f = setup()?;
    let plan = Branches(InvestigationPlan::new(4));
    let svc = &f.coordinator;
    let store = svc.store();
    let run = svc
        .create(&f.principal, f.cmd, &Head('a'), &plan, 2)?
        .receipt
        .run_id;
    store.maintain("owner", 3)?;
    let order = f.db.read(|conn| {
        let mut q = conn.prepare("SELECT task_id FROM tasks WHERE run_id=? ORDER BY output_pos")?;
        Ok(q.query_map([run.as_str()], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    let claim = |i: usize| {
        store.claim_task(Claim {
            run_id: run.clone(),
            task_id: order[i].as_str().into(),
            expected_generation: 0,
            actor_id: "agent".into(),
            epoch_id: "owner".into(),
            parents: vec![],
            now_ms: 4,
            lease_until_ms: 90,
        })
    };
    let lease = claim(0)?;
    let other = claim(3)?;
    store.begin_execution(&lease, 5)?;
    store.open_turn(&lease, 5, json!({"key":"context"}))?;
    let cancel = |attempt| Cancel {
        command_id: "cancel-task".into(),
        expected_revision: U63::try_from(1).unwrap(),
        target: CancelTarget::Task {
            task_id: lease.task_id.clone(),
            expected_attempt_id: attempt,
            expected_generation: U63::try_from(1).unwrap(),
        },
    };
    reject(
        svc.cancel(&f.principal, &run, cancel(None), 6),
        Rejection::AttemptChanged,
    );
    let c = cancel(Some(lease.attempt_id.clone()));
    let receipt = svc.cancel(&f.principal, &run, c.clone(), 6)?;
    assert_eq!(receipt.receipt.revision.get(), 2);
    assert_eq!(svc.cancel(&f.principal, &run, c.clone(), 7)?, receipt);
    assert!(store.submit(&lease, 7, json!({})).is_err());
    let turns = || {
        f.db.read(|db| {
            Ok(
                db.query_row("SELECT count(*) FROM turns WHERE state='active'", [], |r| {
                    r.get::<_, i64>(0)
                })?,
            )
        })
    };
    assert_eq!(turns()?, 1);
    store.maintain("owner", 8)?;
    assert_eq!(turns()?, 0);
    assert!(claim(1).is_err());
    assert!(claim(2).is_err());
    store.begin_execution(&other, 8)?;
    store.submit(&other, 9, json!({}))?;
    let stale = Cancel {
        command_id: "different".into(),
        target: CancelTarget::Run,
        ..c
    };
    reject(
        svc.cancel(&f.principal, &run, stale, 10),
        Rejection::StaleRevision,
    );
    Ok(())
}

#[test]
fn cancel_run_before_activation_and_deduplicate_external_events() -> Result<()> {
    let f = setup()?;
    let svc = &f.coordinator;
    let store = svc.store();
    let run = svc
        .create(
            &f.principal,
            f.cmd,
            &Head('a'),
            &InvestigationPlan::new(3),
            2,
        )?
        .receipt
        .run_id;
    let cancel = Cancel {
        command_id: "cancel".into(),
        expected_revision: U63::try_from(1).unwrap(),
        target: CancelTarget::Run,
    };
    let first = svc.cancel(&f.principal, &run, cancel.clone(), 3)?;
    assert_eq!(first.receipt.state, RunState::Cancelling);
    store.maintain("owner", 4)?;
    assert_eq!(first, svc.cancel(&f.principal, &run, cancel, 4)?);
    let id = store.record_report(&run, "runner", "late", 5)?;
    assert_eq!(store.record_report(&run, "runner", "late", 6)?, id);
    let initial = store.events_after(&run, 0, 2)?;
    let tail = store.events_after(&run, initial[1].id, 100)?;
    assert_eq!(initial[1].kind, "run.cancelling");
    assert_eq!(tail[0].kind, "run.cancelled");
    assert_eq!(tail[1].kind, "external.reported");
    assert_eq!(tail.len(), 2);
    assert_eq!(tail[0].revision, 2);
    assert_eq!(tail[1].revision, 2);
    Ok(())
}

#[test]
fn one_planner_can_handle_multiple_distinct_commands() -> Result<()> {
    let f = setup()?;
    let plan = InvestigationPlan::new(17);
    let create = |cmd| {
        f.coordinator
            .create(&f.principal, cmd, &Head('a'), &plan, 2)
    };
    let first = create(f.cmd.clone())?;
    let mut second = f.cmd;
    second.command_id = "another".into();
    assert_ne!(first.receipt.run_id, create(second)?.receipt.run_id);
    Ok(())
}

#[test]
fn only_one_cancel_can_change_a_revision_and_replay_still_requires_permission() -> Result<()> {
    let f = setup()?;
    let run = f
        .coordinator
        .create(
            &f.principal,
            f.cmd,
            &Head('a'),
            &InvestigationPlan::new(1),
            2,
        )?
        .receipt
        .run_id;
    let cancel = |id: &str| Cancel {
        command_id: id.into(),
        expected_revision: U63::try_from(1).unwrap(),
        target: CancelTarget::Run,
    };
    let mut denied = f.principal.clone();
    denied.can_run = false;
    reject(
        f.coordinator
            .cancel(&denied, &"missing".into(), cancel("one"), 3),
        Rejection::Forbidden,
    );
    let barrier = Barrier::new(2);
    let submit = |id: &str| {
        barrier.wait();
        f.coordinator.cancel(&f.principal, &run, cancel(id), 3)
    };
    let (left, right) = thread::scope(|scope| {
        let worker = scope.spawn(|| submit("one"));
        (submit("two"), worker.join().unwrap())
    });
    let (winner, loser) = if left.is_ok() {
        (left?, right)
    } else {
        (right?, left)
    };
    reject(loser, Rejection::StaleRevision);
    assert_eq!(winner.receipt.revision.get(), 2);
    let id = winner.receipt.command_id.as_str();
    reject(
        f.coordinator.cancel(&denied, &run, cancel(id), 4),
        Rejection::Forbidden,
    );
    let mut other = f.principal.clone();
    other.project_id = "other".into();
    reject(
        f.coordinator.cancel(&other, &run, cancel(id), 4),
        Rejection::Forbidden,
    );
    assert_eq!(
        f.coordinator.cancel(&f.principal, &run, cancel(id), 4)?,
        winner
    );
    Ok(())
}

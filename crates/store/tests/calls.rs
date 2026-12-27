//! Race the durable admission point, without the in-process semaphore or HTTP.
use anyhow::Result;
use meteg_runtime::ports::*;
use meteg_store::{ArtifactStore, Database, Store};
use rusqlite::params;
use serde_json::json;
use std::{
    sync::{Arc, Barrier},
    thread,
};
use tempfile::TempDir;

struct Fixture {
    store: Store,
    db: Database,
    dir: TempDir,
}

impl Fixture {
    fn new(budget: i64) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let db = Database::open(dir.path().join("state.db"))?;
        let store = Store::new(db.clone(), ArtifactStore::open(dir.path())?).with_clock(|| Ok(0));
        store.start_epoch("owner", 1)?;
        db.write(move |tx| {
            tx.execute_batch(
                "INSERT INTO projects VALUES('p','demo','/work/demo/.git',1);
                 INSERT INTO policies VALUES('policy','p',1,'{}','digest',1);
                 INSERT INTO requirements VALUES('policy','tests','runner','{}');",
            )?;
            tx.execute(
                "INSERT INTO runs(run_id, project_id, policy_id, goal, base_ref, base_sha, state,
                                  budget_micro_usd, created_ms, updated_ms)
                 VALUES ('run', 'p', 'policy', 'goal', 'main', 'abc', 'running', ?1, 1, 1)",
                [budget],
            )?;
            Ok(())
        })?;
        Ok(Self { store, db, dir })
    }

    fn worker(&self) -> Result<Store> {
        let db = Database::open(self.dir.path().join("state.db"))?;
        Ok(Store::new(db, ArtifactStore::open(self.dir.path())?).with_clock(|| Ok(0)))
    }

    fn turn(&self, number: u32) -> Result<TurnRequest> {
        let task = format!("task-{number}");
        let contract = json!({
            "goal":"report","inputs":[],"read_paths":[],"write_paths":[],
            "output":"manifest","done_when":"verified"
        });
        let id = task.clone();
        self.db.write(move |tx| {
            tx.execute(
                "INSERT INTO tasks(task_id,run_id,role,contract_json,state,ready_ms)
                 VALUES(?1,'run','worker',?2,'ready',1)",
                params![id, contract.to_string()],
            )?;
            Ok(())
        })?;
        let lease = self.store.claim_task(Claim {
            run_id: "run".into(),
            task_id: task.into(),
            expected_generation: 0,
            epoch_id: "owner".into(),
            actor_id: "worker".into(),
            parents: vec![],
            now_ms: 2,
            lease_until_ms: 100_000,
        })?;
        self.store.begin_execution(&lease, 3)?;
        let turn = self.store.open_turn(&lease, 4, json!({"input":"read"}))?;
        Ok(TurnRequest {
            lease,
            turn,
            route: Route {
                provider: "mock".into(),
                account_key: "alias".into(),
                model_group: "group".into(),
                model: "test".into(),
                price: Price {
                    version: "p1".into(),
                    input_micro_usd: 1,
                    output_micro_usd: 2,
                },
            },
            fallback: None,
            estimate_in: 20,
            max_output_tokens: 40,
            deadline_ms: 90_000,
        })
    }

    fn check(&self, sql: &str) -> Result<()> {
        self.db.read(|conn| {
            assert!(conn.query_row(sql, [], |r| r.get::<_, bool>(0))?, "{sql}");
            assert!(!conn.prepare("PRAGMA foreign_key_check")?.exists([])?);
            Ok(())
        })
    }
}

fn pass() -> Gate {
    Arc::new(|_, _, _| Decision::Allow)
}

fn finished(kind: EndKind) -> Finish {
    Finish {
        kind,
        reason: None,
        ended_ns: None,
        usage: None,
        actual_micro_usd: None,
        cooldown_until_ms: None,
        retry: None,
    }
}

fn reserve(f: &Fixture) -> Result<QueuedCall> {
    f.store.enqueue(f.turn(1)?, 5)?;
    let call = f.store.pending("owner".into(), 6)?.pop().unwrap();
    assert_eq!(
        f.store.reserve(call.clone(), 1, 100, pass(), 6)?,
        Decision::Allow
    );
    Ok(call)
}

#[test]
fn sixteen_independent_writers_cannot_overspend_or_leave_partial_reservations() -> Result<()> {
    let f = Fixture::new(300)?;
    for i in 0..16 {
        f.store.enqueue(f.turn(i)?, 5)?;
    }
    let calls = f.worker()?.pending("owner".into(), 6)?;
    assert_eq!(calls.len(), 16);
    let barrier = Arc::new(Barrier::new(16));
    let mut workers = vec![];
    for (slot, call) in (1..=16).zip(calls) {
        let b = barrier.clone();
        let worker = f.worker()?;
        workers.push(thread::spawn(move || {
            b.wait();
            worker.reserve(call, slot, 100, pass(), 7)
        }));
    }
    let mut allowed = 0;
    for worker in workers {
        match worker.join().unwrap()? {
            Decision::Allow => allowed += 1,
            Decision::Wait { reason, .. } => assert_eq!(reason, "budget_reserved"),
            d => panic!("unexpected decision {d:?}"),
        }
    }
    assert_eq!(allowed, 3);
    f.check("SELECT count(*)=3 AND count(DISTINCT slot)=3 FROM calls WHERE state='reserved'")?;
    f.check("SELECT count(*)=13 FROM calls WHERE state='queued' AND slot IS NULL AND reason='budget_reserved'")?;
    f.check("SELECT spent=0 AND held=300 FROM run_costs")?;
    f.check("SELECT count(*)=3 FROM outbox WHERE state='pending' AND kind='model.send'")?;
    Ok(())
}

#[test]
fn reservation_and_intent_are_atomic_and_revalidate_authority() -> Result<()> {
    let f = Fixture::new(300)?;
    let original = f.turn(1)?;
    let mut foreign = original.clone();
    foreign.turn.context_id = "wrong".into();
    assert!(f.store.enqueue(foreign, 5).is_err());
    let id = f.store.enqueue(original.clone(), 5)?;
    assert!(f.store.enqueue(original, 6).is_err());
    let queued = f.store.events_after(&"run".into(), 0, 10)?.pop().unwrap();
    assert_eq!(queued.payload, json!({"call_id":id}));
    let call = f.worker()?.pending("owner".into(), 6)?.pop().unwrap();
    assert_eq!(call.id, id);
    let mut forged = call.clone();
    forged.request.route.account_key = "foreign".into();
    assert!(f.store.reserve(forged, 1, 100, pass(), 6).is_err());
    assert!(f.store.reserve(call.clone(), 1, 0, pass(), 6).is_err());
    f.db.write(|tx| {
        tx.execute_batch(
            "CREATE TRIGGER fail_outbox BEFORE INSERT ON outbox
                          BEGIN SELECT RAISE(ABORT,'outbox failed'); END;",
        )?;
        Ok(())
    })?;
    assert!(f.store.reserve(call.clone(), 1, 100, pass(), 6).is_err());
    f.check("SELECT state='queued' AND slot IS NULL FROM calls")?;
    f.check("SELECT count(*)=0 FROM reservations")?;
    f.db.write(|tx| {
        tx.execute_batch("DROP TRIGGER fail_outbox;")?;
        Ok(())
    })?;
    assert_eq!(
        f.store.reserve(call.clone(), 1, 100, pass(), 7)?,
        Decision::Allow
    );
    f.store.cancel_call(id.clone(), "owner".into(), 8)?;
    f.check("SELECT slot=1 AND intent_ms IS NULL FROM calls")?;
    assert_eq!(f.store.revoked("owner".into(), 8)?, vec![id]);
    assert_eq!(
        f.store.commit_intent(call.clone(), pass(), 9)?,
        Decision::Reject("cancelled".into())
    );
    f.store
        .finish(call.clone(), finished(EndKind::Cancelled), 10)?;
    f.store.finish(call, finished(EndKind::Cancelled), 11)?;
    f.check("SELECT state='released' AND resolved_ms=10 FROM reservations")?;
    f.check("SELECT state='cancelled' AND slot IS NULL FROM calls")?;
    f.check("SELECT state='cancelled' AND tries=0 FROM outbox")
}

#[test]
fn ambiguous_usage_is_held_until_a_single_settlement_and_actual_overrun_is_preserved() -> Result<()>
{
    let f = Fixture::new(150)?;
    let call = reserve(&f)?;
    let id = call.id.clone();
    assert_eq!(
        f.store.commit_intent(call.clone(), pass(), 7)?,
        Decision::Allow
    );
    let usage = Usage {
        input: 101,
        output: 50,
    };
    assert!(f.store.settle(id.clone(), usage, 201, 8).is_err());
    // Lost response after intent, without a Sent observation. Its cost is unknown.
    f.store.finish(call, finished(EndKind::Interrupted), 9)?;
    f.check("SELECT state='uncertain' AND actual_micro_usd IS NULL FROM reservations")?;
    f.check("SELECT spent=0 AND held=100 FROM run_costs")?;
    f.store.enqueue(f.turn(2)?, 10)?;
    let next = f.store.pending("owner".into(), 10)?.pop().unwrap();
    assert!(matches!(
        f.store.reserve(next.clone(), 1, 100, pass(), 11)?,
        Decision::Wait { .. }
    ));
    assert_eq!(
        f.store.settle(id.clone(), usage, 201, 12)?,
        Settlement::Applied
    );
    assert_eq!(
        f.worker()?.settle(id.clone(), usage, 201, 13)?,
        Settlement::Duplicate
    );
    assert_eq!(
        f.store.settle(id.clone(), usage, 202, 14)?,
        Settlement::Conflict
    );
    f.check("SELECT count(*)=1 FROM events WHERE kind='call.settlement_conflict'")?;
    f.check("SELECT spent=201 AND held=0 FROM run_costs")?;
    assert_eq!(
        f.store.reserve(next, 1, 100, pass(), 15)?,
        Decision::Reject("budget_exhausted".into())
    );
    Ok(())
}

#[test]
fn cancel_command_waits_for_local_stream_cleanup_before_draining_attempts() -> Result<()> {
    use meteg_runtime::{Cancel, CancelTarget, Coordinator, Principal};
    let f = Fixture::new(200)?;
    let call = reserve(&f)?;
    assert_eq!(
        f.store.commit_intent(call.clone(), pass(), 7)?,
        Decision::Allow
    );
    let principal = Principal {
        id: "user".into(),
        project_id: "p".into(),
        can_run: true,
        can_read: true,
    };
    Coordinator::new(f.store.clone()).cancel(
        &principal,
        &"run".into(),
        Cancel {
            command_id: "cancel".into(),
            target: CancelTarget::Run,
            expected_revision: 0.try_into().unwrap(),
        },
        8,
    )?;
    f.store.maintain("owner", 9)?;
    f.check("SELECT state='cancelling' FROM runs")?;
    f.check("SELECT state='executing' FROM attempts")?;
    f.check("SELECT slot=1 FROM calls")?;
    assert_eq!(f.store.revoked("owner".into(), 9)?, vec![call.id.clone()]);
    let mut result = finished(EndKind::Succeeded);
    result.usage = Some(Usage {
        input: 3,
        output: 5,
    });
    result.actual_micro_usd = Some(13);
    f.store.finish(call, result, 10)?;
    f.store.maintain("owner", 11)?;
    f.check("SELECT state='cancelled' FROM runs")?;
    f.check("SELECT slot IS NULL AND state='interrupted' FROM calls")?;
    f.check("SELECT spent=13 AND held=0 FROM run_costs")?;
    f.check("SELECT state='cancelled' FROM attempts")
}

#[test]
fn retry_keeps_the_turn_and_restores_cooldown_and_rate_usage_from_sqlite() -> Result<()> {
    let f = Fixture::new(200)?;
    let c = reserve(&f)?;
    let store = &f.store;
    let epoch = c.request.lease.epoch_id.clone();
    assert_eq!(store.commit_intent(c.clone(), pass(), 7)?, Decision::Allow);
    assert!(
        store
            .observe(c.id.clone(), "other".into(), Observation::Sent(1))
            .is_err()
    );
    store.observe(c.id.clone(), epoch.clone(), Observation::Sent(2))?;
    store.observe(
        c.id.clone(),
        epoch.clone(),
        Observation::Headers {
            ns: 3,
            status: 429,
            request_id: Some("request-1".into()),
        },
    )?;
    let mut failed = finished(EndKind::Failed);
    let usage = Usage {
        input: 3,
        output: 1,
    };
    failed.usage = Some(usage);
    failed.actual_micro_usd = Some(5);
    failed.reason = Some("http_429".into());
    failed.ended_ns = Some(4);
    failed.cooldown_until_ms = Some(1000);
    failed.retry = Some(Retry {
        route: c.request.route.clone(),
        not_before_ms: 1000,
    });
    store.finish(c.clone(), failed.clone(), 8)?;
    store.finish(c.clone(), failed, 9)?;
    f.check("SELECT count(*)=2 FROM calls")?;
    f.check("SELECT state='active' FROM turns")?;
    f.check("SELECT state='failed' AND http_status=429 AND slot IS NULL AND headers_ns IS NULL
             AND provider_request_id='request-1' AND sent_ns=2 AND ended_ns=4 FROM calls WHERE try_no=1")?;
    let new_store = f.worker()?;
    let next = new_store.pending(epoch.clone(), 10)?.pop().unwrap();
    assert_ne!(next.id, c.id);
    assert_eq!(next.request, c.request);
    assert_eq!(next.try_no, 2);
    assert_eq!(next.not_before_ms, 1000);
    assert!(matches!(
        new_store.reserve(next.clone(), 1, 100, pass(), 999)?,
        Decision::Wait {
            until_ms: Some(1000),
            ..
        }
    ));
    // A later model-specific cooldown must still win over the expired account cooldown.
    f.db.write(|tx| {
        tx.execute(
            "INSERT INTO quota_scopes VALUES('mock','alias','group','{}',1200)",
            [],
        )?;
        Ok(())
    })?;
    let check: Gate = Arc::new(move |entries, cooldown, now| {
        assert_eq!(
            entries,
            &[WindowEntry {
                model_group: "group".into(),
                intent_ms: Some(7),
                occupied: false,
                usage
            }]
        );
        assert_eq!(cooldown, 1200);
        if now < cooldown {
            Decision::Wait {
                reason: "rate_limited".into(),
                until_ms: Some(cooldown),
            }
        } else {
            Decision::Allow
        }
    });
    assert!(matches!(
        new_store.reserve(next.clone(), 1, 100, check.clone(), 1000)?,
        Decision::Wait { .. }
    ));
    assert_eq!(
        new_store.reserve(next.clone(), 1, 100, check.clone(), 1200)?,
        Decision::Allow
    );
    assert_eq!(
        new_store.commit_intent(next.clone(), check, 1201)?,
        Decision::Allow
    );
    let mut success = finished(EndKind::Succeeded);
    success.usage = Some(Usage {
        input: 10,
        output: 20,
    });
    success.actual_micro_usd = Some(50);
    store.finish(next, success, 1202)?;
    assert_eq!(store.queued_count(epoch.clone())?, 0);
    assert_eq!(store.next_deadline(epoch)?, None);
    f.check("SELECT state='done' FROM turns")?;
    f.check("SELECT spent=55 AND held=0 FROM run_costs")
}

#[test]
fn full_project_queue_preserves_accepted_retry_and_refills_on_cancel() -> Result<()> {
    let f = Fixture::new(500)?;
    let c = reserve(&f)?;
    let store = &f.store;
    let epoch = c.request.lease.epoch_id.clone();
    assert_eq!(store.commit_intent(c.clone(), pass(), 7)?, Decision::Allow);
    store.observe(
        c.id.clone(),
        epoch.clone(),
        Observation::Headers {
            ns: 30,
            status: 503,
            request_id: None,
        },
    )?;
    for i in 0..PROJECT_QUEUE {
        store.enqueue(f.turn(i as u32 + 2)?, i as i64 + 10)?;
    }
    let denied = store.enqueue(f.turn(66)?, 90).unwrap_err();
    assert!(denied.is::<QueueFull>());
    let mut failed = finished(EndKind::Failed);
    failed.retry = Some(Retry {
        route: c.request.route.clone(),
        not_before_ms: 200,
    });
    store.finish(c, failed, 100)?;
    let queue = store.pending(epoch.clone(), 101)?;
    assert_eq!(queue.len(), PROJECT_QUEUE);
    assert_eq!(store.queued_count(epoch.clone())?, PROJECT_QUEUE + 1);
    assert!(queue.iter().all(|q| q.try_no == 1));
    let spill = store.overflow(epoch.clone(), 101)?;
    assert_eq!(spill.len(), 1);
    assert_eq!(spill[0].try_no, 2);
    assert!(!queue.contains(&spill[0]));
    store.cancel_call(queue[0].id.clone(), epoch.clone(), 102)?;
    let next = f.worker()?.pending(epoch.clone(), 103)?;
    assert_eq!(next.len(), PROJECT_QUEUE);
    assert_eq!(next.last().unwrap(), &spill[0]);
    assert!(store.overflow(epoch.clone(), 103)?.is_empty());
    assert_eq!(store.next_deadline(epoch.clone())?, Some(90_000));
    // Expiry must also clean up work not loaded into the current broker.
    assert!(store.pending(epoch.clone(), 90_000)?.is_empty());
    assert_eq!(store.queued_count(epoch.clone())?, 0);
    assert_eq!(store.next_deadline(epoch)?, None);
    f.check("SELECT count(*)=0 FROM calls WHERE slot IS NOT NULL")?;
    f.check("SELECT count(*)=64 FROM calls WHERE reason='deadline'")
}

#[test]
fn expired_lease_drains_before_recovery_and_an_unresolved_send_is_not_reassigned() -> Result<()> {
    let f = Fixture::new(500)?;
    let c = reserve(&f)?;
    let store = &f.store;
    assert_eq!(store.commit_intent(c.clone(), pass(), 7)?, Decision::Allow);
    // A same-epoch timeout is only a cancellation signal. The local owner
    // still needs the slot to persist terminal usage and release its permit.
    store.maintain("owner", 100_000)?;
    assert_eq!(store.revoked("owner".into(), 100_000)?, vec![c.id.clone()]);
    f.check("SELECT slot=1 AND state='in_flight' FROM calls")?;
    f.check("SELECT state='claimed' FROM outbox")?;
    store.finish(c, finished(EndKind::Interrupted), 100_001)?;
    store.maintain("owner", 100_002)?;
    f.check("SELECT state='blocked' AND current_attempt_id IS NULL FROM tasks")?;
    f.check("SELECT state='uncertain' FROM reservations")?;
    f.check("SELECT state='blocked' FROM runs")?;
    store.start_epoch("other", 100_003)?;
    f.check("SELECT state='blocked' FROM tasks")?;
    f.check("SELECT count(*)=1 FROM calls")
}

#[test]
fn only_active_epoch_can_change_quotas_and_updates_preserve_cooldown() -> Result<()> {
    let f = Fixture::new(300)?;
    f.db.write(|tx| {
        tx.execute(
            "INSERT INTO quota_scopes VALUES('mock','alias','*','{}',1000)",
            [],
        )?;
        Ok(())
    })?;
    let mut scope = f.store.load_limits()?.pop().unwrap();
    assert_eq!(scope.limits.concurrent, MAX_SLOTS);
    assert_eq!(scope.model_group, "*");
    scope.limits.concurrent = 3;
    scope.limits.rpm = 17;
    scope.limits.input_tpm = 1234;
    scope.limits.output_tpm = 6789;
    f.store.save_limits("owner".into(), scope.clone())?;
    f.store.start_epoch("next", 5)?;
    let worker = f.worker()?;
    let restored = worker.load_limits()?.pop().unwrap();
    assert_eq!(restored.provider, "mock");
    assert_eq!(restored.account_key, "alias");
    assert_eq!(restored.model_group, "*");
    assert_eq!(restored.limits.concurrent, 3);
    assert_eq!(restored.limits.rpm, 17);
    assert_eq!(restored.limits.input_tpm, 1234);
    assert_eq!(restored.limits.output_tpm, 6789);
    scope.limits.concurrent = 12;
    assert!(worker.save_limits("owner".into(), scope.clone()).is_err());
    assert_eq!(worker.load_limits()?.pop().unwrap().limits.concurrent, 3);
    scope.model_group = "fast".into();
    worker.save_limits("next".into(), scope)?;
    assert_eq!(worker.load_limits()?.len(), 2);
    f.check("SELECT cooldown_until_ms=1000 FROM quota_scopes WHERE model_group='*'")
}

#[test]
fn deadline_expires_between_queue_read_and_intent_without_debit() -> Result<()> {
    let f = Fixture::new(500)?;
    let c = reserve(&f)?;
    let delayed = f.store.clone().with_clock(|| Ok(90_000));
    assert_eq!(
        delayed.commit_intent(c.clone(), pass(), 7)?,
        Decision::Reject("deadline".into())
    );
    delayed.finish(c, finished(EndKind::Cancelled), 8)?;
    f.check("SELECT state='cancelled' AND reason='deadline' AND intent_ms IS NULL FROM calls")?;
    f.check("SELECT held=0 AND spent=0 FROM run_costs")?;
    f.check("SELECT state='released' FROM reservations")
}

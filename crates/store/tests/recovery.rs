//! Durable recovery boundaries. External effects are represented only by rows;
//! these tests never contact a model, start a process, or touch a user checkout.
use anyhow::Result;
use meteg_runtime::ports::{AttemptStore, Claim, Lease};
use meteg_store::{ArtifactStore, Database, Store};
use rusqlite::params;
use serde_json::json;
use tempfile::{TempDir, tempdir};

fn setup() -> Result<(TempDir, Database, Store)> {
    let dir = tempdir()?;
    let db = Database::open(dir.path().join("meteg.db"))?;
    let store = Store::new(db.clone(), ArtifactStore::open(dir.path())?).with_clock(|| Ok(0));
    store.start_epoch("first", 1)?;
    db.write(|tx| {
        tx.execute_batch(
            "INSERT INTO projects VALUES('p', 'demo', '/work/demo/.git', 1);
             INSERT INTO policies VALUES('policy', 'p', 1, '{}', 'digest', 1);
             INSERT INTO requirements VALUES('policy','test','runner','{}');
             INSERT INTO runs(run_id, project_id, policy_id, goal, base_ref, base_sha, state,
                              budget_micro_usd, created_ms, updated_ms)
             VALUES ('run', 'p', 'policy', 'goal', 'main', 'abc', 'running', 1000, 1, 1);",
        )?;
        let contract = json!({
            "goal": "inspect", "inputs": [], "read_paths": ["src"], "write_paths": [],
            "output": "report", "done_when": "examined"
        });
        tx.execute(
            "INSERT INTO tasks(task_id,run_id,role,contract_json,state,ready_ms)
             VALUES('a','run','research',?1,'ready',1)",
            [contract.to_string()],
        )?;
        Ok(())
    })?;
    Ok((dir, db, store))
}

fn claim(epoch: &str, generation: i64, now: i64) -> Claim {
    Claim {
        run_id: "run".into(),
        task_id: "a".into(),
        expected_generation: generation,
        epoch_id: epoch.into(),
        actor_id: "worker".into(),
        parents: vec![],
        now_ms: now,
        lease_until_ms: now + 10,
    }
}

fn executing(store: &Store) -> Result<Lease> {
    let lease = store.claim_task(claim("first", 0, 2))?;
    store.begin_execution(&lease, 3)?;
    Ok(lease)
}

fn verify(db: &Database, sql: &str) -> Result<()> {
    db.read(|c| {
        assert!(
            c.query_row(sql, [], |r| r.get::<_, bool>(0))?,
            "failed invariant: {sql}"
        );
        assert!(!c.prepare("PRAGMA foreign_key_check")?.exists([])?);
        Ok(())
    })
}

#[test]
fn lease_expiry_fences_the_old_actor_and_defers_generation_bump() -> Result<()> {
    let (_dir, db, store) = setup()?;
    let old = executing(&store)?;
    store.heartbeat(&old, 10, 20)?;
    store.maintain("first", 12)?;
    verify(&db, "SELECT state='running' AND generation=1 FROM tasks")?;
    store.maintain("first", 20)?;
    verify(
        &db,
        "SELECT state='ready' AND current_attempt_id IS NULL AND generation=1 FROM tasks",
    )?;
    assert!(store.heartbeat(&old, 20, 50).is_err());
    assert!(store.claim_task(claim("first", 0, 20)).is_err());
    let next = store.claim_task(claim("first", 1, 20))?;
    assert_ne!(old.attempt_id, next.attempt_id);
    assert_eq!(next.generation, 2);
    assert!(store.submit(&old, 21, json!({"late": true})).is_err());
    store.begin_execution(&next, 21)?;
    store.submit(&next, 22, json!({"current": true}))?;
    verify(
        &db,
        "SELECT count(*)=1 AND min(a.generation)=2
                 FROM submissions s JOIN attempts a USING(attempt_id)",
    )?;
    Ok(())
}

#[test]
fn restart_fences_a_still_valid_lease_and_graceful_stop_closes_the_next_owner() -> Result<()> {
    let (_dir, db, store) = setup()?;
    let lease = executing(&store)?;
    store.open_turn(&lease, 3, json!({"q":"old"}))?;
    store.start_epoch("second", 4)?;
    assert!(store.stop_epoch("first", 5).is_err());
    assert!(store.maintain("first", 5).is_err());
    assert!(store.submit(&lease, 5, json!({})).is_err());
    assert!(store.claim_task(claim("first", 1, 5)).is_err());
    verify(&db, "SELECT state='cancelled' FROM turns")?;
    let next = store.claim_task(claim("second", 1, 5))?;
    store.stop_epoch("second", 6)?;
    assert!(store.begin_execution(&next, 7).is_err());
    verify(
        &db,
        "SELECT count(*)=0 FROM daemon_epochs WHERE stopped_ms IS NULL",
    )?;
    verify(&db, "SELECT generation=2 AND state='ready' FROM tasks")?;
    Ok(())
}

#[test]
fn only_internal_lost_effects_are_redelivered_once() -> Result<()> {
    let (_dir, db, store) = setup()?;
    db.write(|tx| {
        tx.execute_batch(
            "UPDATE runs SET state='planning';
             UPDATE tasks SET state='waiting';
             INSERT INTO events(run_id,revision,kind,payload_json,created_ms)
                VALUES('run',0,'run.created','{}',1);
             INSERT INTO outbox(dispatch_id,event_id,kind,effect_key,payload_json,state,
                                owner_epoch,lease_until_ms,not_before_ms,tries)
               VALUES('local',1,'graph.activate','graph.activate/run','{}','claimed','first',100,2,1),
                     ('pending',1,'tool.start','tool.start/new','{}','pending',NULL,NULL,2,0),
                     ('done',1,'tool.start','tool.start/done','{}','done','first',NULL,2,1);"
        )?;
        Ok(())
    })?;
    store.start_epoch("second", 3)?;
    verify(
        &db,
        "SELECT state='pending' AND owner_epoch IS NULL AND lease_until_ms IS NULL
                 FROM outbox WHERE dispatch_id='local'",
    )?;
    store.maintain("second", 4)?;
    store.maintain("second", 5)?;
    verify(
        &db,
        "SELECT state='done' AND tries=2 AND owner_epoch='second'
                 FROM outbox WHERE dispatch_id='local'",
    )?;
    verify(
        &db,
        "SELECT state='pending' AND tries=0 FROM outbox WHERE dispatch_id='pending'",
    )?;
    verify(
        &db,
        "SELECT state='done' AND tries=1 FROM outbox WHERE dispatch_id='done'",
    )?;
    verify(
        &db,
        "SELECT count(*)=1 FROM events WHERE kind='run.started'",
    )?;
    verify(&db, "SELECT state='ready' FROM tasks")?;
    Ok(())
}

#[test]
fn abandoned_tool_and_its_workspace_stay_quarantined_without_retry() -> Result<()> {
    let (_dir, db, store) = setup()?;
    let lease = executing(&store)?;
    db.write(move |tx| {
        tx.execute(
            "INSERT INTO workspaces VALUES('work','run','p',?1,'write','/work/a','abc',
                                            'active',1,'[\"src\"]')",
            [lease.attempt_id.as_str()],
        )?;
        tx.execute(
            "INSERT INTO tool_executions(tool_execution_id,run_id,attempt_id,workspace_id,
                 occurrence,tool_name,args_digest,intent_json,state,process_group,process_started_ms)
             VALUES('tool','run',?1,'work',1,'patch','digest','{}','running','group',4)",
            [lease.attempt_id.as_str()],
        )?;
        tx.execute(
            "INSERT INTO outbox(dispatch_id,event_id,kind,effect_key,payload_json,state,
                                owner_epoch,lease_until_ms,not_before_ms,tries)
             VALUES('effect',1,'tool.start','tool.start/tool','{}','claimed','first',40,4,1)", [],
        )?;
        Ok(())
    })?;
    store.start_epoch("second", 5)?;
    store.maintain("second", 41)?;
    store.start_epoch("third", 42)?;
    verify(&db, "SELECT state='unknown' AND tries=1 FROM outbox")?;
    verify(
        &db,
        "SELECT state='quarantined' AND writer_slot=1 FROM workspaces",
    )?;
    verify(
        &db,
        "SELECT state='unknown' AND process_group='group' AND process_started_ms=4
                 FROM tool_executions",
    )?;
    verify(&db, "SELECT state='unknown' FROM attempts")?;
    verify(&db, "SELECT state='blocked' FROM runs")?;
    assert!(store.claim_task(claim("third", 1, 43)).is_err());
    Ok(())
}

fn reserve(db: &Database, store: &Store, with_intent: bool) -> Result<()> {
    let lease = executing(store)?;
    let turn = store.open_turn(&lease, 3, json!({"q":"hello"}))?;
    db.write(move |tx| {
        tx.execute(
            "INSERT INTO calls(call_id,run_id,turn_id,try_no,provider,account_key,
                               model_group,model,state,queued_ms,not_before_ms)
             VALUES('call','run',?1,1,'mock','acct','mock','mock','queued',4,4)",
            [turn.turn_id.as_str()],
        )?;
        tx.execute_batch(
            "UPDATE calls SET epoch_id='first',state='reserved',slot=1;
             INSERT INTO reservations(call_id,price_version,reserved_micro_usd,
                                      estimate_in,max_out,state,created_ms)
             VALUES('call','v1',100,10,20,'held',4);
             INSERT INTO outbox(dispatch_id,event_id,kind,effect_key,payload_json,state,not_before_ms)
             VALUES('dispatch',1,'model.send','model.send/call','{}','pending',4);"
        )?;
        if with_intent {
            tx.execute("UPDATE calls SET state='in_flight',intent_ms=?1", params![5])?;
            tx.execute("UPDATE outbox SET state='claimed',owner_epoch='first',lease_until_ms=100,tries=1", [])?;
        }
        Ok(())
    })
}

#[test]
fn lost_reservation_before_intent_releases_once_and_cancels_unsent_effect() -> Result<()> {
    let (_dir, db, store) = setup()?;
    reserve(&db, &store, false)?;
    store.start_epoch("second", 6)?;
    store.maintain("second", 7)?;
    verify(&db, "SELECT state='cancelled' AND slot IS NULL FROM calls")?;
    verify(
        &db,
        "SELECT state='released' AND resolved_ms=6 FROM reservations",
    )?;
    verify(&db, "SELECT state='cancelled' AND tries=0 FROM outbox")?;
    verify(&db, "SELECT state='ready' AND generation=1 FROM tasks")?;
    Ok(())
}

#[test]
fn sent_timestamp_missing_is_not_proof_that_no_request_was_sent() -> Result<()> {
    let (_dir, db, store) = setup()?;
    reserve(&db, &store, true)?;
    store.start_epoch("second", 6)?;
    store.maintain("second", 7)?;
    store.start_epoch("third", 8)?;
    verify(
        &db,
        "SELECT state='unknown' AND sent_ns IS NULL AND slot IS NULL FROM calls",
    )?;
    verify(
        &db,
        "SELECT state='uncertain' AND resolved_ms IS NULL FROM reservations",
    )?;
    verify(&db, "SELECT spent=0 AND held=100 FROM run_costs")?;
    verify(&db, "SELECT state='unknown' AND tries=1 FROM outbox")?;
    verify(&db, "SELECT state='blocked' FROM runs")?;
    Ok(())
}

#[test]
fn shutdown_before_transport_cleanup_releases_slot_only_after_new_owner() -> Result<()> {
    let (_dir, db, store) = setup()?;
    reserve(&db, &store, true)?;
    store.stop_epoch("first", 6)?;
    verify(&db, "SELECT slot=1 FROM calls")?;
    store.start_epoch("second", 7)?;
    verify(&db, "SELECT state='unknown' AND slot IS NULL FROM calls")?;
    verify(&db, "SELECT state='uncertain' FROM reservations")?;
    verify(&db, "SELECT state='unknown' FROM turns")?;
    Ok(())
}

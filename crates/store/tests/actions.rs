//! End-to-end checks of command fencing and receipt replay across SQLite connections.
#[path = "support/m3.rs"]
mod m3;
use anyhow::Result;
use m3::approval;
use meteg_core::{RunState, U63};
use meteg_runtime::{
    Action, Cancel, CancelTarget, Coordinator, Effect, Principal, Rejection,
    ports::{AttemptStore, Claim},
};
use meteg_store::{ArtifactStore, Database, Store};
use serde_json::{Value, json};
use std::{sync::Barrier, thread};

struct Fixture {
    db: Database,
    store: Store,
    actor: Principal,
    root: tempfile::TempDir,
}

fn setup() -> Result<Fixture> {
    let root = tempfile::tempdir()?;
    let db = Database::open(root.path().join("db"))?;
    let artifacts = ArtifactStore::open(root.path())?;
    let store = m3::prepare(&db, &artifacts, root.path())?.with_clock(|| Ok(0));
    let actor = Principal {
        id: "local".into(),
        project_id: "project".into(),
        can_read: true,
        can_run: true,
    };
    Ok(Fixture {
        db,
        store,
        actor,
        root,
    })
}

fn assert_db(db: &Database, query: &str) -> Result<()> {
    db.read(|c| {
        assert!(c.query_row(query, [], |r| r.get::<_, bool>(0))?, "{query}");
        assert!(!c.prepare("PRAGMA foreign_key_check")?.exists([])?);
        Ok(())
    })
}

fn request(value: Value) -> Action {
    serde_json::from_value(value).unwrap()
}

fn answer(id: &str, revision: &str) -> Action {
    request(
        json!({"command_id":id,"type":"provide_input","task_id":"question-task",
                   "expected_revision":revision,"input_id":"question-1","text":"0은 유지해 주세요."}),
    )
}

fn retry(id: &str) -> Action {
    request(
        json!({"command_id":id,"type":"retry_task","expected_revision":"3",
        "task_id":"question-task","expected_attempt_id":null,"expected_generation":"1"}),
    )
}

#[test]
fn two_connections_approve_version_seven_once_and_replay_the_winning_receipt() -> Result<()> {
    let mut f = setup()?;
    f.actor.can_run = false; // reviewer does not need permission to run jobs
    let second = Store::new(
        Database::open(f.root.path().join("db"))?,
        ArtifactStore::open(f.root.path())?,
    );
    let barrier = Barrier::new(2);
    let run = "review-run".into();
    let submit = |store: &Store, cmd: &str| {
        barrier.wait();
        store.action(&f.actor, &run, request(approval(cmd)), 4)
    };
    let (left, right) = thread::scope(|s| {
        let worker = s.spawn(|| submit(&second, "browser"));
        (submit(&f.store, "desktop"), worker.join().unwrap())
    });
    let (winner, loser) = match (left?, right?) {
        (Ok(a), Err(b)) | (Err(b), Ok(a)) => (a, b),
        pair => panic!("unexpected approvals {pair:?}"),
    };
    assert_eq!(loser, Rejection::StaleRevision);
    assert_eq!(loser.status(), 409);
    assert_eq!(winner.code, 200);
    assert_eq!(winner.receipt.effect, Effect::ApprovalRecorded);
    assert_eq!(winner.receipt.state, RunState::Verifying);
    assert_eq!(winner.receipt.revision.get(), 8);
    let id = winner.receipt.command_id.as_str();
    assert_eq!(
        f.store.action(&f.actor, &run, request(approval(id)), 5)??,
        winner
    );
    let mut altered = approval(id);
    altered["expected_revision"] = json!("8");
    assert_eq!(
        second.action(&f.actor, &run, request(altered), 5)?,
        Err(Rejection::Conflict)
    );
    f.actor.can_read = false;
    assert_eq!(
        second.action(&f.actor, &run, request(approval(id)), 5)?,
        Err(Rejection::Forbidden)
    );
    assert_db(
        &f.db,
        "SELECT revision=8 AND state='verifying' FROM runs WHERE run_id='review-run'",
    )?;
    assert_db(&f.db, "SELECT count(*)=1 FROM commands")?;
    assert_db(
        &f.db,
        "SELECT count(*)=1 FROM events WHERE kind='check.approved' AND revision=8",
    )?;
    assert_db(
        &f.db,
        "SELECT count(*)=1 FROM checks k JOIN artifacts a ON k.evidence_id=a.artifact_id
                     WHERE k.verdict='pass' AND a.kind='check_receipt'",
    )?;
    assert_db(&f.db, "SELECT count(*)=0 FROM eligible_candidates")
}

#[test]
fn mismatched_report_round_digest_assignee_and_superseded_check_are_fenced() -> Result<()> {
    let f = setup()?;
    let run = "review-run".into();
    for (field, bad) in [
        ("candidate_id", "candidate-3"),
        ("approval_round", "3"),
        ("policy_id", "other"),
        ("report_id", "report-2"),
        ("manifest_digest", &format!("sha256:{}", "0".repeat(64))),
    ] {
        let mut cmd = approval("a");
        cmd[field] = json!(bad);
        assert_eq!(
            f.store.action(&f.actor, &run, request(cmd), 5)?,
            Err(Rejection::CandidateChanged)
        );
    }
    let mut impersonator = f.actor.clone();
    impersonator.id = "other".into();
    let submit = |actor| f.store.action(actor, &run, request(approval("a")), 5);
    assert_eq!(submit(&impersonator)?, Err(Rejection::Forbidden));
    f.db.write(|tx|{
        tx.execute_batch("INSERT INTO checks VALUES
            ('review-run','candidate-2','policy','accept',3,2,'human','local','pending',NULL,NULL,4,NULL)")?;
        Ok(())
    })?;
    assert_eq!(submit(&f.actor)?, Err(Rejection::CheckChanged));
    assert_db(&f.db, "SELECT count(*)=0 FROM commands")?;
    assert_db(
        &f.db,
        "SELECT count(*)=0 FROM artifacts WHERE kind='check_receipt'",
    )
}

#[test]
fn rejection_blocks_without_auto_rework_and_explicit_retry_preserves_history() -> Result<()> {
    let f = setup()?;
    let run = "review-run".into();
    let mut reject = approval("reject");
    reject["type"] = json!("reject");
    reject["reason"] = json!("누락된 재현 입력을 추가하세요.");
    let reply = f.store.action(&f.actor, &run, request(reject), 4)??;
    assert_eq!(reply.receipt.effect, Effect::Rejected);
    assert_eq!(reply.receipt.state, RunState::Blocked);
    assert_db(
        &f.db,
        "SELECT verdict='request_changes' AND reason IS NOT NULL FROM checks WHERE check_id='accept'",
    )?;
    assert_db(&f.db, "SELECT count(*)=0 FROM outbox")?;
    let retry = json!({"type":"retry_task","command_id":"retry","task_id":"review-task","expected_revision":"8",
                     "expected_attempt_id":"review-attempt","expected_generation":"1"});
    let mut stale = retry.clone();
    stale["expected_attempt_id"] = Value::Null;
    assert_eq!(
        f.store.action(&f.actor, &run, request(stale), 5)?,
        Err(Rejection::AttemptChanged)
    );
    let reply = f.store.action(&f.actor, &run, request(retry), 5)??;
    assert_eq!(reply.code, 202);
    assert_eq!(reply.receipt.effect, Effect::RetryQueued);
    assert_db(&f.db, "SELECT state='rejected' FROM candidates")?;
    assert_db(
        &f.db,
        "SELECT current_candidate_id IS NULL AND state='running' AND revision=9
                     FROM runs WHERE run_id='review-run'",
    )?;
    f.store.maintain("epoch", 6)?;
    assert_db(
        &f.db,
        "SELECT state='ready' AND generation=1 AND current_attempt_id IS NULL
                     FROM tasks WHERE task_id='review-task'",
    )
}

#[test]
fn answer_is_bound_to_assignee_question_and_generation_and_never_copied_to_events() -> Result<()> {
    let f = setup()?;
    let run = "question-run".into();
    let mut stranger = f.actor.clone();
    stranger.id = "other".into();
    assert_eq!(
        f.store.action(&stranger, &run, answer("a", "3"), 4)?,
        Err(Rejection::AttemptChanged)
    );
    let first = f.store.action(&f.actor, &run, answer("a", "3"), 4)??;
    assert_eq!(first.code, 202);
    assert_eq!(first.receipt.effect, Effect::InputRecorded);
    assert_eq!(first, f.store.action(&f.actor, &run, answer("a", "3"), 5)??);
    assert_eq!(
        f.store.action(&f.actor, &run, answer("b", "4"), 5)?,
        Err(Rejection::AttemptChanged)
    );
    assert_db(
        &f.db,
        "SELECT count(*)=1 FROM artifacts WHERE kind='answer'",
    )?;
    assert_db(&f.db,"SELECT count(*)=1 FROM events WHERE kind='input.answered' AND
                     json_extract(payload_json,'$.answer_id') IS NOT NULL AND instr(payload_json,'유지')=0")?;
    assert_db(
        &f.db,
        "SELECT count(*)=0 FROM events WHERE kind='input.invalidated'",
    )?;
    f.store.maintain("epoch", 6)?;
    assert_db(
        &f.db,
        "SELECT state='ready' AND generation=1 FROM tasks WHERE task_id='question-task'",
    )
}

#[test]
fn retry_and_cancel_invalidate_open_questions_and_stale_windows_cannot_change_the_next_lease()
-> Result<()> {
    for cancel in [false, true] {
        let f = setup()?;
        let run = "question-run".into();
        let cmd = Cancel {
            command_id: "cancel".into(),
            expected_revision: U63::try_from(3).unwrap(),
            target: CancelTarget::Task {
                task_id: "question-task".into(),
                expected_attempt_id: None,
                expected_generation: U63::try_from(1).unwrap(),
            },
        };
        let service = Coordinator::new(f.store.clone());
        if cancel {
            service.cancel(&f.actor, &run, cmd, 4)?;
        } else {
            let result = f.store.action(&f.actor, &run, retry("retry"), 4)??;
            assert_eq!(result.receipt.effect, Effect::RetryQueued);
            f.store.maintain("epoch", 5)?;
            let lease = f.store.claim_task(Claim {
                run_id: run.clone(),
                task_id: "question-task".into(),
                expected_generation: 1,
                epoch_id: "epoch".into(),
                actor_id: "new-owner".into(),
                parents: vec![],
                now_ms: 6,
                lease_until_ms: 100,
            })?;
            assert_eq!(lease.generation, 2);
            let stale = service.cancel(&f.actor, &run, cmd, 7).unwrap_err();
            assert_eq!(
                stale.downcast_ref::<Rejection>(),
                Some(&Rejection::StaleRevision)
            );
        }
        assert_eq!(
            f.store.action(&f.actor, &run, answer("old", "3"), 7)?,
            Err(Rejection::StaleRevision)
        );
        assert_eq!(
            f.store.action(&f.actor, &run, answer("new", "4"), 7)?,
            Err(Rejection::AttemptChanged)
        );
        assert_db(
            &f.db,
            "SELECT count(*)=1 FROM events WHERE kind='input.invalidated'",
        )?;
        assert_db(
            &f.db,
            "SELECT count(*)=0 FROM artifacts WHERE kind='answer'",
        )?;
    }
    Ok(())
}

#[test]
fn failed_requeue_publication_rolls_back_fencing_and_can_retry_same_id() -> Result<()> {
    let f = setup()?;
    f.db.write(|tx|{
        tx.execute_batch("CREATE TRIGGER abort_task BEFORE INSERT ON outbox BEGIN SELECT RAISE(ABORT,'fail'); END;")?;
        Ok(())
    })?;
    let run = "question-run".into();
    assert!(f.store.action(&f.actor, &run, retry("retry"), 4).is_err());
    assert_db(
        &f.db,
        "SELECT state='blocked' AND revision=3 FROM runs WHERE run_id='question-run'",
    )?;
    assert_db(&f.db, "SELECT count(*)=0 FROM commands")?;
    f.db.write(|tx| {
        tx.execute_batch("DROP TRIGGER abort_task;")?;
        Ok(())
    })?;
    f.store.action(&f.actor, &run, retry("retry"), 5)??;
    Ok(())
}

#[test]
fn unreadable_result_and_self_approval_fail_closed() -> Result<()> {
    let f = setup()?;
    let run = "review-run".into();
    let submit = || {
        f.store
            .action(&f.actor, &run, request(approval("decision")), 4)
    };
    let path: String = f.db.read(|conn| {
        Ok(conn.query_row(
            "SELECT relative_path FROM artifacts WHERE artifact_id='report-1'",
            [],
            |r| r.get(0),
        )?)
    })?;
    std::fs::remove_file(f.root.path().join(path))?;
    assert_eq!(submit()?, Err(Rejection::InvalidState));
    f.db.write(|tx| {
        tx.execute(
            "UPDATE attempts SET actor_id='local' WHERE attempt_id='review-attempt'",
            [],
        )?;
        Ok(())
    })?;
    assert_eq!(submit()?, Err(Rejection::CheckChanged));
    assert_db(&f.db, "SELECT count(*)=0 FROM commands")
}

#[test]
fn another_assignees_question_survives_one_answer_in_the_same_generation() -> Result<()> {
    let f = setup()?;
    let run = "question-run".into();
    f.db.write(|tx|{
        tx.execute_batch(r#"INSERT INTO artifacts
            SELECT 'other',run_id,kind,relative_path,digest,bytes,created_ms FROM artifacts WHERE artifact_id='question-1';
            INSERT INTO events(run_id,revision,kind,payload_json,created_ms)
            VALUES ('question-run',3,'input.requested',
                '{"task_id":"question-task","input_id":"other","generation":"1","principal_id":"another"}',3);"#)?;
        Ok(())
    })?;
    let first = f.store.action(&f.actor, &run, answer("first", "3"), 4)??;
    assert_eq!(first.receipt.state, RunState::Blocked);
    assert_db(&f.db, "SELECT count(*)=0 FROM outbox")?;
    let mut reply = serde_json::to_value(answer("second", "4"))?;
    reply["input_id"] = json!("other");
    let mut another = f.actor.clone();
    another.id = "another".into();
    let second = f.store.action(&another, &run, request(reply), 5)??;
    assert_eq!(second.receipt.state, RunState::Running);
    assert_db(
        &f.db,
        "SELECT count(*)=1 FROM outbox WHERE kind='task.requeue'",
    )?;
    assert_db(
        &f.db,
        "SELECT count(*)=2 FROM events WHERE kind='input.answered'",
    )?;
    assert_db(
        &f.db,
        "SELECT count(*)=0 FROM events WHERE kind='input.invalidated'",
    )
}

#[test]
fn retry_requires_room_and_safe_cleanup_even_after_cancellation() -> Result<()> {
    let f = setup()?;
    let run = "question-run".into();
    let submit = || f.store.action(&f.actor, &run, retry("retry"), 4);
    f.db.write(|tx| {
        tx.execute_batch(
            "INSERT INTO rework_counts VALUES('question-run','question-task','defect',2);",
        )?;
        Ok(())
    })?;
    assert_eq!(submit()?, Err(Rejection::InvalidState));
    f.db.write(|tx| {
        tx.execute_batch("DELETE FROM rework_counts;
                INSERT INTO workspaces VALUES('quarantine','question-run','project','question-attempt',
                'write','tmp','sha','quarantined',1,'[]');")?;
        Ok(())
    })?;
    assert_eq!(submit()?, Err(Rejection::InvalidState));
    f.db.write(|tx| {
        tx.execute_batch("UPDATE workspaces SET state='released';")?;
        Ok(())
    })?;
    submit()??;
    f.store.start_epoch("restart", 5)?;
    f.store.maintain("restart", 6)?;
    assert_db(
        &f.db,
        "SELECT state='ready' AND generation=1 FROM tasks WHERE task_id='question-task'",
    )
}

#[test]
fn code_approval_pins_full_git_sha_and_rechecks_round_even_for_the_same_head() -> Result<()> {
    let f = setup()?;
    let head = "f".repeat(40);
    let sha = head.clone();
    f.db.write(move |tx| {
        tx.execute(
            "UPDATE candidates SET report_id=NULL,head_sha=?,approval_round=3",
            [sha],
        )?;
        tx.execute(
            "UPDATE checks SET approval_round=3 WHERE check_id='accept'",
            [],
        )?;
        Ok(())
    })?;
    let run = "review-run".into();
    let submit = |cmd| f.store.action(&f.actor, &run, request(cmd), 4);
    let mut command = approval("approve-code");
    command.as_object_mut().unwrap().remove("report_id");
    command["head_sha"] = json!(head);
    assert_eq!(submit(command.clone())?, Err(Rejection::CandidateChanged));
    command["approval_round"] = json!("3");
    command["head_sha"] = json!("e".repeat(40));
    assert_eq!(submit(command.clone())?, Err(Rejection::CandidateChanged));
    command["head_sha"] = json!(head);
    assert_eq!(submit(command)??.receipt.effect, Effect::ApprovalRecorded);
    Ok(())
}

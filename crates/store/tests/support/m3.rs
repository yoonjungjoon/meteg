//! Trusted, fixed M4/M6 inputs for local integration tests. Register a policy
//! with runner "typecheck" and human "accept" and start an epoch first.
//! This code is never linked into the production daemon.
use anyhow::Result;
use meteg_core::{Issuer, Policy, Requirement};
use meteg_runtime::Project;
use meteg_store::{ArtifactStore, Database, Store};
use rusqlite::params;
use serde_json::{Value, json};

/// Start an isolated test epoch and populate both API scenarios.
pub fn prepare(
    db: &Database,
    artifacts: &ArtifactStore,
    git_common_dir: &std::path::Path,
) -> Result<Store> {
    let store = Store::new(db.clone(), artifacts.clone());
    store.start_epoch("epoch", 1)?;
    store.register_project(
        Project {
            id: "project".into(),
            name: "test".into(),
            git_common_dir: git_common_dir.into(),
        },
        Policy {
            id: "policy".into(),
            version: 1,
            read_paths: vec![],
            write_paths: vec![],
            requirements: vec![
                Requirement {
                    check_id: "typecheck".into(),
                    issuer: Issuer::Runner,
                    spec: "verify".into(),
                },
                Requirement {
                    check_id: "accept".into(),
                    issuer: Issuer::Human,
                    spec: "review".into(),
                },
            ],
        },
        1,
    )?;
    seed_review(db, artifacts, "project", "local", "policy")?;
    seed_question(db, artifacts, "project", "local", "policy")?;
    Ok(store)
}

pub fn approval(id: &str) -> Value {
    json!({"command_id":id,"type":"approve","expected_revision":"7","candidate_id":"candidate-2",
           "approval_round":"2","generation":"2","policy_id":"policy","check_id":"accept",
           "report_id":"report-1","manifest_digest":format!("sha256:{}", "a".repeat(64))})
}

fn contract(goal: &str) -> String {
    json!({"goal":goal,"inputs":[],"read_paths":[],"write_paths":[],
        "output":"report","done_when":"sources verified"})
    .to_string()
}

pub fn seed_review(
    db: &Database,
    artifacts: &ArtifactStore,
    project: &str,
    actor: &str,
    policy: &str,
) -> Result<()> {
    let report = artifacts.put_json(&json!({"text":"숫자 0과 빈 문자열을 구분해 보고합니다."}))?;
    let (project, actor, policy) = (project.to_owned(), actor.to_owned(), policy.to_owned());
    db.write(move |tx| {
        let base="1".repeat(40);
        tx.execute(
            "INSERT INTO runs(run_id,project_id,policy_id,goal,base_ref,base_sha,state,
                              revision,budget_micro_usd,created_ms,updated_ms)
             VALUES ('review-run',?1,?2,'조사 보고서 검토','refs/heads/main',?3,'running',7,1000,1,1)",
            params![project,policy,base],
        )?;
        tx.execute(
            "INSERT INTO tasks(task_id,run_id,role,contract_json,state,output_pos)
             VALUES ('review-task','review-run','research',?,'waiting',1)",
            [contract("숫자 0이 누락되는 이유 조사")],
        )?;
        tx.execute_batch(
            "INSERT INTO attempts(attempt_id,run_id,task_id,generation,epoch_id,actor_id,state,
                                  lease_until_ms,heartbeat_ms,started_ms,ended_ms)
             SELECT 'review-attempt','review-run','review-task',1,epoch_id,'author','submitted',3,1,1,2
             FROM daemon_epochs WHERE stopped_ms IS NULL;
             UPDATE tasks SET state='submitted',generation=1,current_attempt_id='review-attempt'
             WHERE task_id='review-task';",
        )?;
        tx.execute(
            "INSERT INTO artifacts VALUES('report-1','review-run','report',?,?,?,2)",
            params![report.relative_path,report.digest,report.bytes],
        )?;
        tx.execute(
            "INSERT INTO submissions VALUES('review-run','review-task','review-attempt','report-1',?,NULL,2)",
            [&base],
        )?;
        tx.execute(
            "INSERT INTO candidates VALUES('candidate-2','review-run',?1,?2,?3,NULL,'report-1',?4,?5,2,'checking',3)",
            params![project,policy,base,format!("sha256:{}", "a".repeat(64)),format!("sha256:{}", "b".repeat(64))],
        )?;
        tx.execute(
            "INSERT INTO checks VALUES
             ('review-run','candidate-2',?1,'typecheck',2,2,'runner','runner','pending',NULL,NULL,3,NULL),
             ('review-run','candidate-2',?1,'accept',2,2,'human',?2,'pending',NULL,NULL,3,NULL)",
            params![policy,actor],
        )?;
        tx.execute_batch(
            r#"INSERT INTO inputs VALUES('review-run','candidate-2','review-task','review-attempt',1);
             UPDATE runs SET state='verifying',current_candidate_id='candidate-2' WHERE run_id='review-run';
             INSERT INTO events(run_id,revision,kind,payload_json,created_ms)
             VALUES ('review-run',7,'candidate.checking','{"candidate_id":"candidate-2"}',3);"#,
        )?;
        Ok(())
    })
}

pub fn seed_question(
    db: &Database,
    artifacts: &ArtifactStore,
    project: &str,
    actor: &str,
    policy: &str,
) -> Result<()> {
    let prompt = artifacts.put_json(&json!({"prompt":"빈 문자열과 숫자 0을 구분할까요?"}))?;
    let (project, actor, policy) = (project.to_owned(), actor.to_owned(), policy.to_owned());
    db.write(move |tx| {
        tx.execute(
            "INSERT INTO runs(run_id,project_id,policy_id,goal,base_ref,base_sha,state,
                              revision,blocked_reason,budget_micro_usd,created_ms,updated_ms)
             VALUES ('question-run',?1,?2,'조사 범위 확인','refs/heads/main',?3,'blocked',3,'input_pending',1000,1,1)",
            params![project,policy,"1".repeat(40)],
        )?;
        tx.execute(
            "INSERT INTO tasks(task_id,run_id,role,contract_json,state,output_pos,generation)
             VALUES ('question-task','question-run','research',?,'blocked',1,1)",
            [contract("금액 파서의 출력 조건을 확인")],
        )?;
        tx.execute_batch(
            "INSERT INTO attempts(attempt_id,run_id,task_id,generation,epoch_id,actor_id,state,
                                  lease_until_ms,heartbeat_ms,started_ms,ended_ms)
             SELECT 'question-attempt','question-run','question-task',1,epoch_id,'agent','cancelled',3,1,1,2
             FROM daemon_epochs WHERE stopped_ms IS NULL;",
        )?;
        tx.execute(
            "INSERT INTO artifacts VALUES('question-1','question-run','question',?,?,?,2)",
            params![prompt.relative_path,prompt.digest,prompt.bytes],
        )?;
        let request=json!({"input_id":"question-1","task_id":"question-task","generation":"1",
                           "principal_id":actor});
        tx.execute(
            "INSERT INTO events(run_id,revision,kind,payload_json,created_ms)
             VALUES ('question-run',3,'input.requested',?,3)",
            [request.to_string()],
        )?;
        Ok(())
    })
}

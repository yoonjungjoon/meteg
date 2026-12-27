//! Two same-origin clients use separate in-memory sessions against the daemon's
//! production HTTP router. Only the future M4 question and M6 inputs are seeded.
#[path = "../../../crates/store/tests/support/m3.rs"]
mod m3;

use anyhow::Result;
use meteg_api::{
    auth::{Access, Sessions},
    dto::ClientSession,
};
use meteg_runtime::Coordinator;
use meteg_store::{ArtifactStore, Database};
use metegd::http::Host;
use reqwest::Client;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpListener, task::JoinHandle};

struct Server {
    origin: String,
    sessions: Sessions,
    task: JoinHandle<std::io::Result<()>>,
    _root: tempfile::TempDir,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    async fn start() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let db = Database::open(root.path().join("db"))?;
        let store = m3::prepare(&db, &ArtifactStore::open(root.path())?, root.path())?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let sessions = Sessions::default();
        let host = Host {
            service: Coordinator::new(store),
            database: db,
            broker: None,
            epoch: "epoch".into(),
        };
        let app = meteg_api::router(addr.port(), None, sessions.clone(), Arc::new(host));
        let task = tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(Self {
            origin: format!("http://{addr}"),
            sessions,
            task,
            _root: root,
        })
    }

    async fn window(&self, access: Access) -> Result<Window> {
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()?;
        let auth: ClientSession = client
            .post(format!("{}/api/v1/auth/exchange", self.origin))
            .header("Origin", &self.origin)
            .json(&json!({"code":self.sessions.issue(access)}))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(Window {
            client,
            auth,
            origin: self.origin.clone(),
        })
    }
}

struct Window {
    client: Client,
    auth: ClientSession,
    origin: String,
}
impl Window {
    async fn get(&self, path: &str, status: u16) -> Result<Value> {
        let response = self
            .client
            .get(format!("{}/api/v1/{path}", self.origin))
            .header("X-Meteg-Session", &self.auth.session_token)
            .send()
            .await?;
        assert_eq!(response.status().as_u16(), status, "GET {path}");
        Ok(response.json().await?)
    }
    async fn submit(&self, run: &str, command: &Value) -> Result<(u16, Value)> {
        let response = self
            .client
            .post(format!("{}/api/v1/runs/{run}/commands", self.origin))
            .header("Origin", &self.origin)
            .header("X-Meteg-Session", &self.auth.session_token)
            .header("X-CSRF-Token", &self.auth.csrf_token)
            .json(command)
            .send()
            .await?;
        Ok((response.status().as_u16(), response.json().await?))
    }
}

#[tokio::test]
async fn two_window_approval_race_shares_one_receipt_revision_and_evidence() -> Result<()> {
    let server = Server::start().await?;
    let desktop = server.window(Access::local()).await?;
    let browser = server
        .window(Access {
            run: false,
            ..Access::local()
        })
        .await?;
    assert_ne!(browser.auth.session_token, desktop.auth.session_token);
    let candidate = "candidates/candidate-2";
    let initial = desktop.get(candidate, 200).await?;
    assert_eq!(initial, browser.get(candidate, 200).await?);
    assert_eq!(initial["revision"], "7");
    assert_eq!(initial["checks"][0]["can_review"], true);
    assert_eq!(initial["result"]["report_id"], "report-1");
    let report = browser.get("artifacts/report-1", 200).await?;
    assert_eq!(report["kind"], "report");
    assert!(report["preview"].as_str().unwrap().contains("숫자 0"));
    assert_eq!(
        browser.get("candidates/candidate-2/diff", 409).await?["code"],
        "invalid_state"
    );
    let first = m3::approval("browser");
    let second = m3::approval("desktop");
    let (left, right) = tokio::try_join!(
        browser.submit("review-run", &first),
        desktop.submit("review-run", &second)
    )?;
    let (success, conflict, command) = if left.0 == 200 {
        (left, right, first)
    } else {
        (right, left, second)
    };
    assert_eq!(
        success,
        (
            200,
            json!({"command_id":command["command_id"],"run_id":"review-run",
        "revision":"8","state":"verifying","effect":"approval_recorded"})
        )
    );
    assert_eq!(conflict.0, 409);
    assert_eq!(conflict.1["code"], "stale_revision");
    assert_eq!(desktop.submit("review-run", &command).await?, success);
    let updated = browser.get(candidate, 200).await?;
    assert_eq!(updated, desktop.get(candidate, 200).await?);
    assert_eq!(updated["revision"], "8");
    assert_eq!(updated["checks"][0]["can_review"], false);
    assert_eq!(updated["checks"][0]["verdict"], "pass");
    let evidence = updated["checks"][0]["evidence_id"].as_str().unwrap();
    let receipt = browser.get(&format!("artifacts/{evidence}"), 200).await?;
    assert_eq!(receipt["kind"], "check_receipt");
    assert_eq!(
        browser.get("snapshot", 200).await?["pending_reviews"],
        json!([])
    );
    Ok(())
}

#[tokio::test]
async fn project_and_permission_fences_cover_previews_commands_and_question_replay() -> Result<()> {
    let server = Server::start().await?;
    let other = server
        .window(Access {
            project: Some("other".into()),
            ..Access::local()
        })
        .await?;
    for path in [
        "candidates/candidate-2",
        "artifacts/report-1",
        "runs/question-run",
    ] {
        assert_eq!(other.get(path, 404).await?["code"], "not_found");
    }
    assert_eq!(other.get("snapshot", 200).await?["runs"], json!([]));
    assert_eq!(other.submit("review-run", &m3::approval("a")).await?.0, 404);
    let read = server
        .window(Access {
            review: false,
            run: false,
            ..Access::local()
        })
        .await?;
    assert_eq!(
        read.get("candidates/candidate-2", 200).await?["checks"][0]["can_review"],
        false
    );
    assert_eq!(read.submit("review-run", &m3::approval("a")).await?.0, 403);
    let command = json!({"type":"provide_input","command_id":"answer","task_id":"question-task",
        "input_id":"question-1","text":"0은 유지합니다.","expected_revision":"3"});
    assert_eq!(read.submit("question-run", &command).await?.0, 403);
    let writer = server
        .window(Access {
            review: false,
            ..Access::local()
        })
        .await?;
    assert_eq!(
        writer.submit("review-run", &m3::approval("a")).await?.0,
        403
    );
    let detail = writer.get("runs/question-run", 200).await?;
    assert_eq!(detail["pending_inputs"][0]["input_id"], "question-1");
    assert_eq!(
        writer.get("artifacts/question-1", 404).await?["code"],
        "not_found"
    );
    let response = writer.submit("question-run", &command).await?;
    assert_eq!(response.0, 202);
    assert_eq!(response.1["effect"], "input_recorded");
    assert_eq!(writer.submit("question-run", &command).await?, response);
    assert_eq!(
        read.get("runs/question-run", 200).await?["pending_inputs"],
        json!([])
    );
    assert_eq!(read.submit("question-run", &command).await?.0, 403);
    Ok(())
}

#[tokio::test]
async fn rejection_requires_an_explicit_retry_against_the_observed_attempt() -> Result<()> {
    let server = Server::start().await?;
    let window = server.window(Access::local()).await?;
    let run = "review-run";
    let mut reject = m3::approval("decision");
    reject["type"] = json!("reject");
    for (field, bad) in [
        ("reason", json!("  ")),
        ("expected_revision", json!(7)),
        ("head_sha", json!("1".repeat(40))),
        ("issuer_id", json!("local")),
    ] {
        let mut invalid = reject.clone();
        invalid["reason"] = json!("수정 요청");
        invalid[field] = bad;
        assert_eq!(window.submit(run, &invalid).await?.0, 422);
    }
    reject["reason"] = json!("숫자 0 입력의 출력 예시를 추가해 주세요.");
    let (status, receipt) = window.submit(run, &reject).await?;
    assert_eq!(status, 200);
    assert_eq!(receipt["effect"], "rejected");
    let detail = window.get("runs/review-run", 200).await?;
    assert_eq!(detail["run"]["state"], "blocked");
    let task = &detail["tasks"][0];
    assert!(
        task["allowed_actions"]
            .as_array()
            .unwrap()
            .contains(&json!("retry_task"))
    );
    let mut retry = json!({
        "type":"retry_task","command_id":"retry","expected_revision":detail["run"]["revision"],
        "task_id":task["task_id"], "expected_attempt_id":null,"expected_generation":task["generation"]
    });
    let conflict = window.submit(run, &retry).await?;
    assert_eq!(conflict.0, 409);
    assert_eq!(conflict.1["code"], "attempt_changed");
    retry["command_id"] = json!("retry-2");
    retry["expected_attempt_id"] = task["current_attempt_id"].clone();
    let (status, receipt) = window.submit(run, &retry).await?;
    assert_eq!(status, 202);
    assert_eq!(receipt["effect"], "retry_queued");
    let newer = window.get("runs/review-run", 200).await?;
    assert_eq!(newer["run"]["current_candidate_id"], Value::Null);
    assert_eq!(newer["tasks"][0]["generation"], task["generation"]);
    assert_eq!(
        window.get("candidates/candidate-2", 200).await?["state"],
        "rejected"
    );
    Ok(())
}

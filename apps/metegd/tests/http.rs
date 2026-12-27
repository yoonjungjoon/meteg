//! A real launcher, daemon, two HTTP clients, SQLite and 17 held HTTP responses.
//! Never leave a daemon behind, including on failed assertions.
use anyhow::{Context, Result, ensure};
use axum::{Json, Router, body::Body, routing::post};
use meteg_api::dto::ClientSession;
use reqwest::{Client, RequestBuilder, Response};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    convert::Infallible,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::mpsc,
    time::{sleep, timeout},
};
use tokio_stream::wrappers::UnboundedReceiverStream;

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Window {
    client: Client,
    origin: String,
    session: ClientSession,
}

fn ticket(dir: &Path) -> Result<(String, String)> {
    let output = Command::new(env!("CARGO_BIN_EXE_meteg"))
        .args(["open", "--print-url", "--state-dir"])
        .arg(dir)
        .output()?;
    ensure!(output.status.success(), "launcher failed");
    let address = String::from_utf8(output.stdout)?;
    let (origin, code) = address.trim().split_once("/#code=").context("bad URL")?;
    Ok((origin.into(), code.into()))
}

impl Window {
    async fn open(dir: &Path) -> Result<Self> {
        let (origin, code) = ticket(dir)?;
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .build()?;
        let exchange = || {
            client
                .post(format!("{origin}/api/v1/auth/exchange"))
                .json(&json!({"code":code}))
        };
        for request in [
            exchange(),
            exchange().header("origin", "http://localhost"),
            exchange()
                .header("origin", &origin)
                .header("host", "127.0.0.1:1"),
        ] {
            assert_eq!(request.send().await?.status(), 403);
        }
        let response = exchange()
            .header("origin", &origin)
            .send()
            .await?
            .error_for_status()?;
        assert_eq!(response.headers()["cache-control"], "no-store");
        let session = response.json().await?;
        assert_eq!(
            exchange().header("origin", &origin).send().await?.status(),
            401
        );
        Ok(Self {
            client,
            origin,
            session,
        })
    }
    fn get(&self, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}/api/v1/{path}", self.origin))
            .header("x-meteg-session", &self.session.session_token)
    }
    async fn read(&self, path: &str) -> Result<Value> {
        Ok(self
            .get(path)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }
    fn post(&self, path: &str) -> RequestBuilder {
        self.client
            .post(format!("{}/api/v1/{path}", self.origin))
            .header("origin", &self.origin)
            .header("x-meteg-session", &self.session.session_token)
            .header("x-csrf-token", &self.session.csrf_token)
    }
    async fn wait(&self, streaming: u8, queued: &str) -> Result<Value> {
        loop {
            let snapshot = self.read("snapshot").await?;
            let cap = &snapshot["capacity"];
            if cap["streaming"] == streaming
                && cap["sending"] == streaming
                && cap["occupied"] == streaming
                && cap["queued"] == queued
            {
                return Ok(snapshot);
            }
            sleep(Duration::from_millis(30)).await;
        }
    }
}

async fn frame(mut response: Response) -> Result<String> {
    let mut bytes = vec![];
    while let Some(chunk) = response.chunk().await? {
        bytes.extend_from_slice(&chunk);
        if let Some(pos) = bytes.windows(2).position(|w| w == b"\n\n") {
            return Ok(String::from_utf8(bytes[..pos].to_vec())?);
        }
    }
    anyhow::bail!("stream ended")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn browser_and_desktop_share_one_broker_but_not_sessions() -> Result<()> {
    timeout(Duration::from_secs(35), demonstrate()).await?
}

async fn demonstrate() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mock = format!("http://{}/model", listener.local_addr()?);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let router = Router::new().route(
        "/model",
        post(move |Json(body): Json<Value>| async move {
            let (sender, frames) = mpsc::unbounded_channel::<Result<&str, Infallible>>();
            sender.send(Ok("data: {\"token\":\"hello\"}\n\n")).unwrap();
            tx.send((body["call_id"].as_str().unwrap().to_owned(), sender))
                .unwrap();
            (
                [("content-type", "text/event-stream")],
                Body::from_stream(UnboundedReceiverStream::new(frames)),
            )
        }),
    );
    let provider = tokio::spawn(async move { axum::serve(listener, router).await });
    let root = tempfile::tempdir()?;
    let dir = root.path().join("state");
    let repo = root.path().join("project");
    std::fs::create_dir(&repo)?;
    for args in [
        &["init", "-b", "main"][..],
        &["commit", "--allow-empty", "-m", "sample"],
    ] {
        ensure!(
            Command::new("git")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .current_dir(&repo)
                .args([
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid"
                ])
                .args(args)
                .output()?
                .status
                .success()
        );
    }
    let html = root.path().join("index.html");
    std::fs::write(&html, "<script type=\"module\">void 0</script>")?;
    let mut daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_metegd"))
            .arg("--state-dir")
            .arg(&dir)
            .arg("--project")
            .arg(&repo)
            .arg("--mock-url")
            .arg(&mock)
            .arg("--web")
            .arg(&html)
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let mut hello = String::new();
    BufReader::new(daemon.0.stdout.take().unwrap()).read_line(&mut hello)?;
    assert!(!hello.contains("code"));
    let a = Window::open(&dir).await?;
    let b = Window::open(&dir).await?;
    assert_ne!(a.session.session_token, b.session.session_token);
    assert_eq!(a.origin, b.origin);
    let index = a.client.get(&a.origin).send().await?;
    assert!(
        index.headers()["content-security-policy"]
            .to_str()?
            .contains("nonce-")
    );
    assert!(index.text().await?.contains("<script nonce="));
    assert_eq!(
        a.client
            .get(format!("{}/api/v1/snapshot", a.origin))
            .send()
            .await?
            .status(),
        401
    );
    assert_eq!(
        a.client
            .post(format!("{}/api/v1/auth/logout", a.origin))
            .header("origin", &a.origin)
            .header("x-meteg-session", &a.session.session_token)
            .header("x-csrf-token", "wrong")
            .send()
            .await?
            .status(),
        403
    );
    let before = a.read("snapshot").await?;
    assert_eq!(before["cursor"], "0");
    let projects = a.read("projects").await?;
    let project = &projects["items"][0]["project_id"];
    let detail = a
        .read(&format!("projects/{}", project.as_str().unwrap()))
        .await?;
    let create = json!({"command_id":"op-create","goal":"Observe concurrent calls","project_id":project,
        "policy_id":detail["policies"][0]["policy_id"],"base_ref":detail["base_ref"],"base_sha":detail["base_sha"],"budget_micro_usd":"1000000"});
    let mut stale = create.clone();
    stale["base_ref"] = json!("refs/heads/removed");
    let missing = a.post("runs").json(&stale).send().await?;
    assert_eq!(missing.status(), 409);
    assert_eq!(missing.json::<Value>().await?["code"], "base_changed");
    let r = a.post("runs").json(&create).send().await?;
    assert_eq!(r.status(), 202);
    let path = r.headers()["location"]
        .to_str()?
        .trim_start_matches("/api/v1/")
        .to_owned();
    let receipt = r.json::<Value>().await?;
    assert_eq!(
        b.post("runs")
            .json(&create)
            .send()
            .await?
            .json::<Value>()
            .await?,
        receipt
    );
    let mut pending = HashMap::new();
    for _ in 0..16 {
        let (id, gate) = rx.recv().await.unwrap();
        assert!(pending.insert(id, gate).is_none());
    }
    for win in [&a, &b] {
        win.wait(16, "1").await?;
    }
    // Subscription begins after commit and uses a global cursor, not run revision.
    let replay = frame(
        b.get("events?after=9999999")
            .header("last-event-id", "0")
            .send()
            .await?,
    )
    .await?;
    assert!(
        replay.contains("event: change")
            && replay.contains("id: 1\n")
            && !replay.contains("account_key")
    );
    let reset = frame(a.get("events?after=9999999").send().await?).await?;
    assert!(reset.contains("reset_required") && reset.contains("cursor_ahead"));
    assert_eq!(a.get("events?after=01").send().await?.status(), 400);
    assert!(rx.is_empty());
    let queued = b.read(&format!("{path}/calls?state=queued")).await?;
    let next = &queued["items"][0]["call_id"];
    let detail = a.read(&path).await?;
    let task = detail["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["goal"].as_str().unwrap().ends_with("(1)"))
        .unwrap();
    let attempts = b
        .read(&format!(
            "tasks/{}/attempts",
            task["task_id"].as_str().unwrap()
        ))
        .await?;
    let attempt = task["current_attempt_id"].as_str().unwrap();
    assert_eq!(attempts["items"][0]["attempt_id"], attempt);
    b.read(&format!("attempts/{attempt}")).await?;
    b.read(&format!("attempts/{attempt}/log?after=0")).await?;
    let calls = b.read(&format!("{path}/calls?state=in_flight")).await?;
    let active = calls["items"].as_array().unwrap();
    assert_eq!(active.len(), 16);
    let first = active.iter().find(|c| c["attempt_id"] == attempt).unwrap()["call_id"]
        .as_str()
        .unwrap();
    let cancel = json!({"command_id":"op-stop","type":"cancel","scope":"task","expected_revision":detail["run"]["revision"],
        "task_id":task["task_id"],"expected_generation":task["generation"],"expected_attempt_id":attempt});
    let command = format!("{path}/commands");
    let mut bad = cancel.clone();
    bad["expected_revision"] = json!(1);
    assert_eq!(b.post(&command).json(&bad).send().await?.status(), 422);
    let reply = b.post(&command).json(&cancel).send().await?;
    assert_eq!(reply.status(), 202);
    assert_eq!(
        reply.json::<Value>().await?["effect"],
        "cancellation_requested"
    );
    pending.remove(first).unwrap().closed().await;
    let (id, gate) = rx.recv().await.unwrap();
    assert_eq!(next, &id);
    pending.insert(id, gate);
    a.wait(16, "0").await?;
    b.wait(16, "0").await?;
    let mut stream = b.get("events").send().await?;
    assert!(stream.chunk().await?.is_some());
    assert_eq!(b.post("auth/logout").send().await?.status(), 204);
    while stream.chunk().await?.is_some() {}
    assert_eq!(b.get("snapshot").send().await?.status(), 401);
    let reopened = Window::open(&dir).await?;
    reopened.wait(16, "0").await?;
    assert!(rx.is_empty());
    for gate in pending.into_values() {
        gate.send(Ok("data: {\"usage\":{\"input\":10,\"output\":1}}\n\n"))?;
    }
    a.wait(0, "0").await?;
    let settled = reopened
        .read(&format!("{path}/calls?state=succeeded"))
        .await?;
    assert_eq!(settled["items"].as_array().unwrap().len(), 16);
    assert!(
        settled["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["reservation"]["state"] == "settled")
    );
    assert!(rx.is_empty());
    // M3 submits only a labelled mock receipt. A daemon restart must not
    // silently run a second round when the original HTTP requests are done.
    loop {
        let detail = a.read(&path).await?;
        let tasks = detail["tasks"].as_array().unwrap();
        if tasks.iter().filter(|t| t["state"] == "submitted").count() == 16 {
            break;
        }
        sleep(Duration::from_millis(40)).await;
    }
    drop(daemon);
    let mut restarted = Daemon(
        Command::new(env!("CARGO_BIN_EXE_metegd"))
            .arg("--state-dir")
            .arg(&dir)
            .arg("--mock-url")
            .arg(mock)
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let mut message = String::new();
    BufReader::new(restarted.0.stdout.take().unwrap()).read_line(&mut message)?;
    let fresh = Window::open(&dir).await?;
    assert_eq!(
        fresh
            .client
            .get(format!("{}/api/v1/snapshot", fresh.origin))
            .header("x-meteg-session", &a.session.session_token)
            .send()
            .await?
            .status(),
        401
    );
    let snapshot = fresh.wait(0, "0").await?;
    assert_ne!(
        snapshot["capacity"]["epoch_id"],
        before["capacity"]["epoch_id"]
    );
    assert!(
        timeout(Duration::from_millis(600), rx.recv())
            .await
            .is_err()
    );
    let calls = fresh.read(&format!("{path}/calls")).await?;
    assert_eq!(calls["items"].as_array().unwrap().len(), 17);
    provider.abort();
    Ok(())
}

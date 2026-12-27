//! Exercise the projections with real SQLite snapshots and content-addressed
//! artifacts. Git is the only stub; its requests must use pinned identities.
use anyhow::{Context, Result};
use meteg_runtime::Rejection;
use meteg_store::{
    ArtifactStore, Database, Store,
    read::{ReadGit, Scope, View},
};
use rusqlite::params;
use serde_json::{Value, json};
use std::path::Path;
use tempfile::TempDir;

struct Repo;
impl ReadGit for Repo {
    fn base(&self, dir: &Path) -> Result<(String, String)> {
        assert_eq!(dir, Path::new("/private/repo/.git"));
        Ok(("refs/heads/trunk".into(), "a".repeat(40)))
    }
    fn diff(&self, dir: &Path, base: &str, head: &str) -> Result<(String, bool)> {
        assert_eq!(
            (self.base(dir)?.1, "b".repeat(40)),
            (base.into(), head.into())
        );
        Ok(("+hello\n+/home/private\n+password=hidden".into(), true))
    }
}

struct Fixture {
    store: Store,
    db: Database,
    scope: Scope,
    _dir: TempDir,
}

fn query(resource: &str, id: &str) -> View {
    View {
        resource: resource.into(),
        id: (!id.is_empty()).then(|| id.to_owned()),
        ..View::default()
    }
}

impl Fixture {
    fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let db = Database::open(dir.path().join("db"))?;
        let files = ArtifactStore::open(dir.path())?;
        let store = Store::new(db.clone(), files.clone());
        let scope = Scope {
            principal: "owner".into(),
            project: None,
            can_run: true,
            can_review: true,
        };
        db.write(move |tx| {
            tx.execute_batch(r#"
                INSERT INTO projects VALUES('p','public name','/private/repo/.git',0),('q','other','/private/other',0);
                INSERT INTO policies VALUES('pol','p',1,'{}','digest',0),('other','q',1,'{}','digest',0);
                INSERT INTO requirements VALUES('pol','accept','human','{"spec":"Final decision"}'),
                                               ('pol','unit','runner','{"spec":"Run tests"}');
                INSERT INTO daemon_epochs VALUES('epoch',0,NULL);
                INSERT INTO runs(run_id,project_id,policy_id,goal,base_ref,base_sha,state,revision,
                                 budget_micro_usd,created_ms,updated_ms)
                  VALUES('run','p','pol','task','refs/heads/trunk','aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
                         'running',7,9007199254740993,42,99),
                        ('done','p','pol','finished','refs/heads/trunk','aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
                         'cancelled',2,0,42,42),
                        ('other','q','other','not mine','refs/heads/trunk','aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
                         'planning',1,100,42,42);
                INSERT INTO tasks(task_id,run_id,role,contract_json,state,generation)
                  VALUES('a','run','worker','{"goal":"part A"}','ready',2),
                        ('b','run','worker','{"goal":"part B"}','blocked',0);
                INSERT INTO dependencies VALUES('run','b','a');
                INSERT INTO attempts VALUES
                  ('old','run','a',1,'epoch','agent','failed',33,32,1,2,NULL),
                  ('new','run','a',2,'epoch','agent','executing',100,99,3,NULL,NULL);
                UPDATE tasks SET state='running',current_attempt_id='new' WHERE task_id='a';
                INSERT INTO workspaces VALUES('work','run','p','new','read','/private/work','base','active',NULL,'{}');
                INSERT INTO tool_executions(tool_execution_id,run_id,attempt_id,occurrence,tool_name,args_digest,intent_json,state,exit_code)
                    VALUES('tool','run','new',1,'read','digest','private args','succeeded',0);
            "#)?;
            Ok(())
        })?;
        for (id, kind, material) in [
            ("raw", "context", json!({"text":"unpublished context"})),
            ("report", "report", json!({"text":"가".repeat(30_000)})),
            (
                "log1",
                "log",
                json!({"text":"<em>first</em>\n/home/private\nAuthorization: hidden"}),
            ),
            ("log2", "log", json!({"text":"next"})),
            ("ask", "question", json!({"prompt":"계속할까요?"})),
            (
                "decision",
                "check_receipt",
                json!({
                    "issuer_id":"owner","review":{"report_id":"report","candidate_id":"candidate"},
                    "raw_provider_error":"private"
                }),
            ),
        ] {
            let file = files.put_json(&material)?;
            db.write(move |tx| {
                tx.execute(
                    "INSERT INTO artifacts VALUES(?,'run',?,?,?,?,1)",
                    params![id, kind, file.relative_path, file.digest, file.bytes],
                )?;
                Ok(())
            })?;
        }
        db.write(|tx| {
            tx.execute_batch(r#"
                INSERT INTO events(event_id,run_id,revision,kind,payload_json,created_ms)
                    VALUES(9007199254740993,'run',7,'input.requested',
                        '{"input_id":"ask","task_id":"b","generation":"0","principal_id":"owner"}',99);
                INSERT INTO attempt_logs VALUES('run','new',9007199254740993,'log1',42),
                    ('run','new',9007199254740995,'log2',43), ('run','old',1,'log2',3);
                INSERT INTO sessions VALUES('session','run','worker',3);
                INSERT INTO turns VALUES('turn','run','session','new',1,'active','raw',NULL,3);
                INSERT INTO calls(call_id,run_id,turn_id,try_no,provider,account_key,model_group,model,
                                  epoch_id,state,queued_ms,not_before_ms)
                    VALUES('c1','run','turn',1,'mock','private','group','model','epoch','queued',9,9);
                UPDATE calls SET state='failed', http_status=429,reason='provider raw error',ended_ms=10 WHERE call_id='c1';
                INSERT INTO calls(call_id,run_id,turn_id,try_no,provider,account_key,model_group,model,
                                  epoch_id,state,queued_ms,not_before_ms)
                    VALUES('c2','run','turn',2,'mock','private','group','model','epoch','queued',9,11);
                UPDATE calls SET state='reserved',slot=3 WHERE call_id='c2';
                INSERT INTO reservations VALUES('c1','v1',20,1,2,'uncertain',NULL,NULL,9,NULL),
                    ('c2','v1',25,1,2,'held',NULL,NULL,10,NULL);
                UPDATE calls SET state='in_flight',intent_ms=11,sent_ns=9007199254740993,http_status=200 WHERE call_id='c2';
            "#)?;
            Ok(())
        })?;
        Ok(Self {
            store,
            db,
            scope,
            _dir: dir,
        })
    }

    fn read(&self, q: &View) -> Result<Value> {
        self.store
            .view(&self.scope, q, &Repo)?
            .context("expected readable resource")
    }
}

#[test]
fn snapshot_costs_activity_and_scoped_ownership() -> Result<()> {
    let mut f = Fixture::new()?;
    f.scope.project = Some("p".into());
    let snap = f.read(&query("snapshot", ""))?;
    assert_eq!(snap["cursor"], "9007199254740993");
    assert_eq!(snap["occupied_at_cursor"], 1);
    assert_eq!(snap["runs"].as_array().unwrap().len(), 1);
    assert_eq!(
        snap["runs"][0]["costs"],
        json!({"budget_micro_usd":"9007199254740993",
        "held_micro_usd":"45","spent_micro_usd":"0","uncertain_micro_usd":"20"})
    );
    assert!(f.read(&query("runs", "other")).is_err());
    let project = f.read(&query("projects", "p"))?;
    assert_eq!(project["base_ref"], "refs/heads/trunk");
    assert_eq!(
        project["policies"][0]["required_checks"][0]["description"],
        "Final decision"
    );
    let detail = f.read(&query("runs", "run"))?;
    assert_eq!(detail["tasks"][1]["parent_ids"], json!(["a"]));
    assert_eq!(detail["pending_inputs"][0]["prompt"], "계속할까요?");
    assert_eq!(
        detail["tasks"][1]["allowed_actions"],
        json!(["cancel", "retry_task"])
    );
    let attempt = f.read(&query("attempt", "new"))?;
    assert_eq!(attempt["session_ids"], json!(["session"]));
    assert_eq!(attempt["tools"][0]["exit_code"], 0);
    for data in [snap, project, detail, attempt] {
        assert!(!data.to_string().contains("private"));
    }
    f.scope.can_run = false;
    f.scope.principal = "other".into();
    let detail = f.read(&query("runs", "run"))?;
    assert_eq!(detail["pending_inputs"], json!([]));
    assert_eq!(detail["allowed_actions"], json!([]));
    assert_eq!(detail["tasks"][0]["allowed_actions"], json!([]));
    f.scope.project = Some("q".into());
    for (kind, id) in [
        ("projects", "p"),
        ("runs", "run"),
        ("tasks", "a"),
        ("attempts", "new"),
        ("artifacts", "report"),
    ] {
        assert_eq!(f.store.resource_project(kind, id)?.as_deref(), Some("p"));
    }
    for (kind, id) in [
        ("projects", "p"),
        ("runs", "run"),
        ("attempts", "a"),
        ("calls", "run"),
        ("attempt", "new"),
        ("log", "new"),
        ("artifact", "report"),
    ] {
        assert!(f.store.view(&f.scope, &query(kind, id), &Repo)?.is_none());
    }
    Ok(())
}

#[test]
fn keyset_pages_reject_cross_filter_cross_user_and_cross_endpoint_replay() -> Result<()> {
    let mut f = Fixture::new()?;
    for (kind, id, field, first, next) in [
        ("projects", "", "project_id", "p", "q"),
        ("runs", "", "run_id", "run", "other"),
        ("attempts", "a", "attempt_id", "new", "old"),
        ("calls", "run", "call_id", "c2", "c1"),
    ] {
        let mut q = query(kind, id);
        q.limit = 1;
        let page = f.read(&q)?;
        assert_eq!(page["items"][0][field], first);
        let cursor = page["next_cursor"]
            .as_str()
            .context("next page")?
            .to_owned();
        q.cursor = Some(cursor.clone());
        assert_eq!(f.read(&q)?["items"][0][field], next);
        f.scope.principal = "other".into();
        assert_eq!(f.read(&q).unwrap_err().to_string(), "invalid_cursor");
        f.scope.principal = "owner".into();
        q.filter = Some("reserved".into());
        assert_eq!(f.read(&q).unwrap_err().to_string(), "invalid_cursor");
        q.filter = None;
        q.resource = if kind == "runs" { "projects" } else { "runs" }.into();
        q.id = None;
        assert_eq!(f.read(&q).unwrap_err().to_string(), "invalid_cursor");
    }
    let mut q = query("calls", "run");
    let calls = f.read(&q)?;
    assert_eq!(calls["items"][0]["sent_ns"], "9007199254740993");
    assert_eq!(calls["items"][0]["slot"], 3);
    assert_eq!(calls["items"][0]["http_status"], 200);
    assert_eq!(calls["items"][1]["reservation"]["reserved_micro_usd"], "20");
    assert!(calls["items"][1]["reason"].is_null());
    assert!(!calls.to_string().contains("private"));
    q.filter = Some("failed".into());
    assert_eq!(f.read(&q)?["items"][0]["http_status"], 429);
    q.cursor = Some("1.bad.fake".into());
    assert_eq!(f.read(&q).unwrap_err().to_string(), "invalid_cursor");
    Ok(())
}

#[test]
fn log_continues_by_attempt_sequence_and_artifacts_fail_closed() -> Result<()> {
    let f = Fixture::new()?;
    let mut q = query("log", "new");
    q.limit = 1;
    let first = f.read(&q)?;
    assert_eq!(
        first["items"][0]["text"],
        "<em>first</em>\n[REDACTED]\n[REDACTED]"
    );
    assert_eq!(first["next_after"], "9007199254740993");
    assert_eq!(first["has_more"], true);
    q.after = 9_007_199_254_740_993;
    let second = f.read(&q)?;
    assert_eq!(second["next_after"], "9007199254740995");
    assert_eq!(second["has_more"], false);
    q.after += 2;
    let empty = f.read(&q)?;
    assert_eq!(empty["next_after"], "9007199254740995");
    assert_eq!(empty["items"], json!([]));
    assert_eq!(f.read(&query("log", "old"))?["next_after"], "1");
    let report = f.read(&query("artifact", "report"))?;
    assert_eq!(report["truncated"], true);
    assert_eq!(report["preview"].as_str().unwrap().len(), 65_535);
    let decision = f.read(&query("artifact", "decision"))?;
    let preview = decision["preview"].as_str().unwrap();
    assert!(preview.contains("candidate_id") && !preview.contains("private"));
    assert_eq!(decision["truncated"], true);
    for private in ["raw", "ask", "log1"] {
        assert!(
            f.store
                .view(&f.scope, &query("artifact", private), &Repo)?
                .is_none()
        );
    }
    f.db.write(|tx| {
        tx.execute(
            "UPDATE artifacts SET digest='tampered' WHERE artifact_id='report'",
            [],
        )?;
        Ok(())
    })?;
    assert!(f.read(&query("artifact", "report")).is_err());
    Ok(())
}

#[test]
fn ten_thousand_log_chunks_resume_at_the_attempt_local_tail() -> Result<()> {
    let f = Fixture::new()?;
    f.db.write(|tx| {
        tx.execute_batch(
            "WITH RECURSIVE n(seq) AS (
                 SELECT 2 UNION ALL SELECT seq+1 FROM n WHERE seq<10000)
             INSERT INTO attempt_logs SELECT 'run','old',seq,'log2',seq+2 FROM n;",
        )?;
        Ok(())
    })?;
    let mut q = query("log", "old");
    q.after = 9899;
    q.limit = 100;
    let page = f.read(&q)?;
    assert_eq!(page["items"][0]["attempt_seq"], "9900");
    assert_eq!(page["next_after"], "9999");
    assert_eq!(page["has_more"], true);
    q.after = 9999;
    let tail = f.read(&q)?;
    assert_eq!(tail["has_more"], false);
    assert_eq!(tail["next_after"], "10000");
    assert_eq!(tail["items"][0]["text"], "next");
    Ok(())
}

#[test]
fn current_review_requires_latest_check_matching_actor_permission_and_round() -> Result<()> {
    let mut f = Fixture::new()?;
    f.db.write(|tx| {
        tx.execute("INSERT INTO candidates SELECT 'c',run_id,project_id,policy_id,base_sha,
          NULL,'report',?1,?1,2,'checking',3 FROM runs WHERE run_id='run'", [format!("sha256:{}","a".repeat(64))])?;
        tx.execute_batch("
          UPDATE runs SET state='verifying',current_candidate_id='c' WHERE run_id='run';
          INSERT INTO checks VALUES ('run','c','pol','accept',1,1,'human','owner','pending',NULL,NULL,0,NULL),
                                    ('run','c','pol','accept',2,2,'human','owner','pending',NULL,NULL,0,NULL);
        ")?;
        Ok(())
    })?;
    let q = query("candidate", "c");
    assert_eq!(
        f.read(&q)?["checks"],
        json!([{"check_id":"accept","generation":"2",
        "approval_round":"2","issuer_kind":"human","verdict":"pending","reason":null,
        "evidence_id":null,"can_review":true}])
    );
    assert_eq!(
        f.read(&query("snapshot", ""))?["pending_reviews"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        f.read(&query("diff", "c"))
            .unwrap_err()
            .downcast::<Rejection>()?,
        Rejection::InvalidState
    );
    f.scope.can_review = false;
    assert_eq!(f.read(&q)?["checks"][0]["can_review"], false);
    f.scope.can_review = true;
    f.scope.principal = "somebody".into();
    assert_eq!(f.read(&q)?["checks"][0]["can_review"], false);
    f.scope.principal = "owner".into();
    f.db.write(|tx| {
        tx.execute(
            "UPDATE candidates SET approval_round=3,report_id=NULL,head_sha=?",
            ["b".repeat(40)],
        )?;
        Ok(())
    })?;
    let candidate = f.read(&q)?;
    assert_eq!(candidate["checks"][0]["can_review"], false);
    let diff = f.read(&query("diff", "c"))?;
    assert_eq!(candidate["manifest_digest"], diff["manifest_digest"]);
    assert!(!diff["patch"].as_str().unwrap().contains("hidden"));
    assert!(!diff["patch"].as_str().unwrap().contains("/home"));
    assert_eq!(
        f.read(&query("snapshot", ""))?["pending_reviews"],
        json!([])
    );
    Ok(())
}

use anyhow::{Result, ensure};
use meteg_api::{parse_cancel, parse_create};
use meteg_core::{Issuer, Policy, Requirement, RunId};
use meteg_inference::{Clock, limits::SystemClock};
use meteg_runner::Git;
use meteg_runtime::{
    Cancel, Coordinator, InvestigationPlan, Principal, Project,
    ports::{ActiveTurn, AttemptStore, Claim, Lease, Repository},
};
use meteg_store::{ArtifactStore, Database, Store};
use serde_json::json;
use std::{fs, path::Path, process::Command};

fn sample_project(path: &Path) -> Result<Project> {
    fs::create_dir_all(path.join("src"))?;
    fs::write(path.join("src/example.rs"), "pub const VALUE: i32 = 1;\n")?;
    for args in [
        &["init", "-b", "main"][..],
        &["add", "src/example.rs"],
        &["commit", "-m", "sample input"],
    ] {
        let output = Command::new("git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(path)
            .args([
                "-c",
                "user.name=Meteg",
                "-c",
                "user.email=meteg@example.invalid",
            ])
            .args(args)
            .output()?;
        ensure!(output.status.success(), "fixture git {} failed", args[0]);
    }
    Ok(Project {
        id: "sample".into(),
        name: "Temporary sample".into(),
        git_common_dir: Git::common_dir(path)?,
    })
}

pub const EPOCH: &str = "example";

pub fn now() -> i64 {
    SystemClock.now_ms()
}

pub struct Example {
    pub service: Coordinator<Store>,
    pub principal: Principal,
    pub db: Database,
    pub run: RunId,
    pub turns: Vec<(Lease, ActiveTurn)>,
}

pub fn prepare(path: &Path) -> Result<Example> {
    let project = sample_project(&path.join("repo"))?;
    let db = Database::open(path.join("meteg.sqlite3"))?;
    let store = Store::new(db.clone(), ArtifactStore::open(path)?);
    let policy = Policy {
        id: "read-only".into(),
        version: 1,
        requirements: vec![Requirement {
            check_id: "review".into(),
            issuer: Issuer::Reviewer,
            spec: "Check source references".into(),
        }],
        read_paths: vec!["src".into()],
        write_paths: vec![],
    };
    let principal = Principal {
        id: "local".into(),
        project_id: project.id.clone(),
        can_read: true,
        can_run: true,
    };
    let base_ref = "refs/heads/main";
    // Exercise the v1 wire contract without opening an HTTP listener.
    let request = parse_create(&serde_json::to_vec(&json!({
        "command_id": "create-example",
        "project_id": project.id,
        "policy_id": policy.id,
        "goal": "Inspect source references",
        "base_ref": base_ref,
        "base_sha": Git.resolve(&project.git_common_dir, base_ref)?,
        "budget_micro_usd": "1000000"
    }))?)?;
    let epoch = EPOCH;
    store.start_epoch(epoch, now())?;
    store.register_project(project, policy, now())?;
    let service = Coordinator::new(store);
    let plan = InvestigationPlan::new(17);
    let create = || service.create(&principal, request.clone(), &Git, &plan, now());
    let first = create()?;
    for _ in 1..10 {
        ensure!(create()? == first, "replay response changed");
    }
    let run = first.receipt.run_id;
    let store = service.store();
    store.maintain(epoch, now())?;

    let mut turns = Vec::new();
    // Read committed IDs, including on a replay or a concurrent creation.
    // SQLite orders the excluded task (NULL output_pos) first.
    let tasks = db.read(|conn| {
        let mut q = conn.prepare("SELECT task_id FROM tasks WHERE run_id=? ORDER BY output_pos")?;
        Ok(q.query_map([run.as_str()], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    for task in tasks {
        let lease = store.claim_task(Claim {
            run_id: run.clone(),
            task_id: task.as_str().into(),
            expected_generation: 0,
            epoch_id: epoch.into(),
            actor_id: "researcher".into(),
            parents: vec![],
            now_ms: now(),
            lease_until_ms: now() + 120_000,
        })?;
        store.begin_execution(&lease, now())?;
        let turn = store.open_turn(
            &lease,
            now(),
            json!({"task_id": task, "source":"src/example.rs"}),
        )?;
        turns.push((lease, turn));
    }

    Ok(Example {
        service,
        principal,
        db,
        run,
        turns,
    })
}

pub fn cancel_first(example: &Example) -> Result<Cancel> {
    let lease = &example.turns[0].0;
    // The first task is independent and excluded from the final candidate.
    let revision: i64 = example.db.read(|conn| {
        Ok(conn.query_row(
            "SELECT revision FROM runs WHERE run_id=?1",
            [example.run.as_str()],
            |r| r.get(0),
        )?)
    })?;
    Ok(parse_cancel(&serde_json::to_vec(&json!({
        "command_id": "cancel-example",
        "type": "cancel",
        "scope": "task",
        "expected_revision": revision.to_string(),
        "task_id": lease.task_id,
        "expected_attempt_id": lease.attempt_id,
        "expected_generation": lease.generation.to_string()
    }))?)?)
}

//! Run with `mise exec -- cargo run -p metegd --example m1`.
//! All state lives in a fresh temporary directory. No real model is contacted.
use anyhow::{Result, ensure};
use meteg_api::{parse_cancel, parse_create};
use meteg_core::{Issuer, Policy, Requirement, RunId};
use meteg_runner::Git;
use meteg_runtime::{
    Coordinator, InvestigationPlan, Principal, Project,
    ports::{AttemptStore, Claim, Repository},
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

fn check_active(db: &Database, run: &RunId, expected: i64) -> Result<()> {
    db.read(|conn| {
        let counts: (i64, i64, i64) = conn.query_row(
            "SELECT count(*), count(DISTINCT session_id),
                    (SELECT count(*) FROM calls WHERE run_id=?1)
             FROM turns WHERE run_id=?1 AND state='active'",
            [run.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        ensure!(
            counts == (expected, expected, 0),
            "unexpected counts {counts:?}"
        );
        Ok(())
    })
}

fn main() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let project = sample_project(&temp.path().join("repo"))?;
    let db = Database::open(temp.path().join("meteg.sqlite3"))?;
    let store = Store::new(db.clone(), ArtifactStore::open(temp.path())?).with_clock(|| Ok(0));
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
    let epoch = "example";
    store.start_epoch(epoch, 1)?;
    store.register_project(project, policy, 1)?;
    let service = Coordinator::new(store);
    let plan = InvestigationPlan::new(17);
    let create = || service.create(&principal, request.clone(), &Git, &plan, 1);
    let first = create()?;
    for _ in 1..10 {
        ensure!(create()? == first, "replay response changed");
    }
    let run = first.receipt.run_id;
    let store = service.store();
    store.maintain(epoch, 2)?;

    let mut leases = Vec::new();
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
            now_ms: 3,
            lease_until_ms: 60_003,
        })?;
        store.begin_execution(&lease, 3)?;
        store.open_turn(
            &lease,
            3,
            json!({"task_id": task, "source":"src/example.rs"}),
        )?;
        leases.push(lease);
    }
    check_active(&db, &run, 17)?;
    println!("10 create requests → one run, 17 independent sessions and 17 active turns");

    // The first task is independent and excluded from the final candidate.
    let revision: i64 = db.read(|conn| {
        Ok(conn.query_row(
            "SELECT revision FROM runs WHERE run_id=?1",
            [run.as_str()],
            |r| r.get(0),
        )?)
    })?;
    let cancel = parse_cancel(&serde_json::to_vec(&json!({
        "command_id": "cancel-example",
        "type": "cancel",
        "scope": "task",
        "expected_revision": revision.to_string(),
        "task_id": leases[0].task_id,
        "expected_attempt_id": leases[0].attempt_id,
        "expected_generation": leases[0].generation.to_string()
    }))?)?;
    let receipt = service.cancel(&principal, &run, cancel.clone(), 4)?;
    store.maintain(epoch, 5)?;
    ensure!(service.cancel(&principal, &run, cancel, 6)? == receipt);
    check_active(&db, &run, 16)?;
    println!("One task cancelled, 16 active turns remain, 0 HTTP calls");
    store.stop_epoch(epoch, 7)
}

#[test]
fn replay_and_cancel_one_of_seventeen() -> Result<()> {
    main()
}

//! M3 uses the M1 read-only fixture. Real agent planning and completion are M4.
//! Nothing in a request chooses a filesystem path or a provider endpoint.
use anyhow::Result;
use meteg_api::auth::now;
use meteg_core::{Issuer, Policy, Requirement};
use meteg_runner::Git;
use meteg_runtime::{
    Project, digest,
    ports::{AttemptStore, Price, Route, TurnRequest},
};
use meteg_store::Store;
use metegd::http::Host;
use std::path::Path;

pub fn register(store: &Store, repo: &Path) -> Result<()> {
    let common = Git::common_dir(repo)?;
    let id = format!(
        "p-{}",
        &digest(common.as_os_str().as_encoded_bytes())[7..31]
    );
    store.register_project(
        Project {
            id: id.clone().into(),
            name: repo
                .canonicalize()?
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Local")
                .to_owned(),
            git_common_dir: common,
        },
        Policy {
            id: format!("read-{id}").into(),
            version: 1,
            requirements: vec![Requirement {
                check_id: "review".into(),
                issuer: Issuer::Reviewer,
                spec: "Check source references".into(),
            }],
            read_paths: vec!["src".into()],
            write_paths: vec![],
        },
        now(),
    )
}

pub fn schedule(host: &Host) -> Result<()> {
    let Some(broker) = &host.broker else {
        return Ok(());
    };
    let store = host.service.store();
    store.submit_completed_trials(&host.epoch, now())?;
    // Leave room for the admitted queue and never take another worker's turn.
    let slots = 64usize.saturating_sub(broker.snapshot().queued).min(17);
    if slots == 0 {
        return Ok(());
    }
    for (claim, deadline) in store.ready_trials(&host.epoch, now(), slots)? {
        let task = claim.task_id.clone();
        let lease = store.claim_task(claim);
        // Cancellation can invalidate each step. Never resurrect that claim.
        let Ok(lease) = lease else { continue };
        if store.begin_execution(&lease, now()).is_err() {
            continue;
        }
        let Ok(turn) = store.open_turn(&lease, now(), serde_json::json!({"task_id":task})) else {
            continue;
        };
        if host
            .service
            .submit_model(TurnRequest {
                lease,
                turn,
                route: Route {
                    provider: "mock".into(),
                    account_key: "local".into(),
                    model_group: "demo".into(),
                    model: "stream".into(),
                    price: Price {
                        version: "demo".into(),
                        input_micro_usd: 1,
                        output_micro_usd: 1,
                    },
                },
                fallback: None,
                estimate_in: 10,
                max_output_tokens: 20,
                deadline_ms: deadline,
            })
            .is_err()
        {
            eprintln!("mock submission unavailable, lease will be reconciled");
        }
    }
    Ok(())
}

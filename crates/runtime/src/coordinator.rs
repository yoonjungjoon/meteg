//! Commands reuse the committed reply even when Git or the current revision has moved.
use crate::ports::{CommandStore, Planner, Repository};
use crate::{
    Action, Cancel, CommandKey, Coordinator, CreateRun, NewRun, Principal, Rejection, Response,
};
use anyhow::{Result, ensure};
use meteg_core::{CommandId, RunId, valid_id};
use serde::Serialize;
use sha2::{Digest, Sha256};

fn key(
    principal: &Principal,
    id: &CommandId,
    route: &str,
    body: impl Serialize,
) -> Result<CommandKey> {
    ensure!(principal.can_run, Rejection::Forbidden);
    request_key(principal, id, route, body)
}

impl Action {
    /// The caller checks the session grant for review. Assignment to this human
    /// check is verified again inside the write transaction.
    pub fn key(&self, principal: &Principal, run: &RunId) -> Result<CommandKey> {
        ensure!(
            self.requires_review() || principal.can_run,
            Rejection::Forbidden
        );
        ensure!(valid_id(run.as_str()), Rejection::Invalid);
        request_key(
            principal,
            self.identity().0,
            &format!("/api/v1/runs/{run}/commands"),
            self,
        )
    }
}

fn request_key(
    principal: &Principal,
    id: &CommandId,
    route: &str,
    body: impl Serialize,
) -> Result<CommandKey> {
    ensure!(
        principal.can_read
            && valid_id(principal.project_id.as_str())
            && valid_id(principal.id.as_str()),
        Rejection::Forbidden
    );
    ensure!(valid_id(id.as_str()), Rejection::Invalid);
    // These are typed records, serialized in a fixed field order (not raw client JSON).
    let bytes = serde_json::to_vec(&("POST", route, body))?;
    Ok(CommandKey {
        principal: principal.id.clone(),
        project: principal.project_id.clone(),
        command: id.clone(),
        digest: digest(&bytes),
    })
}

impl<S: CommandStore> Coordinator<S> {
    pub fn create(
        &self,
        principal: &Principal,
        request: CreateRun,
        repo: &impl Repository,
        planner: &impl Planner,
        now_ms: i64,
    ) -> Result<Response> {
        let key = key(principal, &request.command_id, "/api/v1/runs", &request)?;
        ensure!(key.project == request.project_id, Rejection::Forbidden);
        if let Some(reply) = self.store.replay(&key)? {
            return Ok(reply);
        }
        ensure!(
            request.valid_fields()
                && now_ms >= 0
                && request.deadline_ms.is_none_or(|t| t.get() > now_ms),
            Rejection::Invalid
        );
        let (project, policy) = self
            .store
            .definition(&request.project_id, &request.policy_id)?;
        let sha = repo.resolve(&project.git_common_dir, &request.base_ref)?;
        ensure!(sha == request.base_sha, Rejection::BaseChanged);
        let tasks = planner.plan(&request)?;
        policy.validate_graph(&tasks)?;
        self.store.create(
            key,
            NewRun {
                request,
                policy,
                tasks,
            },
            now_ms,
        )
    }

    pub fn cancel(
        &self,
        principal: &Principal,
        run: &RunId,
        request: Cancel,
        now_ms: i64,
    ) -> Result<Response> {
        ensure!(valid_id(run.as_str()) && now_ms >= 0, Rejection::Invalid);
        let key = key(
            principal,
            &request.command_id,
            &format!("/api/v1/runs/{run}/commands"),
            ("cancel", &request),
        )?;
        ensure!(
            key.project == self.store.project_for(run)?,
            Rejection::Forbidden
        );
        if let Some(reply) = self.store.replay(&key)? {
            return Ok(reply);
        }
        let reply = self.store.cancel(key, run.clone(), request, now_ms)?;
        // Submission rights are revoked durably before interrupting transport.
        if let Some(broker) = &self.broker {
            broker.wake();
        }
        Ok(reply)
    }
}

pub fn digest(data: &[u8]) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(71);
    hex.push_str("sha256:");
    for byte in Sha256::digest(data) {
        write!(hex, "{byte:02x}").expect("formatting into a string cannot fail");
    }
    hex
}

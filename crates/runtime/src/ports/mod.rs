//! Capabilities passed into the coordinator by the application.
mod timing;
pub use timing::CallTiming;

use anyhow::Result;
use meteg_core::*;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub run_id: RunId,
    pub task_id: TaskId,
    pub expected_generation: i64,
    pub epoch_id: EpochId,
    pub actor_id: String,
    pub parents: Vec<(TaskId, AttemptId)>,
    pub now_ms: i64,
    pub lease_until_ms: i64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub run_id: RunId,
    pub task_id: TaskId,
    pub generation: i64,
    pub attempt_id: AttemptId,
    pub epoch_id: EpochId,
    pub actor_id: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveTurn {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub context_id: ArtifactId,
}

pub trait AttemptStore {
    fn claim_task(&self, claim: Claim) -> Result<Lease>;
    fn begin_execution(&self, lease: &Lease, now_ms: i64) -> Result<()>;
    fn heartbeat(&self, lease: &Lease, now_ms: i64, lease_until_ms: i64) -> Result<()>;
    fn open_turn(&self, lease: &Lease, now_ms: i64, context: Value) -> Result<ActiveTurn>;
    fn submit(&self, lease: &Lease, now_ms: i64, manifest: Value) -> Result<ArtifactId>;
}

// These ports are not enabled in M1. Neither the API nor a planner can send directly.
pub struct TurnRequest {
    pub lease: Lease,
    pub turn: ActiveTurn,
    pub model: String,
    pub max_output_tokens: u32,
    pub deadline_ms: i64,
}
pub trait ModelBroker {
    fn submit(&self, request: TurnRequest) -> Result<CallId>;
}

pub struct ToolRequest {
    pub lease: Lease,
    pub effect_key: String,
    pub workspace_id: String,
    pub args: Vec<String>,
    pub deadline_ms: i64,
}
pub trait ExecutionPort {
    fn start(&self, request: ToolRequest) -> Result<()>;
    fn stop(&self, effect_key: &str) -> Result<()>;
    fn reconcile(&self, effect_key: &str) -> Result<Option<ArtifactId>>;
}

/// Resolves a commit in an already registered local repository, outside a DB transaction.
pub trait Repository {
    fn resolve(&self, git_common_dir: &std::path::Path, base_ref: &str) -> Result<String>;
}

use crate::{Cancel, CommandKey, CreateRun, NewRun, Project, Response};

/// Pure graph construction. It must have no side effects if another request wins.
pub trait Planner {
    fn plan(&self, request: &CreateRun) -> Result<Vec<Task>>;
}

pub trait CommandStore {
    fn definition(&self, project: &ProjectId, policy: &PolicyId) -> Result<(Project, Policy)>;
    fn project_for(&self, run: &RunId) -> Result<ProjectId>;
    fn replay(&self, key: &CommandKey) -> Result<Option<Response>>;
    fn create(&self, key: CommandKey, run: NewRun, now_ms: i64) -> Result<Response>;
    fn cancel(&self, key: CommandKey, run: RunId, request: Cancel, now_ms: i64)
    -> Result<Response>;
}

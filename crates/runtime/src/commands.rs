mod action;
pub use action::{Action, Operation, Review};

use meteg_core::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CreateRun {
    pub command_id: CommandId,
    pub project_id: ProjectId,
    pub goal: String,
    pub base_ref: String,
    pub base_sha: String,
    pub policy_id: PolicyId,
    pub budget_micro_usd: U63,
    #[serde(
        default,
        deserialize_with = "parse_deadline",
        skip_serializing_if = "Option::is_none"
    )]
    pub deadline_ms: Option<U63>,
}

// Omitted deadline means no deadline. An explicit null is not a U63.
fn parse_deadline<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<U63>, D::Error> {
    U63::deserialize(d).map(Some)
}

impl CreateRun {
    /// Shape checks only. Expiry and Git freshness are evaluated after replay lookup.
    pub fn valid_fields(&self) -> bool {
        valid_id(self.project_id.as_str())
            && valid_id(self.command_id.as_str())
            && valid_id(self.policy_id.as_str())
            && !self.goal.trim().is_empty()
            && self.goal.chars().count() <= 16384
            && (1..=512).contains(&self.base_ref.chars().count())
            && matches!(self.base_sha.len(), 40 | 64)
            && self
                .base_sha
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Cancel {
    pub command_id: CommandId,
    pub expected_revision: U63,
    #[serde(flatten)]
    pub target: CancelTarget,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum CancelTarget {
    Run,
    Task {
        task_id: TaskId,
        expected_attempt_id: Option<AttemptId>,
        expected_generation: U63,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Created,
    CancellationRequested,
    RetryQueued,
    InputRecorded,
    ApprovalRecorded,
    Rejected,
    Accepted,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Receipt {
    pub command_id: CommandId,
    pub run_id: RunId,
    pub revision: U63,
    pub state: RunState,
    pub effect: Effect,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub code: u16,
    pub location: Option<String>,
    pub receipt: Receipt,
}

impl Response {
    pub fn from_receipt(code: u16, receipt: Receipt) -> Self {
        let location =
            (receipt.effect == Effect::Created).then(|| format!("/api/v1/runs/{}", receipt.run_id));
        Self {
            code,
            location,
            receipt,
        }
    }
}

/// Supplied by the trusted host, never deserialized from the request body.
#[derive(Debug, Clone)]
pub struct Principal {
    pub id: PrincipalId,
    pub project_id: ProjectId,
    pub can_read: bool,
    pub can_run: bool,
}

#[derive(Debug, Clone)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub git_common_dir: std::path::PathBuf,
}

pub struct CommandKey {
    pub principal: PrincipalId,
    pub project: ProjectId,
    pub command: CommandId,
    pub digest: String,
}

pub struct NewRun {
    pub request: CreateRun,
    pub policy: Policy,
    pub tasks: Vec<Task>,
}

#[derive(Debug, Copy, Clone, thiserror::Error, Eq, PartialEq)]
pub enum Rejection {
    #[error("forbidden")]
    Forbidden,
    #[error("not_found")]
    NotFound,
    #[error("invalid_request")]
    Invalid,
    #[error("command_conflict")]
    Conflict,
    #[error("stale_revision")]
    StaleRevision,
    #[error("base_changed")]
    BaseChanged,
    #[error("attempt_changed")]
    AttemptChanged,
    #[error("candidate_changed")]
    CandidateChanged,
    #[error("check_changed")]
    CheckChanged,
    #[error("invalid_state")]
    InvalidState,
    #[error("outcome_unknown")]
    OutcomeUnknown,
}
impl Rejection {
    pub fn status(self) -> u16 {
        match self {
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::Invalid => 422,
            _ => 409,
        }
    }
}

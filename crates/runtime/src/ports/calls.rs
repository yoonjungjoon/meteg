//! Durable inputs and observations shared by the coordinator, broker and store.
//! Only model aliases and artifact IDs cross this boundary, never credentials.
use super::{ActiveTurn, Lease};
use anyhow::Result;
use meteg_core::{CallId, EpochId, ProjectId};
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, OnceLock},
    time::Instant,
};

pub const MAX_SLOTS: u8 = 16;
pub const MAX_QUEUE: usize = 256;
pub const PROJECT_QUEUE: usize = 64;
pub const WINDOW_MS: i64 = 60_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Price {
    pub version: String,
    pub input_micro_usd: i64,
    pub output_micro_usd: i64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub provider: String,
    pub account_key: String,
    pub model_group: String,
    pub model: String,
    pub price: Price,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnRequest {
    pub lease: Lease,
    pub turn: ActiveTurn,
    pub route: Route,
    pub fallback: Option<Route>,
    pub estimate_in: u32,
    pub max_output_tokens: u32,
    pub deadline_ms: i64,
}

pub trait ModelBroker: Send + Sync {
    fn wake(&self);
    fn submit(&self, request: TurnRequest) -> Result<CallId>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedCall {
    pub id: CallId,
    pub project_id: ProjectId,
    pub request: TurnRequest,
    pub try_no: u32,
    pub queued_ms: i64,
    pub not_before_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u32,
    pub output: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowEntry {
    pub model_group: String,
    pub intent_ms: Option<i64>,
    pub occupied: bool,
    pub usage: Usage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Wait {
        reason: String,
        until_ms: Option<i64>,
    },
    Reject(String),
}

/// Within the write transaction, pass account usage excluding this call,
/// the later account/model cooldown and the refreshed transaction time.
pub type Gate = Arc<dyn Fn(&[WindowEntry], i64, i64) -> Decision + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observation {
    Sent(i64),
    Headers {
        ns: i64,
        status: u16,
        request_id: Option<String>,
    },
    FirstToken(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndKind {
    Succeeded,
    Failed,
    Cancelled,
    Interrupted,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retry {
    pub route: Route,
    pub not_before_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finish {
    pub kind: EndKind,
    pub reason: Option<String>,
    pub ended_ns: Option<i64>,
    pub usage: Option<Usage>,
    pub actual_micro_usd: Option<i64>,
    pub cooldown_until_ms: Option<i64>,
    pub retry: Option<Retry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settlement {
    Applied,
    Duplicate,
    Conflict,
}

#[derive(Debug, thiserror::Error)]
#[error("queue_full")]
pub struct QueueFull;
impl QueueFull {
    pub const STATUS: u16 = 503;
    pub const RETRY_AFTER_SECS: u32 = 1;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub concurrent: u8,
    pub rpm: u32,
    pub input_tpm: u64,
    pub output_tpm: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            concurrent: MAX_SLOTS,
            rpm: u32::MAX,
            input_tpm: u64::MAX,
            output_tpm: u64::MAX,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeLimits {
    pub provider: String,
    pub account_key: String,
    pub model_group: String,
    pub limits: Limits,
}

pub trait CallStore: Send + Sync + 'static {
    fn load_limits(&self) -> Result<Vec<ScopeLimits>>;
    fn save_limits(&self, epoch: EpochId, scope: ScopeLimits) -> Result<()>;
    fn enqueue(&self, request: TurnRequest, now: i64) -> Result<CallId>;
    fn pending(&self, epoch: EpochId, now: i64) -> Result<Vec<QueuedCall>>;
    fn overflow(&self, epoch: EpochId, now: i64) -> Result<Vec<QueuedCall>>;
    fn next_deadline(&self, epoch: EpochId) -> Result<Option<i64>>;
    fn queued_count(&self, epoch: EpochId) -> Result<usize>;
    fn revoked(&self, epoch: EpochId, now: i64) -> Result<Vec<CallId>>;
    fn reserve(
        &self,
        call: QueuedCall,
        slot: u8,
        amount: i64,
        gate: Gate,
        now: i64,
    ) -> Result<Decision>;
    fn commit_intent(&self, call: QueuedCall, gate: Gate, now: i64) -> Result<Decision>;
    fn observe(&self, id: CallId, epoch: EpochId, observation: Observation) -> Result<()>;
    fn finish(&self, call: QueuedCall, outcome: Finish, now: i64) -> Result<()>;
    fn cancel_call(&self, id: CallId, epoch: EpochId, now: i64) -> Result<()>;
    fn settle(
        &self,
        id: CallId,
        usage: Usage,
        actual_micro_usd: i64,
        now: i64,
    ) -> Result<Settlement>;
}

/// Monotonic observations may only be compared inside a single daemon epoch.
pub fn monotonic_ns() -> i64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START
        .get_or_init(Instant::now)
        .elapsed()
        .as_nanos()
        .try_into()
        .unwrap_or(i64::MAX)
}

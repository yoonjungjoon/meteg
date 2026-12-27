//! Only local, idempotent intents can be replayed after losing their owner.
//! Any new external effect defaults to manual reconciliation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Recovery {
    RetryLocal,
    Unknown,
}

pub const PLAN: &str = "graph.activate";
pub const CANCEL_RUN: &str = "run.cancel";
pub const REQUEUE: &str = "task.requeue";
pub const CANCEL_TASK: &str = "task.cancel";

pub fn lost_owner(kind: &str) -> Recovery {
    match kind {
        PLAN | CANCEL_RUN | CANCEL_TASK | REQUEUE => Recovery::RetryLocal,
        _ => Recovery::Unknown,
    }
}

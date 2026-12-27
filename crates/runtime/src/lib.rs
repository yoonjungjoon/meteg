mod fixture;
pub use fixture::InvestigationPlan;
mod coordinator;
pub use coordinator::digest;
mod commands;
pub mod ports;
pub mod recovery;
pub use commands::*;

use ports::{ModelBroker, TurnRequest};
use std::sync::Arc;

pub struct Coordinator<S> {
    broker: Option<Arc<dyn ModelBroker>>,
    store: S,
}
impl<S> Coordinator<S> {
    pub fn new(store: S) -> Self {
        Self {
            store,
            broker: None,
        }
    }
    pub fn with_broker(mut self, broker: Arc<dyn ModelBroker>) -> Self {
        self.broker = Some(broker);
        self
    }
    pub fn submit_model(&self, request: TurnRequest) -> anyhow::Result<meteg_core::CallId> {
        let Some(broker) = &self.broker else {
            anyhow::bail!("model transport is not configured");
        };
        broker.submit(request)
    }
    pub fn store(&self) -> &S {
        &self.store
    }
}

//! Composition shared by the daemon and the isolated HTTP demonstration.
use anyhow::Result;
use meteg_core::EpochId;
use meteg_inference::{Broker, BrokerConfig, HttpTransport, Timeouts};
use meteg_runtime::Coordinator;
use meteg_store::Store;
use std::sync::Arc;

/// A single broker covers all projects. The M2 adapter only accepts a loopback
/// mock endpoint set by the host; a model or queued request cannot choose it.
pub fn attach_broker(
    coordinator: Coordinator<Store>,
    epoch: EpochId,
    url: &str,
    config: BrokerConfig,
) -> Result<(Coordinator<Store>, Arc<Broker>)> {
    let transport = HttpTransport::new(url, Timeouts::default())?;
    let broker = Broker::start(
        Arc::new(coordinator.store().clone()),
        epoch,
        Arc::new(transport),
        config,
    )?;
    Ok((coordinator.with_broker(broker.clone()), broker))
}
pub mod discovery;
pub mod http;

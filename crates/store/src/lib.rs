mod artifacts;
mod calls;
mod claims;
mod commands;
mod db;
mod events;
pub mod read;
mod recovery;
mod trial;

pub use artifacts::{ArtifactStore, Blob};
pub use db::Database;
pub use events::{Event, EventWindow};

use anyhow::{Result, ensure};
use rusqlite::{Transaction, params};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone)]
pub struct Store {
    pub(crate) db: Database,
    pub(crate) artifacts: ArtifactStore,
    clock: fn() -> Result<i64>,
}
impl Store {
    pub fn new(db: Database, artifacts: ArtifactStore) -> Self {
        Self {
            db,
            artifacts,
            clock: || {
                Ok(SystemTime::now()
                    .duration_since(UNIX_EPOCH)?
                    .as_millis()
                    .try_into()?)
            },
        }
    }

    /// Inject a clock for deterministic simulations. The timestamp observed
    /// by the coordinator remains a lower bound, even after a clock rollback.
    pub fn with_clock(mut self, clock: fn() -> Result<i64>) -> Self {
        self.clock = clock;
        self
    }

    // Artifact preparation and waiting for the writer can exhaust a lease.
    // Refresh the time only after BEGIN IMMEDIATE has acquired the lock.
    fn write_at<T: Send + 'static>(
        &self,
        observed_ms: i64,
        op: impl FnOnce(&Transaction<'_>, i64) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let clock = self.clock;
        self.db.write(move |tx| op(tx, observed_ms.max(clock()?)))
    }
}

fn event(
    tx: &Transaction<'_>,
    run_id: &str,
    kind: &str,
    payload: serde_json::Value,
    now_ms: i64,
) -> Result<i64> {
    ensure!(
        tx.execute(
            "INSERT INTO events(run_id,revision,kind,payload_json,created_ms)
        SELECT run_id,revision,?2,?3,?4 FROM runs WHERE run_id=?1",
            params![run_id, kind, payload.to_string(), now_ms]
        )? == 1,
        "unknown run"
    );
    Ok(tx.last_insert_rowid())
}

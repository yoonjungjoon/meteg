use meteg_core::{EpochId, U63};
use serde::{Deserialize, Serialize};

/// The timing fields of the v1 Call response. UTC milliseconds remain
/// independent of the daemon epoch. A missing observation is explicit null.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallTiming {
    #[serde(deserialize_with = "Option::deserialize")]
    pub epoch_id: Option<EpochId>,
    pub queued_ms: U63,
    pub not_before_ms: U63,
    #[serde(deserialize_with = "Option::deserialize")]
    pub intent_ms: Option<U63>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub sent_ns: Option<U63>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub headers_ns: Option<U63>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub first_token_ns: Option<U63>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub ended_ns: Option<U63>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub ended_ms: Option<U63>,
}

impl CallTiming {
    /// Return an interval for an epoch-local overlap calculation only if
    /// both observations exist. Never manufacture an end from a restart.
    pub fn sent_interval(&self, epoch: &EpochId) -> Option<std::ops::Range<i64>> {
        let sent = self.sent_ns?.get();
        let ended = self.ended_ns?.get();
        (self.epoch_id.as_ref() == Some(epoch) && ended >= sent).then_some(sent..ended)
    }
}

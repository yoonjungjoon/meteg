use serde::{Deserialize, Serialize};

macro_rules! states {
    ($name:ident, $($item:ident),+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($item),+ }
    };
}
states!(
    RunState,
    Planning,
    Running,
    Integrating,
    Verifying,
    Blocked,
    Cancelling,
    Cancelled,
    Failed,
    Accepted
);
states!(
    TaskState, Waiting, Ready, Running, Submitted, Blocked, Cancelled, Failed
);
states!(
    AttemptState,
    Leased,
    Executing,
    Submitted,
    Failed,
    Cancelled,
    Unknown
);

impl RunState {
    pub fn cancellable(self) -> bool {
        matches!(
            self,
            Self::Planning | Self::Running | Self::Integrating | Self::Verifying | Self::Blocked
        )
    }
}

impl TaskState {
    pub fn cancellable(self) -> bool {
        matches!(
            self,
            Self::Waiting | Self::Ready | Self::Running | Self::Blocked
        )
    }
}

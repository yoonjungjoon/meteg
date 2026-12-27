use serde::{Deserialize, Serialize};
use std::fmt;

pub fn valid_id(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && text.as_bytes()[0].is_ascii_alphanumeric()
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn deserialize_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = String::deserialize(d)?;
    if valid_id(&value) {
        Ok(value)
    } else {
        Err(serde::de::Error::custom("invalid identifier"))
    }
}

macro_rules! ids {
    ($($id:ident),+) => {$(
        #[derive(Debug, Clone, Hash, PartialOrd, Ord, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $id(#[serde(deserialize_with="deserialize_id")] pub String);
        impl $id {
            pub fn as_str(&self) -> &str { &self.0 }
        }
        impl fmt::Display for $id {
            fn fmt(&self, f:&mut fmt::Formatter<'_>)->fmt::Result { f.write_str(&self.0) }
        }
        impl From<&str> for $id {
            fn from(s:&str) -> Self { Self(s.to_owned()) }
        }
        impl From<String> for $id {
            fn from(s:String) -> Self { Self(s) }
        }
    )+};
}
ids!(
    ProjectId,
    PolicyId,
    RunId,
    TaskId,
    AttemptId,
    SessionId,
    TurnId,
    CallId,
    CandidateId,
    EpochId,
    ArtifactId,
    CommandId,
    PrincipalId,
    CheckId
);

/// JSON represents every nonnegative SQLite integer with a canonical decimal string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct U63(i64);

impl U63 {
    pub fn get(self) -> i64 {
        self.0
    }
}
impl TryFrom<i64> for U63 {
    type Error = &'static str;
    fn try_from(v: i64) -> Result<Self, Self::Error> {
        if v < 0 {
            Err("negative U63")
        } else {
            Ok(Self(v))
        }
    }
}
impl TryFrom<String> for U63 {
    type Error = &'static str;
    fn try_from(v: String) -> Result<Self, Self::Error> {
        if v.len() > 19
            || (v.starts_with('0') && v.len() > 1)
            || !v.bytes().all(|b| b.is_ascii_digit())
        {
            return Err("expected unsigned canonical decimal string");
        }
        v.parse::<i64>().map(Self).map_err(|_| "invalid U63")
    }
}
impl From<U63> for String {
    fn from(v: U63) -> String {
        v.0.to_string()
    }
}

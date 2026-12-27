//! Wire contract shared by the HTTP adapter and the transactional command handler.
//! Read directly into the tagged variants so duplicate fields are never overwritten.
use meteg_core::*;
use serde::{Deserialize, Serialize, de::Error};

#[derive(Debug, Clone, Serialize)]
#[serde(transparent)]
pub struct Action(Operation);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    RetryTask {
        command_id: CommandId,
        expected_revision: U63,
        task_id: TaskId,
        #[serde(deserialize_with = "Option::deserialize")]
        expected_attempt_id: Option<AttemptId>,
        expected_generation: U63,
    },
    ProvideInput {
        command_id: CommandId,
        expected_revision: U63,
        input_id: ArtifactId,
        task_id: TaskId,
        text: String,
    },
    Approve(Review),
    Reject(Review),
}

// Missing and explicit null are different for the result and rejection fields.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub command_id: CommandId,
    pub expected_revision: U63,
    pub candidate_id: CandidateId,
    pub policy_id: PolicyId,
    pub manifest_digest: String,
    pub approval_round: U63,
    pub check_id: CheckId,
    pub generation: U63,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub head_sha: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub report_id: Option<ArtifactId>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<String>,
}

fn lower_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Review {
    fn valid(&self, reject: bool) -> bool {
        self.head_sha.is_some() != self.report_id.is_some()
            && self
                .head_sha
                .as_deref()
                .is_none_or(|s| matches!(s.len(), 40 | 64) && lower_hex(s))
            && self
                .manifest_digest
                .strip_prefix("sha256:")
                .is_some_and(|s| s.len() == 64 && lower_hex(s))
            && self.reason.is_some() == reject
            && self
                .reason
                .as_ref()
                .is_none_or(|r| !r.trim().is_empty() && r.chars().count() <= 2048)
    }
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let op = Operation::deserialize(d)?;
        let valid = match &op {
            Operation::RetryTask { .. } => true,
            Operation::ProvideInput { text, .. } => {
                !text.trim().is_empty() && text.chars().count() <= 16384
            }
            Operation::Approve(r) => r.valid(false),
            Operation::Reject(r) => r.valid(true),
        };
        if !valid {
            return Err(D::Error::custom("invalid action parameters"));
        }
        Ok(Self(op))
    }
}

impl Action {
    pub fn operation(&self) -> &Operation {
        &self.0
    }

    pub fn requires_review(&self) -> bool {
        matches!(self.0, Operation::Approve(_) | Operation::Reject(_))
    }

    pub fn identity(&self) -> (&CommandId, U63) {
        match &self.0 {
            Operation::RetryTask {
                command_id,
                expected_revision,
                ..
            }
            | Operation::ProvideInput {
                command_id,
                expected_revision,
                ..
            } => (command_id, *expected_revision),
            Operation::Approve(r) | Operation::Reject(r) => (&r.command_id, r.expected_revision),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn action_shape_is_closed_and_decimal_versions_are_exact() -> serde_json::Result<()> {
        let retry = r#"{"type":"retry_task","command_id":"r","task_id":"t","expected_revision":"9007199254740993","expected_generation":"0","expected_attempt_id":null}"#;
        let parsed: Action = serde_json::from_str(retry)?;
        assert!(!parsed.requires_review());
        assert_eq!(parsed.identity().1.get(), 9007199254740993);
        for bad in [
            retry.replace(r#","expected_attempt_id":null"#, ""),
            retry.replace(r#""0""#, "0"),
            retry.replace("null", r#"null,"expected_attempt_id":null"#),
            retry.replace("null", r#"null,"issuer_id":"actor""#),
        ] {
            assert!(serde_json::from_str::<Action>(&bad).is_err());
        }
        let approve = json!({
            "type":"approve","command_id":"a","expected_revision":"7","candidate_id":"c",
            "approval_round":"1","policy_id":"p","check_id":"k","generation":"1",
            "manifest_digest":format!("sha256:{}", "a".repeat(64)), "head_sha":"b".repeat(40)
        });
        let parsed: Action = serde_json::from_value(approve.clone())?;
        assert!(parsed.requires_review());
        assert_eq!(serde_json::to_value(parsed)?, approve);
        for (field, value) in [
            ("type", json!("reject")),
            ("reason", json!("unknown")),
            ("reason", json!(null)),
            ("report_id", json!("r")),
            ("report_id", json!(null)),
            ("issuer_id", json!("forged")),
            ("manifest_digest", json!("invalid")),
            ("head_sha", json!("B".repeat(40))),
        ] {
            let mut bad = approve.clone();
            bad[field] = value;
            assert!(serde_json::from_value::<Action>(bad).is_err(), "{field}");
        }
        Ok(())
    }
}

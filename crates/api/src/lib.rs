//! Meteg v1 wire contract and authenticated HTTP transport.
pub mod dto;

use meteg_core::{AttemptId, CommandId, TaskId, U63};
use meteg_runtime::{Cancel, CancelTarget, CreateRun, Response};
use serde::{
    Deserialize,
    de::{DeserializeOwned, Error},
};
use serde_json::Result;

fn object<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    // Serde's struct deserializer also accepts positional arrays.
    if body.iter().find(|c| !c.is_ascii_whitespace()) != Some(&b'{') {
        return Err(Error::custom("expected a JSON object"));
    }
    serde_json::from_slice(body)
}

pub fn parse_create(body: &[u8]) -> Result<CreateRun> {
    let request: CreateRun = object(body)?;
    if !request.valid_fields() {
        return Err(Error::custom("invalid run parameters"));
    }
    Ok(request)
}

#[derive(Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case", deny_unknown_fields)]
enum CancelWire {
    Run {
        command_id: CommandId,
        expected_revision: U63,
        r#type: String,
    },
    Task {
        command_id: CommandId,
        expected_revision: U63,
        r#type: String,
        task_id: TaskId,
        // Require the key even when the observed pointer is explicitly null.
        #[serde(deserialize_with = "Option::deserialize")]
        expected_attempt_id: Option<AttemptId>,
        expected_generation: U63,
    },
}

pub fn parse_cancel(body: &[u8]) -> Result<Cancel> {
    let (command_id, expected_revision, kind, target) = match object(body)? {
        CancelWire::Run {
            command_id,
            expected_revision,
            r#type,
        } => (command_id, expected_revision, r#type, CancelTarget::Run),
        CancelWire::Task {
            command_id,
            expected_revision,
            r#type,
            task_id,
            expected_attempt_id,
            expected_generation,
        } => (
            command_id,
            expected_revision,
            r#type,
            CancelTarget::Task {
                task_id,
                expected_attempt_id,
                expected_generation,
            },
        ),
    };
    if kind != "cancel" {
        return Err(Error::custom("expected cancel command"));
    }
    Ok(Cancel {
        command_id,
        expected_revision,
        target,
    })
}

/// Status and Location are transport metadata; the JSON body is only a receipt.
pub fn receipt_body(response: &Response) -> Result<Vec<u8>> {
    serde_json::to_vec(&response.receipt)
}

/// M3 can forward this response directly. There is no reservation and no
/// call ID when a new submission is rejected due to saturation.
pub fn queue_full_response(
    rejection: meteg_runtime::ports::QueueFull,
    request_id: &str,
) -> Result<http::Response<Vec<u8>>> {
    use meteg_runtime::ports::QueueFull;
    if !meteg_core::valid_id(request_id) {
        return Err(Error::custom("invalid request id"));
    }
    let body = serde_json::to_vec(&serde_json::json!({
        "type":"urn:meteg:problem:queue_full",
        "status":QueueFull::STATUS,
        "title":"모델 호출 대기열이 가득 찼습니다",
        "detail":"잠시 후 다시 요청하세요. 접수한 작업은 계속 진행됩니다.",
        "code":rejection.to_string(),
        "request_id":request_id,
        "retryable":true,
    }))?;
    http::Response::builder()
        .status(QueueFull::STATUS)
        .header(http::header::RETRY_AFTER, QueueFull::RETRY_AFTER_SECS)
        .header(http::header::CONTENT_TYPE, "application/problem+json")
        .body(body)
        .map_err(Error::custom)
}

pub use meteg_runtime::ports::CallTiming;

#[cfg(test)]
mod tests {
    use super::*;
    use meteg_core::{EpochId, RunState};
    use meteg_runtime::{Effect, Receipt};
    use serde_json::json;

    #[test]
    fn saturation_is_a_retryable_problem_with_a_delay() -> Result<()> {
        let response = queue_full_response(meteg_runtime::ports::QueueFull, "req-1")?;
        assert_eq!(response.status(), 503);
        assert_eq!(response.headers()["retry-after"], "1");
        assert_eq!(
            response.headers()["content-type"],
            "application/problem+json"
        );
        let problem: serde_json::Value = serde_json::from_slice(response.body())?;
        assert_eq!(problem["request_id"], "req-1");
        assert_eq!(problem["code"], "queue_full");
        assert_eq!(problem["retryable"], true);
        Ok(())
    }

    const CREATE: &str = r#"{
        "command_id":"cmd-100","project_id":"p-1","goal":"금액 0 누락 검사",
        "base_ref":"refs/heads/main","base_sha":"1111111111111111111111111111111111111111",
        "policy_id":"policy-4","budget_micro_usd":"2500000"
    }"#;
    const TASK: &str = r#"{"command_id":"cmd-102","type":"cancel","scope":"task","expected_revision":"3","task_id":"task-B","expected_attempt_id":null,"expected_generation":"1"}"#;

    #[test]
    fn create_and_receipt_round_trip_wire_values() -> Result<()> {
        let mut creation = parse_create(CREATE.as_bytes())?;
        assert_eq!(
            serde_json::to_value(&creation)?,
            serde_json::from_str::<serde_json::Value>(CREATE)?
        );
        creation.budget_micro_usd = U63::try_from(i64::MAX).unwrap();
        creation.deadline_ms = Some(U63::try_from(9_007_199_254_740_993).unwrap());
        assert_eq!(parse_create(&serde_json::to_vec(&creation)?)?, creation);
        let response = Response::from_receipt(
            202,
            Receipt {
                run_id: "run-42".into(),
                command_id: creation.command_id,
                revision: U63::try_from(1).unwrap(),
                state: RunState::Planning,
                effect: Effect::Created,
            },
        );
        assert_eq!(response.location.as_deref(), Some("/api/v1/runs/run-42"));
        let payload = receipt_body(&response)?;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&payload)?,
            json!({"command_id":"cmd-100","run_id":"run-42","revision":"1","state":"planning","effect":"created"})
        );
        assert_eq!(
            serde_json::from_slice::<Receipt>(&payload)?,
            response.receipt
        );
        Ok(())
    }

    #[test]
    fn strict_request_shape_and_canonical_decimal_strings() -> Result<()> {
        for prefix in [
            r#""extra":1,"#,
            r#""command_id":"cmd-100","#,
            r#""deadline_ms":null,"#,
        ] {
            assert!(
                parse_create(CREATE.replacen('{', &format!("{{{prefix}"), 1).as_bytes()).is_err()
            );
        }
        for bad in [
            r#""01""#,
            r#""+1""#,
            r#""-1""#,
            "1",
            "null",
            r#""9223372036854775808""#,
        ] {
            assert!(parse_create(CREATE.replace(r#""2500000""#, bad).as_bytes()).is_err());
        }
        let mut request: serde_json::Value = serde_json::from_str(CREATE)?;
        for (field, good, bad) in [
            ("goal", "가".repeat(16384), "가".repeat(16385)),
            ("base_ref", "x".repeat(512), "x".repeat(513)),
            ("base_sha", "a".repeat(64), "A".repeat(40)),
            ("project_id", "x".repeat(128), "../invalid".into()),
        ] {
            let valid = request[field].take();
            request[field] = good.into();
            parse_create(&serde_json::to_vec(&request)?)?;
            request[field] = bad.into();
            assert!(parse_create(&serde_json::to_vec(&request)?).is_err());
            request[field] = valid;
        }
        Ok(())
    }

    #[test]
    fn cancellation_is_scoped_and_requires_explicit_pointer() -> Result<()> {
        let run =
            br#"{"command_id":"cmd-101","type":"cancel","scope":"run","expected_revision":"3"}"#;
        assert_eq!(parse_cancel(run)?.target, CancelTarget::Run);
        assert!(matches!(
            parse_cancel(TASK.as_bytes())?.target,
            CancelTarget::Task {
                expected_attempt_id: None,
                ..
            }
        ));
        assert!(matches!(
            parse_cancel(TASK.replace("null", r#""a1""#).as_bytes())?.target,
            CancelTarget::Task {
                expected_attempt_id: Some(_),
                ..
            }
        ));
        for invalid in [
            TASK.replace(r#""expected_attempt_id":null,"#, ""),
            TASK.replace(r#""task""#, r#""run""#),
            TASK.replace("cancel", "retry_task"),
            TASK.replace("null", r#"null,"expected_attempt_id":null"#),
            TASK.replace("null", r#"null,"type":"cancel""#),
            TASK.replace("null", r#"null,"scope":"task""#),
            TASK.replace("null", r#"null,"extra":1"#),
        ] {
            assert!(parse_cancel(invalid.as_bytes()).is_err(), "{invalid}");
        }
        Ok(())
    }

    #[test]
    fn call_timing_is_exact_and_scoped_to_one_epoch() -> Result<()> {
        let wire = json!({
            "epoch_id":"epoch-3","queued_ms":"1798340400000","not_before_ms":"1798340401000",
            "intent_ms":"1798340401005","sent_ns":"9007199254740993",
            "headers_ns":"9007199254740994","first_token_ns":"9007199254740995",
            "ended_ns":null,"ended_ms":null
        });
        let epoch = EpochId::from("epoch-3");
        let mut timing: CallTiming = serde_json::from_value(wire.clone())?;
        assert_eq!(serde_json::to_value(&timing)?, wire);
        assert_eq!(timing.sent_interval(&epoch), None);
        timing.ended_ns = Some(U63::try_from(9_007_199_254_740_996).unwrap());
        assert_eq!(
            timing.sent_interval(&epoch),
            Some(9_007_199_254_740_993..9_007_199_254_740_996)
        );
        assert_eq!(timing.sent_interval(&EpochId::from("epoch-4")), None);
        let mut missing = wire;
        missing.as_object_mut().unwrap().remove("ended_ns");
        assert!(serde_json::from_value::<CallTiming>(missing).is_err());
        Ok(())
    }
}

pub mod auth;
mod events;
mod server;
use server::Fault;
pub use server::{Backend, Page, Replay, Write, router};

//! Freeze the timer only after the server and observer reach the required
//! stage. This keeps real TCP progress independent of Tokio's virtual time.
pub mod support {
    pub mod fixture;
    pub mod mock;
}

use anyhow::Result;
use meteg_inference::{HttpTransport, Timeouts, Transport};
use meteg_runtime::ports::{EndKind, Observation, QueuedCall, TurnRequest};
use std::{sync::Arc, time::Duration};
use support::{fixture::Fixture, mock::MockProvider};
use tokio::{sync::mpsc::unbounded_channel, time};
use tokio_util::sync::CancellationToken;

fn queued(id: &str, request: TurnRequest) -> QueuedCall {
    QueuedCall {
        id: id.into(),
        project_id: "transport".into(),
        request,
        try_no: 1,
        queued_ms: 1,
        not_before_ms: 1,
    }
}

#[tokio::test]
async fn first_token_idle_and_total_deadlines_drop_unfinished_bodies() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut mock = MockProvider::start().await;
    let mut turns = fixture.turns("transport", 3)?;
    for (reason, timeouts) in [
        ("first_token_timeout", Timeouts::default()),
        ("idle_timeout", Timeouts::default()),
        (
            "total_timeout",
            Timeouts {
                total: Duration::from_secs(10),
                ..Timeouts::default()
            },
        ),
    ] {
        let http = HttpTransport::new(&mock.url, timeouts)?;
        let call = queued(reason, turns.pop().unwrap());
        let (tx, mut rx) = unbounded_channel();
        let task = tokio::spawn(http.send_once(
            call,
            CancellationToken::new(),
            Arc::new(move |event| {
                tx.send(event)?;
                Ok(())
            }),
        ));
        let arrival = mock.recv().await;
        assert!(matches!(rx.recv().await, Some(Observation::Sent(_))));
        arrival.headers();
        assert!(matches!(
            rx.recv().await,
            Some(Observation::Headers { status: 200, .. })
        ));
        if reason == "idle_timeout" {
            arrival.first();
            assert!(matches!(rx.recv().await, Some(Observation::FirstToken(_))));
        }
        time::pause();
        time::advance(Duration::from_secs(if reason == "total_timeout" {
            11
        } else {
            31
        }))
        .await;
        let outcome = task.await?;
        time::resume();
        assert_eq!(outcome.reason.as_deref(), Some(reason));
        assert_eq!(outcome.kind, EndKind::Interrupted);
        assert!(!outcome.retryable);
        assert_eq!(outcome.usage, None);
        arrival.closed().await;
        assert_eq!(mock.active(), 0);
    }
    Ok(())
}

#[tokio::test]
async fn failed_observations_drop_the_body_and_do_not_retry() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut mock = MockProvider::start().await;
    let http = HttpTransport::new(&mock.url, Timeouts::default())?;
    let call = queued(
        "failed-observation",
        fixture.turns("transport", 1)?.pop().unwrap(),
    );
    let task = tokio::spawn(http.send_once(
        call,
        CancellationToken::new(),
        Arc::new(|event| {
            anyhow::ensure!(!matches!(event, Observation::FirstToken(_)), "write failed");
            Ok(())
        }),
    ));
    let arrival = mock.recv().await;
    arrival.headers();
    arrival.first();
    let outcome = task.await?;
    assert_eq!(outcome.reason.as_deref(), Some("observation_failed"));
    assert_eq!(outcome.kind, EndKind::Unknown);
    assert_eq!(outcome.status, Some(200));
    assert!(!outcome.retryable);
    assert_eq!(outcome.usage, None);
    arrival.closed().await;
    assert_eq!(mock.active(), 0);
    Ok(())
}

#[tokio::test]
async fn ambiguous_billing_and_authentication_failure_are_not_retried() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut mock = MockProvider::start().await;
    let http = HttpTransport::new(&mock.url, Timeouts::default())?;
    let mut turns = fixture.turns("transport", 2)?;
    for status in [503, 401] {
        let call = queued(&format!("http-{status}"), turns.pop().unwrap());
        let task =
            tokio::spawn(http.send_once(call, CancellationToken::new(), Arc::new(|_| Ok(()))));
        let arrival = mock.recv().await;
        if status == 503 {
            arrival.error_without_usage(status, None);
        } else {
            arrival.error(status, None);
        }
        let outcome = task.await?;
        assert_eq!(outcome.kind, EndKind::Failed);
        assert_eq!(outcome.status, Some(status));
        assert!(!outcome.retryable);
        assert_eq!(outcome.usage.is_none(), status == 503);
    }
    assert_eq!(mock.received(), ["http-503", "http-401"]);
    Ok(())
}

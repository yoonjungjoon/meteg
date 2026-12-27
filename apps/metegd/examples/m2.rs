//! Run with `mise exec -- cargo run --locked -p metegd --example m2`.
//! The loopback server holds every HTTP body after one token until released.
mod support;

use anyhow::{Context, Result, ensure};
use axum::{Json, Router, body::Body, extract::State, http::header, routing::post};
use meteg_inference::{Broker, BrokerConfig};
use meteg_runtime::ports::{Price, Route, TurnRequest};
use serde::Deserialize;
use std::{collections::HashMap, convert::Infallible, time::Duration};
use support::{EPOCH, Example, cancel_first, now, prepare};
use tokio::{net::TcpListener, sync::mpsc, time::timeout};
use tokio_stream::wrappers::UnboundedReceiverStream;

type Gate = mpsc::UnboundedSender<Result<&'static str, Infallible>>;
type Arrival = (String, Gate);

#[derive(Deserialize)]
struct MockRequest {
    call_id: String,
}

async fn model(
    State(arrivals): State<mpsc::UnboundedSender<Arrival>>,
    Json(body): Json<MockRequest>,
) -> impl axum::response::IntoResponse {
    let (gate, frames) = mpsc::unbounded_channel();
    let _ = gate.send(Ok("data: {\"token\":\"first\"}\n\n"));
    let _ = arrivals.send((body.call_id, gate));
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(UnboundedReceiverStream::new(frames)),
    )
}

fn submit(example: &Example, index: usize) -> Result<String> {
    let (lease, turn) = &example.turns[index];
    Ok(example
        .service
        .submit_model(TurnRequest {
            lease: lease.clone(),
            turn: turn.clone(),
            route: Route {
                provider: "mock".into(),
                account_key: "local".into(),
                model_group: "demo".into(),
                model: "stream".into(),
                price: Price {
                    version: "demo".into(),
                    input_micro_usd: 1,
                    output_micro_usd: 1,
                },
            },
            fallback: None,
            estimate_in: 10,
            max_output_tokens: 20,
            deadline_ms: now() + 60_000,
        })?
        .to_string())
}

async fn wait_for_tokens(
    example: &Example,
    broker: &Broker,
    count: i64,
    queued: usize,
) -> Result<()> {
    loop {
        let seen: i64 = example.db.read(|conn| {
            Ok(conn.query_row(
                "SELECT count(*) FROM calls WHERE first_token_ns IS NOT NULL",
                [],
                |row| row.get(0),
            )?)
        })?;
        if seen == count && broker.snapshot().queued == queued {
            return Ok(());
        }
        tokio::task::yield_now().await;
    }
}

async fn demonstrate(
    example: &Example,
    broker: &Broker,
    mut arrivals: mpsc::UnboundedReceiver<Arrival>,
) -> Result<()> {
    let first = submit(example, 0)?;
    for i in 1..16 {
        submit(example, i)?;
    }
    let mut open = HashMap::new();
    for _ in 0..16 {
        let (id, gate) = arrivals.recv().await.context("mock server closed")?;
        ensure!(open.insert(id, gate).is_none(), "duplicate HTTP request");
    }
    let next = submit(example, 16)?;
    wait_for_tokens(example, broker, 16, 1).await?;
    // Observing the hard limit while the peer holds all 16 bodies proves
    // the peak, independent of how fast the next response is released.
    let peak = broker.snapshot();
    ensure!(
        peak.sending == 16 && peak.streaming == 16 && peak.available == 0 && arrivals.is_empty()
    );
    println!(
        "Loopback HTTP with {} sending, {} streaming, {} queued",
        peak.sending, peak.streaming, peak.queued
    );

    example.service.cancel(
        &example.principal,
        &example.run,
        cancel_first(example)?,
        now(),
    )?;
    let cancelled = open.remove(&first).context("first task was not admitted")?;
    cancelled.closed().await;
    let (id, gate) = arrivals.recv().await.context("no replacement")?;
    ensure!(id == next, "unexpected replacement");
    open.insert(id, gate);
    wait_for_tokens(example, broker, 17, 0).await?;
    let resumed = broker.snapshot();
    ensure!(resumed.streaming == 16 && resumed.queued == 0);
    println!(
        "Cancelled task 1 and admitted request 17, {} streaming, {} queued",
        resumed.streaming, resumed.queued
    );

    for gate in open.into_values() {
        gate.send(Ok("data: {\"usage\":{\"input\":10,\"output\":1}}\n\n"))?;
        // Dropping the last sender emits HTTP EOF.
    }
    broker.wait_idle().await?;
    let done = broker.snapshot();
    ensure!(
        done.available == 16
            && done.queued == 0
            && done.sending == 0
            && done.streaming == 0
            && arrivals.is_empty()
    );
    let counts: (i64, i64, i64, i64) = example.db.read(|conn| {
        Ok(conn.query_row(
            "SELECT count(*), sum(state='succeeded'), sum(state='interrupted'), count(slot)
             FROM calls",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?)
    })?;
    ensure!(
        counts == (17, 16, 1, 0),
        "unexpected completion counts {counts:?}"
    );
    println!(
        "Peak HTTP overlap {}, {} completed, {} interrupted, {} permits free",
        peak.sending, counts.1, counts.2, done.available
    );
    Ok(())
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut example = prepare(temp.path())?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/model", listener.local_addr()?);
    let (sender, arrivals) = mpsc::unbounded_channel();
    let router = Router::new()
        .route("/model", post(model))
        .with_state(sender);
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let (service, broker) =
        metegd::attach_broker(example.service, EPOCH.into(), &url, BrokerConfig::default())?;
    example.service = service;
    let result = timeout(
        Duration::from_secs(25),
        demonstrate(&example, &broker, arrivals),
    )
    .await;
    broker.shutdown().await?;
    server.abort();
    example.service.store().maintain(EPOCH, now())?;
    example.service.store().stop_epoch(EPOCH, now())?;
    result.context("timed out waiting for HTTP stages")?
}

#[test]
fn cancellation_admits_the_waiter() -> Result<()> {
    main()
}

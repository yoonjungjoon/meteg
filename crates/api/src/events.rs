//! Subscribe before replay. A watch tick only invalidates the last read: the
//! database, never an in-memory queue, defines ordering and resume positions.
use crate::{
    Replay,
    dto::{Reset, ResetReason},
    server::Server,
};
use axum::response::{
    IntoResponse, Response,
    sse::{Event, KeepAlive, Sse},
};
use std::{convert::Infallible, sync::Arc, time::Duration};
use tokio::{sync::mpsc, time};
use tokio_stream::wrappers::ReceiverStream;

const PAGE: usize = 64;
type Output = mpsc::Sender<Result<Event, Infallible>>;

pub(crate) fn stream(app: Arc<Server>, token: String, after: i64) -> Response {
    let (out, rx) = mpsc::channel(PAGE * 2);
    let signal = app.backend.subscribe();
    tokio::spawn(async move {
        // Any failed read or serialization closes the connection. The client
        // resumes at the last event it applied, not the one last enqueued.
        let _ = produce(app, token, after, out, signal).await;
    });
    Sse::new(ReceiverStream::new(rx))
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keepalive"),
        )
        .into_response()
}

fn send(out: &Output, event: Event) -> bool {
    if out.capacity() <= 1 {
        let reset = Reset {
            reason: ResetReason::SlowConsumer,
        };
        let _ = out.try_send(Ok(Event::default()
            .event("reset_required")
            .json_data(reset)
            .unwrap()));
        return false;
    }
    out.try_send(Ok(event)).is_ok()
}

async fn produce(
    app: Arc<Server>,
    token: String,
    mut after: i64,
    out: Output,
    mut signal: tokio::sync::watch::Receiver<()>,
) -> anyhow::Result<()> {
    let mut next = time::Instant::now();
    loop {
        let access = app.sessions.get(&token, None)?;
        let meters = time::Instant::now() >= next;
        let backend = app.backend.clone();
        let (page, capacity) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            Ok((
                backend.replay(&access, after)?,
                meters.then(|| backend.capacity()).transpose()?,
            ))
        })
        .await??;
        app.sessions.get(&token, None)?;
        let changes = match page {
            Replay::Changes(changes) => changes,
            Replay::Reset(reset) => {
                send(
                    &out,
                    Event::default().event("reset_required").json_data(reset)?,
                );
                return Ok(());
            }
        };
        let more = changes.len() == PAGE;
        for change in changes {
            after = change.event_id.0.parse()?;
            let event = Event::default()
                .id(&change.event_id.0)
                .event("change")
                .json_data(change)?;
            if !send(&out, event) {
                return Ok(());
            }
        }
        if let Some(sample) = capacity {
            if !send(&out, Event::default().event("capacity").json_data(sample)?) {
                return Ok(());
            }
            next = time::Instant::now() + Duration::from_millis(500);
        }
        if !more {
            tokio::select! {
                _=out.closed()=>return Ok(()),
                changed=signal.changed()=>if changed.is_err(){return Ok(())},
                _=time::sleep_until(next)=>{}
            }
        }
    }
}

#[tokio::test]
async fn slow_consumer_gets_one_reset_instead_of_blocking_publisher() {
    let (out, rx) = mpsc::channel(3);
    for id in ["9007199254740993", "9007199254740996"] {
        assert!(send(&out, Event::default().event("change").id(id)));
    }
    assert!(!send(&out, Event::default().event("capacity")));
    drop(out);
    let body = Sse::new(ReceiverStream::new(rx))
        .into_response()
        .into_body();
    let bytes = axum::body::to_bytes(body, 1024).await.unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(text.contains("id: 9007199254740993"));
    assert!(text.contains("id: 9007199254740996"));
    assert!(text.ends_with("event: reset_required\ndata: {\"reason\":\"slow_consumer\"}\n\n"));
    assert_eq!(text.matches("id: ").count(), 2);
}

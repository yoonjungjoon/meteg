//! Loopback-only experiment. Drive HTTP body completion via a channel, never a sleep.
use axum::{Router, body::Body, extract::State, http::StatusCode, routing::post};
use std::{convert::Infallible, future::poll_fn, sync::Arc, task::Poll, time::Duration};
use tokio::{
    net::TcpListener,
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    time::timeout,
};
use tokio_stream::wrappers::UnboundedReceiverStream;

const LIMIT: usize = 16;
type BodyControl = mpsc::UnboundedSender<Result<&'static str, Infallible>>;

async fn mock_model(State(opened): State<mpsc::UnboundedSender<BodyControl>>) -> Body {
    let (body, chunks) = mpsc::unbounded_channel();
    body.send(Ok("a")).unwrap();
    opened.send(body).unwrap();
    Body::from_stream(UnboundedReceiverStream::new(chunks))
}

// The response and its permit share a lifetime even after headers have arrived.
struct Call {
    response: reqwest::Response,
    _permit: OwnedSemaphorePermit,
}

async fn open(http: &reqwest::Client, url: &str, slots: &Arc<Semaphore>) -> reqwest::Result<Call> {
    let permit = slots.clone().acquire_owned().await.unwrap();
    let mut response = http.post(url).send().await?.error_for_status()?;
    assert_eq!(response.chunk().await?.unwrap().as_ref(), b"a");
    Ok(Call {
        response,
        _permit: permit,
    })
}

async fn finish(call: Call, body: BodyControl) {
    body.send(Ok("b")).unwrap();
    drop(body); // EOF
    assert_eq!(call.response.bytes().await.unwrap().as_ref(), b"b");
    // call._permit is dropped here, after the response was drained.
}

#[derive(Clone, Copy)]
enum Release {
    Complete,
    Cancel,
}

async fn exercise(release: Release) {
    let (opened, mut arrivals) = mpsc::unbounded_channel();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/model", post(mock_model))
        .route("/limited", post(|| async { StatusCode::TOO_MANY_REQUESTS }))
        .with_state(opened);
    let host = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{base}/model");
    let slots = Arc::new(Semaphore::new(LIMIT));

    // Each call has already received a byte. No server body can end on its own.
    let mut active = Vec::new();
    for _ in 0..LIMIT {
        let call = open(&http, &url, &slots).await.unwrap();
        let body = arrivals.recv().await.unwrap();
        active.push((call, body));
    }
    assert!(active.iter().all(|(_, body)| !body.is_closed()));
    assert_eq!(slots.available_permits(), 0);

    // Poll the actual 17th call once to enqueue its acquire and keep the same future.
    let next = open(&http, &url, &slots);
    tokio::pin!(next);
    poll_fn(|cx| {
        assert!(next.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    assert!(matches!(
        arrivals.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));

    let (call, body) = active.pop().unwrap();
    match release {
        Release::Complete => finish(call, body).await,
        Release::Cancel => {
            drop(call);
            // Local cancellation and the peer seeing the disconnect are distinct events.
            body.closed().await;
        }
    }

    // Tokio's FIFO semaphore has assigned the returned permit to the pending acquire.
    assert_eq!(slots.available_permits(), 0);
    let admitted = next.await.unwrap();
    active.push((admitted, arrivals.recv().await.unwrap()));
    assert_eq!(active.len(), LIMIT);
    assert!(active.iter().all(|(_, body)| !body.is_closed()));
    assert_eq!(slots.available_permits(), 0);

    // With 15 calls still streaming, exercise the early return on a real HTTP 429.
    let (call, body) = active.pop().unwrap();
    finish(call, body).await;
    assert_eq!(slots.available_permits(), 1);
    let error = open(&http, &format!("{base}/limited"), &slots)
        .await
        .err()
        .expect("429");
    assert_eq!(error.status(), Some(StatusCode::TOO_MANY_REQUESTS));
    assert_eq!(slots.available_permits(), 1);

    for (call, body) in active {
        finish(call, body).await;
    }
    assert!(arrivals.is_empty());
    assert_eq!(slots.available_permits(), LIMIT);
    host.abort();
    assert!(host.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn completion_admits_waiter_and_429_returns_slot() {
    timeout(Duration::from_secs(10), exercise(Release::Complete))
        .await
        .unwrap();
}

#[tokio::test]
async fn cancellation_admits_waiter_and_429_returns_slot() {
    timeout(Duration::from_secs(10), exercise(Release::Cancel))
        .await
        .unwrap();
}

//! Local-only HTTP concurrency probe. No model, provider, or credentials.
use axum::{Router, body::Body, extract::State, routing::post};
use std::{
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{
    sync::Semaphore,
    task::JoinSet,
    time::{sleep, timeout},
};
use tokio_stream::{self as stream, StreamExt};

#[derive(Default)]
struct Gauge {
    active: AtomicUsize,
    peak: AtomicUsize,
}

struct Active(Arc<Gauge>);

impl Gauge {
    fn enter(self: &Arc<Self>) -> Active {
        let active = self.active.fetch_add(1, SeqCst) + 1;
        self.peak.fetch_max(active, SeqCst);
        Active(self.clone())
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, SeqCst);
    }
}

async fn mock_model(State(server): State<Arc<Gauge>>) -> Body {
    let active = server.enter();
    let first = stream::once(Ok::<_, Infallible>("start\n"));
    // Return the headers and the first chunk immediately, then keep the body open.
    let last = stream::iter([active]).then(|active| async move {
        sleep(Duration::from_millis(100)).await;
        drop(active);
        Ok("done\n")
    });
    Body::from_stream(first.chain(last))
}

async fn trial(limit: usize) {
    let server = Arc::new(Gauge::default());
    let client = Arc::new(Gauge::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mock", listener.local_addr().unwrap());
    let service = Router::new()
        .route("/mock", post(mock_model))
        .with_state(server.clone());
    let host = tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let slots = Arc::new(Semaphore::new(limit));
    let mut jobs = JoinSet::new();
    const REQUESTS: usize = 32;
    for n in 0..REQUESTS {
        let (http, url, slots, client) = (http.clone(), url.clone(), slots.clone(), client.clone());
        jobs.spawn(async move {
            let _permit = slots.acquire_owned().await.unwrap();
            let _active = client.enter();
            let response = http
                .post(url)
                .body(n.to_string())
                .send()
                .await?
                .error_for_status()?;
            // Keep the permit until the entire body has arrived.
            let content = response.bytes().await?;
            assert_eq!(content.as_ref(), b"start\ndone\n");
            Ok::<_, reqwest::Error>(())
        });
    }
    let mut completed = 0;
    while let Some(job) = jobs.join_next().await {
        job.unwrap().unwrap();
        completed += 1;
    }
    host.abort();
    let client_peak = client.peak.load(SeqCst);
    let server_peak = server.peak.load(SeqCst);
    println!(
        "limit={limit}  completed={completed}  client_peak={client_peak}  server_peak={server_peak}"
    );
    assert_eq!(completed, REQUESTS);
    assert_eq!(client.active.load(SeqCst), 0);
    assert_eq!(server.active.load(SeqCst), 0);
    assert_eq!(slots.available_permits(), limit);
    assert!(client_peak <= limit && server_peak <= limit);
}

#[tokio::main(worker_threads = 2)]
async fn main() {
    for limit in [1, 4, 16] {
        timeout(Duration::from_secs(20), trial(limit))
            .await
            .expect("local request timed out");
    }
}

//! Interactive loopback provider for the M3 two-window exercise. Run it in a
//! separate terminal. No API endpoint on the daemon controls these gates.
use anyhow::Result;
use axum::{Router, body::Body, extract::State, response::IntoResponse, routing::post};
use std::{
    convert::Infallible,
    io::{self, BufRead},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, watch},
};
use tokio_stream::wrappers::ReceiverStream;

#[derive(Clone)]
struct Mock {
    released: watch::Sender<()>,
    received: Arc<AtomicUsize>,
}

async fn model(State(mock): State<Mock>) -> impl IntoResponse {
    let mut released = mock.released.subscribe();
    let id = mock.received.fetch_add(1, Ordering::SeqCst) + 1;
    println!("{} received #{id}", meteg_api::auth::now());
    let (tx, rx) = mpsc::channel::<Result<&str, Infallible>>(2);
    tokio::spawn(async move {
        let _ = tx.send(Ok("data: {\"token\":\"first\"}\n\n")).await;
        loop {
            tokio::select! {
                _=released.changed()=>{
                    let _=tx.send(Ok("data: {\"usage\":{\"input\":10,\"output\":1}}\n\n")).await;
                    break;
                }
                _=tx.closed()=>break,
                _=tokio::time::sleep(Duration::from_secs(10))=>{
                    if tx.send(Ok(": hold\n\n")).await.is_err(){break}
                }
            }
        }
        println!("{} closed #{id}", meteg_api::auth::now());
    });
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(ReceiverStream::new(rx)),
    )
}

#[tokio::main]
async fn main() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let state = Mock {
        released: watch::channel(()).0,
        received: Arc::default(),
    };
    let router = Router::new()
        .route("/model", post(model))
        .with_state(state.clone());
    println!("http://{}/model", listener.local_addr()?);
    println!("Press Enter to finish all currently open responses. Ctrl+C stops the mock.");
    tokio::spawn(async move { axum::serve(listener, router).await });
    for line in io::stdin().lock().lines() {
        line?;
        let _ = state.released.send(());
    }
    Ok(())
}

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::sse::{Event, Sse},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use tokio::sync::watch;
use tokio_stream::{Stream, StreamExt, wrappers::WatchStream};
use tower_http::services::ServeDir;
use ts_rs::TS;

#[derive(Clone, Serialize, TS, Debug)]
struct Candidate {
    id: String,
    revision: u32,
    approved: bool,
}

#[derive(Deserialize, TS)]
struct Approve {
    id: String,
    expected_revision: u32,
}

type Shared = watch::Sender<Candidate>;

async fn events(State(state): State<Shared>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let updates = WatchStream::new(state.subscribe()).map(|item| {
        Ok(Event::default()
            .id(item.revision.to_string())
            .json_data(item)
            .unwrap())
    });
    Sse::new(updates)
}

async fn approve(State(state): State<Shared>, Json(input): Json<Approve>) -> StatusCode {
    let changed = state.send_if_modified(|item| {
        if item.approved || input.id != item.id || input.expected_revision != item.revision {
            return false;
        }
        item.revision += 1;
        item.approved = true;
        true
    });
    let result = if changed {
        StatusCode::OK
    } else {
        StatusCode::CONFLICT
    };
    println!(
        "approval {result}, subscribers = {}, state = {:?}",
        state.receiver_count(),
        state.borrow()
    );
    result
}

#[tokio::main]
async fn main() {
    if std::env::args().nth(1).as_deref() == Some("types") {
        let config = ts_rs::Config::default();
        println!(
            "export {}\nexport {}",
            Candidate::decl(&config),
            Approve::decl(&config)
        );
        return;
    }
    let state = watch::Sender::new(Candidate {
        id: "test-v1".to_string(),
        revision: 1,
        approved: false,
    });
    let api = Router::new()
        .route("/api/approve", post(approve))
        .route("/api/events", get(events))
        .fallback_service(ServeDir::new("dist"))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    println!("http://{}", listener.local_addr().unwrap());
    axum::serve(listener, api).await.unwrap();
}

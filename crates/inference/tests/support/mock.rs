//! A loopback HTTP server whose response stages are driven by the test.
//! Holding an Arrival keeps its response open until a frame or cancellation.
use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{Response, StatusCode},
    routing::post,
    serve::ListenerExt,
};
use serde_json::{Value, json};
use std::{
    io,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    task::JoinHandle,
    time::timeout,
};
use tokio_stream::Stream;

const WATCHDOG: Duration = Duration::from_secs(15);

pub struct MockProvider {
    pub url: String,
    arrivals: UnboundedReceiver<Arrival>,
    stats: Arc<Stats>,
    host: JoinHandle<()>,
}

#[derive(Default)]
struct Stats {
    received: Mutex<Vec<String>>,
    active: AtomicUsize,
    peak: AtomicUsize,
}

impl MockProvider {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/model", listener.local_addr().unwrap());
        let (opened, arrivals) = unbounded_channel();
        let stats = Arc::new(Stats::default());
        let server = Router::new()
            .route("/model", post(receive))
            .with_state(Server {
                opened,
                stats: stats.clone(),
            });
        // Deliver separately gated headers and SSE frames promptly on loopback.
        let listener = listener.tap_io(|tcp| tcp.set_nodelay(true).unwrap());
        let host = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        Self {
            url,
            arrivals,
            stats,
            host,
        }
    }

    pub async fn recv(&mut self) -> Arrival {
        timeout(WATCHDOG, self.arrivals.recv())
            .await
            .expect("no request reached the mock provider")
            .expect("mock provider closed")
    }

    pub fn try_recv(&mut self) -> Option<Arrival> {
        self.arrivals.try_recv().ok()
    }

    pub fn received(&self) -> Vec<String> {
        self.stats.received.lock().unwrap().clone()
    }

    pub fn active(&self) -> usize {
        self.stats.active.load(Ordering::SeqCst)
    }

    pub fn peak(&self) -> usize {
        self.stats.peak.load(Ordering::SeqCst)
    }
}

impl Drop for MockProvider {
    fn drop(&mut self) {
        self.host.abort();
    }
}

enum Frame {
    Headers {
        status: u16,
        retry_after: Option<u64>,
        unbilled: bool,
    },
    Data(Vec<u8>),
    Broken,
    End,
}

pub struct Arrival {
    pub call_id: String,
    pub model: String,
    frames: UnboundedSender<Frame>,
}

impl Arrival {
    fn send(&self, frame: Frame) {
        self.frames
            .send(frame)
            .expect("client already disconnected");
    }

    pub fn headers(&self) {
        self.send(Frame::Headers {
            status: 200,
            retry_after: None,
            unbilled: false,
        });
    }

    pub fn first(&self) {
        self.raw("data: {\"token\":\"first\"}\n\n");
    }

    pub fn bytes(&self, data: Vec<u8>) {
        self.send(Frame::Data(data));
    }

    pub fn raw(&self, text: &str) {
        self.bytes(text.as_bytes().to_vec());
    }

    pub fn finish(&self, input: u32, output: u32) {
        let event = json!({"usage": {"input": input, "output": output}});
        self.raw(&format!("data: {event}\n\n"));
        self.eof();
    }

    pub fn eof(&self) {
        self.send(Frame::End);
    }

    pub fn broken(&self) {
        self.send(Frame::Broken);
    }

    /// A known rejection with an explicit guarantee of zero charge.
    pub fn error(&self, status: u16, retry_after: Option<u64>) {
        self.send(Frame::Headers {
            status,
            retry_after,
            unbilled: true,
        });
    }

    pub fn error_without_usage(&self, status: u16, retry_after: Option<u64>) {
        self.send(Frame::Headers {
            status,
            retry_after,
            unbilled: false,
        });
    }

    /// Local client cleanup can precede the peer observing a disconnect.
    pub async fn closed(&self) {
        timeout(WATCHDOG, self.frames.closed())
            .await
            .expect("server still has an open response");
    }
}

#[derive(Clone)]
struct Server {
    opened: UnboundedSender<Arrival>,
    stats: Arc<Stats>,
}

// This guard spans both the header gate and the actual HTTP response body.
// Decrement before dropping the receiver so closed() observes final counts.
struct ResponseStream {
    frames: UnboundedReceiver<Frame>,
    stats: Arc<Stats>,
}

impl Drop for ResponseStream {
    fn drop(&mut self) {
        self.stats.active.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Stream for ResponseStream {
    type Item = io::Result<Vec<u8>>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.frames.poll_recv(cx).map(|frame| match frame {
            Some(Frame::Data(data)) => Some(Ok(data)),
            Some(Frame::Broken) => Some(Err(io::Error::other("injected stream failure"))),
            Some(Frame::Headers { .. }) => panic!("headers sent twice"),
            Some(Frame::End) | None => None,
        })
    }
}

async fn receive(State(server): State<Server>, Json(body): Json<Value>) -> Response<Body> {
    let call_id = body["call_id"].as_str().unwrap().to_owned();
    let model = body["model"].as_str().unwrap().to_owned();
    let (tx, rx) = unbounded_channel();
    server.stats.received.lock().unwrap().push(call_id.clone());
    let active = server.stats.active.fetch_add(1, Ordering::SeqCst) + 1;
    server.stats.peak.fetch_max(active, Ordering::SeqCst);
    let mut stream = ResponseStream {
        frames: rx,
        stats: server.stats,
    };
    let response = Response::builder().header("x-request-id", format!("mock-{call_id}"));
    let _ = server.opened.send(Arrival {
        call_id,
        model,
        frames: tx,
    });
    let Some(Frame::Headers {
        status,
        retry_after,
        unbilled,
    }) = stream.frames.recv().await
    else {
        return response
            .status(StatusCode::BAD_GATEWAY)
            .body(Body::empty())
            .unwrap();
    };

    let mut response = response.status(status);
    if let Some(seconds) = retry_after {
        response = response.header("retry-after", seconds);
    }
    if unbilled {
        response = response.header("x-meteg-unbilled", "true");
    }
    if (300..400).contains(&status) {
        response = response.header("location", "/model");
    }
    if status == 200 {
        response
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(stream))
            .unwrap()
    } else {
        response.body(Body::empty()).unwrap()
    }
}

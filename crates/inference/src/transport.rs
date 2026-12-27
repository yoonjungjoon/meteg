//! One HTTP attempt. Scheduling, permits, durable completion and retries belong
//! to the broker. This M2 adapter accepts only the loopback mock protocol.
use std::{
    convert::Infallible,
    future::Future,
    net::IpAddr,
    pin::Pin,
    sync::Arc,
    time::{Duration, SystemTime},
};

use anyhow::{Result, ensure};
use meteg_runtime::ports::{EndKind, Observation, QueuedCall, Usage, monotonic_ns};
use reqwest::{Body, Client, Response, Url, header};
use serde::Deserialize;
use serde_json::json;
use tokio::{
    sync::oneshot,
    time::{Instant, sleep, timeout_at},
};
use tokio_util::sync::CancellationToken;

pub type Observer = Arc<dyn Fn(Observation) -> Result<()> + Send + Sync>;

pub trait Transport: Send + Sync + 'static {
    fn send_once(
        &self,
        call: QueuedCall,
        cancel: CancellationToken,
        observer: Observer,
    ) -> Pin<Box<dyn Future<Output = Outcome> + Send + 'static>>;
}

#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    pub connect: Duration,
    pub headers: Duration,
    pub first_token: Duration,
    pub idle: Duration,
    pub total: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            headers: Duration::from_secs(15),
            first_token: Duration::from_secs(30),
            idle: Duration::from_secs(30),
            total: Duration::from_secs(180),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Outcome {
    pub kind: EndKind,
    pub reason: Option<String>,
    pub status: Option<u16>,
    pub usage: Option<Usage>,
    /// Minimum additional wait in milliseconds, not an absolute timestamp.
    pub retry_after_ms: Option<i64>,
    pub retryable: bool,
}

impl Outcome {
    fn failure(kind: EndKind, reason: &str) -> Self {
        Self {
            kind,
            reason: Some(reason.into()),
            status: None,
            usage: None,
            retry_after_ms: None,
            retryable: false,
        }
    }

    fn interrupted(reason: &str) -> Self {
        Self::failure(EndKind::Interrupted, reason)
    }

    fn observation_failed(_: anyhow::Error) -> Self {
        Self::failure(EndKind::Unknown, "observation_failed")
    }

    fn rejected(response: &Response) -> Self {
        let status = response.status().as_u16();
        // Only the trusted mock endpoint can explicitly confirm zero usage.
        // A failed status on its own says nothing about provider billing.
        let unbilled = response
            .headers()
            .get("x-meteg-unbilled")
            .is_some_and(|v| v == "true");
        let retry_after_ms = response
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|h| h.to_str().ok())
            .and_then(|s| retry_after(s, SystemTime::now()));
        Self {
            kind: EndKind::Failed,
            reason: Some(format!("http_{status}")),
            status: Some(status),
            usage: unbilled.then_some(Usage {
                input: 0,
                output: 0,
            }),
            retry_after_ms,
            retryable: unbilled && matches!(status, 429 | 500 | 502 | 503 | 504),
        }
    }
}

fn retry_after(text: &str, now: SystemTime) -> Option<i64> {
    let text = text.trim();
    if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Some(text.parse::<i64>().unwrap_or(i64::MAX).saturating_mul(1000));
    }
    let date = httpdate::parse_http_date(text).ok()?;
    let wait = date.duration_since(now).unwrap_or_default();
    Some(
        wait.as_nanos()
            .div_ceil(1_000_000)
            .try_into()
            .unwrap_or(i64::MAX),
    )
}

#[derive(Clone)]
pub struct HttpTransport {
    url: Url,
    client: Client,
    timeouts: Timeouts,
}

impl HttpTransport {
    pub fn new(url: &str, timeouts: Timeouts) -> Result<Self> {
        let url = Url::parse(url)?;
        let host = url.host_str().unwrap_or("").trim_matches(['[', ']']);
        ensure!(
            url.scheme() == "http"
                && host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "expected a plain HTTP loopback IP endpoint"
        );
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(timeouts.connect)
            .build()?;
        Ok(Self {
            url,
            client,
            timeouts,
        })
    }

    async fn exchange(
        &self,
        call: QueuedCall,
        observer: &Observer,
        status: &mut Option<u16>,
    ) -> Result<Usage, Outcome> {
        let request = call.request;
        let payload = json!({
            "call_id": call.id,
            "model": request.route.model,
            "context_id": request.turn.context_id,
            "max_output_tokens": request.max_output_tokens,
        })
        .to_string();

        // A commit of the send intent is not a transmission. Observe the
        // HTTP client's first poll of our one-shot body after connection, and
        // start the header timer there. The peer records receipt independently.
        let (notify, mut sent) = oneshot::channel();
        let stream = tokio_stream::iter(std::iter::once_with(move || {
            let _ = notify.send((monotonic_ns(), Instant::now()));
            Ok::<_, Infallible>(payload)
        }));
        let send = self
            .client
            .post(self.url.clone())
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "text/event-stream")
            .body(Body::wrap_stream(stream))
            .send();
        tokio::pin!(send);
        let response = tokio::select! {
            biased;
            Ok((ns, start)) = &mut sent => {
                observer(Observation::Sent(ns)).map_err(Outcome::observation_failed)?;
                timeout_at(start + self.timeouts.headers, send).await
                    .map_err(|_| Outcome::interrupted("headers_timeout"))?
            }
            result = &mut send => {
                // A fast response may complete during the same poll as send.
                if let Ok((ns, _)) = sent.try_recv() {
                    observer(Observation::Sent(ns)).map_err(Outcome::observation_failed)?;
                }
                result
            }
        }
        .map_err(|err| {
            let reason = if err.is_connect() && err.is_timeout() {
                "connect_timeout"
            } else if err.is_connect() {
                "connect_error"
            } else {
                "transport_error"
            };
            Outcome::failure(EndKind::Unknown, reason)
        })?;

        let received = Instant::now();
        let code = response.status().as_u16();
        *status = Some(code);
        let request_id = response
            .headers()
            .get("x-request-id")
            .and_then(|h| h.to_str().ok())
            .filter(|id| meteg_core::valid_id(id))
            .map(str::to_owned);
        observer(Observation::Headers {
            ns: monotonic_ns(),
            status: code,
            request_id,
        })
        .map_err(Outcome::observation_failed)?;
        if !response.status().is_success() {
            return Err(Outcome::rejected(&response));
        }
        let is_sse = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.split(';').next())
            .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/event-stream"));
        if !is_sse {
            return Err(Outcome::interrupted("unexpected_content_type"));
        }
        self.drain(response, received, observer).await
    }

    async fn drain(
        &self,
        mut response: Response,
        received: Instant,
        observer: &Observer,
    ) -> Result<Usage, Outcome> {
        let mut events = Events::default();
        let mut deadline = received + self.timeouts.first_token;
        loop {
            let chunk = timeout_at(deadline, response.chunk())
                .await
                .map_err(|_| {
                    Outcome::interrupted(if events.seen_token {
                        "idle_timeout"
                    } else {
                        "first_token_timeout"
                    })
                })?
                .map_err(|_| Outcome::interrupted("stream_error"))?;
            let Some(bytes) = chunk else {
                // A final event without EOF still owns the response body.
                return events.finish();
            };
            events.push(&bytes, observer)?;
            if events.seen_token {
                deadline = Instant::now() + self.timeouts.idle;
            }
        }
    }
}

impl Transport for HttpTransport {
    fn send_once(
        &self,
        call: QueuedCall,
        cancel: CancellationToken,
        observer: Observer,
    ) -> Pin<Box<dyn Future<Output = Outcome> + Send + 'static>> {
        let transport = self.clone();
        Box::pin(async move {
            let mut status = None;
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(Outcome::interrupted("cancelled")),
                _ = sleep(transport.timeouts.total) => Err(Outcome::interrupted("total_timeout")),
                result = transport.exchange(call, &observer, &mut status) => result,
            };
            // The exchange future, including any unread Response, has been
            // dropped before the supervisor receives the result.
            match result {
                Ok(usage) => Outcome {
                    kind: EndKind::Succeeded,
                    reason: None,
                    status,
                    usage: Some(usage),
                    retry_after_ms: None,
                    retryable: false,
                },
                Err(outcome) => Outcome { status, ..outcome },
            }
        })
    }
}

// The mock speaks a small SSE dialect: one or more token events, then
// exactly one usage event. No partial token stream becomes a tool input.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Event {
    Token { token: String },
    Final { usage: Usage },
}

#[derive(Default)]
struct Events {
    line: Vec<u8>,
    data: Vec<u8>,
    skip_lf: bool,
    seen_token: bool,
    usage: Option<Usage>,
}

impl Events {
    fn push(&mut self, bytes: &[u8], observer: &Observer) -> Result<(), Outcome> {
        const MAX_EVENT: usize = 64 * 1024;
        for &byte in bytes {
            if std::mem::take(&mut self.skip_lf) && byte == b'\n' {
                continue;
            }
            if matches!(byte, b'\r' | b'\n') {
                self.skip_lf = byte == b'\r';
                self.line_end(observer)?;
                self.line.clear();
            } else if self.line.len() + self.data.len() >= MAX_EVENT {
                return Err(Outcome::interrupted("event_too_large"));
            } else {
                self.line.push(byte);
            }
        }
        Ok(())
    }

    fn line_end(&mut self, observer: &Observer) -> Result<(), Outcome> {
        if !self.line.is_empty() {
            if let Some(data) = self.line.strip_prefix(b"data:") {
                self.data
                    .extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
                self.data.push(b'\n');
            } else if !self.line.starts_with(b":") {
                return Err(Outcome::interrupted("invalid_event"));
            }
        } else if !self.data.is_empty() {
            if self.usage.is_some() {
                return Err(Outcome::interrupted("invalid_event"));
            }
            let event = serde_json::from_slice(&self.data)
                .map_err(|_| Outcome::interrupted("invalid_event"))?;
            self.data.clear();
            match event {
                Event::Token { token } if !token.is_empty() => {
                    if !self.seen_token {
                        self.seen_token = true;
                        observer(Observation::FirstToken(monotonic_ns()))
                            .map_err(Outcome::observation_failed)?;
                    }
                }
                Event::Final { usage } if self.seen_token => self.usage = Some(usage),
                _ => return Err(Outcome::interrupted("invalid_event")),
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<Usage, Outcome> {
        self.usage
            .filter(|_| self.data.is_empty() && self.line.is_empty())
            .ok_or_else(|| Outcome::interrupted("unexpected_eof"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn retry_after_may_be_seconds_or_an_absolute_date() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_nanos(999_999);
        assert_eq!(retry_after("2", now), Some(2000));
        assert_eq!(
            retry_after("Thu, 01 Jan 1970 00:00:03 GMT", now),
            Some(3000)
        );
        assert_eq!(retry_after("Thu, 01 Jan 1970 00:00:00 GMT", now), Some(0));
        assert_eq!(retry_after("-1", now), None);
        assert_eq!(retry_after("99999999999999999999", now), Some(i64::MAX));
    }

    #[test]
    fn mock_endpoint_disallows_dns_remote_hosts_and_credentials() {
        for url in [
            "http://localhost/model",
            "https://127.0.0.1/",
            "http://192.0.2.1/",
            "http://user:secret@127.0.0.1/",
            "http://[::1]/?key=value",
        ] {
            assert!(HttpTransport::new(url, Timeouts::default()).is_err());
        }
    }

    #[test]
    fn event_boundaries_are_independent_of_http_and_utf8_boundaries() {
        let count = Arc::new(AtomicUsize::new(0));
        let observed = count.clone();
        let observer: Observer = Arc::new(move |o| {
            assert!(matches!(o, Observation::FirstToken(_)));
            observed.fetch_add(1, Ordering::Relaxed);
            Ok(())
        });
        let stream = concat!(
            ": heartbeat\r\n\r\n",
            "data: {\"token\":\r\ndata: \"안녕\"}\r\n\r\n",
            "data:{\"token\":\"second\"}\n\n",
            "data:{\"usage\":{\"input\":42,\"output\":2}}\n\n"
        );
        for step in [1, 3, 8, stream.len()] {
            let mut events = Events::default();
            for chunk in stream.as_bytes().chunks(step) {
                events.push(chunk, &observer).unwrap();
            }
            assert_eq!(
                events.finish().unwrap(),
                Usage {
                    input: 42,
                    output: 2
                }
            );
            assert_eq!(count.swap(0, Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn partial_invalid_or_repeated_final_events_never_complete() {
        let observer: Observer = Arc::new(|_| Ok(()));
        let token = "data: {\"token\":\"a\"}\n\n";
        let usage = "data: {\"usage\":{\"input\":1,\"output\":2}}\n\n";
        for data in [
            token.into(),
            usage.into(),
            format!("{token}{usage}{usage}"),
            format!("{token}{usage}{token}"),
            format!("{token}{usage}data: "),
            format!("{token}data: {{\"tool\":\"foo\"}}\n\n"),
            format!("{token}data: {{broken\n\n"),
            "x".repeat(65_537),
        ] {
            let mut events = Events::default();
            let result = events
                .push(data.as_bytes(), &observer)
                .and_then(|()| events.finish());
            assert_eq!(result.unwrap_err().kind, EndKind::Interrupted);
        }
    }
}

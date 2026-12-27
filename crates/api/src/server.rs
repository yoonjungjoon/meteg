//! Axum is an adapter. The executable supplies the coordinator, store and live meters.
use crate::{
    auth::{self, Access, Sessions},
    dto, events, object, parse_cancel, parse_create,
};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Query, Request, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{Html, IntoResponse, Response},
};
use meteg_core::{RunId, U63, valid_id};
use meteg_runtime::{Action, Cancel, CreateRun, Rejection};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::watch;

#[derive(Debug)]
pub(crate) struct Fault(pub u16, pub &'static str);

const INVALID: Fault = Fault(422, "validation_failed");
const MISSING: Fault = Fault(404, "not_found");
const INTERNAL: Fault = Fault(500, "internal_error");
pub(crate) const CURSOR: Fault = Fault(400, "invalid_cursor");

pub enum Write {
    Create(CreateRun),
    Cancel(RunId, Cancel),
    Action(RunId, Action),
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filters {
    pub state: Option<String>,
    pub project_id: Option<String>,
    pub cursor: Option<String>,
    pub after: Option<String>,
    pub limit: Option<usize>,
}

pub struct Page {
    pub resource: &'static str,
    pub id: Option<String>,
    pub filters: Filters,
    pub after: i64,
}

pub enum Replay {
    Changes(Vec<dto::Change>),
    Reset(dto::Reset),
}

pub trait Backend: Send + Sync + 'static {
    fn read(&self, access: &Access, page: Page) -> anyhow::Result<Value>;
    fn write(&self, access: &Access, command: Write) -> anyhow::Result<meteg_runtime::Response>;
    fn subscribe(&self) -> watch::Receiver<()>;
    fn replay(&self, access: &Access, after: i64) -> anyhow::Result<Replay>;
    fn capacity(&self) -> anyhow::Result<dto::Capacity>;
}

pub(crate) struct Server {
    host: String,
    origin: String,
    html: Option<String>,
    pub sessions: Sessions,
    pub backend: Arc<dyn Backend>,
}

pub fn router(
    port: u16,
    html: Option<String>,
    sessions: Sessions,
    backend: Arc<dyn Backend>,
) -> Router {
    let host = format!("127.0.0.1:{port}");
    let origin = format!("http://{host}");
    Router::new().fallback(handle).with_state(Arc::new(Server {
        host,
        origin,
        html,
        sessions,
        backend,
    }))
}

fn problem(status: u16, code: &str, id: &str) -> Response {
    let title = match status {
        401 => "인증이 필요합니다",
        403 => "요청 권한이 없습니다",
        404 => "대상을 찾을 수 없습니다",
        409 => "대상 상태가 변경되었습니다",
        503 => "잠시 후 다시 시도하세요",
        500 => "요청 처리 중 오류가 발생했습니다",
        _ => "요청 형식을 확인하세요",
    };
    let mut response = (
        StatusCode::from_u16(status).unwrap(),
        Json(json!({
            "type":format!("urn:meteg:problem:{code}"),"status":status,"title":title,"detail":title,
            "code":code,"request_id":id,"retryable":status>=500
        })),
    )
        .into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/problem+json".parse().unwrap(),
    );
    if status == 503 {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, "1".parse().unwrap());
    }
    response
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, Fault> {
    let mut values = headers.get_all(name).iter();
    let value = values
        .next()
        .map(|s| s.to_str())
        .transpose()
        .map_err(|_| Fault(400, "invalid_header"))?;
    if values.next().is_some() {
        return Err(Fault(400, "invalid_header"));
    }
    Ok(value)
}

async fn handle(State(app): State<Arc<Server>>, request: Request) -> Response {
    let id = auth::secret();
    let nonce = auth::secret();
    let mut response = match dispatch(app, request, &nonce).await {
        Ok(reply) => reply,
        Err(e) => {
            if let Some(Fault(status, code)) = e.downcast_ref::<Fault>() {
                problem(*status, code, &id)
            } else if let Some(rejection) = e.downcast_ref::<Rejection>() {
                let code = if *rejection == Rejection::Invalid {
                    "validation_failed".into()
                } else {
                    rejection.to_string()
                };
                problem(rejection.status(), &code, &id)
            } else if e.to_string() == "invalid_cursor" {
                problem(400, "invalid_cursor", &id)
            } else {
                problem(500, "internal_error", &id)
            }
        }
    };
    let headers = response.headers_mut();
    headers.insert("x-request-id", id.parse().unwrap());
    headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    headers.insert("referrer-policy", "same-origin".parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    headers.insert(header::CONTENT_SECURITY_POLICY,format!("default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; img-src data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'").parse().unwrap());
    response
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.1)
    }
}
impl std::error::Error for Fault {}

async fn dispatch(app: Arc<Server>, request: Request, nonce: &str) -> anyhow::Result<Response> {
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let post = parts.method == Method::POST;
    let origin = single(headers, "origin")?;
    if single(headers, "host")? != Some(app.host.as_str())
        || (post || origin.is_some()) && origin != Some(app.origin.as_str())
    {
        return Err(Fault(403, "origin_denied").into());
    }
    let path = parts.uri.path();
    if parts.method == Method::GET && matches!(path, "/" | "/demo") {
        let page = app.html.as_deref().ok_or(Fault(503, "web_not_built"))?;
        return Ok(
            Html(page.replacen("<script ", &format!("<script nonce=\"{nonce}\" "), 1))
                .into_response(),
        );
    }
    let api = path.strip_prefix("/api/v1/").ok_or(MISSING)?;
    if post && parts.uri.query().is_some() {
        return Err(INVALID.into());
    }
    if post && api == "auth/exchange" {
        let bytes = json_body(headers, body).await?;
        let dto::Exchange { code } = object(&bytes).map_err(|_| INVALID)?;
        return Ok(Json(app.sessions.exchange(&code, auth::now())?).into_response());
    }
    let token = single(headers, "x-meteg-session")?.unwrap_or_default();
    let csrf = if post {
        Some(single(headers, "x-csrf-token")?.unwrap_or_default())
    } else {
        None
    };
    let access = app.sessions.get(token, csrf)?;
    if post {
        if api == "auth/logout" {
            if !to_bytes(body, 0).await.map_err(|_| INVALID)?.is_empty() {
                return Err(INVALID.into());
            }
            app.sessions.logout(token);
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        let command = parse_write(api, &json_body(headers, body).await?, &access)?;
        let reply =
            tokio::task::spawn_blocking(move || app.backend.write(&access, command)).await??;
        let mut response = (StatusCode::from_u16(reply.code)?, Json(reply.receipt)).into_response();
        if let Some(location) = reply.location {
            response
                .headers_mut()
                .insert(header::LOCATION, location.parse()?);
        }
        return Ok(response);
    }
    if parts.method != Method::GET {
        return Err(MISSING.into());
    }
    let Query(query) = Query::<Filters>::try_from_uri(&parts.uri).map_err(|_| INVALID)?;
    if api == "events" {
        if query.state.is_some()
            || query.project_id.is_some()
            || query.limit.is_some()
            || query.cursor.is_some()
        {
            return Err(INVALID.into());
        }
        let after = single(headers, "last-event-id")?
            .filter(|s| !s.is_empty())
            .or(query.after.as_deref());
        return Ok(events::stream(app, token.to_owned(), cursor(after)?));
    }
    let page = read_page(&parts.uri, query)?;
    tokio::task::spawn_blocking(move || {
        let kind = page.resource;
        let detail = page.id.is_some();
        let mut value = app.backend.read(&access, page)?;
        if kind == "snapshot" {
            value["capacity"] = serde_json::to_value(app.backend.capacity()?)?;
        }
        typed(kind, detail, value)
    })
    .await?
}

async fn json_body(headers: &HeaderMap, body: Body) -> Result<axum::body::Bytes, Fault> {
    if !single(headers, "content-type")?
        .and_then(|s| s.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(Fault(415, "unsupported_media_type"));
    }
    let bytes = to_bytes(body, 256 * 1024)
        .await
        .map_err(|_| Fault(413, "body_too_large"))?;
    if serde_json::from_slice::<serde::de::IgnoredAny>(&bytes).is_err() {
        return Err(Fault(400, "invalid_json"));
    }
    Ok(bytes)
}

fn parse_write(path: &str, bytes: &[u8], access: &Access) -> Result<Write, Fault> {
    let forbidden = Fault(403, "forbidden");
    if path == "runs" {
        if !access.run {
            return Err(forbidden);
        }
        return parse_create(bytes).map(Write::Create).map_err(|_| INVALID);
    }
    let run = path
        .strip_prefix("runs/")
        .and_then(|s| s.strip_suffix("/commands"))
        .filter(|s| valid_id(s))
        .ok_or(MISSING)?;
    if let Ok(cancel) = parse_cancel(bytes) {
        if !access.run {
            return Err(forbidden);
        }
        return Ok(Write::Cancel(run.into(), cancel));
    }
    let action: Action = object(bytes).map_err(|_| INVALID)?;
    if !(if action.requires_review() {
        access.review
    } else {
        access.run
    }) {
        return Err(forbidden);
    }
    Ok(Write::Action(run.into(), action))
}

fn cursor(s: Option<&str>) -> Result<i64, Fault> {
    U63::try_from(s.unwrap_or("0").to_owned())
        .map(|v| v.get())
        .map_err(|_| CURSOR)
}

fn read_page(uri: &Uri, filters: Filters) -> Result<Page, Fault> {
    let segments: Vec<_> = uri
        .path()
        .strip_prefix("/api/v1/")
        .ok_or(MISSING)?
        .split('/')
        .collect();
    let (resource, id) = match segments.as_slice() {
        ["projects"] => ("projects", None),
        ["projects", id] => ("projects", Some(*id)),
        ["snapshot"] => ("snapshot", None),
        ["runs"] => ("runs", None),
        ["runs", id] => ("runs", Some(*id)),
        ["runs", id, "calls"] => ("calls", Some(*id)),
        ["tasks", id, "attempts"] => ("attempts", Some(*id)),
        ["attempts", id] => ("attempt", Some(*id)),
        ["attempts", id, "log"] => ("log", Some(*id)),
        ["candidates", id] => ("candidate", Some(*id)),
        ["candidates", id, "diff"] => ("diff", Some(*id)),
        ["artifacts", id] => ("artifact", Some(*id)),
        _ => return Err(MISSING),
    };
    if id.is_some_and(|s| !valid_id(s)) {
        return Err(MISSING);
    }
    let page = matches!(resource, "attempts" | "calls")
        || id.is_none() && matches!(resource, "runs" | "projects");
    if filters
        .limit
        .is_some_and(|v| !(1..=100).contains(&v) || !page && resource != "log")
        || filters
            .cursor
            .as_ref()
            .is_some_and(|c| !page || c.is_empty() || c.len() > 1024)
        || filters
            .project_id
            .as_deref()
            .is_some_and(|p| !valid_id(p) || resource != "runs" || id.is_some())
        || filters.after.is_some() && resource != "log"
    {
        return Err(INVALID);
    }
    if let Some(state) = &filters.state {
        let state = Value::String(state.clone());
        match resource {
            "runs" if id.is_none() => {
                serde_json::from_value::<dto::RunState>(state).map_err(|_| INVALID)?;
            }
            "calls" => {
                serde_json::from_value::<dto::CallState>(state).map_err(|_| INVALID)?;
            }
            _ => return Err(INVALID),
        }
    }
    Ok(Page {
        resource,
        id: id.map(str::to_owned),
        after: cursor(filters.after.as_deref())?,
        filters,
    })
}

// Keep transport types independent of SQL and broker adapters. A malformed
// projection must never leak additional fields, even on a trusted loopback.
fn typed(kind: &str, detail: bool, value: Value) -> anyhow::Result<Response> {
    macro_rules! send {
        ($name:ident) => {
            Json(serde_json::from_value::<dto::$name>(value)?).into_response()
        };
    }
    Ok(match kind {
        "projects" if detail => send!(ProjectDetail),
        "projects" => send!(ProjectPage),
        "runs" if detail => send!(RunDetail),
        "runs" => send!(RunPage),
        "snapshot" => send!(Snapshot),
        "attempts" => send!(AttemptPage),
        "calls" => send!(CallPage),
        "attempt" => send!(AttemptDetail),
        "log" => send!(LogPage),
        "candidate" => send!(Candidate),
        "artifact" => send!(Artifact),
        "diff" => send!(Diff),
        _ => return Err(INTERNAL.into()),
    })
}

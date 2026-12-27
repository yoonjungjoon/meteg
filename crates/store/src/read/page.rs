use super::{Scope, View, activity, rows, runs};
use anyhow::{Result, anyhow, ensure};
use meteg_core::{U63, valid_id};
use meteg_runtime::digest;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::sync::OnceLock;
use uuid::Uuid;

// Keyset cursors continue after the last returned row, even if its state
// changes before the next request. A restart also invalidates the session.
fn cursor(scope: &Scope, q: &View, key: i64, id: &str) -> String {
    static NONCE: OnceLock<Uuid> = OnceLock::new();
    let binding = json!([
        NONCE.get_or_init(Uuid::new_v4).to_string(),
        scope.principal,
        scope.project,
        q.resource,
        q.id,
        q.filter,
        q.project_id,
        key,
        id
    ]);
    format!("{key}.{id}.{}", digest(binding.to_string().as_bytes()))
}

fn start(scope: &Scope, q: &View) -> Result<(Option<i64>, Option<String>)> {
    let Some(encoded) = q.cursor.as_ref() else {
        return Ok((None, None));
    };
    let invalid = || anyhow!("invalid_cursor");
    let mut fields = encoded.split('.');
    let key = U63::try_from(fields.next().ok_or_else(invalid)?.to_owned())
        .map_err(|_| invalid())?
        .get();
    let id = fields.next().filter(|v| valid_id(v)).ok_or_else(invalid)?;
    ensure!(*encoded == cursor(scope, q, key, id), "invalid_cursor");
    Ok((Some(key), Some(id.to_owned())))
}

pub(super) fn list(conn: &Connection, scope: &Scope, q: &View) -> Result<Value> {
    let (key, id) = start(scope, q)?;
    let count = i64::try_from(q.limit)? + 1;
    let (mut items, sort_key, sort_id) = match q.resource.as_str() {
        "projects" => (
            rows(
                conn,
                "SELECT project_id,name FROM projects
             WHERE (?1 IS NULL OR project_id=?1) AND (?2 IS NULL OR project_id>?2)
             ORDER BY project_id LIMIT ?3",
                params![scope.project, id, count],
            )?,
            None,
            "project_id",
        ),
        "runs" => (
            runs::summaries(
                conn,
                "WHERE (?1 IS NULL OR r.project_id=?1) AND (?2 IS NULL OR r.project_id=?2)
               AND (?3 IS NULL OR r.state=?3)
               AND (?4 IS NULL OR (r.created_ms,r.run_id)<(?4,?5))
             ORDER BY r.created_ms DESC,r.run_id DESC LIMIT ?6",
                params![scope.project, q.project_id, q.filter, key, id, count],
            )?,
            Some("created_ms"),
            "run_id",
        ),
        "calls" => (
            activity::calls(conn, params![q.id, q.filter, key, id, count])?,
            Some("queued_ms"),
            "call_id",
        ),
        "attempts" => (
            rows(
                conn,
                "SELECT attempt_id,run_id,task_id,generation,state,started_ms,ended_ms
             FROM attempts WHERE task_id=?1 AND (?2 IS NULL OR generation<?2)
             ORDER BY generation DESC LIMIT ?3",
                params![q.id, key, count],
            )?,
            Some("generation"),
            "attempt_id",
        ),
        _ => unreachable!("only list operations use cursors"),
    };
    let next = if items.len() > q.limit {
        items.truncate(q.limit);
        let last = &items[q.limit - 1];
        let key = match sort_key {
            None => 0,
            Some(field) => last[field]
                .as_str()
                .ok_or_else(|| anyhow!("missing sort key"))?
                .parse()?,
        };
        Some(cursor(
            scope,
            q,
            key,
            last[sort_id]
                .as_str()
                .ok_or_else(|| anyhow!("missing id"))?,
        ))
    } else {
        None
    };
    Ok(json!({"items":items, "next_cursor":next}))
}

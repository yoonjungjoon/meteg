use super::{
    View,
    materials::{Projection, blob},
    object, rows, strings,
};
use anyhow::{Context, Result};
use rusqlite::{Connection, Params, params};
use serde_json::{Value, json};

pub(super) fn attempt(conn: &Connection, id: &str) -> Result<Value> {
    let attempt = conn.query_row(
        "SELECT attempt_id,run_id,task_id,generation,state,started_ms,ended_ms
         FROM attempts WHERE attempt_id=?",
        [id],
        object,
    )?;
    let sessions = strings(
        conn,
        "SELECT DISTINCT session_id FROM turns WHERE attempt_id=? ORDER BY session_id",
        [id],
    )?;
    let workspaces = rows(
        conn,
        "SELECT workspace_id,mode,state FROM workspaces
        WHERE attempt_id=? ORDER BY workspace_id",
        [id],
    )?;
    let tools = rows(
        conn,
        "SELECT tool_execution_id,tool_name,state,exit_code,result_id
        FROM tool_executions WHERE attempt_id=? ORDER BY occurrence",
        [id],
    )?;
    let submitted: Option<String> = conn.query_row(
        "SELECT (SELECT artifact_id FROM submissions WHERE attempt_id=?)",
        [id],
        |r| r.get(0),
    )?;
    Ok(
        json!({"attempt":attempt,"session_ids":sessions,"workspaces":workspaces,"tools":tools,
              "submission_artifact_id":submitted}),
    )
}

pub(super) fn log(conn: &Connection, id: &str, q: &View) -> Result<Projection> {
    let mut stmt = conn.prepare(
        "SELECT l.attempt_seq,l.created_ms,a.relative_path,a.digest,a.bytes FROM attempt_logs l
         JOIN artifacts a USING(run_id,artifact_id)
         WHERE l.attempt_id=? AND l.attempt_seq>? AND a.kind='log'
         ORDER BY l.attempt_seq LIMIT ?",
    )?;
    let mut stream = stmt.query(params![id, q.after, i64::try_from(q.limit)? + 1])?;
    let mut items = Vec::new();
    let mut chunks = Vec::new();
    let mut after = q.after;
    while items.len() < q.limit {
        let Some(row) = stream.next()? else { break };
        after = row.get(0)?;
        let created: i64 = row.get(1)?;
        items.push(json!({"attempt_seq":after.to_string(),"created_ms":created.to_string()}));
        chunks.push(blob(row)?);
    }
    Ok(Projection::Log(
        json!({
            "attempt_id":id,"items":items,"next_after":after.to_string(),"has_more":stream.next()?.is_some()
        }),
        chunks,
    ))
}

// Only public machine codes are safe. In particular, provider response bodies
// and strings supplied by plugins must not become diagnostic labels.
fn public_reason(s: &str) -> bool {
    matches!(
        s,
        "rate_limited"
            | "budget_reserved"
            | "budget_exhausted"
            | "timeout"
            | "deadline"
            | "retry_delay"
            | "target_full"
            | "cancel_requested"
            | "cancelled"
            | "concurrency_limit"
            | "input_tpm"
            | "output_tpm"
            | "rpm_limit"
            | "cost_overflow"
            | "observation_failed"
            | "transport_unknown"
            | "connect_timeout"
            | "connect_error"
            | "headers_timeout"
            | "first_token_timeout"
            | "idle_timeout"
            | "total_timeout"
            | "stream_error"
            | "unexpected_eof"
            | "invalid_event"
            | "event_too_large"
            | "request_too_large"
            | "unexpected_content_type"
            | "transport_error"
    ) || s
        .strip_prefix("http_")
        .is_some_and(|v| v.len() == 3 && matches!(v.parse::<u16>(), Ok(100..=599)))
}

pub(super) fn calls(conn: &Connection, args: impl Params) -> Result<Vec<Value>> {
    let mut items = rows(conn,
        "SELECT c.call_id,c.turn_id,c.try_no,t.session_id,t.attempt_id,a.task_id,c.run_id,
                c.provider,c.model,c.state,c.slot,c.epoch_id,c.queued_ms,c.not_before_ms,c.intent_ms,
                c.sent_ns,c.headers_ns,c.first_token_ns,c.ended_ns,c.ended_ms,c.http_status,c.reason,
                b.state AS billing,b.reserved_micro_usd,b.actual_micro_usd
         FROM calls c JOIN turns t USING(run_id,turn_id)
         JOIN attempts a USING(run_id,attempt_id) LEFT JOIN reservations b USING(call_id)
         WHERE c.run_id=?1 AND (?2 IS NULL OR c.state=?2)
           AND (?3 IS NULL OR (c.queued_ms,c.call_id)<(?3,?4))
         ORDER BY c.queued_ms DESC,c.call_id DESC LIMIT ?5", args)?;
    for call in &mut items {
        if call["reason"].as_str().is_some_and(|s| !public_reason(s)) {
            call["reason"] = Value::Null;
        }
        let fields = call.as_object_mut().context("call object")?;
        let state = fields.remove("billing").context("reservation state")?;
        let reserved = fields.remove("reserved_micro_usd");
        let actual = fields.remove("actual_micro_usd");
        call["reservation"] = if state.is_null() {
            Value::Null
        } else {
            json!({"state":state,"reserved_micro_usd":reserved,"actual_micro_usd":actual})
        };
    }
    Ok(items)
}

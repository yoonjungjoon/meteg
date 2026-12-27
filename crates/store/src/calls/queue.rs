use crate::{claims, event};
use anyhow::{Context, Result, ensure};
use meteg_core::{CallId, ProjectId};
use meteg_runtime::ports::{
    MAX_QUEUE, MAX_SLOTS, PROJECT_QUEUE, QueueFull, QueuedCall, TurnRequest,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::json;
use uuid::Uuid;

pub(super) fn enqueue(tx: &Transaction<'_>, request: TurnRequest, now: i64) -> Result<CallId> {
    ensure!(
        now >= 0 && request.deadline_ms > now,
        "expired model request"
    );
    claims::check_execution(tx, &request.lease, now)?;
    let project = turn_project(tx, &request)?.context("inactive turn")?;
    let (all, local): (i64, i64) = tx.query_row(
        "SELECT count(*),count(*) FILTER (WHERE r.project_id=?1)
         FROM calls c JOIN runs r USING(run_id) WHERE c.state='queued'",
        [project.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    ensure!(
        all < MAX_QUEUE as i64 && local < PROJECT_QUEUE as i64,
        QueueFull
    );
    insert(tx, request, project, 1, now, now)
}

/// First submissions are capacity bound. A retry of already accepted work must
/// survive even when the in-memory window is full, and will be read back later.
pub(super) fn insert(
    tx: &Transaction<'_>,
    request: TurnRequest,
    project_id: ProjectId,
    try_no: u32,
    queued_ms: i64,
    not_before_ms: i64,
) -> Result<CallId> {
    let call = QueuedCall {
        id: Uuid::new_v4().to_string().into(),
        project_id,
        request,
        try_no,
        queued_ms,
        not_before_ms,
    };
    let run = call.request.lease.run_id.as_str();
    let route = &call.request.route;
    tx.execute(
        "INSERT INTO calls(call_id,run_id,turn_id,try_no,provider,account_key,model_group,model,
                           state,queued_ms,not_before_ms)
         VALUES(?,?,?,?,?,?,?,?,'queued',?,?)",
        params![
            call.id.as_str(),
            run,
            call.request.turn.turn_id.as_str(),
            try_no,
            route.provider,
            route.account_key,
            route.model_group,
            route.model,
            queued_ms,
            not_before_ms
        ],
    )?;
    // v1 has no separate queue payload table. Reference an immutable input by
    // context_id. The indexed source pair uses a reserved internal namespace
    // (external source IDs cannot contain '.'); no provider secret is stored.
    let inserted = tx.execute(
        "INSERT INTO events(run_id,revision,kind,payload_json,source_id,source_event_id,created_ms)
         SELECT run_id,revision,'call.queued',?,'model.queue',?,? FROM runs WHERE run_id=?",
        params![
            serde_json::to_string(&call)?,
            call.id.as_str(),
            queued_ms,
            run
        ],
    )?;
    ensure!(inserted == 1, "missing run");
    Ok(call.id)
}

fn turn_project(conn: &Connection, req: &TurnRequest) -> Result<Option<ProjectId>> {
    let t = &req.turn;
    Ok(conn
        .query_row(
            "SELECT r.project_id FROM turns t JOIN runs r USING(run_id)
         WHERE t.turn_id=? AND t.run_id=? AND t.session_id=? AND t.context_id=?
           AND t.attempt_id=? AND t.state='active'",
            [
                t.turn_id.as_str(),
                req.lease.run_id.as_str(),
                t.session_id.as_str(),
                t.context_id.as_str(),
                req.lease.attempt_id.as_str(),
            ],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(ProjectId::from))
}

// The caller cannot switch pricing, route, session, lease or deadline after admission.
pub(super) fn check_payload(conn: &Connection, call: &QueuedCall) -> Result<()> {
    let data: String = conn.query_row(
        "SELECT payload_json FROM events WHERE source_id='model.queue' AND source_event_id=?",
        [call.id.as_str()],
        |r| r.get(0),
    )?;
    ensure!(
        serde_json::from_str::<QueuedCall>(&data)? == *call,
        "model request changed"
    );
    Ok(())
}

pub(super) fn current(conn: &Connection, call: &QueuedCall, now: i64) -> Result<bool> {
    let request = &call.request;
    if request.deadline_ms <= now || turn_project(conn, request)?.as_ref() != Some(&call.project_id)
    {
        return Ok(false);
    }
    match claims::check_execution(conn, &request.lease, now) {
        Ok(()) => Ok(true),
        Err(e) if e.is::<rusqlite::Error>() || e.is::<serde_json::Error>() => Err(e),
        Err(_) => Ok(false),
    }
}

/// Accepted retries may briefly push the durable queue beyond the memory
/// window. A delayed retry cannot exclude a due call from that window.
pub(super) fn pending(
    conn: &Connection,
    epoch: &str,
    now: i64,
    overflow: bool,
) -> Result<Vec<QueuedCall>> {
    let mut stmt = conn.prepare(
        "WITH ranked AS (
             SELECT c.call_id, c.queued_ms, c.not_before_ms > ?2 AS delayed,
                    row_number() OVER (
                        PARTITION BY r.project_id
                        ORDER BY c.not_before_ms > ?2, c.queued_ms, c.call_id
                    ) AS position
             FROM calls c JOIN runs r USING(run_id)
             JOIN turns t USING(turn_id) JOIN attempts a USING(attempt_id)
             WHERE c.state='queued' AND a.epoch_id=?1
         ), pending AS (
             SELECT call_id, queued_ms FROM ranked WHERE position<=?3
             ORDER BY delayed, queued_ms, call_id LIMIT ?4
         )
         SELECT e.payload_json FROM ranked p
         LEFT JOIN pending q USING(call_id)
         JOIN events e ON e.source_id='model.queue' AND e.source_event_id=p.call_id
         WHERE (q.call_id IS NULL)=?5
         ORDER BY p.queued_ms, p.call_id LIMIT ?6",
    )?;
    // Only occupied slots contribute extra retries (<=16 per full
    // project). Several projects could remain blocked at the same time.
    // Total durable waiters <= MAX_QUEUE + MAX_SLOTS.
    let bound = if overflow {
        let full_projects = (MAX_QUEUE + usize::from(MAX_SLOTS)) / PROJECT_QUEUE;
        (full_projects * usize::from(MAX_SLOTS)) as i64
    } else {
        MAX_QUEUE as i64
    };
    let mut rows = stmt.query(params![
        epoch,
        now,
        PROJECT_QUEUE as i64,
        MAX_QUEUE as i64,
        overflow,
        bound
    ])?;
    let mut calls = Vec::new();
    while let Some(row) = rows.next()? {
        calls.push(serde_json::from_str(&row.get::<_, String>(0)?)?);
    }
    Ok(calls)
}

// Read validity in a single snapshot. No write here can release an owned
// slot; the broker must drop the HTTP body and finish the call first.
pub(super) fn invalid(
    conn: &Connection,
    epoch: &str,
    now: i64,
    occupied: bool,
) -> Result<Vec<CallId>> {
    let mut query = conn.prepare(
        "SELECT c.call_id FROM calls c
         JOIN turns t USING(turn_id) JOIN attempts a USING(attempt_id)
         JOIN tasks k USING(task_id) JOIN runs r ON r.run_id=c.run_id
         JOIN daemon_epochs d ON d.epoch_id=a.epoch_id
         JOIN events e ON e.source_id='model.queue' AND e.source_event_id=c.call_id
         WHERE a.epoch_id=?1 AND
           ((?3 AND c.slot IS NOT NULL) OR (NOT ?3 AND c.state='queued'))
           AND (c.reason='cancel_requested' OR t.state<>'active' OR d.stopped_ms IS NOT NULL
             OR a.state<>'executing' OR k.state<>'running' OR k.current_attempt_id IS NOT a.attempt_id
             OR r.state NOT IN ('planning','running','integrating','verifying')
             OR a.lease_until_ms<=?2 OR k.deadline_ms<=?2 OR r.deadline_ms<=?2
             OR json_extract(e.payload_json,'$.request.deadline_ms')<=?2)",
    )?;
    Ok(query
        .query_map(params![epoch, now, occupied], |r| {
            r.get::<_, String>(0).map(CallId::from)
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) fn cancel(tx: &Transaction<'_>, id: &str, epoch: &str, now: i64) -> Result<()> {
    let state: Option<String> = tx
        .query_row(
            "SELECT c.state FROM calls c JOIN turns t USING(turn_id)
         JOIN attempts a USING(attempt_id) JOIN daemon_epochs d ON d.epoch_id=a.epoch_id
         WHERE c.call_id=? AND a.epoch_id=? AND d.stopped_ms IS NULL",
            [id, epoch],
            |r| r.get(0),
        )
        .optional()?;
    match state.as_deref() {
        Some("queued") => close_waiter(tx, id, now)?,
        Some("reserved" | "in_flight") => {
            tx.execute(
                "UPDATE calls SET reason='cancel_requested' WHERE call_id=?",
                [id],
            )?;
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn close_waiter(tx: &Transaction<'_>, id: &str, now: i64) -> Result<()> {
    let (run, turn, reason): (String, String, String) = tx.query_row(
        "UPDATE calls SET ended_ms=?2, state='cancelled',
           reason=CASE WHEN (SELECT json_extract(payload_json,'$.request.deadline_ms')
                             FROM events WHERE source_id='model.queue' AND source_event_id=?1)<=?2
                       THEN 'deadline' ELSE 'cancelled' END
         WHERE call_id=?1 AND state='queued' RETURNING run_id,turn_id,reason",
        params![id, now],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    tx.execute(
        "UPDATE turns SET state='cancelled' WHERE turn_id=? AND state='active'",
        [turn],
    )?;
    event(
        tx,
        &run,
        "call.cancelled",
        json!({"call_id":id,"reason":reason}),
        now,
    )?;
    Ok(())
}

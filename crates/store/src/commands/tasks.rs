//! The event log is the source of truth for questions. Use identical predicates
//! for the read model and the transaction that accepts the answer.
use super::{Rejection, revoke_descendants};
use anyhow::{Result, ensure};
use meteg_core::RunState;
use meteg_runtime::recovery;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

const UNANSWERED: &str = "
    SELECT t.task_id, a.artifact_id, t.state, t.generation,
           CAST(json_extract(e.payload_json, '$.generation') AS TEXT) AS requested_generation,
           COALESCE(json_extract(e.payload_json,'$.principal_id'),
                   (SELECT principal_id FROM commands WHERE run_id=e.run_id AND kind='create')) AS recipient
    FROM events e
    JOIN tasks t ON t.run_id=e.run_id AND t.task_id=json_extract(e.payload_json,'$.task_id')
    JOIN artifacts a ON a.run_id=e.run_id AND a.artifact_id=json_extract(e.payload_json,'$.input_id')
    WHERE e.run_id=?1 AND e.kind='input.requested' AND a.kind='question'
      AND NOT EXISTS (
        SELECT 1 FROM events x WHERE x.run_id=e.run_id
          AND x.kind IN ('input.answered','input.invalidated')
          AND json_extract(x.payload_json,'$.input_id')=a.artifact_id
      )";

pub(crate) fn pending_inputs(
    conn: &Connection,
    run: &str,
    principal: &str,
) -> Result<Vec<(String, String)>> {
    let mut q = conn.prepare(&format!(
        "SELECT task_id,artifact_id FROM ({UNANSWERED})
         WHERE state='blocked' AND CAST(generation AS TEXT)=requested_generation AND recipient=?2
         ORDER BY task_id,artifact_id"
    ))?;
    Ok(
        q.query_map([run, principal], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?,
    )
}

pub(super) fn invalidate_inputs(tx: &Transaction<'_>, run: &str, now: i64) -> Result<()> {
    tx.execute(&format!(
        "INSERT INTO events(run_id,revision,kind,payload_json,created_ms)
         SELECT r.run_id,r.revision,'input.invalidated',
                json_object('task_id',q.task_id,'input_id',q.artifact_id,'generation',q.requested_generation),?2
         FROM ({UNANSWERED}) q JOIN runs r ON r.run_id=?1
         WHERE q.state<>'blocked' OR CAST(q.generation AS TEXT) IS NOT q.requested_generation"
    ),params![run,now])?;
    Ok(())
}

pub(crate) fn retry_allowed(conn: &Connection, run: &str, task: &str) -> Result<bool> {
    Ok(conn.query_row(&format!(
        "SELECT EXISTS (
            SELECT 1 FROM tasks t JOIN runs r USING(run_id)
            LEFT JOIN candidates c ON c.candidate_id=r.current_candidate_id
            WHERE t.run_id=?1 AND t.task_id=?2 AND r.state IN ('running','blocked','verifying')
              AND r.blocked_reason IS NOT 'outcome_unknown'
              AND (t.state IN ('failed','cancelled')
                OR (t.state='blocked' AND EXISTS (
                     SELECT 1 FROM ({UNANSWERED}) q WHERE q.task_id=t.task_id
                       AND q.requested_generation=CAST(t.generation AS TEXT)))
                OR (t.state='submitted' AND c.state='rejected' AND EXISTS (
                    SELECT 1 FROM inputs i WHERE i.candidate_id=c.candidate_id AND i.task_id=t.task_id
                        AND i.attempt_id=t.current_attempt_id)))
              AND NOT EXISTS (SELECT 1 FROM rework_counts WHERE task_id=t.task_id AND retries>=2)
              AND NOT EXISTS (SELECT 1 FROM attempts a WHERE a.task_id=t.task_id
                              AND a.state IN ('leased','executing','unknown'))
              AND NOT EXISTS (SELECT 1 FROM outbox o JOIN events e USING(event_id)
                              WHERE e.run_id=t.run_id AND o.state='unknown')
              AND NOT EXISTS (SELECT 1 FROM attempts a JOIN tool_executions x USING(attempt_id)
                              WHERE a.task_id=t.task_id AND x.state IN ('prepared','running','unknown'))
              AND NOT EXISTS (SELECT 1 FROM attempts a JOIN workspaces w USING(attempt_id)
                              WHERE a.task_id=t.task_id AND w.mode<>'read' AND w.state<>'released')
        )"
    ),[run,task], |r| r.get(0))?)
}

/// Fencing occurs in this transaction. Only the daemon's local outbox handler
/// may make the task ready again, and only a later claim increments generation.
pub(super) fn requeue(
    tx: &Transaction<'_>,
    run: &str,
    task: &str,
    expected: Option<(Option<&str>, i64)>,
    now: i64,
) -> Result<i64> {
    let (attempt, generation, deadline): (Option<String>, i64, Option<i64>) = tx.query_row(
        "SELECT current_attempt_id,generation,deadline_ms FROM tasks WHERE run_id=? AND task_id=?",
        [run, task], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).optional()?.ok_or(Rejection::NotFound)?;
    if let Some(pointer) = expected {
        ensure!(
            (attempt.as_deref(), generation) == pointer,
            Rejection::AttemptChanged
        );
        ensure!(retry_allowed(tx, run, task)?, Rejection::InvalidState);
    }
    ensure!(deadline.is_none_or(|d| d > now), Rejection::InvalidState);
    tx.execute(
        "UPDATE tasks SET state='waiting', current_attempt_id=NULL, ready_ms=NULL
                WHERE run_id=? AND task_id=?",
        [run, task],
    )?;
    revoke_descendants(tx, run, task)?;
    tx.execute(
        "UPDATE candidates SET state='superseded'
                WHERE candidate_id=(SELECT current_candidate_id FROM runs WHERE run_id=?)
                  AND state IN ('built','checking')",
        [run],
    )?;
    let updated = tx.execute(
        "UPDATE runs SET state='running', current_candidate_id=NULL, blocked_reason=NULL,
            updated_ms=?2, revision=revision+1
         WHERE run_id=?1 AND state IN ('running','blocked','verifying')
           AND blocked_reason IS NOT 'outcome_unknown' AND (deadline_ms IS NULL OR deadline_ms>?2)",
        params![run, now],
    )?;
    ensure!(updated == 1, Rejection::InvalidState);
    Ok(generation)
}

/// A task may ask more than one question. Recording one answer must never
/// invalidate another question from the same generation, even if assigned to
/// a different principal.
pub(super) fn resume(
    tx: &Transaction<'_>,
    run: &str,
    task: &str,
    input: &str,
    now: i64,
) -> Result<(RunState, i64, Option<&'static str>)> {
    let remaining: Option<i64> = tx.query_row(
        &format!("SELECT generation FROM ({UNANSWERED})
                  WHERE task_id=?2 AND artifact_id<>?3 AND CAST(generation AS TEXT)=requested_generation LIMIT 1"),
        [run,task,input], |row| row.get(0),
    ).optional()?;
    if let Some(generation) = remaining {
        let state:String = tx.query_row(
            "UPDATE runs SET updated_ms=?2,revision=revision+1
             WHERE run_id=?1 AND state IN ('running','blocked')
               AND blocked_reason IS NOT 'outcome_unknown' AND (deadline_ms IS NULL OR deadline_ms>?2)
             RETURNING state",
            params![run,now], |row|row.get(0),
        ).optional()?.ok_or(Rejection::InvalidState)?;
        return Ok((serde_json::from_value(state.into())?, generation, None));
    }
    let generation = requeue(tx, run, task, None, now)?;
    Ok((RunState::Running, generation, Some(recovery::REQUEUE)))
}

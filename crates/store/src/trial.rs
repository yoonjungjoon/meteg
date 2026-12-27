//! Read-only M3 workload, selected by the local host. It cannot pick up a
//! future external worker's lease or silently repeat a previously sent trial.
use crate::Store;
use anyhow::Result;
use meteg_runtime::ports::{AttemptStore, Claim, Lease};
use rusqlite::params;

const ACTOR: &str = "m3-mock";

impl Store {
    pub fn ready_trials(&self, epoch: &str, now: i64, limit: usize) -> Result<Vec<(Claim, i64)>> {
        self.db.read(|conn| {
            // Each explicit requeue is a one-generation authorization, consumed
            // by claim_task. Recovery alone is never permission to send again.
            let mut q = conn.prepare(
                "SELECT t.run_id,t.task_id,t.generation,r.deadline_ms
                 FROM tasks t JOIN runs r USING(run_id)
                 WHERE t.state='ready' AND t.current_attempt_id IS NULL AND t.role='researcher'
                   AND r.policy_id='read-' || r.project_id
                   AND r.state IN ('planning','running') AND (r.deadline_ms IS NULL OR r.deadline_ms>?1)
                   AND (t.ready_ms IS NULL OR t.ready_ms<=?1)
                   AND NOT EXISTS (SELECT 1 FROM dependencies d WHERE d.task_id=t.task_id)
                   AND (t.generation=0 OR EXISTS (
                       SELECT 1 FROM outbox o JOIN events e USING(event_id)
                       WHERE e.run_id=t.run_id AND o.kind='task.requeue' AND o.state='done'
                         AND json_extract(o.payload_json,'$.task_id')=t.task_id
                         AND json_extract(o.payload_json,'$.generation')=CAST(t.generation AS TEXT)))
                 ORDER BY r.created_ms,t.run_id,t.output_pos LIMIT ?2"
            )?;
            let rows = q.query_map(params![now, i64::try_from(limit)?], |r| {
                let claim = Claim {
                    run_id: r.get::<_, String>(0)?.into(),
                    task_id: r.get::<_, String>(1)?.into(),
                    expected_generation: r.get(2)?,
                    epoch_id: epoch.into(),
                    actor_id: ACTOR.into(),
                    parents: vec![],
                    now_ms: now,
                    lease_until_ms: now + 210_000,
                };
                let deadline = r.get::<_, Option<i64>>(3)?.unwrap_or(i64::MAX);
                Ok((claim, deadline.min(now + 180_000)))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Only the successful transport receipt is submitted. This never creates
    /// a candidate, a passing check, or a final acceptance.
    pub fn submit_completed_trials(&self, epoch: &str, now: i64) -> Result<()> {
        let done = self.db.read(|conn| {
            let mut q = conn.prepare(
                "SELECT a.run_id,a.task_id,a.attempt_id,a.generation,c.call_id FROM attempts a
                 JOIN tasks t ON t.current_attempt_id=a.attempt_id JOIN runs r ON r.run_id=t.run_id
                 JOIN turns u ON u.attempt_id=a.attempt_id JOIN calls c ON c.turn_id=u.turn_id
                 WHERE a.epoch_id=?1 AND a.actor_id=?2 AND a.state='executing' AND t.state='running'
                   AND r.state='running' AND c.state='succeeded' AND u.state='done' LIMIT 32",
            )?;
            let rows = q.query_map([epoch, ACTOR], |r| {
                Ok((
                    Lease {
                        run_id: r.get::<_, String>(0)?.into(),
                        task_id: r.get::<_, String>(1)?.into(),
                        attempt_id: r.get::<_, String>(2)?.into(),
                        generation: r.get(3)?,
                        epoch_id: epoch.into(),
                        actor_id: ACTOR.into(),
                    },
                    r.get::<_, String>(4)?,
                ))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        for (lease, id) in done {
            // The submission transaction rechecks cancellation and generation.
            let manifest = serde_json::json!({"kind":"mock_http_receipt","call_id":id});
            if self.submit(&lease, now, manifest).is_err() {
                let current = self.db.read(|conn| {
                    Ok(conn.query_row(
                        "SELECT EXISTS (SELECT 1 FROM tasks t JOIN runs r USING(run_id)
                        JOIN attempts a ON t.current_attempt_id=a.attempt_id
                        WHERE a.attempt_id=?1 AND t.state='running' AND r.state='running'
                        AND a.lease_until_ms>?2 AND (r.deadline_ms IS NULL OR r.deadline_ms>?2))",
                        params![lease.attempt_id.as_str(), (self.clock)()?],
                        |r| r.get::<_, bool>(0),
                    )?)
                })?;
                anyhow::ensure!(!current, "could not store mock transport receipt");
            }
        }
        Ok(())
    }
}

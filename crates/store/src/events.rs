//! Durable ordered events. External observations cannot grant authority or
//! overwrite run/task state. Store identifiers only, not the source's raw log.
use crate::Store;
use anyhow::{Result, ensure};
use meteg_core::{RunId, valid_id};
use meteg_runtime::Rejection;
use rusqlite::{OptionalExtension, params};

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Event {
    pub id: i64,
    pub revision: i64,
    pub kind: String,
    pub payload: serde_json::Value,
}

impl Store {
    /// For an already authenticated source and an already authorized run.
    pub fn record_report(
        &self,
        run: &RunId,
        source: &str,
        source_event: &str,
        now: i64,
    ) -> Result<i64> {
        ensure!(
            now >= 0 && valid_id(source) && valid_id(source_event),
            Rejection::Invalid
        );
        let run = run.clone();
        let source = source.to_owned();
        let source_event = source_event.to_owned();
        self.db.write(move |tx| {
            let previous = tx
                .query_row(
                    "SELECT run_id, event_id FROM events WHERE source_id=? AND source_event_id=?",
                    [&source, &source_event],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
                )
                .optional()?;
            if let Some((owner, id)) = previous {
                ensure!(owner == run.as_str(), Rejection::Conflict);
                return Ok(id);
            }
            let inserted = tx.execute(
                "INSERT INTO events(
                     run_id, revision, kind, payload_json, source_id, source_event_id, created_ms
                 )
                 SELECT run_id, revision, 'external.reported', '{}', ?, ?, ?
                 FROM runs WHERE run_id=?",
                params![source, source_event, now, run.as_str()],
            )?;
            ensure!(inserted == 1, Rejection::NotFound);
            Ok(tx.last_insert_rowid())
        })
    }

    /// event_id is global, monotonic and not necessarily contiguous for this run.
    pub fn events_after(&self, run: &RunId, cursor: i64, limit: u32) -> Result<Vec<Event>> {
        ensure!(
            cursor >= 0 && (1..=100).contains(&limit),
            Rejection::Invalid
        );
        self.db.read(|conn| {
            let mut query = conn.prepare(
                // The queue's durable request includes internal routing aliases.
                // Subscribers receive only IDs, never the broker's replay data.
                "SELECT event_id,revision,kind,
                        CASE WHEN source_id='model.queue' THEN json_object('call_id',source_event_id)
                             ELSE payload_json END
                 FROM events
                WHERE run_id=? AND event_id>? ORDER BY event_id LIMIT ?",
            )?;
            let mut rows = query.query(params![run.as_str(), cursor, limit])?;
            let mut events = Vec::new();
            while let Some(row) = rows.next()? {
                events.push(Event {
                    id: row.get(0)?,
                    revision: row.get(1)?,
                    kind: row.get(2)?,
                    payload: serde_json::from_str(&row.get::<_, String>(3)?)?,
                });
            }
            Ok(events)
        })
    }
}

/// The cursor is global even when the client may see just one project.
/// Never serialize raw event payloads: a queue record includes internal inputs.
pub enum EventWindow {
    Ahead,
    Expired,
    Rows(Vec<serde_json::Value>),
}

impl Store {
    pub fn changes(&self, project: Option<&str>, after: i64) -> Result<EventWindow> {
        self.db.read(|conn| {
            let (low, high): (i64, i64) = conn.query_row(
                "SELECT coalesce((SELECT min(event_id) FROM events),0),
                coalesce((SELECT max(event_id) FROM events),0)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if after > high {
                return Ok(EventWindow::Ahead);
            }
            if low > 1 && after < low - 1 {
                return Ok(EventWindow::Expired);
            }
            let mut q = conn.prepare(
                "SELECT e.event_id,e.run_id,e.revision,e.kind,
                CASE WHEN e.source_id='model.queue' THEN json_object('call_id', e.source_event_id)
                     ELSE e.payload_json END
                FROM events e JOIN runs r USING(run_id)
                WHERE e.event_id>?1 AND (?2 IS NULL OR r.project_id=?2)
                ORDER BY e.event_id LIMIT 64",
            )?;
            let mut rows = q.query(params![after, project])?;
            let mut changes = Vec::new();
            while let Some(row) = rows.next()? {
                let payload: serde_json::Value = serde_json::from_str(&row.get::<_, String>(4)?)?;
                let mut refs = serde_json::json!({});
                for key in ["task_id", "attempt_id", "candidate_id", "call_id"] {
                    if let Some(id) = payload[key].as_str().filter(|id| valid_id(id)) {
                        refs[key] = id.into();
                    }
                }
                if let Some(seq) = payload["through_seq"]
                    .as_i64()
                    .or_else(|| payload["through_seq"].as_str()?.parse().ok())
                    .filter(|i| *i >= 0)
                {
                    refs["through_seq"] = seq.to_string().into();
                }
                changes.push(serde_json::json!({
                    "event_id":row.get::<_,i64>(0)?.to_string(),
                    "run_id":row.get::<_,String>(1)?,
                    "revision":row.get::<_,i64>(2)?.to_string(),
                    "kind":row.get::<_,String>(3)?,
                    "refs":refs
                }));
            }
            Ok(EventWindow::Rows(changes))
        })
    }

    pub fn activity_counts(&self) -> Result<(i64, i64)> {
        self.db.read(|conn| {
            Ok(conn.query_row(
                "SELECT
            (SELECT count(*) FROM workspaces WHERE mode='write' AND state<>'released'),
            (SELECT count(*) FROM checks WHERE issuer_kind='runner' AND verdict='pending')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
    }
}

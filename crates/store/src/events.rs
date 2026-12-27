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

//! Durable, transactionally fenced model-call lifecycle. The broker owns the
//! network and policy; the single SQLite writer owns transitions and settlement.
mod admission;
mod finish;
mod queue;

use crate::Store;
use anyhow::{Result, ensure};
use meteg_core::{CallId, EpochId};
use meteg_runtime::ports::*;
use rusqlite::params;

impl CallStore for Store {
    fn load_limits(&self) -> Result<Vec<ScopeLimits>> {
        self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT provider, account_key, model_group, limits_json FROM quota_scopes
                 ORDER BY provider, account_key, model_group",
            )?;
            let mut rows = stmt.query([])?;
            let mut scopes = Vec::new();
            while let Some(row) = rows.next()? {
                let data: String = row.get(3)?;
                scopes.push(ScopeLimits {
                    provider: row.get(0)?,
                    account_key: row.get(1)?,
                    model_group: row.get(2)?,
                    limits: serde_json::from_str(&data)?,
                });
            }
            Ok(scopes)
        })
    }

    fn save_limits(&self, epoch: EpochId, scope: ScopeLimits) -> Result<()> {
        ensure!(
            !scope.provider.is_empty()
                && !scope.account_key.is_empty()
                && !scope.model_group.is_empty(),
            "empty quota scope"
        );
        let data = serde_json::to_string(&scope.limits)?;
        self.db.write(move |tx| {
            // Changing quotas never erases a provider's Retry-After.
            let changed = tx.execute(
                "INSERT INTO quota_scopes(provider, account_key, model_group, limits_json)
                 SELECT ?, ?, ?, ? FROM daemon_epochs WHERE epoch_id=? AND stopped_ms IS NULL
                 ON CONFLICT(provider,account_key,model_group) DO UPDATE SET
                     limits_json=excluded.limits_json",
                params![
                    scope.provider,
                    scope.account_key,
                    scope.model_group,
                    data,
                    epoch.as_str()
                ],
            )?;
            ensure!(changed == 1, "stale quota owner");
            Ok(())
        })
    }

    fn enqueue(&self, request: TurnRequest, now: i64) -> Result<CallId> {
        self.write_at(now, move |tx, now| queue::enqueue(tx, request, now))
    }

    fn pending(&self, epoch: EpochId, now: i64) -> Result<Vec<QueuedCall>> {
        // The normal path only reads a snapshot. On expiry, recheck inside
        // BEGIN IMMEDIATE so a concurrent heartbeat cannot lose a live lease.
        let ready = self.db.read(|conn| {
            let at = now.max((self.clock)()?);
            if queue::invalid(conn, epoch.as_str(), at, false)?.is_empty() {
                Ok(Some(queue::pending(conn, epoch.as_str(), now, false)?))
            } else {
                Ok(None)
            }
        })?;
        if let Some(ready) = ready {
            return Ok(ready);
        }
        self.write_at(now, move |tx, at| {
            for id in queue::invalid(tx, epoch.as_str(), at, false)? {
                queue::close_waiter(tx, id.as_str(), at)?;
            }
            queue::pending(tx, epoch.as_str(), now, false)
        })
    }

    fn overflow(&self, epoch: EpochId, now: i64) -> Result<Vec<QueuedCall>> {
        self.db
            .read(|conn| queue::pending(conn, epoch.as_str(), now, true))
    }

    fn queued_count(&self, epoch: EpochId) -> Result<usize> {
        self.db.read(|conn| {
            let count: i64 = conn.query_row(
                "SELECT count(*) FROM calls c JOIN turns t USING(turn_id)
                 JOIN attempts a USING(attempt_id) WHERE c.state='queued' AND a.epoch_id=?",
                [epoch.as_str()],
                |r| r.get(0),
            )?;
            Ok(count.try_into()?)
        })
    }

    fn next_deadline(&self, epoch: EpochId) -> Result<Option<i64>> {
        self.db.read(|conn| {
            Ok(conn.query_row(
                "SELECT min(min(a.lease_until_ms,
                      coalesce(k.deadline_ms,a.lease_until_ms),
                      coalesce(r.deadline_ms,a.lease_until_ms),
                      json_extract(e.payload_json,'$.request.deadline_ms')))
                 FROM calls c JOIN turns t USING(turn_id) JOIN attempts a USING(attempt_id)
                 JOIN tasks k USING(task_id) JOIN runs r ON r.run_id=c.run_id
                 JOIN events e ON e.source_id='model.queue' AND e.source_event_id=c.call_id
                 WHERE a.epoch_id=? AND (c.state='queued' OR c.slot IS NOT NULL)",
                [epoch.as_str()],
                |r| r.get(0),
            )?)
        })
    }

    fn revoked(&self, epoch: EpochId, now: i64) -> Result<Vec<CallId>> {
        self.db
            .read(|conn| queue::invalid(conn, epoch.as_str(), now.max((self.clock)()?), true))
    }

    fn reserve(
        &self,
        call: QueuedCall,
        slot: u8,
        amount: i64,
        gate: Gate,
        now: i64,
    ) -> Result<Decision> {
        self.write_at(now, move |tx, now| {
            admission::reserve(tx, &call, slot, amount, &gate, now)
        })
    }

    fn commit_intent(&self, call: QueuedCall, gate: Gate, now: i64) -> Result<Decision> {
        self.write_at(now, move |tx, now| admission::intent(tx, &call, &gate, now))
    }

    fn observe(&self, id: CallId, epoch: EpochId, observation: Observation) -> Result<()> {
        let (sent, headers, status, request, first) = match observation {
            Observation::Sent(ns) => (Some(ns), None, None, None, None),
            Observation::Headers {
                ns,
                status,
                request_id,
            } => {
                // Only successful headers open a normal response stream.
                let opened = (200..300).contains(&status).then_some(ns);
                (None, opened, Some(status), request_id, None)
            }
            Observation::FirstToken(ns) => (None, None, None, None, Some(ns)),
        };
        self.db.write(move |tx| {
            // Subsequent observations cannot overwrite the first timestamp.
            let changed = tx.execute(
                "UPDATE calls
                 SET sent_ns=coalesce(sent_ns,?3), headers_ns=coalesce(headers_ns,?4),
                     http_status=coalesce(http_status,?5),
                     provider_request_id=coalesce(provider_request_id,?6),
                     first_token_ns=coalesce(first_token_ns,?7)
                 WHERE call_id=?1 AND epoch_id=?2 AND state='in_flight'
                   AND EXISTS(SELECT 1 FROM daemon_epochs WHERE epoch_id=?2 AND stopped_ms IS NULL)",
                params![id.as_str(), epoch.as_str(), sent, headers, status, request, first],
            )?;
            ensure!(changed == 1, "inactive model call");
            Ok(())
        })
    }

    fn finish(&self, call: QueuedCall, outcome: Finish, now: i64) -> Result<()> {
        self.write_at(now, move |tx, now| finish::complete(tx, call, outcome, now))
    }

    fn cancel_call(&self, id: CallId, epoch: EpochId, now: i64) -> Result<()> {
        self.write_at(now, move |tx, now| {
            queue::cancel(tx, id.as_str(), epoch.as_str(), now)
        })
    }

    fn settle(
        &self,
        id: CallId,
        usage: Usage,
        actual_micro_usd: i64,
        now: i64,
    ) -> Result<Settlement> {
        self.write_at(now, move |tx, now| {
            finish::settle(tx, id.as_str(), usage, actual_micro_usd, now)
        })
    }
}

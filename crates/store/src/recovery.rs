//! Recovery runs under the daemon lock. A timeout alone is never proof that an
//! external write stopped or that a model request did not reach the provider.
use crate::{Store, event};
use anyhow::{Result, ensure};
use meteg_core::valid_id;
use meteg_runtime::recovery::{self, Recovery};
use rusqlite::{Row, Transaction, params};
use serde_json::json;
use std::collections::BTreeSet;

fn active(tx: &Transaction<'_>, epoch: &str, now: i64) -> Result<()> {
    let active = tx.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM daemon_epochs
             WHERE epoch_id=? AND stopped_ms IS NULL AND started_ms<=?
         )",
        params![epoch, now],
        |r| r.get::<_, bool>(0),
    )?;
    ensure!(active, "inactive daemon epoch");
    Ok(())
}

impl Store {
    /// Only the owner of the exclusive state-directory lock calls this.
    pub fn start_epoch(&self, epoch: &str, now: i64) -> Result<()> {
        ensure!(valid_id(epoch) && now >= 0, "invalid epoch");
        let epoch = epoch.to_owned();
        self.db.write(move |tx| {
            tx.execute(
                "UPDATE daemon_epochs SET stopped_ms=? WHERE stopped_ms IS NULL",
                [now],
            )?;
            tx.execute(
                "INSERT INTO daemon_epochs(epoch_id, started_ms) VALUES (?, ?)",
                params![epoch, now],
            )?;
            recover_transport(tx, now)?;
            reconcile(tx, &epoch, now, false)
        })
    }

    pub fn stop_epoch(&self, epoch: &str, now: i64) -> Result<()> {
        let epoch = epoch.to_owned();
        self.db.write(move |tx| {
            active(tx, &epoch, now)?;
            reconcile(tx, &epoch, now, true)?;
            let stopped = tx.execute(
                "UPDATE daemon_epochs SET stopped_ms=? WHERE epoch_id=? AND stopped_ms IS NULL",
                params![now, epoch],
            )?;
            ensure!(stopped == 1, "epoch lost");
            Ok(())
        })
    }

    /// An attempt can lose authority before its local HTTP body is gone.
    /// Leave cancellation pending until the broker commits the slot release.
    pub fn maintain(&self, epoch: &str, now: i64) -> Result<()> {
        let epoch = epoch.to_owned();
        self.db.write(move |tx| {
            active(tx, &epoch, now)?;
            reconcile(tx, &epoch, now, false)?;

            let mut query = tx.prepare(
                "SELECT o.dispatch_id, o.kind, e.run_id
                 FROM outbox o JOIN events e USING(event_id)
                 WHERE o.state='pending' AND o.not_before_ms<=? AND o.kind IN (?, ?, ?, ?)
                   AND (o.kind=?2 OR NOT EXISTS (
                       SELECT 1 FROM calls c JOIN turns t USING(turn_id)
                       JOIN attempts a USING(attempt_id) JOIN tasks k USING(task_id)
                       WHERE c.run_id=e.run_id AND c.slot IS NOT NULL
                         AND k.current_attempt_id IS NOT a.attempt_id
                   ))
                 ORDER BY o.event_id LIMIT 64",
            )?;
            let pending = query
                .query_map(
                    params![
                        now,
                        recovery::PLAN,
                        recovery::CANCEL_RUN,
                        recovery::CANCEL_TASK,
                        recovery::REQUEUE,
                    ],
                    dispatch,
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (id, kind, run) in pending {
                let claimed = tx.execute(
                    "UPDATE outbox
                     SET state='claimed', owner_epoch=?, lease_until_ms=?, tries=tries+1
                     WHERE dispatch_id=? AND state='pending'",
                    params![epoch, now.saturating_add(30_000), id],
                )?;
                ensure!(claimed == 1, "dispatch lost");

                apply_local_effect(tx, &kind, &run, &id, now)?;

                let completed = tx.execute(
                    "UPDATE outbox SET state='done', lease_until_ms=NULL
                     WHERE dispatch_id=? AND owner_epoch=? AND state='claimed'",
                    [&id, &epoch],
                )?;
                ensure!(completed == 1, "effect owner changed");
            }
            Ok(())
        })
    }
}

fn dispatch(row: &Row<'_>) -> rusqlite::Result<(String, String, String)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

fn apply_local_effect(
    tx: &Transaction<'_>,
    kind: &str,
    run: &str,
    dispatch: &str,
    now: i64,
) -> Result<()> {
    match kind {
        recovery::PLAN => {
            let started = tx.execute(
                "UPDATE runs SET state='running', updated_ms=?
                 WHERE run_id=? AND state='planning'",
                params![now, run],
            )?;
            if started == 1 {
                tx.execute(
                    "UPDATE tasks SET state='ready', ready_ms=?
                     WHERE run_id=? AND state='waiting'
                       AND NOT EXISTS (SELECT 1 FROM dependencies d WHERE d.task_id=tasks.task_id)",
                    params![now, run],
                )?;
                event(tx, run, "run.started", json!({}), now)?;
            }
        }
        recovery::CANCEL_RUN | recovery::CANCEL_TASK | recovery::REQUEUE => {
            if drain_cancelled(tx, run, now)? {
                block(tx, run, now)?;
            } else if kind == recovery::REQUEUE {
                // A concurrent cancel, new generation, or invalidated parent fences this intent.
                let ready = tx.prepare(
                    "UPDATE tasks SET state='ready', ready_ms=?1
                     WHERE run_id=?2 AND state='waiting' AND current_attempt_id IS NULL
                       AND EXISTS (SELECT 1 FROM runs WHERE run_id=?2 AND state='running')
                       AND EXISTS (SELECT 1 FROM outbox o WHERE o.dispatch_id=?3
                            AND tasks.task_id=json_extract(o.payload_json,'$.task_id')
                            AND CAST(tasks.generation AS TEXT)=json_extract(o.payload_json,'$.generation'))
                       AND NOT EXISTS (SELECT 1 FROM dependencies d JOIN tasks p ON p.task_id=d.parent_id
                            WHERE d.task_id=tasks.task_id AND p.state<>'submitted')
                     RETURNING task_id")?
                    .query_map(params![now, run, dispatch], |r| r.get::<_,String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                for task in ready {
                    event(tx, run, "task.ready", json!({"task_id":task}), now)?;
                }
            } else if kind == recovery::CANCEL_RUN {
                let cancelled = tx.execute(
                    "UPDATE runs SET state='cancelled', updated_ms=?
                     WHERE run_id=? AND state='cancelling'",
                    params![now, run],
                )?;
                if cancelled == 1 {
                    event(tx, run, "run.cancelled", json!({}), now)?;
                }
            }
        }
        _ => unreachable!("only local effects are selected"),
    }
    Ok(())
}

fn block(tx: &Transaction<'_>, run: &str, now: i64) -> Result<()> {
    let changed = tx.execute(
        "UPDATE runs SET state='blocked', blocked_reason='outcome_unknown', updated_ms=?
         WHERE run_id=? AND state NOT IN ('accepted', 'cancelled', 'failed')
           AND (state<>'blocked' OR blocked_reason IS NOT 'outcome_unknown')",
        params![now, run],
    )?;
    if changed == 1 {
        event(
            tx,
            run,
            "run.blocked",
            json!({"reason": "outcome_unknown"}),
            now,
        )?;
    }
    Ok(())
}

fn reconcile(tx: &Transaction<'_>, epoch: &str, now: i64, shutdown: bool) -> Result<()> {
    let mut changed = BTreeSet::new();
    let mut unknown = BTreeSet::new();

    let mut query = tx.prepare(
        "SELECT o.dispatch_id, o.kind, e.run_id
         FROM outbox o JOIN events e USING(event_id)
         WHERE o.state='claimed' AND (o.owner_epoch<>?1 OR ?3 OR
             (o.lease_until_ms<=?2 AND NOT EXISTS (
                 SELECT 1 FROM calls c WHERE c.slot IS NOT NULL
                   AND o.effect_key='model.send/' || c.call_id AND c.epoch_id=?1
             ))
         )",
    )?;
    let lost = query
        .query_map(params![epoch, now, shutdown], dispatch)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, kind, run) in lost {
        let next = match recovery::lost_owner(&kind) {
            Recovery::RetryLocal => "pending",
            Recovery::Unknown => {
                unknown.insert(run.clone());
                "unknown"
            }
        };
        tx.execute(
            "UPDATE outbox SET state=?, owner_epoch=NULL, lease_until_ms=NULL
             WHERE dispatch_id=?",
            [next, &id],
        )?;
        changed.insert(run);
    }

    let mut query = tx.prepare(
        "SELECT run_id, attempt_id FROM attempts
         WHERE state IN ('leased', 'executing')
           AND (epoch_id<>?1 OR ?3 OR
               (lease_until_ms<=?2 AND NOT EXISTS (
                   SELECT 1 FROM turns t JOIN calls c USING(turn_id)
                   WHERE t.attempt_id=attempts.attempt_id AND c.slot IS NOT NULL
               ))
           )",
    )?;
    let attempts = query
        .query_map(params![epoch, now, shutdown], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (run, id) in attempts {
        let next = if close_attempt(tx, &id, now)? {
            unknown.insert(run.clone());
            "blocked"
        } else {
            "ready"
        };
        tx.execute(
            "UPDATE tasks SET state=?, current_attempt_id=NULL, ready_ms=?
             WHERE current_attempt_id=? AND state='running'",
            params![next, now, id],
        )?;
        changed.insert(run);
    }

    // A run may lose several effects and attempts in one recovery pass.
    for run in changed {
        tx.execute(
            "UPDATE runs SET revision=revision+1, updated_ms=?
             WHERE run_id=? AND state NOT IN ('accepted', 'cancelled', 'failed')",
            params![now, run],
        )?;
        let unresolved = unknown.contains(&run);
        if unresolved {
            block(tx, &run, now)?;
        }
        event(
            tx,
            &run,
            "run.recovered",
            json!({"reconciliation_required": unresolved}),
            now,
        )?;
    }
    Ok(())
}

/// Return true if any outstanding effect prevents safe cancellation.
fn drain_cancelled(tx: &Transaction<'_>, run: &str, now: i64) -> Result<bool> {
    let mut stmt = tx.prepare(
        "SELECT a.attempt_id FROM attempts a JOIN tasks t USING(task_id, run_id)
         WHERE a.run_id=? AND a.state IN ('leased', 'executing')
           AND (t.state='cancelled' OR t.current_attempt_id IS NOT a.attempt_id)",
    )?;
    let ids = stmt
        .query_map([run], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut blocked = false;
    for id in ids {
        blocked |= close_attempt(tx, &id, now)?;
    }
    if blocked {
        return Ok(true);
    }
    let unresolved = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM attempts WHERE run_id=? AND state='unknown')
             OR EXISTS (
                 SELECT 1 FROM outbox o JOIN events e USING(event_id)
                 WHERE e.run_id=? AND o.state='unknown'
             )",
        [run, run],
        |r| r.get(0),
    )?;
    Ok(unresolved)
}

/// Reclaim only local resources whose owner is known to be gone.
/// Return true if the attempt still has unresolved external effects.
fn close_attempt(tx: &Transaction<'_>, id: &str, now: i64) -> Result<bool> {
    let mut cancel = tx.prepare(
        "UPDATE calls SET state='cancelled', ended_ms=?1, reason='cancelled'
         WHERE state='queued' AND turn_id IN (SELECT turn_id FROM turns WHERE attempt_id=?2)
         RETURNING run_id, call_id",
    )?;
    let cancelled = cancel
        .query_map(params![now, id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (run, call) in cancelled {
        event(tx, &run, "call.cancelled", json!({"call_id":call}), now)?;
    }
    tx.execute(
        "UPDATE tool_executions SET state='unknown'
         WHERE attempt_id=? AND state IN ('prepared', 'running')",
        [id],
    )?;
    // User cancellation has already detached the task. Otherwise reassigning
    // an interrupted send without resolving its bill can duplicate the call.
    let unresolved = tx.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM calls c JOIN turns t USING(turn_id)
             WHERE t.attempt_id=?1 AND (c.slot IS NOT NULL OR c.state='unknown')
         ) OR EXISTS (
             SELECT 1 FROM turns t JOIN calls c USING(turn_id)
             JOIN reservations b USING(call_id)
             JOIN tasks k ON k.current_attempt_id=t.attempt_id
             WHERE t.attempt_id=?1 AND k.state='running'
               AND c.state IN ('interrupted','failed') AND b.state='uncertain'
         ) OR EXISTS (
             SELECT 1 FROM tool_executions
             WHERE attempt_id=?1 AND state IN ('prepared', 'running', 'unknown')
         ) OR EXISTS (
             SELECT 1 FROM workspaces
             WHERE attempt_id=?1 AND mode<>'read' AND state<>'released'
         )",
        [id],
        |r| r.get::<_, bool>(0),
    )?;
    tx.execute(
        "UPDATE workspaces SET state=CASE WHEN mode='read' THEN 'released' ELSE 'quarantined' END
         WHERE attempt_id=? AND state<>'released'",
        [id],
    )?;
    let next = if unresolved { "unknown" } else { "cancelled" };
    tx.execute(
        "UPDATE turns SET state=?
         WHERE attempt_id=? AND state IN ('waiting', 'active')
           AND NOT EXISTS (
               SELECT 1 FROM calls WHERE calls.turn_id=turns.turn_id AND slot IS NOT NULL
           )",
        [next, id],
    )?;
    let closed = tx.execute(
        "UPDATE attempts SET state=?, ended_ms=?
         WHERE attempt_id=? AND state IN ('leased', 'executing')",
        params![next, now, id],
    )?;
    ensure!(closed == 1, "attempt no longer owned");
    Ok(unresolved)
}

/// After acquiring the OS lock no stream from the previous process can be
/// alive locally, even if shutdown already marked its attempt unknown.
fn recover_transport(tx: &Transaction<'_>, now: i64) -> Result<()> {
    tx.execute(
        "UPDATE reservations
         SET state=CASE WHEN c.intent_ms IS NULL THEN 'released' ELSE 'uncertain' END,
             resolved_ms=CASE WHEN c.intent_ms IS NULL THEN ? END
         FROM calls c
         WHERE c.call_id=reservations.call_id AND reservations.state='held' AND c.slot IS NOT NULL",
        [now],
    )?;
    tx.execute(
        "UPDATE outbox SET state='cancelled'
         WHERE state='pending' AND kind='model.send' AND effect_key IN (
             SELECT 'model.send/' || call_id FROM calls WHERE slot IS NOT NULL AND intent_ms IS NULL
         )",
        [],
    )?;
    let mut release = tx.prepare(
        "UPDATE calls
         SET state=CASE WHEN intent_ms IS NULL THEN 'cancelled' ELSE 'unknown' END,
             reason=CASE WHEN intent_ms IS NULL THEN 'cancelled' ELSE 'transport_unknown' END,
             slot=NULL, ended_ms=?
         WHERE slot IS NOT NULL RETURNING run_id, call_id, state",
    )?;
    let released = release
        .query_map([now], dispatch)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (run, call, state) in released {
        event(
            tx,
            &run,
            "call.finished",
            json!({"call_id": call, "state": state}),
            now,
        )?;
    }
    tx.execute(
        "UPDATE turns SET state='unknown'
         WHERE state='active' AND attempt_id IN (
             SELECT attempt_id FROM attempts WHERE state='unknown'
         )",
        [],
    )?;
    Ok(())
}

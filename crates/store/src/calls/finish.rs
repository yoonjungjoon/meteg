//! Complete only after local transport closure. Slot, billing, outbox, turn and
//! optional successor change atomically, even if authorization was revoked.
use super::queue;
use crate::event;
use anyhow::{Context, Result, ensure};
use meteg_runtime::ports::*;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::json;

pub(super) fn settle(
    tx: &Transaction<'_>,
    id: &str,
    usage: Usage,
    actual: i64,
    now: i64,
) -> Result<Settlement> {
    ensure!(actual >= 0 && now >= 0, "negative settlement");
    let (run, state, amount, previous): (String, String, Option<i64>, Option<String>) = tx
        .query_row(
            "SELECT c.run_id,b.state,b.actual_micro_usd,b.usage_json
         FROM reservations b JOIN calls c USING(call_id)
         WHERE c.call_id=? AND c.slot IS NULL AND c.intent_ms IS NOT NULL",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
    if state == "settled" {
        if amount == Some(actual)
            && previous
                .as_deref()
                .map(serde_json::from_str::<Usage>)
                .transpose()?
                == Some(usage)
        {
            return Ok(Settlement::Duplicate);
        }
        event(
            tx,
            &run,
            "call.settlement_conflict",
            json!({"call_id":id,"reported_micro_usd":actual.to_string(),"usage":usage}),
            now,
        )?;
        return Ok(Settlement::Conflict);
    }
    ensure!(
        tx.execute(
            "UPDATE reservations SET state='settled',actual_micro_usd=?,usage_json=?,resolved_ms=?
         WHERE call_id=? AND state IN ('held','uncertain')",
            params![actual, serde_json::to_string(&usage)?, now, id]
        )? == 1,
        "reservation cannot be settled"
    );
    event(
        tx,
        &run,
        "call.settled",
        json!({"call_id":id,"actual_micro_usd":actual.to_string()}),
        now,
    )?;
    Ok(Settlement::Applied)
}

fn resolve(
    tx: &Transaction<'_>,
    call: &QueuedCall,
    outcome: &Finish,
    sent_intent: bool,
    now: i64,
) -> Result<()> {
    let id = call.id.as_str();
    let effect = format!("model.send/{id}");
    if !sent_intent {
        let released = tx.execute(
            "UPDATE reservations SET state='released',resolved_ms=? WHERE call_id=? AND state='held'",
            params![now, id],
        )?;
        ensure!(released == 1, "missing model reservation");
        ensure!(
            tx.execute(
                "UPDATE outbox SET state='cancelled' WHERE effect_key=? AND state='pending'",
                [effect]
            )? == 1,
            "missing pending delivery"
        );
        return Ok(());
    }
    if let (Some(usage), Some(actual)) = (outcome.usage, outcome.actual_micro_usd) {
        settle(tx, id, usage, actual, now)?;
    } else {
        // Missing stream, usage or price does not prove a free request.
        ensure!(
            tx.execute(
                "UPDATE reservations SET state='uncertain' WHERE call_id=? AND state='held'",
                [id]
            )? == 1,
            "missing held cost"
        );
    }
    let state = if outcome.kind == EndKind::Unknown {
        "unknown"
    } else {
        "done"
    };
    ensure!(
        tx.execute(
            "UPDATE outbox SET state=?,lease_until_ms=NULL
         WHERE effect_key=? AND state='claimed' AND owner_epoch=?",
            params![state, effect, call.request.lease.epoch_id.as_str()]
        )? == 1,
        "not owner of delivery"
    );
    if let Some(until) = outcome.cooldown_until_ms {
        let route = &call.request.route;
        tx.execute(
            "INSERT INTO quota_scopes(provider,account_key,model_group,limits_json,cooldown_until_ms)
             VALUES(?,?,'*','{}',?)
             ON CONFLICT(provider,account_key,model_group) DO UPDATE SET
                cooldown_until_ms=max(cooldown_until_ms,excluded.cooldown_until_ms)",
            params![route.provider,route.account_key,until],
        )?;
    }
    Ok(())
}

pub(super) fn complete(
    tx: &Transaction<'_>,
    call: QueuedCall,
    mut outcome: Finish,
    now: i64,
) -> Result<()> {
    queue::check_payload(tx, &call)?;
    let id = call.id.as_str();
    let run = call.request.lease.run_id.as_str();
    let active: Option<(String, bool, Option<u16>)> = tx
        .query_row(
            "SELECT c.state,c.reason IS 'cancel_requested',c.http_status
         FROM calls c JOIN turns t USING(turn_id) JOIN attempts a USING(attempt_id)
         WHERE c.call_id=?1 AND a.epoch_id=?2 AND (c.epoch_id=?2 OR c.state='queued')
           AND (c.slot IS NOT NULL OR c.state='queued')",
            [id, call.request.lease.epoch_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((stage, cancel, status)) = active else {
        // A replay never reopens the turn or issues another retry. A late
        // usage report is still valuable and can conflict with the first bill.
        if let (Some(usage), Some(actual)) = (outcome.usage, outcome.actual_micro_usd) {
            settle(tx, id, usage, actual, now)?;
        }
        return Ok(());
    };
    let intent = stage == "in_flight";
    ensure!(
        intent || matches!(outcome.kind, EndKind::Cancelled | EndKind::Failed),
        "cannot complete an unsent call as sent"
    );
    let current = !cancel && queue::current(tx, &call, now)?;
    if !current {
        outcome.retry = None;
        if outcome.kind != EndKind::Unknown {
            outcome.kind = if intent {
                EndKind::Interrupted
            } else {
                EndKind::Cancelled
            };
            if !cancel && !intent && now >= call.request.deadline_ms {
                outcome.reason = Some("deadline".into());
            } else if cancel || outcome.reason.is_none() {
                outcome.reason = Some("cancelled".into());
            }
        }
    }
    let (state, turn_state) = match outcome.kind {
        EndKind::Succeeded => ("succeeded", "done"),
        EndKind::Failed => ("failed", "failed"),
        EndKind::Cancelled => ("cancelled", "cancelled"),
        EndKind::Interrupted => ("interrupted", if current { "failed" } else { "cancelled" }),
        EndKind::Unknown => ("unknown", "unknown"),
    };
    ensure!(
        tx.execute(
            "UPDATE calls SET state=?,slot=NULL,ended_ns=?,ended_ms=?,reason=?
         WHERE call_id=? AND state=?",
            params![state, outcome.ended_ns, now, outcome.reason, id, stage]
        )? == 1,
        "call ownership changed"
    );
    if stage != "queued" {
        resolve(tx, &call, &outcome, intent, now)?;
    }
    event(
        tx,
        run,
        "call.finished",
        json!({"call_id":id,"state":state,"reason":outcome.reason}),
        now,
    )?;

    let can_retry = match outcome.kind {
        EndKind::Cancelled => !intent,
        EndKind::Failed => matches!(status, Some(429 | 500..=599)),
        _ => false,
    };
    if let Some(retry) = outcome.retry.filter(|_| can_retry) {
        let mut request = call.request;
        ensure!(
            retry.route == request.route || Some(&retry.route) == request.fallback.as_ref(),
            "unknown fallback model"
        );
        if retry.route != request.route {
            request.route = retry.route;
            request.fallback = None;
        }
        let n = call
            .try_no
            .checked_add(1)
            .context("try counter exhausted")?;
        queue::insert(
            tx,
            request,
            call.project_id,
            n,
            now,
            retry.not_before_ms.max(now),
        )?;
    } else {
        tx.execute(
            "UPDATE turns SET state=? WHERE turn_id=? AND state='active'",
            [turn_state, call.request.turn.turn_id.as_str()],
        )?;
    }
    Ok(())
}

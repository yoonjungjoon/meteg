//! Each gate sees the current serializable snapshot, not a cached allowance.
//! Delay, budget and quota denials never acquire a durable slot or effect.
use super::queue;
use crate::event;
use anyhow::{Context, Result, ensure};
use meteg_runtime::ports::*;
use rusqlite::{Transaction, params};
use serde_json::json;
use uuid::Uuid;

fn gate_decision(
    tx: &Transaction<'_>,
    call: &QueuedCall,
    candidate: Option<i64>,
    gate: &Gate,
    now: i64,
) -> Result<Decision> {
    queue::check_payload(tx, call)?;
    let stage = if candidate.is_some() {
        "queued"
    } else {
        "reserved"
    };
    let id = call.id.as_str();
    let eligible: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM calls WHERE call_id=? AND state=?
             AND reason IS NOT 'cancel_requested')",
        [id, stage],
        |r| r.get(0),
    )?;
    if eligible && call.request.deadline_ms <= now {
        return Ok(Decision::Reject("deadline".into()));
    }
    if !eligible || !queue::current(tx, call, now)? {
        return Ok(Decision::Reject("cancelled".into()));
    }
    if call.not_before_ms > now {
        return Ok(Decision::Wait {
            reason: "retry_delay".into(),
            until_ms: Some(call.not_before_ms),
        });
    }
    // At intent time this call is already included in held. Avoid summing
    // separately, and avoid adding i64 counters past the SQLite limit.
    let (budget, spent, held): (i64, i64, i64) = tx.query_row(
        "SELECT r.budget_micro_usd,coalesce(b.spent,0),coalesce(b.held,0)
         FROM runs r LEFT JOIN run_costs b USING(run_id) WHERE r.run_id=?",
        [call.request.lease.run_id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let cost = candidate.unwrap_or(0);
    if budget - spent < cost {
        return Ok(Decision::Reject("budget_exhausted".into()));
    }
    if budget - spent - held < cost {
        return Ok(Decision::Wait {
            reason: "budget_reserved".into(),
            until_ms: None,
        });
    }
    let route = &call.request.route;
    let cooldown: i64 = tx.query_row(
        "SELECT coalesce(max(cooldown_until_ms),0) FROM quota_scopes
         WHERE provider=? AND account_key=? AND model_group IN ('*',?)",
        params![route.provider, route.account_key, route.model_group],
        |r| r.get(0),
    )?;
    let mut stmt = tx.prepare(
        "SELECT c.model_group,c.intent_ms,c.slot IS NOT NULL,b.usage_json,b.estimate_in,b.max_out
         FROM calls c JOIN reservations b USING(call_id)
         WHERE c.provider=?1 AND c.account_key=?2 AND c.call_id<>?3
           AND (c.intent_ms>?4 OR c.slot IS NOT NULL)",
    )?;
    let mut rows = stmt.query(params![
        route.provider,
        route.account_key,
        id,
        now - WINDOW_MS
    ])?;
    let mut window = Vec::new();
    while let Some(row) = rows.next()? {
        let usage = match row.get::<_, Option<String>>(3)? {
            Some(data) => serde_json::from_str(&data)?,
            None => Usage {
                input: row.get(4)?,
                output: row.get(5)?,
            },
        };
        window.push(WindowEntry {
            model_group: row.get(0)?,
            intent_ms: row.get(1)?,
            occupied: row.get(2)?,
            usage,
        });
    }
    Ok(gate(&window, cooldown, now))
}

fn check(
    tx: &Transaction<'_>,
    call: &QueuedCall,
    candidate: Option<i64>,
    gate: &Gate,
    now: i64,
) -> Result<Decision> {
    let decision = gate_decision(tx, call, candidate, gate, now)?;
    if let Decision::Wait { reason, .. } = &decision {
        tx.execute(
            "UPDATE calls SET reason=?1 WHERE call_id=?2 AND state IN ('queued','reserved')
               AND reason IS NOT ?1 AND reason IS NOT 'cancel_requested'",
            params![reason, call.id.as_str()],
        )?;
    }
    Ok(decision)
}

pub(super) fn reserve(
    tx: &Transaction<'_>,
    call: &QueuedCall,
    slot: u8,
    amount: i64,
    gate: &Gate,
    now: i64,
) -> Result<Decision> {
    ensure!(
        (1..=MAX_SLOTS).contains(&slot) && amount >= 0,
        "invalid slot or amount"
    );
    let req = &call.request;
    let price = &req.route.price;
    let input = price
        .input_micro_usd
        .checked_mul(i64::from(req.estimate_in))
        .context("input cost overflow")?;
    let output = price
        .output_micro_usd
        .checked_mul(i64::from(req.max_output_tokens))
        .context("output cost overflow")?;
    ensure!(
        price.input_micro_usd >= 0
            && price.output_micro_usd >= 0
            && input.checked_add(output) == Some(amount),
        "wrong model price"
    );
    let decision = check(tx, call, Some(amount), gate, now)?;
    if decision != Decision::Allow {
        return Ok(decision);
    }
    let id = call.id.as_str();
    let epoch = req.lease.epoch_id.as_str();
    ensure!(
        tx.execute(
            "UPDATE calls SET state='reserved',slot=?1,epoch_id=?2,reason=NULL
         WHERE call_id=?3 AND state='queued' AND not_before_ms<=?4",
            params![slot, epoch, id, now]
        )? == 1,
        "lost reservation"
    );
    tx.execute(
        "INSERT INTO reservations(call_id,price_version,reserved_micro_usd,estimate_in,max_out,
                                  state,created_ms) VALUES(?,?,?,?,?,'held',?)",
        params![
            id,
            price.version,
            amount,
            req.estimate_in,
            req.max_output_tokens,
            now
        ],
    )?;
    let payload = json!({"call_id":id,"slot":slot});
    let seq = event(
        tx,
        req.lease.run_id.as_str(),
        "call.reserved",
        payload.clone(),
        now,
    )?;
    tx.execute(
        "INSERT INTO outbox(dispatch_id,event_id,kind,effect_key,payload_json,state,not_before_ms)
         VALUES(?,?,'model.send',?,?,'pending',?)",
        params![
            Uuid::new_v4().to_string(),
            seq,
            format!("model.send/{id}"),
            payload.to_string(),
            now
        ],
    )?;
    Ok(decision)
}

pub(super) fn intent(
    tx: &Transaction<'_>,
    call: &QueuedCall,
    gate: &Gate,
    now: i64,
) -> Result<Decision> {
    let decision = check(tx, call, None, gate, now)?;
    if decision != Decision::Allow {
        return Ok(decision);
    }
    let id = call.id.as_str();
    let epoch = call.request.lease.epoch_id.as_str();
    ensure!(
        tx.execute(
            "UPDATE calls SET state='in_flight',intent_ms=?,reason=NULL
         WHERE call_id=? AND state='reserved' AND epoch_id=?",
            params![now, id, epoch]
        )? == 1,
        "missing reservation"
    );
    ensure!(
        tx.execute(
            "UPDATE outbox SET state='claimed',owner_epoch=?,lease_until_ms=?,tries=tries+1
         WHERE effect_key=? AND state='pending'",
            params![epoch, call.request.deadline_ms, format!("model.send/{id}")]
        )? == 1,
        "send effect unavailable"
    );
    event(
        tx,
        call.request.lease.run_id.as_str(),
        "call.intent",
        json!({"call_id":id}),
        now,
    )?;
    Ok(decision)
}

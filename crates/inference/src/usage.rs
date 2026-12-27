//! Integer micro-dollar arithmetic and the accounting decision for a single try.
use crate::Outcome;
use anyhow::{Context, Result, ensure};
use meteg_runtime::ports::{EndKind, Finish, Price, QueuedCall, Retry, Route, TurnRequest, Usage};
use uuid::Uuid;

pub fn available(budget: i64, spent: i64, held: i64) -> Result<i64> {
    ensure!(budget >= 0 && spent >= 0 && held >= 0, "negative cost");
    Ok(budget.saturating_sub(spent).saturating_sub(held).max(0))
}

pub fn cost(price: &Price, usage: Usage) -> Result<i64> {
    ensure!(
        price.input_micro_usd >= 0 && price.output_micro_usd >= 0,
        "negative price"
    );
    let input = price
        .input_micro_usd
        .checked_mul(i64::from(usage.input))
        .context("input cost overflow")?;
    let output = price
        .output_micro_usd
        .checked_mul(i64::from(usage.output))
        .context("output cost overflow")?;
    input.checked_add(output).context("total cost overflow")
}

pub(crate) fn estimate(req: &TurnRequest, route: &Route) -> Result<i64> {
    for alias in [
        &route.provider,
        &route.account_key,
        &route.model_group,
        &route.model,
        &route.price.version,
    ] {
        ensure!(
            (1..=128).contains(&alias.len())
                && alias
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b)),
            "invalid model or account alias"
        );
    }
    ensure!(req.max_output_tokens > 0, "empty output allowance");
    cost(
        &route.price,
        Usage {
            input: req.estimate_in,
            output: req.max_output_tokens,
        },
    )
}

pub(crate) fn unsent(kind: EndKind, reason: String) -> Finish {
    Finish {
        kind,
        reason: Some(reason),
        ended_ns: None,
        usage: None,
        actual_micro_usd: None,
        cooldown_until_ms: None,
        retry: None,
    }
}

pub(crate) fn completion(
    call: &QueuedCall,
    outcome: Outcome,
    ended_ns: i64,
    now: i64,
    allow_retry: bool,
) -> Finish {
    let req = &call.request;
    let mut result = Finish {
        kind: outcome.kind,
        reason: outcome.reason,
        ended_ns: Some(ended_ns),
        usage: outcome.usage,
        actual_micro_usd: None,
        cooldown_until_ms: None,
        retry: None,
    };
    if let Some(usage) = outcome.usage {
        // Overruns are charged in full. An unrepresentable bill must be
        // reconciled, never silently clamped, treated as free, or retried.
        let Ok(actual) = cost(&req.route.price, usage) else {
            result.kind = EndKind::Unknown;
            result.reason = Some("cost_overflow".into());
            result.usage = None;
            return result;
        };
        result.actual_micro_usd = Some(actual);
    }
    // Account backpressure applies even when the individual request is
    // unsafe to repeat. In particular, a 429 is not a receipt for zero cost.
    if outcome.kind == EndKind::Failed
        && matches!(outcome.status, Some(429 | 500 | 502 | 503 | 504))
    {
        let base = 250_i64 << call.try_no.saturating_sub(1).min(6);
        let jitter = (Uuid::new_v4().as_u128() % base as u128) as i64;
        let delay = outcome
            .retry_after_ms
            .unwrap_or(0)
            .max(base)
            .saturating_add(jitter);
        let due = now.saturating_add(delay);
        result.cooldown_until_ms = Some(due);
        if allow_retry && outcome.retryable && call.try_no < 3 && due < req.deadline_ms {
            result.retry = Some(Retry {
                route: req.fallback.as_ref().unwrap_or(&req.route).clone(),
                not_before_ms: due,
            });
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uncertain_is_already_in_held_and_a_real_overrun_exhausts_budget() -> Result<()> {
        assert_eq!(available(2_500_000, 800_000, 200_000)?, 1_500_000);
        assert_eq!(available(10, 11, 0)?, 0);
        assert_eq!(available(1, i64::MAX, i64::MAX)?, 0);
        let price = Price {
            version: "v1".into(),
            input_micro_usd: i64::MAX,
            output_micro_usd: 1,
        };
        assert!(
            cost(
                &price,
                Usage {
                    input: 1,
                    output: 1
                }
            )
            .is_err()
        );
        assert!(
            cost(
                &price,
                Usage {
                    input: 2,
                    output: 0
                }
            )
            .is_err()
        );
        Ok(())
    }
}

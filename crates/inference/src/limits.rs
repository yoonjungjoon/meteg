//! Both account and model limits are evaluated against the same SQLite snapshot.
use anyhow::{Result, ensure};
use meteg_runtime::ports::{Decision, Gate, QueuedCall, Usage, WINDOW_MS, WindowEntry};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

pub trait Clock: Send + Sync + 'static {
    fn now_ms(&self) -> i64;
}
pub struct SystemClock;
impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| d.as_millis().try_into().ok())
            .unwrap_or(i64::MAX)
    }
}

pub use meteg_runtime::ports::Limits;

#[derive(Default)]
pub(crate) struct Quotas(HashMap<(String, String, String), Limits>);

impl Quotas {
    pub fn set(
        &mut self,
        provider: &str,
        account: &str,
        group: &str,
        limits: Limits,
    ) -> Result<()> {
        ensure!(
            !provider.is_empty() && !account.is_empty() && !group.is_empty(),
            "empty scope"
        );
        self.0.insert(
            (provider.to_owned(), account.to_owned(), group.to_owned()),
            limits,
        );
        Ok(())
    }

    pub fn gate(&self, call: &QueuedCall) -> Gate {
        let req = &call.request;
        let r = &req.route;
        let requested = Usage {
            input: req.estimate_in,
            output: req.max_output_tokens,
        };
        let limit = |group: &str| {
            self.0
                .get(&(r.provider.clone(), r.account_key.clone(), group.into()))
                .copied()
                .unwrap_or_default()
        };
        let account = limit("*");
        let model = limit(&r.model_group);
        let group = r.model_group.clone();
        Arc::new(move |entries, cooldown, now| {
            let mut all = Window::default();
            let mut selected = Window::default();
            for entry in entries {
                all.charge(entry, now);
                if entry.model_group == group {
                    selected.charge(entry, now);
                }
            }
            let a = all.check(account, requested);
            let b = selected.check(model, requested);
            if matches!(a, Decision::Reject(_)) {
                return a;
            }
            if matches!(b, Decision::Reject(_)) {
                return b;
            }
            if cooldown > now {
                return Decision::Wait {
                    reason: "rate_limited".into(),
                    until_ms: Some(cooldown),
                };
            }
            if a != Decision::Allow { a } else { b }
        })
    }
}

#[derive(Default)]
struct Window {
    occupied: u32,
    rpm: u32,
    input: u64,
    output: u64,
    next: Option<i64>,
}
impl Window {
    fn charge(&mut self, entry: &WindowEntry, now: i64) {
        if entry.occupied {
            self.occupied += 1;
        }
        // Reservations without intent also consume provisional rate headroom.
        // A slow stream older than a minute still occupies a concurrent slot.
        match entry.intent_ms {
            Some(t) => {
                let expires = t.saturating_add(WINDOW_MS);
                if expires <= now {
                    return;
                }
                self.next = Some(self.next.map_or(expires, |n| n.min(expires)));
            }
            None if !entry.occupied => return,
            None => {}
        }
        self.rpm = self.rpm.saturating_add(1);
        self.input = self.input.saturating_add(entry.usage.input.into());
        self.output = self.output.saturating_add(entry.usage.output.into());
    }

    fn check(&self, cap: Limits, requested: Usage) -> Decision {
        let (input, output) = (u64::from(requested.input), u64::from(requested.output));
        if input > cap.input_tpm || output > cap.output_tpm {
            return Decision::Reject("request_too_large".into());
        }
        if self.occupied >= u32::from(cap.concurrent) {
            return Decision::Wait {
                reason: "concurrency_limit".into(),
                until_ms: None,
            };
        }
        let reason = if self.rpm >= cap.rpm {
            "rpm_limit"
        } else if self.input > cap.input_tpm - input {
            "input_tpm"
        } else if self.output > cap.output_tpm - output {
            "output_tpm"
        } else {
            return Decision::Allow;
        };
        Decision::Wait {
            reason: reason.into(),
            until_ms: self.next,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn latest_usage_survives_slot_release_and_expires_at_one_minute() {
        let mut e = WindowEntry {
            model_group: "fast".into(),
            intent_ms: Some(7),
            occupied: false,
            usage: Usage {
                input: 3,
                output: 5,
            },
        };
        let mut w = Window::default();
        w.charge(&e, 60_006);
        let ask = Usage {
            input: 2,
            output: 3,
        };
        for (limits, reason) in [
            (
                Limits {
                    rpm: 1,
                    ..Default::default()
                },
                "rpm_limit",
            ),
            (
                Limits {
                    input_tpm: 4,
                    ..Default::default()
                },
                "input_tpm",
            ),
            (
                Limits {
                    output_tpm: 7,
                    ..Default::default()
                },
                "output_tpm",
            ),
        ] {
            assert_eq!(
                w.check(limits, ask),
                Decision::Wait {
                    reason: reason.into(),
                    until_ms: Some(60_007)
                }
            );
        }
        e.occupied = true;
        let mut w = Window::default();
        w.charge(&e, 60_007);
        assert_eq!(
            w.check(
                Limits {
                    rpm: 1,
                    ..Default::default()
                },
                ask
            ),
            Decision::Allow
        );
        assert!(matches!(
            w.check(
                Limits {
                    concurrent: 1,
                    ..Default::default()
                },
                ask
            ),
            Decision::Wait { until_ms: None, .. }
        ));
        assert!(matches!(
            w.check(
                Limits {
                    output_tpm: 2,
                    ..Default::default()
                },
                ask
            ),
            Decision::Reject(_)
        ));
    }
}

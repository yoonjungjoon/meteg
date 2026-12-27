use super::{Progress, Shared};
use crate::{Observer, Outcome, Transport, usage};
use anyhow::{Context, Result};
use meteg_core::{CallId, ProjectId};
use meteg_runtime::ports::{
    Decision, EndKind, MAX_SLOTS, Observation, QueuedCall, Retry, monotonic_ns,
};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, watch},
    task::{Id, JoinError, JoinSet},
};
use tokio_util::sync::CancellationToken;

struct Active {
    call: QueuedCall,
    slot: u8,
    cancel: CancellationToken,
    permit: OwnedSemaphorePermit,
}
type Completed = Result<(Id, (Outcome, i64)), JoinError>;

pub(super) struct Driver {
    shared: Arc<Shared>,
    transport: Arc<dyn Transport>,
    tasks: JoinSet<(Outcome, i64)>,
    active: HashMap<Id, Active>,
    last: Option<ProjectId>,
}

// This guard owns only live counters. The supervisor owns the permit and
// commits the terminal transaction even if the task panics.
struct Transfer(Arc<Shared>, CallId);
impl Drop for Transfer {
    fn drop(&mut self) {
        self.0.live.lock().unwrap().transfers.remove(&self.1);
    }
}
impl Transfer {
    fn observer(&self) -> Observer {
        let (shared, id) = (self.0.clone(), self.1.clone());
        Arc::new(move |observation| {
            {
                let mut live = shared.live.lock().unwrap();
                match &observation {
                    Observation::Sent(_) => {
                        live.transfers.insert(id.clone(), false);
                    }
                    Observation::Headers { status, .. } if (200..300).contains(status) => {
                        if let Some(open) = live.transfers.get_mut(&id) {
                            *open = true;
                        }
                    }
                    _ => {}
                }
            }
            shared
                .store
                .observe(id.clone(), shared.epoch.clone(), observation)
        })
    }
}

impl Driver {
    pub(super) fn new(shared: Arc<Shared>, transport: Arc<dyn Transport>) -> Self {
        Self {
            shared,
            transport,
            tasks: JoinSet::new(),
            active: HashMap::new(),
            last: None,
        }
    }

    pub(super) async fn run(mut self, progress: &watch::Sender<Progress>) -> Result<()> {
        let result = self.serve(progress).await;
        if result.is_err() {
            // The DB may still own a slot. Fence admission until the next
            // epoch reconciles the records. Always reap the other transports.
            self.shared.control.write().unwrap().paused = true;
            for entry in self.active.values() {
                entry.cancel.cancel();
            }
            while let Some(joined) = self.tasks.join_next_with_id().await {
                let _ = self.complete(joined);
            }
        }
        result
    }

    async fn serve(&mut self, progress: &watch::Sender<Progress>) -> Result<()> {
        loop {
            while let Some(joined) = self.tasks.try_join_next_with_id() {
                self.complete(joined)?;
            }
            let s = self.shared.clone();
            let ticket = s.sequence.load(Ordering::SeqCst);
            let now = s.now();
            let stopping = s.control.read().unwrap().stopping;
            if !self.active.is_empty() {
                let revoked = s.store.revoked(s.epoch.clone(), now)?;
                for active in self.active.values() {
                    if stopping
                        || revoked.contains(&active.call.id)
                        || active.call.request.deadline_ms <= now
                    {
                        active.cancel.cancel();
                    }
                }
            }

            // Also sweep expired queued calls when all 16 permits are occupied.
            let pending = s.store.pending(s.epoch.clone(), now)?;
            let mut due = None;
            if stopping {
                for call in pending {
                    s.store.cancel_call(call.id, s.epoch.clone(), now)?;
                }
            } else {
                // A retry can be accepted while all 64 project or 256
                // daemon queue entries are occupied. Scan overflow only
                // after dropping the primary page and only if it can help.
                let n = pending.len();
                let has_backlog = n >= meteg_runtime::ports::PROJECT_QUEUE
                    && s.store.queued_count(s.epoch.clone())? > n;
                let before = self.active.len();
                due = self.schedule(pending, true)?;
                let target = usize::from(s.control.read().unwrap().target);
                if has_backlog && self.active.len() < target {
                    if self.active.len() > before {
                        // Admissions moved the page boundary. Refill first.
                        continue;
                    }
                    let overflow = s.store.overflow(s.epoch.clone(), now)?;
                    if let Some(t) = self.schedule(overflow, false)? {
                        earlier(&mut due, t);
                    }
                }
            }
            let queued = s.store.queued_count(s.epoch.clone())?;
            s.live.lock().unwrap().queued = queued;
            if stopping && queued > 0 {
                continue;
            }
            if queued == 0 && self.active.is_empty() {
                if stopping {
                    return Ok(());
                }
                progress.send_replace(Progress::Idle(ticket));
            } else {
                progress.send_replace(Progress::Running);
                if let Some(t) = s.store.next_deadline(s.epoch.clone())? {
                    earlier(&mut due, t);
                }
                for active in self.active.values().filter(|a| !a.cancel.is_cancelled()) {
                    earlier(&mut due, active.call.request.deadline_ms);
                }
            }
            let timer = async {
                match due {
                    Some(t) => {
                        tokio::time::sleep(Duration::from_millis(
                            t.saturating_sub(s.now()).clamp(1, 86_400_000) as u64,
                        ))
                        .await
                    }
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                Some(joined)=self.tasks.join_next_with_id(), if !self.tasks.is_empty()=> self.complete(joined)?,
                _=s.signal.notified()=>{},
                _=timer=>{},
            }
        }
    }

    fn complete(&mut self, joined: Completed) -> Result<()> {
        let (id, outcome, end) = match joined {
            Ok((id, (outcome, end))) => (id, outcome, end),
            Err(err) => (
                err.id(),
                Outcome {
                    kind: EndKind::Unknown,
                    reason: Some("transport_unknown".into()),
                    status: None,
                    usage: None,
                    retry_after_ms: None,
                    retryable: false,
                },
                monotonic_ns(),
            ),
        };
        let Active {
            call,
            permit,
            cancel,
            ..
        } = self.active.remove(&id).context("unknown transfer")?;
        let s = &self.shared;
        let now = s.now();
        let allow = !cancel.is_cancelled() && !s.control.read().unwrap().stopping;
        let finish = usage::completion(&call, outcome, end, now, allow);
        if let Err(err) = s.store.finish(call, finish, now) {
            // Quarantine the permit. A failed terminal write must never
            // make its slot available to another task in this process.
            permit.forget();
            return Err(err.context("could not persist model completion"));
        }
        drop(permit);
        Ok(())
    }

    fn schedule(&mut self, pending: Vec<QueuedCall>, primary: bool) -> Result<Option<i64>> {
        let s = self.shared.clone();
        let mut projects: BTreeMap<ProjectId, VecDeque<QueuedCall>> = BTreeMap::new();
        let mut waits = HashMap::new();
        let mut due = None;
        let now = s.now();
        for call in pending {
            earlier(&mut due, call.request.deadline_ms);
            if call.not_before_ms > now {
                earlier(&mut due, call.not_before_ms);
                waits.insert(call.id, "retry_delay".into());
            } else {
                projects
                    .entry(call.project_id.clone())
                    .or_default()
                    .push_back(call);
            }
        }
        let mut ring: VecDeque<_> = projects.into_iter().collect();
        if let Some(last) = &self.last {
            let i = ring.iter().take_while(|(p, _)| p <= last).count();
            ring.rotate_left(i);
        }
        while let Some((project, mut calls)) = ring.pop_front() {
            while let Some(call) = calls.pop_front() {
                let full = {
                    let c = s.control.read().unwrap();
                    c.stopping || self.active.len() >= usize::from(c.target)
                };
                if full {
                    waits.insert(call.id, "target_full".into());
                    continue;
                }
                let id = call.id.clone();
                match self.try_start(call)? {
                    Decision::Allow => {
                        self.last = Some(project.clone());
                        break;
                    }
                    Decision::Wait { reason, until_ms } => {
                        if let Some(t) = until_ms {
                            earlier(&mut due, t);
                        }
                        waits.insert(id, reason);
                    }
                    Decision::Reject(_) => {}
                }
            }
            if !calls.is_empty() {
                ring.push_back((project, calls));
            }
        }
        if primary {
            s.live.lock().unwrap().waits = waits;
        }
        Ok(due)
    }

    fn try_start(&mut self, call: QueuedCall) -> Result<Decision> {
        let s = &self.shared;
        let amount = usage::estimate(&call.request, &call.request.route)?;
        let slot = (1..=MAX_SLOTS)
            .find(|n| self.active.values().all(|a| a.slot != *n))
            .context("slot accounting mismatch")?;
        let permit = s.permits.clone().try_acquire_owned()?;
        let gate = s.control.read().unwrap().quotas.gate(&call);
        let decision = s.store.reserve(call.clone(), slot, amount, gate, s.now())?;
        if decision != Decision::Allow {
            if let Decision::Reject(reason) = &decision {
                s.store.finish(
                    call,
                    usage::unsent(EndKind::Failed, reason.clone()),
                    s.now(),
                )?;
                s.wake();
            }
            return Ok(decision);
        }

        // Serialize target/limit changes with the send decision, not with HTTP.
        // A decrease during reservation therefore applies before the intent.
        let controls = s.control.read().unwrap();
        let intent = if controls.stopping {
            Decision::Reject("cancelled".into())
        } else if self.active.len() >= usize::from(controls.target) {
            Decision::Wait {
                reason: "target_full".into(),
                until_ms: None,
            }
        } else {
            s.store
                .commit_intent(call.clone(), controls.quotas.gate(&call), s.now())?
        };
        if intent != Decision::Allow {
            drop(controls);
            let now = s.now();
            let mut finish = usage::unsent(EndKind::Cancelled, "cancelled".into());
            match &intent {
                Decision::Wait { reason, until_ms } => {
                    finish.reason = Some(reason.clone());
                    finish.retry = Some(Retry {
                        route: call.request.route.clone(),
                        not_before_ms: until_ms.unwrap_or(now),
                    });
                }
                Decision::Reject(reason) => finish.reason = Some(reason.clone()),
                Decision::Allow => unreachable!(),
            }
            s.store.finish(call, finish, now)?;
            s.wake();
            return Ok(intent);
        }
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let request = call.clone();
        let transport = self.transport.clone();
        let transfer = Transfer(s.clone(), call.id.clone());
        let handle = self.tasks.spawn(async move {
            let outcome = transport
                .send_once(request, token, transfer.observer())
                .await;
            let end = monotonic_ns();
            drop(transfer);
            (outcome, end)
        });
        self.active.insert(
            handle.id(),
            Active {
                call,
                slot,
                cancel,
                permit,
            },
        );
        Ok(Decision::Allow)
    }
}

fn earlier(due: &mut Option<i64>, time: i64) {
    *due = Some(due.map_or(time, |d| d.min(time)));
}

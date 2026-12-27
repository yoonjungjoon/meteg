//! One scheduler per daemon. SQLite is the durable queue; a wakeup is only a hint.
//! The scheduler thread serializes admission, never HTTP or response processing.
use crate::{
    Clock, Limits, Transport,
    limits::{Quotas, SystemClock},
    usage,
};
use anyhow::{Context, Result, bail, ensure};
use meteg_core::{CallId, EpochId};
use meteg_runtime::ports::{CallStore, MAX_SLOTS, ModelBroker, ScopeLimits, TurnRequest};
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicU64, Ordering},
};
use tokio::{
    runtime::Handle,
    sync::{Notify, Semaphore, watch},
};

mod driver;
use driver::Driver;

pub struct BrokerConfig {
    pub target: u8,
    pub clock: Arc<dyn Clock>,
    pub initial_limits: Vec<ScopeLimits>,
}
impl Default for BrokerConfig {
    fn default() -> Self {
        Self {
            target: MAX_SLOTS,
            clock: Arc::new(SystemClock),
            initial_limits: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub target: u8,
    pub occupied: usize,
    pub available: usize,
    pub queued: usize,
    pub sending: usize,
    pub streaming: usize,
    pub paused: bool,
}

#[derive(Clone, Debug)]
enum Progress {
    Running,
    Idle(u64),
    Stopped,
    Failed(String),
}

#[derive(Default)]
struct Live {
    transfers: HashMap<CallId, bool>,
    queued: usize,
    waits: HashMap<CallId, String>,
}

struct Controls {
    target: u8,
    quotas: Quotas,
    stopping: bool,
    paused: bool,
}

struct Shared {
    epoch: EpochId,
    store: Arc<dyn CallStore>,
    clock: Arc<dyn Clock>,
    permits: Arc<Semaphore>,
    control: RwLock<Controls>,
    live: Mutex<Live>,
    signal: Notify,
    sequence: AtomicU64,
}

impl Shared {
    fn now(&self) -> i64 {
        self.clock.now_ms()
    }
    fn wake(&self) -> u64 {
        let n = self.sequence.fetch_add(1, Ordering::SeqCst) + 1;
        self.signal.notify_one();
        n
    }
    fn stop(&self) {
        self.control.write().unwrap().stopping = true;
        self.wake();
    }
}

pub struct Broker {
    shared: Arc<Shared>,
    progress: watch::Receiver<Progress>,
}

impl Broker {
    /// Call from a live Tokio runtime. A dedicated blocking task owns the
    /// short synchronous store transactions and drives the HTTP JoinSet.
    pub fn start(
        store: Arc<dyn CallStore>,
        epoch: EpochId,
        transport: Arc<dyn Transport>,
        config: BrokerConfig,
    ) -> Result<Arc<Self>> {
        ensure!(
            (1..=MAX_SLOTS).contains(&config.target),
            "target must be 1..=16"
        );
        let rt = Handle::try_current().context("broker needs a Tokio runtime")?;
        let mut quotas = Quotas::default();
        for scope in store.load_limits()? {
            quotas.set(
                &scope.provider,
                &scope.account_key,
                &scope.model_group,
                scope.limits,
            )?;
        }
        for scope in config.initial_limits {
            quotas.set(
                &scope.provider,
                &scope.account_key,
                &scope.model_group,
                scope.limits,
            )?;
            store.save_limits(epoch.clone(), scope)?;
        }
        let shared = Arc::new(Shared {
            store,
            epoch,
            clock: config.clock,
            permits: Arc::new(Semaphore::new(MAX_SLOTS.into())),
            control: RwLock::new(Controls {
                target: config.target,
                quotas,
                stopping: false,
                paused: false,
            }),
            live: Mutex::new(Live::default()),
            signal: Notify::new(),
            sequence: AtomicU64::new(0),
        });
        let (publisher, progress) = watch::channel(Progress::Running);
        let driver = Driver::new(shared.clone(), transport);
        tokio::task::spawn_blocking(move || {
            let result = rt.block_on(driver.run(&publisher));
            publisher.send_replace(match result {
                Ok(()) => Progress::Stopped,
                Err(err) => Progress::Failed(format!("{err:#}")),
            });
        });
        Ok(Arc::new(Self { shared, progress }))
    }

    pub fn set_target(&self, target: u8) -> Result<()> {
        ensure!((1..=MAX_SLOTS).contains(&target), "target must be 1..=16");
        self.shared.control.write().unwrap().target = target;
        self.wake();
        Ok(())
    }
    pub fn set_limits(
        &self,
        provider: &str,
        account: &str,
        group: &str,
        limits: Limits,
    ) -> Result<()> {
        let mut controls = self.shared.control.write().unwrap();
        ensure!(!controls.stopping && !controls.paused, "broker unavailable");
        ensure!(
            !provider.is_empty() && !account.is_empty() && !group.is_empty(),
            "empty scope"
        );
        self.shared.store.save_limits(
            self.shared.epoch.clone(),
            ScopeLimits {
                provider: provider.into(),
                account_key: account.into(),
                model_group: group.into(),
                limits,
            },
        )?;
        controls.quotas.set(provider, account, group, limits)?;
        drop(controls);
        self.wake();
        Ok(())
    }
    pub fn cancel(&self, id: &CallId) -> Result<()> {
        let s = &self.shared;
        s.store.cancel_call(id.clone(), s.epoch.clone(), s.now())?;
        self.wake();
        Ok(())
    }
    /// Wake after a coordinator cancellation, external settlement or clock change.
    pub fn wake(&self) {
        self.shared.wake();
    }

    pub fn snapshot(&self) -> Snapshot {
        let s = &self.shared;
        let control = s.control.read().unwrap();
        let live = s.live.lock().unwrap();
        let available = s.permits.available_permits();
        Snapshot {
            target: control.target,
            available,
            occupied: usize::from(MAX_SLOTS) - available,
            queued: live.queued,
            sending: live.transfers.len(),
            streaming: live
                .transfers
                .values()
                .filter(|&&streaming| streaming)
                .count(),
            paused: control.paused,
        }
    }
    pub fn wait_reason(&self, id: &CallId) -> Option<String> {
        self.shared.live.lock().unwrap().waits.get(id).cloned()
    }
    /// A ticket prevents observing the idle notification from before submit.
    pub async fn wait_idle(&self) -> Result<()> {
        let ticket = self.shared.wake();
        self.wait(Some(ticket)).await
    }
    pub async fn shutdown(&self) -> Result<()> {
        self.shared.stop();
        self.wait(None).await
    }
    async fn wait(&self, ticket: Option<u64>) -> Result<()> {
        let mut rx = self.progress.clone();
        loop {
            match &*rx.borrow_and_update() {
                Progress::Stopped => return Ok(()),
                Progress::Failed(err) => bail!("{err}"),
                Progress::Idle(done) if ticket.is_some_and(|n| n <= *done) => return Ok(()),
                _ => {}
            }
            rx.changed().await.context("broker stopped unexpectedly")?;
        }
    }
}

impl ModelBroker for Broker {
    fn wake(&self) {
        Broker::wake(self);
    }
    fn submit(&self, request: TurnRequest) -> Result<CallId> {
        let s = &self.shared;
        let control = s.control.read().unwrap();
        ensure!(
            !control.stopping && !control.paused && self.progress.has_changed().is_ok(),
            "broker unavailable"
        );
        ensure!(request.lease.epoch_id == s.epoch, "stale epoch");
        usage::estimate(&request, &request.route)?;
        if let Some(route) = &request.fallback {
            usage::estimate(&request, route)?;
        }
        let id = s.store.enqueue(request, s.now())?;
        drop(control);
        self.wake();
        Ok(id)
    }
}
impl Drop for Broker {
    fn drop(&mut self) {
        self.shared.stop();
    }
}

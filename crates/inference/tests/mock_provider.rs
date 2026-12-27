//! Exercise the production dispatcher and SQLite store over real loopback HTTP.
//! The server never releases a response on its own. All waits except the
//! explicit timeout test are driven by persisted observations or channels.
pub mod support {
    pub mod fixture;
    pub mod mock;
}
use anyhow::{Context, Result};
use meteg_core::CallId;
use meteg_inference::{
    Broker, BrokerConfig, Clock, HttpTransport, Limits, Observer, Outcome, Snapshot, Timeouts,
    Transport,
};
use meteg_runtime::ports::{
    CallStore, ModelBroker, Observation, QueueFull, QueuedCall, TurnRequest,
};
use std::{
    collections::VecDeque,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};
use support::{
    fixture::{EPOCH, Fixture},
    mock::{Arrival, MockProvider},
};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

const WATCHDOG: Duration = Duration::from_secs(15);

struct FakeClock(AtomicI64);
impl Clock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct Rig {
    broker: Arc<Broker>,
    mock: MockProvider,
    clock: Arc<FakeClock>,
    f: Fixture,
}

impl Rig {
    async fn new(target: u8) -> Result<Self> {
        Self::with_transport(Fixture::new()?, target, |url| {
            Ok(Arc::new(HttpTransport::new(url, Timeouts::default())?))
        })
        .await
    }

    async fn with_transport(
        f: Fixture,
        target: u8,
        create: impl FnOnce(&str) -> Result<Arc<dyn Transport>>,
    ) -> Result<Self> {
        let mock = MockProvider::start().await;
        let clock = Arc::new(FakeClock(AtomicI64::new(1_000)));
        let broker = Broker::start(
            Arc::new(f.store.clone()),
            EPOCH.into(),
            create(&mock.url)?,
            BrokerConfig {
                target,
                clock: clock.clone(),
                ..Default::default()
            },
        )?;
        Ok(Self {
            broker,
            mock,
            clock,
            f,
        })
    }

    fn advance_to(&self, ms: i64) {
        assert!(ms >= self.clock.now_ms());
        self.clock.0.store(ms, Ordering::SeqCst);
        self.broker.wake();
    }

    fn submit_all(&self, requests: Vec<TurnRequest>) -> Result<Vec<CallId>> {
        requests
            .into_iter()
            .map(|req| self.broker.submit(req))
            .collect()
    }

    async fn until_count(&self, condition: &str, expected: i64) -> Result<()> {
        let sql = format!("SELECT count(*) FROM {condition}");
        timeout(WATCHDOG, async {
            while self.f.scalar(&sql)? != expected {
                assert!(
                    !self.broker.snapshot().paused,
                    "broker paused waiting for {sql}"
                );
                tokio::task::yield_now().await;
            }
            Ok(())
        })
        .await
        .with_context(|| format!("did not observe {expected} for {sql}"))?
    }

    async fn until_snapshot(&self, ready: impl Fn(&Snapshot) -> bool) -> Result<()> {
        timeout(WATCHDOG, async {
            while !ready(&self.broker.snapshot()) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .with_context(|| format!("last broker state: {:?}", self.broker.snapshot()))?;
        Ok(())
    }

    async fn streaming(&mut self) -> Arrival {
        let arrival = self.mock.recv().await;
        arrival.headers();
        arrival.first();
        arrival
    }

    async fn assert_drained(&self) -> Result<()> {
        timeout(WATCHDOG, self.broker.wait_idle()).await??;
        let status = self.broker.snapshot();
        assert!(!status.paused);
        assert_eq!(
            (status.occupied, status.available, status.queued),
            (0, 16, 0)
        );
        assert_eq!((status.sending, status.streaming), (0, 0));
        assert_eq!(self.mock.active(), 0);
        self.f.assert_drained(&self.mock.received())?;
        timeout(WATCHDOG, self.broker.shutdown()).await??;
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sixty_four_http_calls_hit_each_target_at_the_client_and_server() -> Result<()> {
    for target in [1, 4, 8, 16] {
        let mut rig = Rig::new(target).await?;
        let submitted = rig.submit_all(rig.f.turns("a", 64)?)?;
        let mut held = VecDeque::new();
        for _ in 0..target {
            held.push_back(rig.streaming().await);
        }
        // Every live call has already received a token. For each extra
        // admission, unblock exactly one response, and hold its replacement.
        for started in usize::from(target)..=submitted.len() {
            rig.until_count("calls WHERE first_token_ns IS NOT NULL", started as i64)
                .await?;
            assert_eq!(rig.mock.active(), usize::from(target));
            assert_eq!(rig.broker.snapshot().available, 16 - usize::from(target));
            assert!(rig.mock.try_recv().is_none());
            if started != submitted.len() {
                held.pop_front().unwrap().finish(1, 1);
                held.push_back(rig.streaming().await);
            }
        }
        for arrival in held {
            arrival.finish(1, 1);
        }
        rig.assert_drained().await?;
        rig.f.expect_count("calls WHERE state='succeeded'", 64)?;
        rig.f.expect_count(
            "reservations WHERE state='settled' AND actual_micro_usd=2",
            64,
        )?;
        rig.f.expect_count("turns WHERE state='done'", 64)?;
        assert_eq!(rig.mock.peak(), usize::from(target));
        let client_peak = rig.f.successful_peak()?;
        assert_eq!(client_peak, usize::from(target));
        println!(
            "target={target} completed=64 server_peak={} client_peak={} permits=16",
            rig.mock.peak(),
            client_peak
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_before_or_after_the_first_token_only_admits_one_waiter() -> Result<()> {
    for after_token in [false, true] {
        let mut rig = Rig::new(16).await?;
        let mut turns = rig.f.turns("a", 17)?;
        let waiter = turns.pop().unwrap();
        rig.submit_all(turns)?;
        let victim = rig.mock.recv().await;
        let mut held = Vec::new();
        for _ in 1..16 {
            held.push(rig.mock.recv().await);
        }
        // Receipt at the provider is not a successful streaming header.
        rig.until_snapshot(|s| (s.occupied, s.sending, s.streaming, s.queued) == (16, 16, 0, 0))
            .await?;
        victim.headers();
        if after_token {
            victim.first();
        }
        for arrival in &held {
            arrival.headers();
            arrival.first();
        }
        rig.until_count("calls WHERE headers_ns IS NOT NULL", 16)
            .await?;
        rig.until_count(
            "calls WHERE first_token_ns IS NOT NULL",
            15 + i64::from(after_token),
        )
        .await?;
        let next = rig.broker.submit(waiter)?;
        rig.until_snapshot(|s| {
            (s.occupied, s.sending, s.streaming, s.queued) == (16, 16, 16, 1)
                && rig.broker.wait_reason(&next).as_deref() == Some("target_full")
        })
        .await?;
        rig.f
            .expect_count("calls WHERE state='queued' AND slot IS NULL", 1)?;
        assert!(rig.mock.try_recv().is_none());
        rig.broker.cancel(&victim.call_id.as_str().into())?;
        victim.closed().await;
        let replacement = rig.streaming().await;
        rig.until_count("calls WHERE sent_ns IS NOT NULL", 17)
            .await?;
        assert_eq!(replacement.call_id, next.as_str());
        // The peer noticing EOF may lag local body disposal. Compare local
        // monotonic timestamps instead of inferring order from network timing.
        rig.f.db.read(|db| {
            let ordered: bool = db.query_row(
                "SELECT old.ended_ns <= new.sent_ns AND old.slot IS NULL AND b.state='uncertain'
                 FROM calls old JOIN reservations b ON old.call_id=b.call_id
                 JOIN calls new ON new.call_id=? WHERE old.call_id=?",
                [next.as_str(), &victim.call_id],
                |row| row.get(0),
            )?;
            assert!(ordered);
            Ok(())
        })?;
        held.push(replacement);
        for arrival in held {
            arrival.finish(1, 1);
        }
        rig.assert_drained().await?;
        assert_eq!(rig.mock.received().len(), 17);
        rig.f.expect_count("calls WHERE state='succeeded'", 16)?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shrinking_sixteen_to_eight_drains_existing_bodies_then_restores_capacity() -> Result<()> {
    let mut rig = Rig::new(16).await?;
    assert!(rig.broker.set_target(0).is_err());
    assert!(rig.broker.set_target(17).is_err());
    rig.submit_all(rig.f.turns("a", 25)?)?;
    let mut held = Vec::new();
    for _ in 0..16 {
        held.push(rig.streaming().await);
    }
    rig.until_count("calls WHERE first_token_ns IS NOT NULL", 16)
        .await?;
    rig.broker.set_target(8)?;
    for _ in 0..8 {
        held.pop().unwrap().finish(1, 1);
    }
    rig.until_count("calls WHERE state='succeeded'", 8).await?;
    rig.f.expect_count("calls WHERE state='queued'", 9)?;
    assert_eq!(rig.mock.active(), 8);
    assert!(rig.mock.try_recv().is_none());

    held.pop().unwrap().finish(1, 1);
    held.push(rig.streaming().await);
    rig.until_count("calls WHERE first_token_ns IS NOT NULL", 17)
        .await?;
    assert_eq!(rig.mock.active(), 8);
    assert_eq!(rig.mock.received().len(), 17);
    rig.broker.set_target(16)?;
    for _ in 0..8 {
        held.push(rig.streaming().await);
    }
    assert_eq!(rig.mock.active(), 16);
    for arrival in held {
        arrival.finish(1, 1);
    }
    rig.assert_drained().await?;
    rig.f.expect_count("calls WHERE state='succeeded'", 25)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saturated_queue_rejects_new_work_but_keeps_cancellation_and_expiry_live() -> Result<()> {
    let mut rig = Rig::new(1).await?;
    let mut backlog = vec![];
    let mut a = rig.f.turns("a", 66)?;
    let current = a.pop().unwrap();
    let same_project = a.pop().unwrap();
    for project in ["b", "c", "d"] {
        backlog.extend(rig.f.turns(project, 64)?);
    }
    let other_project = rig.f.turns("e", 1)?.pop().unwrap();
    rig.broker.submit(current)?;
    let held = rig.streaming().await;
    let queue = |batch: Vec<TurnRequest>| {
        batch
            .into_iter()
            .map(|mut req| {
                req.deadline_ms = 1_050;
                rig.broker.submit(req)
            })
            .collect::<Result<Vec<_>>>()
    };
    let ids = queue(a)?;
    let reject = |req| {
        let err = rig.broker.submit(req).unwrap_err();
        assert!(err.is::<QueueFull>(), "{err:#}");
        assert_eq!((QueueFull::STATUS, QueueFull::RETRY_AFTER_SECS), (503, 1));
    };
    reject(same_project);
    queue(backlog)?;
    reject(other_project.clone());
    rig.f.expect_count("calls WHERE state='queued'", 256)?;

    rig.broker.cancel(&ids[0])?;
    rig.until_count("calls WHERE state='queued'", 255).await?;
    let survivor = rig.broker.submit(other_project)?;
    rig.advance_to(1_050);
    rig.until_count("calls WHERE state='queued'", 1).await?;
    rig.f.expect_count(
        "calls WHERE ended_ms IS NOT NULL AND intent_ms IS NULL",
        256,
    )?;
    rig.f.expect_count("reservations", 1)?;
    assert!(rig.mock.try_recv().is_none());
    held.finish(1, 1);
    let last = rig.streaming().await;
    assert_eq!(last.call_id, survivor.as_str());
    last.finish(1, 1);
    rig.assert_drained().await?;
    rig.f.expect_count("calls", 258)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn durable_backlog_is_rediscovered_in_project_round_robin_order() -> Result<()> {
    let f = Fixture::new()?;
    let mut order = [VecDeque::new(), VecDeque::new()];
    for (index, project) in ["a", "b"].into_iter().enumerate() {
        for (i, req) in f.turns(project, 3)?.into_iter().enumerate() {
            // Populate the DB before there is a broker or a notification channel.
            order[index].push_back(f.store.enqueue(req, 100 + i as i64)?);
        }
    }
    let mut rig = Rig::with_transport(f, 1, |url| {
        Ok(Arc::new(HttpTransport::new(url, Timeouts::default())?))
    })
    .await?;
    let mut previous = None;
    for _ in 0..6 {
        let arrival = rig.streaming().await;
        let project = usize::from(arrival.model == "b");
        assert_ne!(previous, Some(project));
        assert_eq!(
            arrival.call_id,
            order[project].pop_front().unwrap().as_str()
        );
        previous = Some(project);
        arrival.finish(1, 1);
    }
    rig.assert_drained().await?;
    assert!(order.iter().all(VecDeque::is_empty));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_after_and_the_fallback_account_limit_both_apply() -> Result<()> {
    let mut rig = Rig::new(3).await?;
    rig.broker.set_limits(
        "mock",
        "b",
        "*",
        Limits {
            concurrent: 1,
            ..Default::default()
        },
    )?;
    let b = rig.f.turns("b", 1)?.pop().unwrap();
    let mut a = rig.f.turns("a", 2)?;
    let mut primary = a.pop().unwrap();
    let mut unaffected = a.pop().unwrap();
    unaffected.route.account_key = "other".into();
    primary.fallback = Some(b.route.clone());
    rig.broker.submit(b)?;
    let blocked = rig.streaming().await;
    let original = rig.broker.submit(primary)?;
    let first = rig.mock.recv().await;
    assert_eq!(first.call_id, original.as_str());
    first.error(429, Some(3));
    rig.until_count("calls WHERE try_no=2 AND state='queued'", 1)
        .await?;
    let due = rig
        .f
        .scalar("SELECT not_before_ms FROM calls WHERE try_no=2")?;
    assert!(due >= 4_000);
    rig.f.expect_count("calls WHERE slot IS NOT NULL", 1)?;
    rig.advance_to(due);
    // A different account in the same project can run past the blocked retry.
    let other = rig.broker.submit(unaffected)?;
    let bypass = rig.streaming().await;
    assert_eq!(bypass.call_id, other.as_str());
    rig.f
        .expect_count("calls WHERE try_no=2 AND state='queued' AND model='b'", 1)?;
    assert!(rig.mock.try_recv().is_none());
    bypass.finish(1, 1);
    blocked.finish(1, 1);
    let retry = rig.streaming().await;
    assert_ne!(retry.call_id, first.call_id);
    assert_eq!(retry.model, "b");
    retry.finish(1, 1);
    rig.assert_drained().await?;
    rig.f.expect_count(
        "calls WHERE try_no=2 AND intent_ms>=not_before_ms AND state='succeeded'",
        1,
    )?;
    rig.f
        .expect_count("calls WHERE http_status=429 AND state='failed'", 1)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transient_retries_are_bounded_and_hold_no_permits_between_tries() -> Result<()> {
    let mut rig = Rig::new(1).await?;
    rig.submit_all(rig.f.turns("a", 1)?)?;
    for n in 1..=3 {
        let arrival = rig.mock.recv().await;
        arrival.error(503, None);
        rig.until_count("calls WHERE state='failed' AND http_status=503", n)
            .await?;
        if n < 3 {
            rig.until_count("calls WHERE state='queued'", 1).await?;
            let due = rig
                .f
                .scalar("SELECT not_before_ms FROM calls WHERE state='queued'")?;
            assert!(due > rig.clock.now_ms());
            rig.until_snapshot(|s| {
                (s.available, s.queued, s.sending, s.streaming) == (16, 1, 0, 0)
            })
            .await?;
            rig.f.expect_count("calls WHERE slot IS NOT NULL", 0)?;
            assert!(rig.mock.try_recv().is_none());
            rig.advance_to(due);
        }
    }
    rig.assert_drained().await?;
    assert_eq!(rig.mock.received().len(), 3);
    assert_eq!(rig.f.scalar("SELECT count(DISTINCT try_no) FROM calls")?, 3);
    assert_eq!(
        rig.f.scalar("SELECT count(DISTINCT turn_id) FROM calls")?,
        1
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn truncated_sse_broken_streams_and_redirects_are_terminal() -> Result<()> {
    let mut rig = Rig::new(1).await?;
    rig.submit_all(rig.f.turns("a", 3)?)?;
    let truncated = rig.streaming().await;
    truncated.raw("data: {\"token\":\"truncated");
    truncated.eof();
    let broken = rig.streaming().await;
    rig.until_count("calls WHERE first_token_ns IS NOT NULL", 2)
        .await?;
    broken.broken();
    let redirect = rig.mock.recv().await;
    redirect.error(307, None);
    rig.assert_drained().await?;
    assert_eq!(rig.mock.received().len(), 3);
    rig.f.expect_count("calls WHERE state='interrupted'", 2)?;
    rig.f
        .expect_count("reservations WHERE state='uncertain'", 2)?;
    rig.f
        .expect_count("calls WHERE http_status=307 AND state='failed'", 1)?;
    rig.f.expect_count("turns WHERE result_id IS NOT NULL", 0)?;
    rig.f.expect_count("tool_executions", 0)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn headers_deadline_closes_an_unanswered_request() -> Result<()> {
    let mut rig = Rig::with_transport(Fixture::new()?, 1, |url| {
        Ok(Arc::new(HttpTransport::new(
            url,
            Timeouts {
                headers: Duration::from_secs(1),
                ..Default::default()
            },
        )?))
    })
    .await?;
    rig.submit_all(rig.f.turns("a", 1)?)?;
    let stale = rig.mock.recv().await;
    stale.closed().await;
    rig.assert_drained().await?;
    rig.f.expect_count(
        "calls WHERE reason='headers_timeout' AND headers_ns IS NULL",
        1,
    )?;
    rig.f
        .expect_count("reservations WHERE state='uncertain'", 1)?;
    Ok(())
}

// Inject panic inside the transport future after real headers and a token.
// This exercises supervision while a response actually owns a live socket.
struct PanicAfterToken(HttpTransport);
impl Transport for PanicAfterToken {
    fn send_once(
        &self,
        call: QueuedCall,
        cancel: CancellationToken,
        observer: Observer,
    ) -> Pin<Box<dyn Future<Output = Outcome> + Send + 'static>> {
        let inject = call.request.route.model == "fault";
        self.0.send_once(
            call,
            cancel,
            Arc::new(move |event| {
                if inject && matches!(event, Observation::FirstToken(_)) {
                    panic!("injected parser panic");
                }
                observer(event)
            }),
        )
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parser_panic_closes_the_body_and_still_admits_the_next_project() -> Result<()> {
    let mut rig = Rig::with_transport(Fixture::new()?, 1, |url| {
        Ok(Arc::new(PanicAfterToken(HttpTransport::new(
            url,
            Timeouts::default(),
        )?)))
    })
    .await?;
    rig.submit_all(rig.f.turns("fault", 1)?)?;
    let failed = rig.mock.recv().await;
    failed.headers();
    rig.submit_all(rig.f.turns("next", 1)?)?;
    failed.first();
    failed.closed().await;
    let next = rig.streaming().await;
    assert_eq!(next.model, "next");
    next.finish(1, 1);
    rig.assert_drained().await?;
    rig.f.expect_count("calls WHERE state='unknown'", 1)?;
    rig.f
        .expect_count("reservations WHERE state='uncertain'", 1)?;
    assert_eq!(rig.mock.received().len(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn account_cooldown_and_rpm_apply_across_groups_without_stalling_other_accounts() -> Result<()>
{
    let mut rig = Rig::new(2).await?;
    rig.broker.set_limits(
        "mock",
        "a",
        "*",
        Limits {
            rpm: 1,
            ..Default::default()
        },
    )?;
    let mut a = rig.f.turns("a", 2)?;
    let b = rig.f.turns("b", 1)?;
    rig.broker.submit(a.pop().unwrap())?;
    rig.mock.recv().await.error(429, Some(2));
    rig.until_count("calls WHERE try_no=2", 1).await?;
    let due = rig
        .f
        .scalar("SELECT not_before_ms FROM calls WHERE try_no=2")?;
    let mut peer = a.pop().unwrap();
    peer.route.model_group = "other".into();
    rig.broker.submit(peer)?;
    rig.until_count("calls WHERE try_no=1 AND reason='rate_limited'", 1)
        .await?;
    rig.submit_all(b)?;
    let other = rig.streaming().await;
    assert_eq!(other.model, "b");
    other.finish(1, 1);
    // Releasing a slot and passing Retry-After do not refund the debit
    // against the original 60-second request window.
    rig.advance_to(due);
    rig.until_count("calls WHERE state='queued' AND reason='rpm_limit'", 2)
        .await?;
    assert!(rig.mock.try_recv().is_none());
    for due in [61_000, 121_000] {
        rig.advance_to(due);
        let allowed = rig.streaming().await;
        assert_eq!(allowed.model, "a");
        assert!(rig.mock.try_recv().is_none());
        allowed.finish(1, 1);
    }
    rig.assert_drained().await?;
    rig.f.expect_count(
        "calls WHERE account_key='a' AND intent_ms IN (1000,61000,121000)",
        3,
    )?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_finish_commit_stops_admission_until_restart() -> Result<()> {
    let mut rig = Rig::new(1).await?;
    rig.submit_all(rig.f.turns("a", 2)?)?;
    let first = rig.streaming().await;
    rig.f.db.write(|tx| {
        tx.execute_batch(
            "CREATE TEMP TRIGGER abort_finish BEFORE UPDATE OF state ON calls
             WHEN NEW.state='succeeded'
             BEGIN SELECT RAISE(ABORT,'injected finish failure'); END;",
        )?;
        Ok(())
    })?;
    first.finish(1, 1);
    first.closed().await;
    rig.until_snapshot(|s| s.paused).await?;
    assert!(timeout(WATCHDOG, rig.broker.wait_idle()).await?.is_err());
    assert!(timeout(WATCHDOG, rig.broker.shutdown()).await?.is_err());
    assert!(rig.mock.try_recv().is_none());
    assert_eq!(rig.mock.received().len(), 1);
    rig.f
        .expect_count("calls WHERE state='in_flight' AND slot IS NOT NULL", 1)?;
    rig.f.db.write(|tx| {
        tx.execute_batch("DROP TRIGGER abort_finish")?;
        Ok(())
    })?;
    rig.f.store.start_epoch("restart", 2_000)?;
    rig.f.expect_count("calls WHERE state='unknown'", 1)?;
    rig.f
        .expect_count("reservations WHERE state='uncertain'", 1)?;
    rig.f.assert_drained(&rig.mock.received())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn coordinator_run_cancellation_fences_both_an_active_stream_and_a_waiter() -> Result<()> {
    use meteg_core::U63;
    use meteg_runtime::{Cancel, CancelTarget, Coordinator, Principal};

    let mut rig = Rig::new(1).await?;
    let turns = rig.f.turns("a", 2)?;
    let run = turns[0].lease.run_id.clone();
    let coordinator = Coordinator::new(rig.f.store.clone()).with_broker(rig.broker.clone());
    for req in turns {
        coordinator.submit_model(req)?;
    }
    let held = rig.streaming().await;
    rig.until_count("calls WHERE first_token_ns IS NOT NULL", 1)
        .await?;
    let revision = rig.f.scalar("SELECT revision FROM runs")?;
    let principal = Principal {
        id: "user".into(),
        project_id: "a".into(),
        can_run: true,
        can_read: true,
    };
    let command = Cancel {
        command_id: "stop".into(),
        target: CancelTarget::Run,
        expected_revision: U63::try_from(revision).unwrap(),
    };
    // The coordinator wakes the dispatcher, which must observe loss of
    // the current attempt, retire the live body and close the waiting call.
    coordinator.cancel(&principal, &run, command, 1_000)?;
    held.closed().await;
    rig.assert_drained().await?;
    rig.f.store.maintain(EPOCH, 1_001)?;
    rig.f
        .expect_count("calls WHERE state='cancelled' AND intent_ms IS NULL", 1)?;
    rig.f.expect_count(
        "calls WHERE state='interrupted' AND ended_ns IS NOT NULL",
        1,
    )?;
    rig.f.expect_count("runs WHERE state='cancelled'", 1)?;
    rig.f.expect_count("turns WHERE state='cancelled'", 2)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_due_retry_bypasses_a_full_window_of_rate_limited_calls() -> Result<()> {
    let mut rig = Rig::new(1).await?;
    let mut turns = rig.f.turns("a", 65)?;
    // Account B's sole RPM debit lasts until t=61_000, even after it finishes.
    rig.broker.set_limits(
        "mock",
        "b",
        "*",
        Limits {
            rpm: 1,
            ..Default::default()
        },
    )?;
    rig.submit_all(rig.f.turns("b", 1)?)?;
    rig.streaming().await.finish(1, 1);
    rig.until_count("calls WHERE state='succeeded'", 1).await?;

    rig.broker.submit(turns.pop().unwrap())?;
    let primary = rig.mock.recv().await;
    for req in &mut turns {
        req.route.account_key = "b".into();
        req.deadline_ms = 50_000;
    }
    rig.submit_all(turns)?;
    // A retry is already accepted work. Ensure its queued_ms sorts strictly
    // after all 64 older requests, independently of any generated call IDs.
    rig.advance_to(1_001);
    primary.error(429, Some(2));
    rig.until_count("calls WHERE state='queued'", 65).await?;
    let due = rig
        .f
        .scalar("SELECT not_before_ms FROM calls WHERE try_no=2")?;
    let tail = rig.f.store.overflow(EPOCH.into(), due)?;
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0].try_no, 2);

    rig.advance_to(due);
    let retry = rig.streaming().await;
    assert_eq!(retry.call_id, tail[0].id.as_str());
    rig.f
        .expect_count("calls WHERE state='queued' AND account_key='b'", 64)?;
    retry.finish(1, 1);
    rig.until_count("calls WHERE state='succeeded'", 2).await?;
    rig.advance_to(50_000);
    rig.assert_drained().await?;
    rig.f.expect_count("calls WHERE reason='deadline'", 64)?;
    assert_eq!(rig.mock.received().len(), 3);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uncertain_billing_still_honors_the_account_retry_after() -> Result<()> {
    let mut rig = Rig::new(2).await?;
    let mut a = rig.f.turns("a", 2)?;
    rig.broker.submit(a.pop().unwrap())?;
    rig.mock.recv().await.error_without_usage(429, Some(5));
    rig.until_count("reservations WHERE state='uncertain'", 1)
        .await?;
    let due = rig.f.scalar(
        "SELECT cooldown_until_ms FROM quota_scopes WHERE account_key='a' AND model_group='*'",
    )?;
    assert!(due >= 6000);
    rig.submit_all(a)?;
    rig.until_count("calls WHERE reason='rate_limited'", 1)
        .await?;
    rig.submit_all(rig.f.turns("b", 1)?)?;
    let other = rig.streaming().await;
    assert_eq!(other.model, "b");
    other.finish(1, 1);
    rig.until_count("calls WHERE state='succeeded'", 1).await?;
    assert!(rig.mock.try_recv().is_none());
    rig.advance_to(due);
    rig.streaming().await.finish(1, 1);
    rig.assert_drained().await?;
    rig.f.expect_count("calls WHERE try_no>1", 0)?;
    rig.f
        .expect_count("reservations WHERE state='uncertain'", 1)?;
    // No replay through task re-assignment on a later boot either.
    rig.f.store.start_epoch("restart", due + 1)?;
    rig.f.expect_count("tasks WHERE state='blocked'", 1)?;
    rig.f
        .expect_count("runs WHERE blocked_reason='outcome_unknown'", 1)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_disposes_open_body_and_cancels_waiter_without_sending_it() -> Result<()> {
    let mut rig = Rig::new(1).await?;
    let mut calls = rig.f.turns("closing", 3)?;
    rig.broker.submit(calls.pop().unwrap())?;
    let open = rig.streaming().await;
    rig.broker.submit(calls.pop().unwrap())?;
    rig.until_snapshot(|s| s.streaming == 1 && s.queued == 1)
        .await?;
    timeout(WATCHDOG, rig.broker.shutdown()).await??;
    open.closed().await;
    assert!(rig.broker.submit(calls.pop().unwrap()).is_err());
    assert_eq!(rig.mock.received().len(), 1);
    rig.f
        .expect_count("calls WHERE state='cancelled' AND intent_ms IS NULL", 1)?;
    rig.f
        .expect_count("calls WHERE state='interrupted' AND slot IS NULL", 1)?;
    rig.f
        .expect_count("reservations WHERE state='uncertain'", 1)?;
    rig.assert_drained().await
}

//! One foreground daemon per private Linux state directory.
//! M2 can attach a single loopback model broker. API sessions belong to M3.

mod discovery;

use anyhow::{Context, Result, bail, ensure};
use discovery::{Endpoint, StateDir};
use meteg_inference::{Broker, BrokerConfig};
use meteg_runtime::Coordinator;
use meteg_store::{ArtifactStore, Database, Store};
use std::{
    env, io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const HELP: &str =
    "Usage: metegd [serve|status] [--state-dir DIR] [--mock-url URL] [--target 1..16]
serve   Run until SIGINT/SIGTERM, or print the existing daemon's JSON and exit.
status  Verify and print the running daemon's JSON without starting one.
serve accepts an optional HTTP loopback mock provider URL. No real model keys are used.
DIR defaults to $XDG_STATE_HOME/meteg or $HOME/.local/state/meteg.";

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let mut path = None;
    let mut command = None;
    let mut mock_url = None;
    let mut target = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!("{HELP}");
                return Ok(());
            }
            Some("--state-dir") if path.is_none() => {
                let value = args.next().context("missing --state-dir value")?;
                ensure!(!value.is_empty(), "empty --state-dir");
                path = Some(PathBuf::from(value));
            }
            Some("--mock-url") if mock_url.is_none() => {
                mock_url = Some(
                    args.next()
                        .context("missing --mock-url")?
                        .into_string()
                        .map_err(|_| anyhow::anyhow!("invalid URL"))?,
                );
            }
            Some("--target") if target.is_none() => {
                let n = args
                    .next()
                    .context("missing --target")?
                    .to_string_lossy()
                    .parse::<u8>()?;
                ensure!((1..=16).contains(&n), "target must be 1..=16");
                target = Some(n);
            }
            Some("serve" | "status") if command.is_none() => command = Some(arg),
            _ => bail!("unexpected argument {arg:?}\n{HELP}"),
        }
    }
    let status = command.is_some_and(|c| c == "status");
    ensure!(
        !status || mock_url.is_none(),
        "status does not configure transport"
    );
    ensure!(
        target.is_none() || mock_url.is_some(),
        "--target requires --mock-url"
    );
    let path = path
        .or_else(default_dir)
        .context("set --state-dir or HOME")?;
    let dir = StateDir::open(&path, !status)?;
    if status {
        return dir.probe()?.print().map_err(Into::into);
    }
    // Keep the descriptor alive through epoch shutdown and all store drops.
    let Some(_lock) = dir.try_lock()? else {
        return dir.wait_for_owner()?.print().map_err(Into::into);
    };
    serve(&dir, mock_url.as_deref(), target.unwrap_or(16))
}

fn default_dir() -> Option<PathBuf> {
    env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::home_dir().map(|p| p.join(".local/state")))
        .map(|p| p.join("meteg"))
}

fn now_ms() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

fn serve(dir: &StateDir, url: Option<&str>, target: u8) -> Result<()> {
    let stopping = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stopping);
    ctrlc::set_handler(move || flag.store(true, Ordering::Release))?;

    dir.clean_stale()?;
    let db = Database::open(dir.db_path()?)?;
    let artifacts = ArtifactStore::open(dir.path())?;
    let store = Store::new(db, artifacts);
    let epoch = Uuid::new_v4().to_string();
    store.start_epoch(&epoch, now_ms()?)?;
    let result = (|| {
        let coordinator = Coordinator::new(store.clone());
        let Some(url) = url else {
            return accept_loop(dir, coordinator.store(), &epoch, &stopping, None);
        };
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let (coordinator, broker) = {
            let _entered = rt.enter();
            metegd::attach_broker(
                coordinator,
                epoch.as_str().into(),
                url,
                BrokerConfig {
                    target,
                    ..Default::default()
                },
            )?
        };
        let result = accept_loop(dir, coordinator.store(), &epoch, &stopping, Some(&broker));
        // Always reap transports and durably settle before closing the epoch.
        rt.block_on(broker.shutdown())?;
        result
    })();
    // Withdraw discovery first. Even an IPC failure should close this epoch.
    store.stop_epoch(&epoch, now_ms()?)?;
    result
}

fn accept_loop(
    dir: &StateDir,
    store: &Store,
    epoch: &str,
    stopping: &AtomicBool,
    broker: Option<&Broker>,
) -> Result<()> {
    let endpoint = Endpoint::publish(dir, epoch)?;
    // A launcher can exit before it reads the announcement.
    if let Err(err) = endpoint.info().print()
        && err.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(err.into());
    }
    let mut last = Instant::now();
    while !stopping.load(Ordering::Acquire) {
        if last.elapsed() >= Duration::from_secs(1) {
            if let Some(broker) = broker {
                ensure!(!broker.snapshot().paused, "model storage unavailable");
            }
            store.maintain(epoch, now_ms()?)?;
            last = Instant::now();
        }
        if !endpoint.announce()? {
            thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(())
}

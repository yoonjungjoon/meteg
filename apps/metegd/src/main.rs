//! One foreground daemon per private Linux state directory.
//! M1 only advertises a local discovery socket. API sessions belong to M3.

mod discovery;

use anyhow::{Context, Result, bail, ensure};
use discovery::{Endpoint, StateDir};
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

const HELP: &str = "Usage: metegd [serve|status] [--state-dir DIR]
serve   Run until SIGINT/SIGTERM, or print the existing daemon's JSON and exit.
status  Verify and print the running daemon's JSON without starting one.
DIR defaults to $XDG_STATE_HOME/meteg or $HOME/.local/state/meteg.";

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let mut path = None;
    let mut command = None;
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
            Some("serve" | "status") if command.is_none() => command = Some(arg),
            _ => bail!("unexpected argument {arg:?}\n{HELP}"),
        }
    }
    let status = command.is_some_and(|c| c == "status");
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
    serve(&dir)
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

fn serve(dir: &StateDir) -> Result<()> {
    let stopping = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stopping);
    ctrlc::set_handler(move || flag.store(true, Ordering::Release))?;

    dir.clean_stale()?;
    let db = Database::open(dir.db_path()?)?;
    let artifacts = ArtifactStore::open(dir.path())?;
    let coordinator = Coordinator::new(Store::new(db, artifacts));
    let epoch = Uuid::new_v4().to_string();
    let store = coordinator.store();
    store.start_epoch(&epoch, now_ms()?)?;
    let result = accept_loop(dir, store, &epoch, &stopping);
    // Withdraw discovery first. Even an IPC failure should close this epoch.
    store.stop_epoch(&epoch, now_ms()?)?;
    result
}

fn accept_loop(dir: &StateDir, store: &Store, epoch: &str, stopping: &AtomicBool) -> Result<()> {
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
            store.maintain(epoch, now_ms()?)?;
            last = Instant::now();
        }
        if !endpoint.announce()? {
            thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(())
}

//! One foreground daemon per private Linux state directory.
//! The same loopback server serves the browser and desktop WebView.

mod workload;

use anyhow::{Context, Result, bail, ensure};
use meteg_api::auth::Sessions;
use meteg_inference::BrokerConfig;
use meteg_runtime::Coordinator;
use meteg_store::{ArtifactStore, Database, Store};
use metegd::{
    discovery::{Endpoint, StateDir, default_dir},
    http::Host,
};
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
    "Usage: metegd [serve|status] [--state-dir DIR] [--web FILE] [--project REPO]... [--mock-url URL] [--target 1..16]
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
    let mut projects = Vec::new();
    let mut web = None;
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
            Some("--project") => {
                projects.push(PathBuf::from(args.next().context("missing repository")?))
            }
            Some("--web") if web.is_none() => {
                web = Some(PathBuf::from(args.next().context("missing HTML file")?))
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
        !status || mock_url.is_none() && web.is_none() && projects.is_empty(),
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
    let html = match web {
        Some(path) => Some(std::fs::read_to_string(path)?),
        None => {
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../web/dist/index.html");
            if path.try_exists()? {
                Some(std::fs::read_to_string(path)?)
            } else {
                None
            }
        }
    };
    serve(
        &dir,
        mock_url.as_deref(),
        target.unwrap_or(16),
        projects,
        html,
    )
}

fn now_ms() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

fn serve(
    dir: &StateDir,
    url: Option<&str>,
    target: u8,
    projects: Vec<PathBuf>,
    html: Option<String>,
) -> Result<()> {
    let stopping = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stopping);
    ctrlc::set_handler(move || flag.store(true, Ordering::Release))?;

    dir.clean_stale()?;
    let db = Database::open(dir.db_path()?)?;
    let artifacts = ArtifactStore::open(dir.path())?;
    let store = Store::new(db.clone(), artifacts);
    for project in projects {
        workload::register(&store, &project)?;
    }
    let epoch = Uuid::new_v4().to_string();
    store.start_epoch(&epoch, now_ms()?)?;
    let result = (|| {
        let coordinator = Coordinator::new(store.clone());
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .enable_all()
            .build()?;
        let _entered = rt.enter();
        let listener = rt.block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))?;
        let port = listener.local_addr()?.port();
        let (service, broker) = if let Some(url) = url {
            let (service, broker) = metegd::attach_broker(
                coordinator,
                epoch.as_str().into(),
                url,
                BrokerConfig {
                    target,
                    ..Default::default()
                },
            )?;
            (service, Some(broker))
        } else {
            (coordinator, None)
        };
        let sessions = Sessions::default();
        let host = Arc::new(Host {
            service,
            broker,
            database: db,
            epoch: epoch.clone(),
        });
        let router = meteg_api::router(port, html, sessions.clone(), host.clone());
        let server = rt.spawn(async move { axum::serve(listener, router).await });
        let result = accept_loop(dir, &host, &stopping, port, &sessions, &server);
        server.abort();
        if let Some(broker) = &host.broker {
            rt.block_on(broker.shutdown())?;
        }
        result
    })();
    // Withdraw discovery first. Even an IPC failure should close this epoch.
    store.stop_epoch(&epoch, now_ms()?)?;
    result
}

fn accept_loop(
    dir: &StateDir,
    host: &Host,
    stopping: &AtomicBool,
    port: u16,
    sessions: &Sessions,
    server: &tokio::task::JoinHandle<io::Result<()>>,
) -> Result<()> {
    let endpoint = Endpoint::publish(dir, &host.epoch)?;
    if let Err(err) = endpoint.info().print()
        && err.kind() != io::ErrorKind::BrokenPipe
    {
        return Err(err.into());
    }
    let mut last = Instant::now();
    let mut last_schedule = last;
    while !stopping.load(Ordering::Acquire) {
        ensure!(!server.is_finished(), "HTTP server stopped");
        if last.elapsed() >= Duration::from_secs(1) {
            if let Some(broker) = &host.broker {
                ensure!(!broker.snapshot().paused, "model storage unavailable");
            }
            host.service.store().maintain(&host.epoch, now_ms()?)?;
            last = Instant::now();
        }
        if last_schedule.elapsed() >= Duration::from_millis(200) {
            workload::schedule(host)?;
            last_schedule = Instant::now();
        }
        if !endpoint.announce(port, sessions)? {
            thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(())
}

//! Browser and desktop bootstrap. Only the explicitly requested pipe transport
//! prints a ticket. Discovery, status and persistent state never contain one.
use anyhow::{Context, Result, bail, ensure};
use metegd::discovery::{StateDir, default_dir};
use std::{
    env,
    path::PathBuf,
    process::{Command, Stdio},
};

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    ensure!(
        args.next().is_some_and(|arg| arg == "open"),
        "usage: meteg open [--state-dir PATH] [--print-url]"
    );
    let mut dir = None;
    let mut print = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--print-url") => print = true,
            Some("--state-dir") if dir.is_none() => {
                dir = Some(PathBuf::from(args.next().context("missing directory")?))
            }
            _ => bail!("unknown argument"),
        }
    }
    let dir = StateDir::open(
        &dir.or_else(default_dir)
            .context("set --state-dir or HOME")?,
        true,
    )?;
    if dir.probe().is_err() {
        let mut child = Command::new(env::current_exe()?.with_file_name("metegd"))
            .arg("serve")
            .arg("--state-dir")
            .arg(dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        if let Err(error) = dir.wait_for_owner() {
            let _ = child.try_wait();
            return Err(error.context("run metegd serve in the foreground to diagnose startup"));
        }
        // The daemon outlives both the launcher and the opening window.
        let _ = child.try_wait();
    }
    let url = dir.open_url()?;
    if print {
        println!("{url}");
    } else {
        let status = Command::new("xdg-open")
            .arg(url)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        ensure!(status.success(), "could not launch a browser");
    }
    Ok(())
}

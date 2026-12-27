//! Seed a separate, brand-new directory for the M3 two-window review exercise.
//! No public fixture endpoints and no access to a running daemon's database.
#[path = "../../../crates/store/tests/support/m3.rs"]
mod m3;

use anyhow::{Context, Result};
use meteg_store::{ArtifactStore, Database};
use metegd::discovery::StateDir;
use std::{env, fs::DirBuilder, os::unix::fs::DirBuilderExt, path::PathBuf};

fn main() -> Result<()> {
    let path = PathBuf::from(
        env::args_os()
            .nth(1)
            .context("provide a new state directory")?,
    );
    DirBuilder::new().mode(0o700).create(&path)?;
    let dir = StateDir::open(&path, false)?;
    let _lock = dir.try_lock()?.context("daemon already running")?;
    let db = Database::open(dir.db_path()?)?;
    let common = meteg_runner::Git::common_dir(&env::current_dir()?)?;
    let store = m3::prepare(&db, &ArtifactStore::open(dir.path())?, &common)?;
    store.stop_epoch("epoch", meteg_api::auth::now())?;
    println!(
        "Seeded review-run at revision {} and question-run at revision 3.",
        m3::approval("example")["expected_revision"]
    );
    Ok(())
}

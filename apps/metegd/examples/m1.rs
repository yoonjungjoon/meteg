//! Run with `mise exec -- cargo run -p metegd --example m1`.
//! All state lives in a fresh temporary directory. No real model is contacted.
mod support;

use anyhow::{Result, ensure};
use meteg_core::RunId;
use meteg_store::Database;
use support::{EPOCH, cancel_first, now, prepare};

fn check_active(db: &Database, run: &RunId, expected: i64) -> Result<()> {
    db.read(|conn| {
        let counts: (i64, i64, i64) = conn.query_row(
            "SELECT count(*), count(DISTINCT session_id),
                    (SELECT count(*) FROM calls WHERE run_id=?1)
             FROM turns WHERE run_id=?1 AND state='active'",
            [run.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        ensure!(
            counts == (expected, expected, 0),
            "unexpected counts {counts:?}"
        );
        Ok(())
    })
}

fn main() -> Result<()> {
    let temp = tempfile::tempdir()?;

    let example = prepare(temp.path())?;
    let service = &example.service;
    let principal = &example.principal;
    let run = &example.run;
    check_active(&example.db, run, 17)?;
    println!("10 create requests → one run, 17 independent sessions and 17 active turns");
    let cancel = cancel_first(&example)?;
    let receipt = service.cancel(principal, run, cancel.clone(), now())?;
    service.store().maintain(EPOCH, now())?;
    ensure!(service.cancel(principal, run, cancel, now())? == receipt);
    check_active(&example.db, run, 16)?;
    println!("One task cancelled, 16 active turns remain, 0 HTTP calls");
    service.store().stop_epoch(EPOCH, now())
}

#[test]
fn replay_and_cancel_one_of_seventeen() -> Result<()> {
    main()
}

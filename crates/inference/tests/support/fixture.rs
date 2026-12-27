//! Provision real M1 graphs, leases, sessions and artifacts for the HTTP tests.
//! Only the repository head is fixed; no call/slot state is injected into SQL.
use anyhow::Result;
use meteg_core::{Issuer, Policy, Requirement, U63};
use meteg_inference::metrics::peak_sent;
use meteg_runtime::{
    Coordinator, CreateRun, InvestigationPlan, Principal, Project,
    ports::{AttemptStore, CallTiming, Claim, Price, Repository, Route, TurnRequest},
};
use meteg_store::{ArtifactStore, Database, Store};
use serde_json::json;
use std::{fs, path::Path};
use tempfile::TempDir;

pub const EPOCH: &str = "m2";

struct FixedHead;
impl Repository for FixedHead {
    fn resolve(&self, _: &Path, _: &str) -> Result<String> {
        Ok("a".repeat(40))
    }
}

pub struct Fixture {
    pub store: Store,
    pub db: Database,
    dir: TempDir,
}

impl Fixture {
    pub fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let db = Database::open(dir.path().join("meteg.sqlite3"))?;
        let store = Store::new(db.clone(), ArtifactStore::open(dir.path())?).with_clock(|| Ok(0));
        store.start_epoch(EPOCH, 1)?;
        Ok(Self { store, db, dir })
    }

    pub fn turns(&self, name: &str, count: usize) -> Result<Vec<TurnRequest>> {
        let repo = self.dir.path().join(name);
        fs::create_dir(&repo)?;
        let project = Project {
            id: name.into(),
            name: name.into(),
            git_common_dir: repo,
        };
        let policy = Policy {
            id: name.into(),
            version: 1,
            requirements: vec![Requirement {
                check_id: "review".into(),
                issuer: Issuer::Reviewer,
                spec: "Check source references".into(),
            }],
            read_paths: vec!["src".into()],
            write_paths: vec![],
        };
        self.store.register_project(project, policy, 1)?;
        let principal = Principal {
            id: "user".into(),
            project_id: name.into(),
            can_read: true,
            can_run: true,
        };
        let create = CreateRun {
            command_id: name.into(),
            project_id: name.into(),
            policy_id: name.into(),
            goal: "Read source references".into(),
            base_ref: "refs/heads/main".into(),
            base_sha: "a".repeat(40),
            budget_micro_usd: U63::try_from(1_000_000).unwrap(),
            deadline_ms: None,
        };
        let response = Coordinator::new(self.store.clone()).create(
            &principal,
            create,
            &FixedHead,
            &InvestigationPlan::new(count),
            2,
        )?;
        let run = response.receipt.run_id;
        self.store.maintain(EPOCH, 3)?;
        let tasks = self.db.read(|db| {
            let mut stmt =
                db.prepare("SELECT task_id FROM tasks WHERE run_id=? ORDER BY output_pos")?;
            Ok(stmt
                .query_map([run.as_str()], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        assert_eq!(tasks.len(), count);
        tasks
            .into_iter()
            .map(|id| {
                let lease = self.store.claim_task(Claim {
                    run_id: run.clone(),
                    task_id: id.as_str().into(),
                    expected_generation: 0,
                    epoch_id: EPOCH.into(),
                    actor_id: "worker".into(),
                    parents: vec![],
                    now_ms: 4,
                    lease_until_ms: i64::MAX,
                })?;
                self.store.begin_execution(&lease, 4)?;
                let turn = self.store.open_turn(&lease, 4, json!({"task_id":id}))?;
                Ok(TurnRequest {
                    lease,
                    turn,
                    route: Route {
                        provider: "mock".into(),
                        account_key: name.into(),
                        model_group: "standard".into(),
                        model: name.into(),
                        price: Price {
                            version: "v1".into(),
                            input_micro_usd: 1,
                            output_micro_usd: 1,
                        },
                    },
                    fallback: None,
                    estimate_in: 10,
                    max_output_tokens: 90,
                    deadline_ms: 1_000_000,
                })
            })
            .collect()
    }

    pub fn expect_count(&self, condition: &str, count: i64) -> Result<()> {
        let actual = self.scalar(&format!("SELECT count(*) FROM {condition}"))?;
        assert_eq!(actual, count, "{condition}");
        Ok(())
    }

    pub fn scalar(&self, sql: &str) -> Result<i64> {
        self.db
            .read(|db| Ok(db.query_row(sql, [], |row| row.get(0))?))
    }

    // Drive the production interval calculation with SQLite observations,
    // independent of the peak measured at the HTTP server.
    pub fn successful_peak(&self) -> Result<usize> {
        self.db.read(|db| {
            let mut q = db.prepare(
                "SELECT epoch_id, queued_ms, not_before_ms, intent_ms, sent_ns, headers_ns,
                        first_token_ns, ended_ns, ended_ms
                 FROM calls WHERE state='succeeded'",
            )?;
            let mut rows = q.query([])?;
            let mut timings = Vec::new();
            while let Some(row) = rows.next()? {
                let time =
                    |n: usize| -> Result<U63> { Ok(U63::try_from(row.get::<_, i64>(n)?).unwrap()) };
                let timing = CallTiming {
                    epoch_id: Some(row.get::<_, String>(0)?.into()),
                    queued_ms: time(1)?,
                    not_before_ms: time(2)?,
                    intent_ms: Some(time(3)?),
                    sent_ns: Some(time(4)?),
                    headers_ns: Some(time(5)?),
                    first_token_ns: Some(time(6)?),
                    ended_ns: Some(time(7)?),
                    ended_ms: Some(time(8)?),
                };
                assert!(timing.sent_ns <= timing.headers_ns);
                assert!(timing.headers_ns <= timing.first_token_ns);
                assert!(timing.first_token_ns <= timing.ended_ns);
                timings.push(timing);
            }
            Ok(peak_sent(&EPOCH.into(), &timings))
        })
    }

    pub fn assert_drained(&self, received: &[String]) -> Result<()> {
        self.db.read(|db| {
            for sql in [
                "SELECT 1 FROM calls WHERE slot IS NOT NULL OR state IN ('queued','reserved','in_flight')",
                "SELECT 1 FROM reservations WHERE state='held'",
                "SELECT 1 FROM outbox WHERE kind='model.send' AND state IN ('pending','claimed')",
                "PRAGMA foreign_key_check",
            ] {
                assert!(!db.prepare(sql)?.exists([])?, "{sql}");
            }
            // Compare multisets: neither duplicate sends nor missing sends can be hidden.
            let mut sent = db.prepare("SELECT call_id FROM calls WHERE sent_ns IS NOT NULL ORDER BY call_id")?;
            let ids = sent.query_map([], |row| row.get::<_,String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut observed = received.to_vec();
            observed.sort();
            assert_eq!(ids, observed);
            Ok(())
        })
    }
}

//! Atomic command log, run graph, ordered events, and durable local intents.
use anyhow::{Context, Result, ensure};
use meteg_core::{
    AttemptId, Issuer, Policy, PolicyId, ProjectId, RunId, RunState, TaskId, TaskState, U63,
    valid_id,
};
use meteg_runtime::{
    Cancel, CancelTarget, CommandKey, Effect, NewRun, Project, Receipt, Rejection, Response,
    digest, ports::CommandStore, recovery,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::Store;
mod action;
mod tasks;
pub(crate) use action::REVIEWABLE;
pub(crate) use tasks::{pending_inputs, retry_allowed};

impl Store {
    /// Trusted bootstrap, not an API for registering arbitrary paths. The daemon
    /// freezes each policy version, including its required checks, as one unit.
    pub fn register_project(&self, project: Project, policy: Policy, now: i64) -> Result<()> {
        policy.validate()?;
        ensure!(
            now >= 0 && valid_id(project.id.as_str()) && !project.name.trim().is_empty(),
            Rejection::Invalid
        );
        let dir = project.git_common_dir.canonicalize()?;
        ensure!(dir.is_dir(), "git common directory missing");
        let dir = dir
            .into_os_string()
            .into_string()
            .map_err(|_| Rejection::Invalid)?;
        let body = serde_json::to_string(&policy)?;
        let hash = digest(body.as_bytes());

        self.db.write(move |tx| {
            let id = project.id.as_str();
            tx.execute(
                "INSERT INTO projects(project_id, name, git_common_dir, created_ms)
                 VALUES(?, ?, ?, ?) ON CONFLICT(project_id) DO NOTHING",
                params![id, project.name, dir, now],
            )?;
            let same_repo: bool = tx.query_row(
                "SELECT git_common_dir=? FROM projects WHERE project_id=?",
                [&dir, id],
                |row| row.get(0),
            )?;
            ensure!(same_repo, "project cannot change repositories");

            let policy_id = policy.id.as_str();
            let inserted = tx.execute(
                "INSERT INTO policies(policy_id, project_id, version, policy_json, digest, created_ms)
                 VALUES(?, ?, ?, ?, ?, ?) ON CONFLICT(policy_id) DO NOTHING",
                params![policy_id, id, policy.version, body, hash, now],
            )?;
            if inserted == 0 {
                let same_policy: bool = tx.query_row(
                    "SELECT project_id=? AND policy_json=? AND digest=?
                     FROM policies WHERE policy_id=?",
                    params![id, body, hash, policy_id],
                    |row| row.get(0),
                )?;
                ensure!(same_policy, "policy is immutable");
                return Ok(());
            }
            for rule in policy.requirements {
                let issuer = match rule.issuer {
                    Issuer::Runner => "runner",
                    Issuer::Reviewer => "reviewer",
                    Issuer::Human => "human",
                };
                let spec = json!({"v": 1, "spec": rule.spec}).to_string();
                tx.execute(
                    "INSERT INTO requirements(policy_id, check_id, issuer_kind, spec_json)
                     VALUES(?, ?, ?, ?)",
                    params![policy_id, rule.check_id.as_str(), issuer, spec],
                )?;
            }
            Ok(())
        })
    }
}

fn lookup(conn: &Connection, key: &CommandKey) -> Result<Option<Response>> {
    let row = conn
        .query_row(
            "SELECT c.request_digest, c.response_code, c.response_json, r.project_id
             FROM commands c JOIN runs r USING(run_id)
             WHERE principal_id=? AND command_id=?",
            [key.principal.as_str(), key.command.as_str()],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, u16>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((digest, code, body, project)) = row else {
        return Ok(None);
    };
    ensure!(
        key.digest == digest && key.project.as_str() == project,
        Rejection::Conflict
    );
    Ok(Some(Response::from_receipt(
        code,
        serde_json::from_str(&body)?,
    )))
}

impl CommandStore for Store {
    fn definition(&self, project: &ProjectId, policy: &PolicyId) -> Result<(Project, Policy)> {
        self.db.read(|conn| {
            let (name, dir, body, hash): (String, String, String, String) = conn
                .query_row(
                    "SELECT p.name, p.git_common_dir, r.policy_json, r.digest
                     FROM projects p JOIN policies r USING(project_id)
                     WHERE p.project_id=? AND r.policy_id=?",
                    [project.as_str(), policy.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?
                .ok_or(Rejection::NotFound)?;
            ensure!(hash == digest(body.as_bytes()), "policy digest mismatch");
            let project = Project {
                id: project.clone(),
                name,
                git_common_dir: dir.into(),
            };
            Ok((project, serde_json::from_str(&body)?))
        })
    }

    fn project_for(&self, run: &RunId) -> Result<ProjectId> {
        self.db.read(|conn| {
            let id: String = conn
                .query_row(
                    "SELECT project_id FROM runs WHERE run_id=?",
                    [run.as_str()],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or(Rejection::NotFound)?;
            Ok(id.into())
        })
    }

    fn replay(&self, key: &CommandKey) -> Result<Option<Response>> {
        self.db.read(|conn| lookup(conn, key))
    }

    fn create(&self, key: CommandKey, run: NewRun, now: i64) -> Result<Response> {
        let NewRun {
            request,
            policy,
            tasks,
        } = run;
        let hash = digest(&serde_json::to_vec(&policy)?);
        let id = RunId(Uuid::new_v4().to_string());

        self.write_at(now, move |tx, now| {
            if let Some(reply) = lookup(tx, &key)? {
                return Ok(reply);
            }
            ensure!(
                key.project == request.project_id
                    && policy.id == request.policy_id
                    && key.command == request.command_id,
                Rejection::InvalidState
            );
            ensure!(
                request
                    .deadline_ms
                    .is_none_or(|deadline| deadline.get() > now),
                Rejection::Invalid
            );
            let policy_matches: bool = tx.query_row(
                "SELECT EXISTS(
                     SELECT 1 FROM policies WHERE project_id=? AND policy_id=? AND digest=?
                 )",
                params![key.project.as_str(), policy.id.as_str(), hash],
                |row| row.get(0),
            )?;
            ensure!(policy_matches, Rejection::InvalidState);

            tx.execute(
                "INSERT INTO runs(
                     run_id, project_id, policy_id, goal, base_ref, base_sha, state, revision,
                     budget_micro_usd, deadline_ms, created_ms, updated_ms
                 ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, 'planning', 1, ?7, ?8, ?9, ?9)",
                params![
                    id.as_str(),
                    request.project_id.as_str(),
                    policy.id.as_str(),
                    request.goal,
                    request.base_ref,
                    request.base_sha,
                    request.budget_micro_usd.get(),
                    request.deadline_ms.map(U63::get),
                    now,
                ],
            )?;
            // Materialize all tasks first so the graph need not arrive in topological order.
            for task in &tasks {
                tx.execute(
                    "INSERT INTO tasks(task_id, run_id, role, contract_json, state, output_pos)
                     VALUES(?, ?, ?, ?, 'waiting', ?)",
                    params![
                        task.id.as_str(),
                        id.as_str(),
                        task.role,
                        serde_json::to_string(&task.contract)?,
                        task.output_pos,
                    ],
                )?;
            }
            for task in &tasks {
                for parent in &task.parents {
                    tx.execute(
                        "INSERT INTO dependencies(run_id, task_id, parent_id) VALUES(?, ?, ?)",
                        [id.as_str(), task.id.as_str(), parent.as_str()],
                    )?;
                }
            }
            let receipt = Receipt {
                command_id: request.command_id,
                run_id: id,
                revision: U63::try_from(1).unwrap(),
                state: RunState::Planning,
                effect: Effect::Created,
            };
            finish(tx, &key, receipt, Some(recovery::PLAN), json!({}), now)
        })
    }

    fn cancel(&self, key: CommandKey, run: RunId, request: Cancel, now: i64) -> Result<Response> {
        self.write_at(now, move |tx, now| {
            if let Some(reply) = lookup(tx, &key)? {
                return Ok(reply);
            }
            let id = run.as_str();
            let (state, revision): (String, i64) = tx
                .query_row(
                    "SELECT state, revision FROM runs WHERE run_id=? AND project_id=?",
                    [id, key.project.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?
                .ok_or(Rejection::NotFound)?;
            ensure!(
                revision == request.expected_revision.get(),
                Rejection::StaleRevision
            );
            let current: RunState = serde_json::from_value(Value::String(state))?;
            ensure!(current.cancellable(), Rejection::InvalidState);

            let (kind, next, payload) = match request.target {
                CancelTarget::Run => {
                    tx.execute(
                        "UPDATE tasks SET state='cancelled', current_attempt_id=NULL, ready_ms=NULL
                         WHERE run_id=? AND state IN ('waiting', 'ready', 'running', 'blocked')",
                        [id],
                    )?;
                    tx.execute(
                        "UPDATE outbox SET state='cancelled'
                         WHERE kind=? AND state='pending'
                           AND event_id IN (SELECT event_id FROM events WHERE run_id=?)",
                        [recovery::PLAN, id],
                    )?;
                    (recovery::CANCEL_RUN, RunState::Cancelling, json!({}))
                }
                CancelTarget::Task {
                    task_id,
                    expected_attempt_id,
                    expected_generation,
                } => {
                    let payload = cancel_task(
                        tx,
                        id,
                        &task_id,
                        expected_attempt_id.as_ref(),
                        expected_generation,
                    )?;
                    (recovery::CANCEL_TASK, current, payload)
                }
            };

            let state = serde_json::to_value(next)?;
            let updated = tx.execute(
                "UPDATE runs SET state=?, revision=revision+1, updated_ms=?
                 WHERE run_id=? AND revision=?",
                params![state.as_str().context("run state")?, now, id, revision],
            )?;
            ensure!(updated == 1, Rejection::StaleRevision);
            let revision = U63::try_from(revision.checked_add(1).context("revision overflow")?)
                .map_err(|_| Rejection::Invalid)?;
            let receipt = Receipt {
                command_id: request.command_id,
                run_id: run,
                revision,
                state: next,
                effect: Effect::CancellationRequested,
            };
            let response = finish(tx, &key, receipt, Some(kind), payload, now)?;
            tasks::invalidate_inputs(tx, response.receipt.run_id.as_str(), now)?;
            Ok(response)
        })
    }
}

fn cancel_task(
    tx: &Transaction<'_>,
    run: &str,
    task_id: &TaskId,
    expected_attempt: Option<&AttemptId>,
    expected_generation: U63,
) -> Result<Value> {
    let task = task_id.as_str();
    let (state, attempt, generation): (String, Option<String>, i64) = tx
        .query_row(
            "SELECT state, current_attempt_id, generation FROM tasks WHERE run_id=? AND task_id=?",
            [run, task],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .ok_or(Rejection::NotFound)?;
    ensure!(
        attempt.as_deref() == expected_attempt.map(AttemptId::as_str)
            && generation == expected_generation.get(),
        Rejection::AttemptChanged
    );
    let state: TaskState = serde_json::from_value(Value::String(state))?;
    ensure!(state.cancellable(), Rejection::InvalidState);

    let updated = tx.execute(
        "UPDATE tasks SET state='cancelled', current_attempt_id=NULL, ready_ms=NULL
         WHERE run_id=? AND task_id=? AND current_attempt_id IS ? AND generation=?",
        params![run, task, attempt, generation],
    )?;
    ensure!(updated == 1, Rejection::AttemptChanged);

    revoke_descendants(tx, run, task)?;
    Ok(json!({"task_id": task, "attempt_id": attempt}))
}

fn revoke_descendants(tx: &Transaction<'_>, run: &str, task: &str) -> Result<()> {
    // Descendants can no longer rely on the revoked task's output.
    tx.execute(
        "WITH RECURSIVE children(id) AS (
             SELECT task_id FROM dependencies WHERE run_id=?1 AND parent_id=?2
             UNION
             SELECT d.task_id FROM dependencies d JOIN children c ON d.parent_id=c.id
             WHERE d.run_id=?1
         )
         UPDATE tasks SET state='waiting', current_attempt_id=NULL, ready_ms=NULL
         WHERE task_id IN (SELECT id FROM children) AND state<>'cancelled'",
        [run, task],
    )?;
    Ok(())
}

fn finish(
    tx: &Transaction<'_>,
    key: &CommandKey,
    receipt: Receipt,
    dispatch: Option<&str>,
    payload: Value,
    now: i64,
) -> Result<Response> {
    let id = receipt.run_id.as_str();
    let principal = key.principal.as_str();
    let command = key.command.as_str();
    let rev = receipt.revision.get();
    let (action, event, code) = match receipt.effect {
        Effect::Created => ("create", "run.created", 202),
        Effect::CancellationRequested if dispatch == Some(recovery::CANCEL_TASK) => {
            ("cancel", "task.cancelled", 202)
        }
        Effect::CancellationRequested => ("cancel", "run.cancelling", 202),
        Effect::RetryQueued => ("retry_task", "task.retry_queued", 202),
        Effect::InputRecorded => ("provide_input", "input.answered", 202),
        Effect::ApprovalRecorded => ("approve", "check.approved", 200),
        Effect::Rejected => ("reject", "candidate.rejected", 200),
        Effect::Accepted => ("approve", "run.accepted", 200),
    };
    let expected = (receipt.effect != Effect::Created).then_some(rev - 1);
    let body = serde_json::to_string(&receipt)?;
    tx.execute(
        "INSERT INTO commands(
             principal_id, command_id, run_id, kind, request_digest, expected_revision,
             response_code, response_json, created_ms
         ) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            principal, command, id, action, key.digest, expected, code, body, now
        ],
    )?;
    let payload = payload.to_string();
    tx.execute(
        "INSERT INTO events(run_id, revision, kind, payload_json, principal_id, command_id, created_ms)
         VALUES(?, ?, ?, ?, ?, ?, ?)",
        params![id, rev, event, payload, principal, command, now],
    )?;
    if let Some(kind) = dispatch {
        let event_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO outbox(dispatch_id, event_id, kind, effect_key, payload_json, state, not_before_ms)
             VALUES(?, ?, ?, ?, ?, 'pending', ?)",
            params![
                Uuid::new_v4().to_string(),
                event_id,
                kind,
                format!("{kind}/{id}/{rev}"),
                payload,
                now,
            ],
        )?;
    }
    Ok(Response::from_receipt(code, receipt))
}

//! Typed commands share create/cancel's durable, principal-scoped response log.
use super::{finish, lookup, pending_inputs, tasks};
use crate::{Blob, Store, claims::add_artifact};
use anyhow::{Context, Result, ensure};
use meteg_core::{RunId, RunState, U63};
use meteg_runtime::{
    Action, CommandKey, Effect, Operation, Principal, Receipt, Rejection, Response, Review,
    recovery,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};

/// Keep read-side buttons and the authority check in sync. SQL callers bind
/// k.issuer_id separately to the principal of the authenticated session.
pub(crate) const REVIEWABLE: &str = "
    k.verdict='pending' AND k.issuer_kind='human' AND c.state='checking'
    AND r.state='verifying' AND r.current_candidate_id=c.candidate_id
    AND r.base_sha=c.base_sha AND r.policy_id=c.policy_id AND k.approval_round=c.approval_round
    AND NOT EXISTS (SELECT 1 FROM checks newer WHERE newer.candidate_id=k.candidate_id
                     AND newer.check_id=k.check_id AND newer.generation>k.generation)
    AND NOT EXISTS (SELECT 1 FROM inputs i JOIN attempts a USING(attempt_id)
                     WHERE i.candidate_id=c.candidate_id AND a.actor_id=k.issuer_id)";

impl Store {
    /// `actor` comes from the authenticated host, which must check its review
    /// grant before calling this method for a review action.
    pub fn action(
        &self,
        actor: &Principal,
        run: &RunId,
        action: Action,
        now_ms: i64,
    ) -> Result<Result<Response, Rejection>> {
        // Never catch a rejection inside a transaction: it must roll back.
        match self.commit_action(actor, run, action, now_ms) {
            Ok(reply) => Ok(Ok(reply)),
            Err(error) => Ok(Err(error.downcast::<Rejection>()?)),
        }
    }

    fn commit_action(
        &self,
        actor: &Principal,
        run: &RunId,
        action: Action,
        now: i64,
    ) -> Result<Response> {
        let key = action.key(actor, run)?;
        ensure!(now >= 0, Rejection::Invalid);
        let target = match self
            .db
            .read(|conn| validate(conn, &key, run.as_str(), &action))?
        {
            Checked::Replay(reply) => return Ok(reply),
            Checked::Current(target) => target,
        };
        // Verify the exact report or question before taking the write lock.
        // Recheck its immutable reference with the rest of the decision below.
        if let Some(file) = &target {
            self.artifacts
                .read(file)
                .map_err(|_| Rejection::InvalidState)?;
        }
        // Durable blobs precede the transaction. A losing concurrent command
        // may leave an unreferenced hash, never a dangling DB reference.
        let blob = match action.operation() {
            Operation::RetryTask { .. } => None,
            Operation::ProvideInput { text, .. } => {
                Some(self.artifacts.put_json(&json!({"text":text}))?)
            }
            Operation::Approve(review) | Operation::Reject(review) => {
                Some(self.artifacts.put_json(&json!({
                    "run_id":run,"issuer_kind":"human","issuer_id":actor.id,
                    "verdict":if review.reason.is_none() {"pass"} else {"request_changes"},
                    "review":review,"report_digest":target.as_ref().map(|b|&b.digest),
                }))?)
            }
        };
        let run = run.clone();
        self.write_at(now, move |tx, now| {
            let id = run.as_str();
            match validate(tx, &key, id, &action)? {
                Checked::Replay(reply) => return Ok(reply),
                Checked::Current(file) => ensure!(file == target, Rejection::InvalidState),
            }
            let (state, effect, payload, dispatch) = match action.operation() {
                Operation::RetryTask {
                    task_id,
                    expected_attempt_id,
                    expected_generation,
                    ..
                } => {
                    let task = task_id.as_str();
                    let pointer = (
                        expected_attempt_id.as_ref().map(|a| a.as_str()),
                        expected_generation.get(),
                    );
                    let generation = tasks::requeue(tx, id, task, Some(pointer), now)?;
                    let payload = json!({"task_id":task,"generation":generation.to_string()});
                    (
                        RunState::Running,
                        Effect::RetryQueued,
                        payload,
                        Some(recovery::REQUEUE),
                    )
                }
                Operation::ProvideInput {
                    task_id, input_id, ..
                } => {
                    let task = task_id.as_str();
                    let answer = add_artifact(tx, id, "answer", blob.context("answer")?, now)?;
                    let (state, generation, dispatch) =
                        tasks::resume(tx, id, task, input_id.as_str(), now)?;
                    let payload = json!({
                        "task_id":task, "generation":generation.to_string(),
                        "input_id":input_id, "answer_id":answer,
                    });
                    (state, Effect::InputRecorded, payload, dispatch)
                }
                Operation::Approve(review) | Operation::Reject(review) => {
                    let (state, effect, payload) =
                        record_review(tx, id, review, blob.context("evidence")?, now)?;
                    (state, effect, payload, None)
                }
            };
            let next = action
                .identity()
                .1
                .get()
                .checked_add(1)
                .context("revision overflow")?;
            let receipt = Receipt {
                command_id: key.command.clone(),
                run_id: run,
                revision: U63::try_from(next).map_err(|_| Rejection::Invalid)?,
                state,
                effect,
            };
            let response = finish(tx, &key, receipt, dispatch, payload, now)?;
            if dispatch.is_some() {
                tasks::invalidate_inputs(tx, response.receipt.run_id.as_str(), now)?;
            }
            Ok(response)
        })
    }
}

enum Checked {
    Replay(Response),
    Current(Option<Blob>),
}

fn validate(conn: &Connection, key: &CommandKey, run: &str, action: &Action) -> Result<Checked> {
    let current: i64 = conn
        .query_row(
            "SELECT revision FROM runs WHERE run_id=? AND project_id=?",
            [run, key.project.as_str()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Rejection::NotFound)?;
    if let Some(reply) = lookup(conn, key)? {
        return Ok(Checked::Replay(reply));
    }
    ensure!(
        current == action.identity().1.get(),
        Rejection::StaleRevision
    );
    let reference = match action.operation() {
        Operation::RetryTask { .. } => None,
        Operation::ProvideInput {
            task_id, input_id, ..
        } => {
            let pending = pending_inputs(conn, run, key.principal.as_str())?;
            ensure!(
                pending
                    .iter()
                    .any(|(t, i)| t == task_id.as_str() && i == input_id.as_str()),
                Rejection::AttemptChanged
            );
            Some(("question", input_id.as_str()))
        }
        Operation::Approve(review) | Operation::Reject(review) => {
            check_assignment(conn, key, run, review)?;
            review.report_id.as_ref().map(|id| ("report", id.as_str()))
        }
    };
    if let Some((kind, id)) = reference {
        let file = conn
            .query_row(
                "SELECT relative_path,digest,bytes FROM artifacts
             WHERE run_id=? AND artifact_id=? AND kind=?",
                [run, id, kind],
                |row| {
                    Ok(Blob {
                        relative_path: row.get(0)?,
                        digest: row.get(1)?,
                        bytes: row.get(2)?,
                    })
                },
            )
            .optional()?
            .ok_or(Rejection::InvalidState)?;
        return Ok(Checked::Current(Some(file)));
    }
    Ok(Checked::Current(None))
}

fn check_assignment(conn: &Connection, key: &CommandKey, run: &str, review: &Review) -> Result<()> {
    let candidate = review.candidate_id.as_str();
    let check = review.check_id.as_str();
    let current: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs r JOIN candidates c ON c.candidate_id=r.current_candidate_id
         WHERE r.run_id=? AND c.candidate_id=? AND c.policy_id=? AND c.manifest_digest=?
           AND c.head_sha IS ? AND c.report_id IS ? AND c.approval_round=?
           AND r.base_sha=c.base_sha AND r.policy_id=c.policy_id AND c.state='checking'
           AND r.state='verifying')",
        params![
            run, candidate, review.policy_id.as_str(), review.manifest_digest, review.head_sha,
            review.report_id.as_ref().map(|id| id.as_str()), review.approval_round.get()
        ],
        |r| r.get(0),
    )?;
    ensure!(current, Rejection::CandidateChanged);
    let issuer: String = conn
        .query_row(
            &format!(
                "SELECT k.issuer_id FROM checks k JOIN candidates c USING(candidate_id,run_id)
                 JOIN runs r USING(run_id)
                 WHERE k.candidate_id=? AND k.check_id=? AND k.generation=? AND {REVIEWABLE}"
            ),
            params![candidate, check, review.generation.get()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Rejection::CheckChanged)?;
    ensure!(issuer == key.principal.as_str(), Rejection::Forbidden);
    Ok(())
}

fn record_review(
    tx: &Transaction<'_>,
    run: &str,
    review: &Review,
    blob: Blob,
    now: i64,
) -> Result<(RunState, Effect, Value)> {
    let candidate = review.candidate_id.as_str();
    let check = review.check_id.as_str();
    let evidence = add_artifact(tx, run, "check_receipt", blob, now)?;
    let reject = review.reason.is_some();
    let updated = tx.execute(
        "UPDATE checks SET verdict=?, evidence_id=?, reason=?, closed_ms=?
                 WHERE candidate_id=? AND check_id=? AND generation=? AND verdict='pending'",
        params![
            if reject { "request_changes" } else { "pass" },
            evidence.as_str(),
            review.reason,
            now,
            candidate,
            check,
            review.generation.get()
        ],
    )?;
    ensure!(updated == 1, Rejection::CheckChanged);
    let (state, effect) = if reject {
        tx.execute(
            "UPDATE candidates SET state='rejected' WHERE candidate_id=?",
            [candidate],
        )?;
        tx.execute(
            "UPDATE runs SET state='blocked',blocked_reason='request_changes',
                    revision=revision+1, updated_ms=? WHERE run_id=?",
            params![now, run],
        )?;
        (RunState::Blocked, Effect::Rejected)
    } else {
        // M3 records the human decision only. Final acceptance requires M6's
        // independent evidence, environment and Git checks.
        tx.execute(
            "UPDATE runs SET revision=revision+1, updated_ms=? WHERE run_id=?",
            params![now, run],
        )?;
        (RunState::Verifying, Effect::ApprovalRecorded)
    };
    Ok((
        state,
        effect,
        json!({"candidate_id":candidate,"check_id":check,"evidence_id":evidence}),
    ))
}

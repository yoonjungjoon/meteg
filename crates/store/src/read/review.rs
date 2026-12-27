use super::{
    Scope,
    materials::{Projection, public_text},
    object, rows,
};
use crate::commands::REVIEWABLE;
use anyhow::Result;
use meteg_runtime::Rejection;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

pub(super) fn pending(conn: &Connection, scope: &Scope, run: Option<&str>) -> Result<Vec<Value>> {
    if !scope.can_review {
        return Ok(Vec::new());
    }
    rows(
        conn,
        &format!(
            "SELECT r.run_id,c.candidate_id,k.check_id,k.generation,c.approval_round
         FROM checks k JOIN candidates c USING(run_id,candidate_id) JOIN runs r USING(run_id)
         WHERE k.issuer_id=?1 AND (?2 IS NULL OR r.project_id=?2) AND (?3 IS NULL OR r.run_id=?3)
           AND ({REVIEWABLE})
         ORDER BY k.started_ms,k.candidate_id,k.check_id"
        ),
        params![scope.principal, scope.project, run],
    )
}

pub(super) fn candidate(conn: &Connection, scope: &Scope, id: &str) -> Result<Value> {
    let mut body = conn.query_row(
        "SELECT c.candidate_id,c.run_id,r.revision,c.state,c.base_sha,c.policy_id,
                c.manifest_digest,c.environment_digest,c.approval_round
         FROM candidates c JOIN runs r USING(run_id) WHERE c.candidate_id=?",
        [id],
        object,
    )?;
    let (head, report, active): (Option<String>, Option<String>, bool) = conn.query_row(
        "SELECT c.head_sha,c.report_id,
                r.current_candidate_id IS c.candidate_id AND r.state='verifying'
                AND r.base_sha=c.base_sha AND r.policy_id=c.policy_id
         FROM candidates c JOIN runs r USING(run_id) WHERE c.candidate_id=?",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    body["result"] = if let Some(sha) = head {
        json!({"head_sha":sha})
    } else {
        json!({"report_id":report})
    };
    body["inputs"] = Value::Array(rows(
        conn,
        "SELECT i.task_id,i.attempt_id,s.artifact_id,i.position FROM inputs i
         JOIN submissions s USING(run_id,task_id,attempt_id)
         WHERE i.candidate_id=? ORDER BY i.position",
        [id],
    )?);

    let mut checks = rows(
        conn,
        &format!(
            "SELECT k.check_id,k.generation,k.approval_round,k.issuer_kind,k.verdict,
                k.reason,k.evidence_id, (?1 AND k.issuer_id=?2 AND ({REVIEWABLE})) AS can_review
         FROM checks k JOIN candidates c USING(run_id,candidate_id) JOIN runs r USING(run_id)
         WHERE k.candidate_id=?3 AND k.generation=(
             SELECT max(n.generation) FROM checks n
             WHERE n.candidate_id=k.candidate_id AND n.check_id=k.check_id)
         ORDER BY k.check_id"
        ),
        params![scope.can_review, scope.principal, id],
    )?;
    let required: i64 = conn.query_row(
        "SELECT count(*) FROM requirements WHERE policy_id=(SELECT policy_id FROM candidates
           WHERE candidate_id=?)",
        [id],
        |r| r.get(0),
    )?;
    let mut blockers = std::collections::BTreeSet::new();
    if !active && body["state"] != "accepted" {
        blockers.insert("candidate_changed");
    }
    if required == 0 || i64::try_from(checks.len())? < required {
        blockers.insert("missing_check");
    }
    for check in &mut checks {
        check["can_review"] = Value::Bool(check["can_review"] == "1");
        if let Some(reason) = check["reason"].as_str() {
            check["reason"] = public_text(reason).into();
        }
        let human = check["issuer_kind"] == "human";
        if human && check["approval_round"] != body["approval_round"] {
            blockers.insert("review_expired");
        } else if check["verdict"] == "pending" {
            blockers.insert(if human {
                "human_pending"
            } else {
                "check_pending"
            });
        } else if check["verdict"] != "pass" {
            blockers.insert("check_failed");
        }
    }
    body["checks"] = Value::Array(checks);
    body["blockers"] = json!(blockers);
    Ok(body)
}

pub(super) fn diff(conn: &Connection, id: &str) -> Result<Projection> {
    let (dir, base, head, digest): (String, String, Option<String>, String) = conn.query_row(
        "SELECT p.git_common_dir,c.base_sha,c.head_sha,c.manifest_digest
         FROM candidates c JOIN projects p USING(project_id) WHERE c.candidate_id=?",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    Ok(Projection::Diff {
        body: json!({"candidate_id":id,"manifest_digest":digest}),
        dir: dir.into(),
        base,
        head: head.ok_or(Rejection::InvalidState)?,
    })
}

use super::{
    Scope,
    materials::{Projection, blob},
    object, review, rows, strings,
};
use crate::commands::{pending_inputs, retry_allowed};
use anyhow::{Context, Result};
use meteg_core::{RunState, TaskState};
use rusqlite::{Connection, Params};
use serde_json::{Value, json};

pub(super) fn project(conn: &Connection, id: &str) -> Result<Projection> {
    let project = conn.query_row(
        "SELECT project_id,name FROM projects WHERE project_id=?",
        [id],
        object,
    )?;
    let dir: String = conn.query_row(
        "SELECT git_common_dir FROM projects WHERE project_id=?",
        [id],
        |r| r.get(0),
    )?;
    let mut policies = rows(
        conn,
        "SELECT policy_id,version FROM policies WHERE project_id=? ORDER BY version DESC",
        [id],
    )?;
    for policy in &mut policies {
        let checks = rows(
            conn,
            "SELECT check_id,issuer_kind,json_extract(spec_json,'$.spec') AS description
             FROM requirements WHERE policy_id=? ORDER BY check_id",
            [policy["policy_id"].as_str().context("policy id")?],
        )?;
        policy["required_checks"] = Value::Array(checks);
    }
    Ok(Projection::Project(
        json!({"project":project,"policies":policies}),
        dir.into(),
    ))
}

pub(super) fn summaries(
    conn: &Connection,
    conditions: &str,
    args: impl Params,
) -> Result<Vec<Value>> {
    let mut items = rows(conn, &format!(
        "SELECT r.run_id,r.project_id,r.goal,r.base_ref,r.base_sha,r.policy_id,r.state,r.revision,
           r.current_candidate_id,r.blocked_reason,r.created_ms,r.updated_ms,r.deadline_ms,
           r.budget_micro_usd,coalesce(cost.held,0) AS held_micro_usd,
           coalesce(cost.spent,0) AS spent_micro_usd,
           (SELECT coalesce(sum(b.reserved_micro_usd),0) FROM calls c JOIN reservations b USING(call_id)
              WHERE c.run_id=r.run_id AND b.state='uncertain') AS uncertain_micro_usd
         FROM runs r LEFT JOIN run_costs cost USING(run_id) {conditions}"), args)?;
    for item in &mut items {
        let fields = item.as_object_mut().context("run object")?;
        let mut costs = json!({});
        for key in [
            "budget_micro_usd",
            "spent_micro_usd",
            "held_micro_usd",
            "uncertain_micro_usd",
        ] {
            costs[key] = fields.remove(key).context("cost field")?;
        }
        item["costs"] = costs;
    }
    Ok(items)
}

pub(super) fn snapshot(conn: &Connection, scope: &Scope) -> Result<Value> {
    let cursor: i64 = conn.query_row("SELECT coalesce(max(event_id),0) FROM events", [], |r| {
        r.get(0)
    })?;
    let occupied: i64 = conn.query_row(
        "SELECT count(*) FROM calls WHERE slot IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    let runs = summaries(
        conn,
        "WHERE (?1 IS NULL OR r.project_id=?1) AND r.state NOT IN ('cancelled','failed','accepted')
         ORDER BY r.created_ms DESC,r.run_id DESC",
        [&scope.project],
    )?;
    // The caller adds the independently sampled live capacity afterwards.
    Ok(json!({
        "cursor":cursor.to_string(),"occupied_at_cursor":occupied,"runs":runs,
        "pending_reviews":review::pending(conn, scope, None)?
    }))
}

pub(super) fn detail(conn: &Connection, scope: &Scope, run_id: &str) -> Result<Projection> {
    let run = summaries(conn, "WHERE r.run_id=?", [run_id])?
        .pop()
        .context("run")?;
    let state: RunState = serde_json::from_value(run["state"].clone())?;
    let can_change = scope.can_run && state.cancellable();
    let mut allowed = Vec::new();
    if can_change {
        allowed.push("cancel");
    }

    let mut tasks = rows(
        conn,
        "SELECT task_id,role,json_extract(contract_json,'$.goal') AS goal,state,
                current_attempt_id,generation FROM tasks WHERE run_id=? ORDER BY rowid",
        [run_id],
    )?;
    for task in &mut tasks {
        let id = task["task_id"].as_str().context("task id")?;
        let task_state: TaskState = serde_json::from_value(task["state"].clone())?;
        let mut actions = Vec::new();
        if can_change && task_state.cancellable() {
            actions.push("cancel");
        }
        if scope.can_run
            && !matches!(
                task_state,
                TaskState::Waiting | TaskState::Ready | TaskState::Running
            )
            && retry_allowed(conn, run_id, id)?
        {
            actions.push("retry_task");
            if !allowed.contains(&"retry_task") {
                allowed.push("retry_task");
            }
        }
        let parents = strings(
            conn,
            "SELECT parent_id FROM dependencies WHERE task_id=? ORDER BY parent_id",
            [id],
        )?;
        task["parent_ids"] = json!(parents);
        task["allowed_actions"] = json!(actions);
    }

    let mut inputs = Vec::new();
    let mut questions = Vec::new();
    if state.cancellable() {
        for (task, input) in pending_inputs(conn, run_id, &scope.principal)? {
            let question = conn.query_row(
                "SELECT relative_path,digest,bytes FROM artifacts
                 WHERE run_id=? AND artifact_id=? AND kind='question'",
                [run_id, &input],
                blob,
            )?;
            inputs.push(json!({"input_id":input,"task_id":task}));
            questions.push(question);
        }
    }
    if scope.can_run && !inputs.is_empty() {
        allowed.push("provide_input");
    }
    if !review::pending(conn, scope, Some(run_id))?.is_empty() {
        allowed.extend(["approve", "reject"]);
    }
    Ok(Projection::Run(
        json!({
            "run":run,"tasks":tasks,"pending_inputs":inputs,"allowed_actions":allowed
        }),
        questions,
    ))
}

//! Read models for the authenticated client. Every resource lookup, ownership
//! check and collection in a view uses the same SQLite snapshot. Only pinned
//! blob references and trusted repository paths may leave that transaction.
mod activity;
mod materials;
mod page;
mod review;
mod runs;

use std::path::Path;

use anyhow::{Result, ensure};
use meteg_runtime::Rejection;
use rusqlite::{Connection, OptionalExtension, Params, Row, types::ValueRef};
use serde_json::Value;

use crate::Store;
use materials::Projection;

#[derive(Debug, Clone)]
pub struct Scope {
    pub principal: String,
    /// None denotes the local owner, with read access to all projects.
    pub project: Option<String>,
    pub can_run: bool,
    pub can_review: bool,
}

#[derive(Debug, Clone)]
pub struct View {
    pub resource: String,
    pub id: Option<String>,
    pub filter: Option<String>,
    pub project_id: Option<String>,
    pub cursor: Option<String>,
    pub limit: usize,
    pub after: i64,
}

impl Default for View {
    fn default() -> Self {
        Self {
            resource: String::new(),
            id: None,
            filter: None,
            project_id: None,
            cursor: None,
            limit: 50,
            after: 0,
        }
    }
}

/// The host supplies the same read-only repository adapter as for creation.
pub trait ReadGit {
    fn base(&self, dir: &Path) -> Result<(String, String)>;
    fn diff(&self, dir: &Path, base: &str, head: &str) -> Result<(String, bool)>;
}

fn project(conn: &Connection, kind: &str, id: &str) -> Result<Option<String>> {
    let sql = match kind {
        "projects" => "SELECT project_id FROM projects WHERE project_id=?",
        "runs" | "calls" => "SELECT project_id FROM runs WHERE run_id=?",
        "tasks" => "SELECT project_id FROM tasks JOIN runs USING(run_id) WHERE task_id=?",
        "attempts" | "attempt" | "log" => {
            "SELECT project_id FROM attempts JOIN runs USING(run_id) WHERE attempt_id=?"
        }
        "candidates" | "candidate" | "diff" => {
            "SELECT project_id FROM candidates WHERE candidate_id=?"
        }
        "artifacts" | "artifact" => {
            "SELECT project_id FROM artifacts JOIN runs USING(run_id) WHERE artifact_id=?"
        }
        _ => return Ok(None),
    };
    Ok(conn.query_row(sql, [id], |row| row.get(0)).optional()?)
}

impl Store {
    pub fn resource_project(&self, kind: &str, id: &str) -> Result<Option<String>> {
        self.db.read(|conn| project(conn, kind, id))
    }

    pub fn view(&self, scope: &Scope, q: &View, git: &impl ReadGit) -> Result<Option<Value>> {
        ensure!(
            (1..=100).contains(&q.limit) && q.after >= 0,
            Rejection::Invalid
        );
        let pending = self.db.read(|conn| {
            let resource = q.resource.as_str();
            let id = q.id.as_deref();
            if let Some(id) = id {
                // An attempt collection belongs to a task, not an attempt.
                let kind = if resource == "attempts" {
                    "tasks"
                } else {
                    resource
                };
                let Some(owner) = project(conn, kind, id)? else {
                    return Ok(None);
                };
                if scope.project.as_ref().is_some_and(|p| *p != owner) {
                    return Ok(None);
                }
            }
            let data = match (resource, id) {
                ("snapshot", None) => Projection::Data(runs::snapshot(conn, scope)?),
                ("projects", None) | ("runs", None) | ("attempts" | "calls", Some(_)) => {
                    Projection::Data(page::list(conn, scope, q)?)
                }
                ("projects", Some(id)) => runs::project(conn, id)?,
                ("runs", Some(id)) => runs::detail(conn, scope, id)?,
                ("attempt", Some(id)) => Projection::Data(activity::attempt(conn, id)?),
                ("log", Some(id)) => activity::log(conn, id, q)?,
                ("candidate", Some(id)) => Projection::Data(review::candidate(conn, scope, id)?),
                ("diff", Some(id)) => review::diff(conn, id)?,
                ("artifact", Some(id)) => return materials::artifact(conn, id),
                _ => return Ok(None),
            };
            Ok(Some(data))
        })?;
        pending
            .map(|data| data.materialize(&self.artifacts, git))
            .transpose()
    }
}

/// Projections select explicit public fields. All SQLite integers except
/// these bounded wire values are decimal strings, including nullable columns.
fn object(row: &Row<'_>) -> rusqlite::Result<Value> {
    let mut fields = serde_json::Map::new();
    for index in 0..row.as_ref().column_count() {
        let name = row.as_ref().column_name(index)?;
        let value = match row.get_ref(index)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n) if matches!(name, "slot" | "http_status" | "exit_code") => {
                n.into()
            }
            ValueRef::Integer(n) => n.to_string().into(),
            _ => row.get::<_, String>(index)?.into(),
        };
        fields.insert(name.to_owned(), value);
    }
    Ok(Value::Object(fields))
}

fn rows(conn: &Connection, sql: &str, args: impl Params) -> Result<Vec<Value>> {
    Ok(conn
        .prepare(sql)?
        .query_map(args, object)?
        .collect::<rusqlite::Result<_>>()?)
}

fn strings(conn: &Connection, sql: &str, args: impl Params) -> Result<Vec<String>> {
    Ok(conn
        .prepare(sql)?
        .query_map(args, |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

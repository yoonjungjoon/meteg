use crate::{CheckId, PolicyId, TaskId, valid_id};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    pub goal: String,
    pub inputs: Vec<String>,
    pub read_paths: Vec<String>,
    pub write_paths: Vec<String>,
    pub output: String,
    pub done_when: String,
}

#[derive(Clone, Debug)]
pub struct Task {
    pub id: TaskId,
    pub role: String,
    pub contract: Contract,
    pub parents: Vec<TaskId>,
    pub output_pos: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requirement {
    pub check_id: CheckId,
    pub issuer: Issuer,
    pub spec: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Issuer {
    Runner,
    Reviewer,
    Human,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub id: PolicyId,
    pub version: i64,
    pub requirements: Vec<Requirement>,
    pub read_paths: Vec<String>,
    pub write_paths: Vec<String>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum InvalidPlan {
    #[error("invalid policy or missing non-human requirement")]
    Policy,
    #[error("invalid task contract, id or output position")]
    Task,
    #[error("missing or duplicate parent")]
    Parent,
    #[error("cyclic dependencies")]
    Cycle,
    #[error("requested path exceeds policy")]
    Scope,
}

fn path_ok(path: &str) -> bool {
    !path.contains(['\\', '\0'])
        && path
            .split('/')
            .all(|p| !matches!(p, "" | "." | ".." | ".git"))
}

impl Policy {
    pub fn validate(&self) -> Result<(), InvalidPlan> {
        let mut seen = HashSet::new();
        if !valid_id(self.id.as_str())
            || self.version < 1
            || !self.requirements.iter().any(|r| r.issuer != Issuer::Human)
            || self.requirements.iter().any(|r| {
                !valid_id(r.check_id.as_str())
                    || !seen.insert(&r.check_id)
                    || r.spec.trim().is_empty()
            })
            || self
                .read_paths
                .iter()
                .chain(&self.write_paths)
                .any(|p| !path_ok(p))
        {
            return Err(InvalidPlan::Policy);
        }
        Ok(())
    }

    /// Validate the complete DAG before storing any tasks. Inputs need not be sorted.
    pub fn validate_graph(&self, tasks: &[Task]) -> Result<(), InvalidPlan> {
        self.validate()?;
        let mut indexes = HashMap::new();
        let mut outputs = HashSet::new();
        for (i, t) in tasks.iter().enumerate() {
            let c = &t.contract;
            if !valid_id(t.id.as_str())
                || indexes.insert(&t.id, i).is_some()
                || [&t.role, &c.goal, &c.output, &c.done_when]
                    .iter()
                    .any(|v| v.trim().is_empty())
                || t.output_pos.is_some_and(|p| p == 0 || !outputs.insert(p))
            {
                return Err(InvalidPlan::Task);
            }
            for (requested, allowed) in [
                (&c.read_paths, &self.read_paths),
                (&c.write_paths, &self.write_paths),
            ] {
                if requested.iter().any(|p| {
                    !path_ok(p)
                        || !allowed
                            .iter()
                            .any(|root| std::path::Path::new(p).starts_with(root))
                }) {
                    return Err(InvalidPlan::Scope);
                }
            }
        }
        if outputs.is_empty() {
            return Err(InvalidPlan::Task);
        }
        let mut children = vec![Vec::new(); tasks.len()];
        let mut degree = Vec::new();
        let mut ready = Vec::new();
        for (i, t) in tasks.iter().enumerate() {
            degree.push(t.parents.len());
            if t.parents.is_empty() {
                ready.push(i)
            }
            let mut parents = HashSet::new();
            for parent in &t.parents {
                let j = *indexes.get(parent).ok_or(InvalidPlan::Parent)?;
                if !parents.insert(j) {
                    return Err(InvalidPlan::Parent);
                }
                children[j].push(i);
            }
        }
        let mut count = 0;
        while let Some(i) = ready.pop() {
            count += 1;
            for &j in &children[i] {
                degree[j] -= 1;
                if degree[j] == 0 {
                    ready.push(j)
                }
            }
        }
        if count != tasks.len() {
            return Err(InvalidPlan::Cycle);
        }
        Ok(())
    }
}

//! Injectable read-only workload for the M1–M3 headless tests. No public test endpoint.
use crate::{CreateRun, ports::Planner};
use meteg_core::{Contract, Task, TaskId};
use uuid::Uuid;

pub struct InvestigationPlan(usize);

impl InvestigationPlan {
    pub fn new(count: usize) -> Self {
        Self(count)
    }
}

impl Planner for InvestigationPlan {
    fn plan(&self, request: &CreateRun) -> anyhow::Result<Vec<Task>> {
        // The planner may serve many runs. Only the committed graph owns IDs.
        (0..self.0)
            .map(|index| {
                Ok(Task {
                    id: TaskId(Uuid::new_v4().to_string()),
                    role: "researcher".into(),
                    contract: Contract {
                        goal: format!("{} ({})", request.goal, index + 1),
                        inputs: vec![request.base_sha.clone()],
                        read_paths: vec!["src".into()],
                        write_paths: Vec::new(),
                        output: "evidence".into(),
                        done_when: "Evidence includes a file and a line range.".into(),
                    },
                    parents: Vec::new(),
                    output_pos: if self.0 == 1 {
                        Some(1)
                    } else if index == 0 {
                        None
                    } else {
                        Some(index.try_into()?)
                    },
                })
            })
            .collect()
    }
}

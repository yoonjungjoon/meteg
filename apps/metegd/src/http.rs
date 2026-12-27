//! The composition root binds the HTTP adapter to the same coordinator and
//! broker as local scheduling. No leaf crate depends on another adapter.
use anyhow::{Result, ensure};
use meteg_api::{
    Backend, Page, Replay, Write,
    auth::{Access, now},
    dto::{Capacity, Id, Reset, ResetReason, U63},
};
use meteg_core::RunId;
use meteg_inference::Broker;
use meteg_runner::Git;
use meteg_runtime::{Coordinator, InvestigationPlan, Principal, Rejection, Response};
use meteg_store::{
    Database, EventWindow, Store,
    read::{ReadGit, Scope, View},
};
use serde_json::Value;
use std::{path::Path, sync::Arc};
use tokio::sync::watch;

pub struct Host {
    pub service: Coordinator<Store>,
    pub database: Database,
    pub broker: Option<Arc<Broker>>,
    pub epoch: String,
}

struct Repository;

impl ReadGit for Repository {
    fn base(&self, dir: &Path) -> Result<(String, String)> {
        Git::base(dir)
    }
    fn diff(&self, dir: &Path, base: &str, head: &str) -> Result<(String, bool)> {
        Git::diff(dir, base, head)
    }
}

impl Host {
    fn owner(&self, run: &RunId) -> Result<String> {
        self.service
            .store()
            .resource_project("runs", run.as_str())?
            .ok_or(Rejection::NotFound.into())
    }
}

impl Backend for Host {
    fn read(&self, access: &Access, page: Page) -> Result<Value> {
        let filter = page.filters;
        let view = View {
            resource: page.resource.to_owned(),
            id: page.id,
            filter: filter.state,
            project_id: filter.project_id,
            cursor: filter.cursor,
            limit: filter.limit.unwrap_or(50),
            after: page.after,
        };
        let scope = Scope {
            principal: access.principal.clone(),
            project: access.project.clone(),
            can_run: access.run,
            can_review: access.review,
        };
        let mut value = self
            .service
            .store()
            .view(&scope, &view, &Repository)?
            .ok_or(Rejection::NotFound)?;
        if page.resource == "calls"
            && let Some(broker) = &self.broker
            && let Some(items) = value["items"].as_array_mut()
        {
            for call in items {
                if call["state"] == "queued"
                    && let Some(id) = call["call_id"].as_str()
                    && let Some(reason) = broker.wait_reason(&id.into())
                {
                    call["reason"] = reason.into();
                }
            }
        }
        Ok(value)
    }

    fn write(&self, access: &Access, command: Write) -> Result<Response> {
        let project = match &command {
            Write::Create(req) => req.project_id.to_string(),
            Write::Cancel(run, _) | Write::Action(run, _) => self.owner(run)?,
        };
        ensure!(access.permits(&project), Rejection::NotFound);
        let actor = Principal {
            id: access.principal.clone().into(),
            project_id: project.into(),
            can_read: true,
            can_run: access.run,
        };
        match command {
            Write::Create(req) => {
                self.service
                    .create(&actor, req, &Git, &InvestigationPlan::new(17), now())
            }
            Write::Cancel(run, cancel) => self.service.cancel(&actor, &run, cancel, now()),
            Write::Action(run, action) => {
                ensure!(
                    if action.requires_review() {
                        access.review
                    } else {
                        access.run
                    },
                    Rejection::Forbidden
                );
                let reply = self.service.store().action(&actor, &run, action, now())??;
                if let Some(b) = &self.broker {
                    b.wake();
                }
                Ok(reply)
            }
        }
    }

    fn subscribe(&self) -> watch::Receiver<()> {
        self.database.subscribe()
    }

    fn replay(&self, access: &Access, after: i64) -> Result<Replay> {
        Ok(
            match self
                .service
                .store()
                .changes(access.project.as_deref(), after)?
            {
                EventWindow::Ahead => Replay::Reset(Reset {
                    reason: ResetReason::CursorAhead,
                }),
                EventWindow::Expired => Replay::Reset(Reset {
                    reason: ResetReason::CursorExpired,
                }),
                EventWindow::Rows(rows) => Replay::Changes(
                    rows.into_iter()
                        .map(serde_json::from_value)
                        .collect::<serde_json::Result<_>>()?,
                ),
            },
        )
    }

    fn capacity(&self) -> Result<Capacity> {
        let (writers, checks) = self.service.store().activity_counts()?;
        let sample = self.broker.as_ref().map(|b| b.snapshot());
        let mut meter = Capacity {
            epoch_id: Id(self.epoch.clone()),
            observed_ms: U63(now().to_string()),
            hard_limit: 16,
            target: 16,
            occupied: 0,
            sending: 0,
            streaming: 0,
            queued: U63("0".into()),
            writers: U63(writers.to_string()),
            checks_running: U63(checks.to_string()),
            recovering: false,
        };
        if let Some(s) = sample {
            meter.target = s.target.into();
            meter.occupied = s.occupied.try_into()?;
            meter.sending = s.sending.try_into()?;
            meter.streaming = s.streaming.try_into()?;
            meter.queued = U63(s.queued.to_string());
            meter.recovering = s.paused;
        }
        Ok(meter)
    }
}

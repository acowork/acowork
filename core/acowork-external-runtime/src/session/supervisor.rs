//! Session supervisor: Profile → Driver → Projection → platform events.

use crate::driver::traits::SessionRequest;
use crate::driver::DriverRegistry;
use crate::error::{ExtRuntimeError, Result};
use crate::event::PlatformEvent;
use crate::profile::ProfileCatalog;
use crate::projection::Projector;
use futures_util::StreamExt;
use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct TurnRequest {
    pub profile_id: String,
    pub workspace: PathBuf,
    pub message: String,
    pub full_access: bool,
    /// Host workspace access: `"read-only"` | `"read-write"`.
    pub workspace_access: String,
    pub model: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TurnOutcome {
    pub profile_id: String,
    pub transport: String,
    pub events: Vec<PlatformEvent>,
}

pub struct SessionSupervisor {
    catalog: ProfileCatalog,
    drivers: DriverRegistry,
}

impl SessionSupervisor {
    pub fn new(catalog: ProfileCatalog, drivers: DriverRegistry) -> Self {
        Self { catalog, drivers }
    }

    pub fn catalog(&self) -> &ProfileCatalog {
        &self.catalog
    }

    /// Run one turn, invoking `on_event` as each platform event is projected
    /// (live MQTT / UI). Buffering until TurnEnd leaves Desktop stuck on
    /// "working" with no tool/think updates for long ACP turns.
    pub async fn run_turn_streaming<F, Fut>(
        &self,
        req: TurnRequest,
        mut on_event: F,
    ) -> Result<TurnOutcome>
    where
        F: FnMut(PlatformEvent) -> Fut,
        Fut: Future<Output = ()>,
    {
        let profile = self
            .catalog
            .get(&req.profile_id)
            .ok_or_else(|| ExtRuntimeError::ProfileNotFound(req.profile_id.clone()))?;

        if !profile.manifest.capabilities.turn_stream {
            return Err(ExtRuntimeError::Session(format!(
                "profile `{}` does not declare capabilities.turn_stream",
                req.profile_id
            )));
        }

        let driver = self.drivers.get(profile.manifest.transport)?;
        let handle = driver
            .acquire(
                profile,
                &SessionRequest {
                    workspace: req.workspace.clone(),
                    full_access: req.full_access,
                    workspace_access: req.workspace_access.clone(),
                    model: req.model.clone(),
                },
            )
            .await?;
        let mut session = driver.open(handle).await?;
        let mut stream = session.start_turn(&req.message).await?;
        let projector = Projector::new(&profile.projection);

        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            let vendor = item?;
            if let Some(platform) = projector.project(vendor) {
                let is_end = matches!(
                    platform,
                    PlatformEvent::TurnEnd | PlatformEvent::TurnError { .. }
                );
                on_event(platform.clone()).await;
                events.push(platform);
                if is_end {
                    break;
                }
            }
        }

        let _ = session.dispose().await;

        Ok(TurnOutcome {
            profile_id: req.profile_id,
            transport: profile.manifest.transport.to_string(),
            events,
        })
    }

    /// Run one turn end-to-end for conformance / CLI (collects then returns).
    pub async fn run_turn(&self, req: TurnRequest) -> Result<TurnOutcome> {
        self.run_turn_streaming(req, |_ev| async {}).await
    }

    /// Start a turn, cancel after `after`, then drain remaining events (design 40 cancel card).
    pub async fn run_turn_cancel_after(
        &self,
        req: TurnRequest,
        after: Duration,
    ) -> Result<TurnOutcome> {
        let profile = self
            .catalog
            .get(&req.profile_id)
            .ok_or_else(|| ExtRuntimeError::ProfileNotFound(req.profile_id.clone()))?;

        let driver = self.drivers.get(profile.manifest.transport)?;
        let handle = driver
            .acquire(
                profile,
                &SessionRequest {
                    workspace: req.workspace.clone(),
                    full_access: req.full_access,
                    workspace_access: req.workspace_access.clone(),
                    model: req.model.clone(),
                },
            )
            .await?;
        let mut session = driver.open(handle).await?;
        let mut stream = session.start_turn(&req.message).await?;
        let projector = Projector::new(&profile.projection);

        let mut events = Vec::new();
        let deadline = tokio::time::Instant::now() + after;
        let mut cancelled = false;

        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            tokio::select! {
                item = stream.next() => {
                    match item {
                        Some(Ok(vendor)) => {
                            if let Some(platform) = projector.project(vendor) {
                                let is_end = matches!(
                                    platform,
                                    PlatformEvent::TurnEnd | PlatformEvent::TurnError { .. }
                                );
                                events.push(platform);
                                if is_end {
                                    break;
                                }
                            }
                        }
                        Some(Err(err)) => return Err(err),
                        None => break,
                    }
                }
                _ = tokio::time::sleep(remaining), if !cancelled => {
                    cancelled = true;
                    let _ = session.cancel().await;
                }
            }
        }

        let _ = session.dispose().await;

        Ok(TurnOutcome {
            profile_id: req.profile_id,
            transport: profile.manifest.transport.to_string(),
            events,
        })
    }
}

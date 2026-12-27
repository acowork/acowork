//! Session supervisor: Profile → Driver → Projection → platform events.

use crate::driver::traits::{SessionRequest, VendorSession};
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
    /// Vendor-reported model for Host Status (read-only; set unsupported).
    pub vendor_model: Option<String>,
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

    pub fn drivers(&self) -> &DriverRegistry {
        &self.drivers
    }

    /// Acquire + open a vendor session (optionally `session/resume`).
    /// Caller owns the lifetime — Host lanes must not dispose after each turn.
    pub async fn open_vendor_session(
        &self,
        profile_id: &str,
        req: &SessionRequest,
    ) -> Result<(Box<dyn VendorSession>, String, Option<String>)> {
        let profile = self
            .catalog
            .get(profile_id)
            .ok_or_else(|| ExtRuntimeError::ProfileNotFound(profile_id.to_string()))?;

        if !profile.manifest.capabilities.turn_stream {
            return Err(ExtRuntimeError::Session(format!(
                "profile `{profile_id}` does not declare capabilities.turn_stream"
            )));
        }

        let transport = profile.manifest.transport.to_string();
        let driver = self.drivers.get(profile.manifest.transport)?;
        let handle = driver.acquire(profile, req).await?;
        let session = driver.open(handle).await?;
        let provider_session_id = session.provider_session_id();
        Ok((session, transport, provider_session_id))
    }

    /// One-shot turn for CLI / conformance: open → prompt → **dispose**.
    /// Production HTTP turns use [`crate::session::SessionLaneTable`] instead.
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
        let projector = Projector::new(&profile.projection);

        let (mut session, transport, _) = self
            .open_vendor_session(
                &req.profile_id,
                &SessionRequest {
                    workspace: req.workspace.clone(),
                    full_access: req.full_access,
                    workspace_access: req.workspace_access.clone(),
                    model: req.model.clone(),
                    resume_session_id: None,
                    host_session_id: None,
                    mcp_servers: Vec::new(),
                },
            )
            .await?;

        let vendor_model = session.current_model();
        let mut stream = session.start_turn(&req.message).await?;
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
            transport,
            events,
            vendor_model,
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
        let projector = Projector::new(&profile.projection);

        let (mut session, transport, _) = self
            .open_vendor_session(
                &req.profile_id,
                &SessionRequest {
                    workspace: req.workspace.clone(),
                    full_access: req.full_access,
                    workspace_access: req.workspace_access.clone(),
                    model: req.model.clone(),
                    resume_session_id: None,
                    host_session_id: None,
                    mcp_servers: Vec::new(),
                },
            )
            .await?;

        let vendor_model = session.current_model();
        let mut stream = session.start_turn(&req.message).await?;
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
            transport,
            events,
            vendor_model,
        })
    }
}

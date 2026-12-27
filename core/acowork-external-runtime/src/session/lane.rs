//! Host session ↔ vendor session lane (design 40 ship plan W0.1 / W0.2).
//!
//! One Host `session_id` owns at most one live [`VendorSession`]. Turns reuse
//! that peer (`session/prompt`); dispose happens on Host close / delete / cold
//! binding switch — not after every turn (Orca-style).

use crate::driver::traits::{SessionRequest, VendorSession};
use crate::error::{ExtRuntimeError, Result};
use crate::event::PlatformEvent;
use crate::session::mcp_bridge::load_mcp_servers_for_profile;
use crate::session::permission_gate::permission_gate;
use crate::session::supervisor::{SessionSupervisor, TurnOutcome, TurnRequest};
use futures_util::StreamExt;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

/// Fingerprint that must match for a lane to be reused across turns.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LaneKey {
    profile_id: String,
    workspace: PathBuf,
    workspace_access: String,
}

struct LaneEntry {
    key: LaneKey,
    session: Box<dyn VendorSession>,
    /// Kept for debugging / future MQTT mirror; sidecar is the durable copy.
    #[allow(dead_code)]
    provider_session_id: Option<String>,
    transport: String,
}

/// Process-local map: Host session id → live vendor session.
pub struct SessionLaneTable {
    supervisor: Arc<SessionSupervisor>,
    /// Sidecar root (`work_dir/conversations`) for `provider_session_id` persistence.
    conversations_dir: PathBuf,
    lanes: Mutex<HashMap<String, Arc<Mutex<LaneEntry>>>>,
}

impl SessionLaneTable {
    pub fn new(supervisor: Arc<SessionSupervisor>, conversations_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            supervisor,
            conversations_dir,
            lanes: Mutex::new(HashMap::new()),
        })
    }

    /// Run one turn on the Host session's lane (create/resume if needed).
    /// Does **not** dispose the vendor session when the turn ends.
    pub async fn run_turn_streaming<F, Fut>(
        &self,
        host_session_id: &str,
        req: TurnRequest,
        mut on_event: F,
    ) -> Result<TurnOutcome>
    where
        F: FnMut(PlatformEvent) -> Fut,
        Fut: Future<Output = ()>,
    {
        let lane = self.ensure_lane(host_session_id, &req).await?;
        let gate = permission_gate();
        gate.begin_turn(host_session_id, req.full_access);

        let outcome = {
            let mut guard = lane.lock().await;
            let transport = guard.transport.clone();
            let profile_id = req.profile_id.clone();

            let projector = {
                let profile = self
                    .supervisor
                    .catalog()
                    .get(&req.profile_id)
                    .ok_or_else(|| ExtRuntimeError::ProfileNotFound(req.profile_id.clone()))?;
                crate::projection::Projector::new(&profile.projection)
            };

            let mut events = Vec::new();
            if let Some((code, message)) = guard.session.take_open_notice() {
                let notice = PlatformEvent::SessionNotice { code, message };
                on_event(notice.clone()).await;
                events.push(notice);
            }

            let vendor_model = guard.session.current_model();
            let mut stream = guard.session.start_turn(&req.message).await?;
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
            Ok::<TurnOutcome, ExtRuntimeError>(TurnOutcome {
                profile_id,
                transport,
                events,
                vendor_model,
            })
        };

        gate.end_turn(host_session_id);
        outcome
    }

    /// Best-effort cancel of an in-flight turn on this Host session's lane.
    pub async fn cancel(&self, host_session_id: &str) -> Result<()> {
        let lane = {
            let map = self.lanes.lock().await;
            map.get(host_session_id).cloned()
        };
        if let Some(lane) = lane {
            let mut guard = lane.lock().await;
            guard.session.cancel().await?;
        }
        Ok(())
    }

    /// Dispose vendor session for one Host session (close / delete).
    pub async fn drop_lane(&self, host_session_id: &str) {
        let lane = {
            let mut map = self.lanes.lock().await;
            map.remove(host_session_id)
        };
        if let Some(lane) = lane {
            let mut guard = lane.lock().await;
            let _ = guard.session.dispose().await;
        }
    }

    /// Dispose every live lane (clear_sessions / shutdown).
    pub async fn drop_all(&self) {
        let lanes: Vec<_> = {
            let mut map = self.lanes.lock().await;
            map.drain().map(|(_, v)| v).collect()
        };
        for lane in lanes {
            let mut guard = lane.lock().await;
            let _ = guard.session.dispose().await;
        }
    }

    /// Models available on a live Host session lane (`GET /model`, W2.1).
    /// Empty when the lane is not open yet or the vendor reported none.
    pub async fn available_models(&self, host_session_id: &str) -> Vec<String> {
        let lane = {
            let map = self.lanes.lock().await;
            map.get(host_session_id).cloned()
        };
        match lane {
            Some(lane) => {
                let guard = lane.lock().await;
                guard.session.available_models()
            }
            None => Vec::new(),
        }
    }

    /// Prefer an open lane's models; otherwise scan any live lane (agent-scoped GET /model).
    pub async fn available_models_any(&self) -> Vec<String> {
        let lanes: Vec<_> = {
            let map = self.lanes.lock().await;
            map.values().cloned().collect()
        };
        for lane in lanes {
            let guard = lane.lock().await;
            let models = guard.session.available_models();
            if !models.is_empty() {
                return models;
            }
        }
        Vec::new()
    }

    async fn ensure_lane(
        &self,
        host_session_id: &str,
        req: &TurnRequest,
    ) -> Result<Arc<Mutex<LaneEntry>>> {
        let want = LaneKey {
            profile_id: req.profile_id.clone(),
            workspace: req.workspace.clone(),
            workspace_access: req.workspace_access.clone(),
        };

        {
            let map = self.lanes.lock().await;
            if let Some(existing) = map.get(host_session_id) {
                let guard = existing.lock().await;
                if guard.key == want {
                    return Ok(existing.clone());
                }
                // Key mismatch — fall through to replace (drop after releasing map lock).
                drop(guard);
            }
        }

        // Replace incompatible / missing lane.
        self.drop_lane(host_session_id).await;

        let resume_id = read_provider_handle(&self.conversations_dir, host_session_id)
            .and_then(|h| h.provider_session_id);

        let (session, transport, provider_session_id) = self
            .supervisor
            .open_vendor_session(
                &req.profile_id,
                &SessionRequest {
                    workspace: req.workspace.clone(),
                    full_access: req.full_access,
                    workspace_access: req.workspace_access.clone(),
                    model: req.model.clone(),
                    resume_session_id: resume_id,
                    host_session_id: Some(host_session_id.to_string()),
                    mcp_servers: load_mcp_servers_for_profile(
                        &self.conversations_dir,
                        self.supervisor.catalog().get(&req.profile_id),
                    ),
                },
            )
            .await?;

        let provider_session_id = provider_session_id.or_else(|| session.provider_session_id());
        if let Some(ref psid) = provider_session_id {
            write_provider_handle(
                &self.conversations_dir,
                host_session_id,
                &ProviderHandle {
                    provider_session_id: Some(psid.clone()),
                    profile_id: req.profile_id.clone(),
                    transport: transport.clone(),
                },
            );
        }

        let entry = Arc::new(Mutex::new(LaneEntry {
            key: want,
            session,
            provider_session_id,
            transport,
        }));
        let mut map = self.lanes.lock().await;
        map.insert(host_session_id.to_string(), entry.clone());
        Ok(entry)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ProviderHandle {
    provider_session_id: Option<String>,
    profile_id: String,
    #[serde(default)]
    transport: String,
}

fn handle_path(conversations_dir: &Path, host_session_id: &str) -> PathBuf {
    conversations_dir.join(format!("{host_session_id}.provider.json"))
}

fn read_provider_handle(conversations_dir: &Path, host_session_id: &str) -> Option<ProviderHandle> {
    let path = handle_path(conversations_dir, host_session_id);
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_provider_handle(conversations_dir: &Path, host_session_id: &str, handle: &ProviderHandle) {
    let _ = std::fs::create_dir_all(conversations_dir);
    let path = handle_path(conversations_dir, host_session_id);
    if let Ok(text) = serde_json::to_string_pretty(handle) {
        let _ = std::fs::write(path, text);
    }
}

/// Remove persisted vendor handle when the Host session is deleted.
pub fn clear_provider_handle(conversations_dir: &Path, host_session_id: &str) {
    let path = handle_path(conversations_dir, host_session_id);
    let _ = std::fs::remove_file(path);
}

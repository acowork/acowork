//! EGP TransportDriver surface (design 40 §3.6).

use crate::error::Result;
use crate::event::VendorEvent;
use crate::profile::manifest::TransportKind;
use crate::profile::EngineProfile;
use async_trait::async_trait;
use futures_util::stream::BoxStream;
use std::sync::Arc;
use tokio::process::{Child, ChildStdin, ChildStdout};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallState {
    Found,
    Missing,
    BelowMinimum { installed: String, minimum: String },
}

#[derive(Debug, Clone)]
pub struct SessionRequest {
    pub workspace: std::path::PathBuf,
    /// Host "full access" / YOLO — maps to DSH `danger-full-access`.
    pub full_access: bool,
    /// Host workspace access: `"read-only"` | `"read-write"` (default write).
    pub workspace_access: String,
    pub model: Option<String>,
    /// Prior ACP / vendor session id for `session/resume` (Host↔vendor 1:1).
    pub resume_session_id: Option<String>,
    /// Host session id — when set, ACP `request_permission` waits on Host UI.
    pub host_session_id: Option<String>,
    /// Host MCP servers injected into ACP `session/new|resume` (W2.2).
    pub mcp_servers: Vec<serde_json::Value>,
}

/// Parts of a live ACP / Claude / Pi stdio child, handed from `acquire` to `open`.
pub struct AcpStdioParts {
    pub profile_id: String,
    pub child: Child,
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    pub cwd: std::path::PathBuf,
    /// When set, `open` prefers `session/resume` over `session/new`.
    pub resume_session_id: Option<String>,
    /// Host session id for Host-mediated ACP permission (HTTP serve path).
    pub host_session_id: Option<String>,
    /// ACP `mcpServers` array (empty when Host has none / caps.mcp=false).
    pub mcp_servers: Vec<serde_json::Value>,
}

/// Codex acquire → open: stdio child plus Host permission overlay.
pub struct CodexStdioParts {
    pub inner: AcpStdioParts,
    pub permission: serde_json::Value,
}

/// Claude acquire → open: stdio child plus tool-permission policy.
pub struct ClaudeStdioParts {
    pub inner: AcpStdioParts,
    /// When true, answer `can_use_tool` with allow; otherwise deny (no hang).
    pub auto_allow_tools: bool,
}

/// Opaque process / connection handle from `acquire`.
pub enum ProcessHandle {
    Fake {
        resume_session_id: Option<String>,
        mcp_server_count: usize,
    },
    AcpStdio(Box<AcpStdioParts>),
    CodexAppServer(Box<CodexStdioParts>),
    ClaudeStreamJson(Box<ClaudeStdioParts>),
    PiRpc(Box<AcpStdioParts>),
}

impl ProcessHandle {
    pub fn describe(&self) -> String {
        match self {
            Self::Fake { .. } => "fake_acp:in-process".into(),
            Self::AcpStdio(parts) => format!("acp_stdio:{}", parts.profile_id),
            Self::CodexAppServer(parts) => {
                format!("codex_app_server:{}", parts.inner.profile_id)
            }
            Self::ClaudeStreamJson(parts) => {
                format!("claude_stream_json:{}", parts.inner.profile_id)
            }
            Self::PiRpc(parts) => format!("pi_rpc:{}", parts.profile_id),
        }
    }
}

/// Open vendor session.
#[async_trait]
pub trait VendorSession: Send {
    async fn start_turn(&mut self, input: &str) -> Result<BoxStream<'static, Result<VendorEvent>>>;
    async fn cancel(&mut self) -> Result<()>;
    async fn set_option(&mut self, key: &str, value: &str) -> Result<()>;
    async fn dispose(&mut self) -> Result<()>;
    /// Vendor-native session id (ACP `sessionId`) for Host↔vendor binding.
    fn provider_session_id(&self) -> Option<String> {
        None
    }
    /// One-shot Host-visible notice after open (e.g. resume fell back to new).
    fn take_open_notice(&mut self) -> Option<(String, String)> {
        None
    }
    /// Vendor-reported current model (read-only Status; set is unsupported).
    fn current_model(&self) -> Option<String> {
        None
    }
    /// Models available for Host list/display (`GET /model`, W2.1).
    fn available_models(&self) -> Vec<String> {
        self.current_model().into_iter().collect()
    }
}

#[async_trait]
pub trait TransportDriver: Send + Sync {
    fn id(&self) -> TransportKind;

    async fn detect(&self, profile: &EngineProfile) -> Result<InstallState>;

    async fn acquire(
        &self,
        profile: &EngineProfile,
        req: &SessionRequest,
    ) -> Result<ProcessHandle>;

    async fn open(&self, handle: ProcessHandle) -> Result<Box<dyn VendorSession>>;
}

pub type SharedDriver = Arc<dyn TransportDriver>;

//! Engine Profile `manifest.toml` schema (design 40 §3.4). Frozen for v0.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const PROFILE_SCHEMA_VERSION: u32 = 1;

/// Wire protocol kinds — frozen enum aligned with Orca Structured kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    Acp,
    CodexAppServer,
    ClaudeStreamJson,
    PiRpc,
}

impl TransportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Acp => "acp",
            Self::CodexAppServer => "codex_app_server",
            Self::ClaudeStreamJson => "claude_stream_json",
            Self::PiRpc => "pi_rpc",
        }
    }
}

impl std::fmt::Display for TransportKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineManifest {
    pub schema_version: u32,
    pub id: String,
    pub display_name: String,
    pub transport: TransportKind,
    pub launch: LaunchConfig,
    #[serde(default)]
    pub env: EnvConfig,
    #[serde(default)]
    pub account: AccountConfig,
    #[serde(default)]
    pub permissions: PermissionsConfig,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub model: ModelConfig,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub platform: PlatformConfig,
    #[serde(default)]
    pub instructions: InstructionsConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub version_args: Vec<String>,
    #[serde(default)]
    pub minimum_version: Option<String>,
    #[serde(default)]
    pub install_path_hints: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EnvConfig {
    /// Static environment entries (no platform MQTT/Gateway tokens).
    /// TOML: `[env.vars]` then `KEY = "value"`.
    #[serde(default)]
    pub vars: HashMap<String, String>,
    #[serde(default)]
    pub scrub_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountConfig {
    #[serde(default = "default_account_mode")]
    pub mode: AccountMode,
    #[serde(default)]
    pub home_env: Option<String>,
    #[serde(default)]
    pub default_home: Option<String>,
    #[serde(default)]
    pub login_detect: Vec<String>,
    #[serde(default)]
    pub login_hint_i18n: Option<String>,
}

fn default_account_mode() -> AccountMode {
    AccountMode::None
}

impl Default for AccountConfig {
    fn default() -> Self {
        Self {
            mode: AccountMode::None,
            home_env: None,
            default_home: None,
            login_detect: Vec::new(),
            login_hint_i18n: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountMode {
    VendorLogin,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionsConfig {
    #[serde(default)]
    pub mode_map: HashMap<String, String>,
    #[serde(default)]
    pub full_access_answers_requests: bool,
    #[serde(default = "default_enforcement")]
    pub enforcement: EnforcementMode,
}

fn default_enforcement() -> EnforcementMode {
    EnforcementMode::HostMediated
}

impl Default for PermissionsConfig {
    fn default() -> Self {
        Self {
            mode_map: HashMap::new(),
            full_access_answers_requests: false,
            enforcement: EnforcementMode::HostMediated,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnforcementMode {
    HostMediated,
    Provider,
}

/// Capability bits: missing key = false (design 40).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(default)]
    pub turn_stream: bool,
    #[serde(default)]
    pub tool_calls: bool,
    #[serde(default)]
    pub cancel: bool,
    #[serde(default)]
    pub model_list: bool,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub compaction: bool,
    #[serde(default)]
    pub session_resume: bool,
    #[serde(default)]
    pub ask_question: bool,
    #[serde(default)]
    pub rewind: bool,
    #[serde(default)]
    pub fork: bool,
    #[serde(default)]
    pub usage: bool,
    #[serde(default)]
    pub mcp: bool,
    #[serde(default)]
    pub image_prompts: bool,
    #[serde(default)]
    pub steering: bool,
    #[serde(default)]
    pub thread_goal: bool,
    #[serde(default)]
    pub shared_tool_process: bool,
    /// Host skill pick / inject (composer `+` → Skills). Not vendor skills UI.
    #[serde(default)]
    pub skills: bool,
    /// Host builtin-tool inventory switches (`agent-tools.json`).
    #[serde(default)]
    pub builtin_tools: bool,
    /// Host shell-approval thresholds (session / setup). Prefer with
    /// `permissions.enforcement = host_mediated`.
    #[serde(default)]
    pub shell_approval: bool,
    /// Host cron / schedules card.
    #[serde(default)]
    pub schedules: bool,
    /// Host LLM session/model/router parameter pages.
    #[serde(default)]
    pub host_llm: bool,
    /// Host prompts & skills package editor (Setup → Prompts & Skills).
    #[serde(default)]
    pub host_prompts: bool,
}

impl Capabilities {
    /// Compact JSON for AgentMeta.capabilities_json (ARP-min).
    pub fn to_meta_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".into())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelConfig {
    #[serde(default = "default_model_discovery")]
    pub discovery: ModelDiscovery,
    #[serde(default)]
    pub config_files: Vec<String>,
}

fn default_model_discovery() -> ModelDiscovery {
    ModelDiscovery::None
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            discovery: ModelDiscovery::None,
            config_files: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelDiscovery {
    Initialize,
    Session,
    Command,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiConfig {
    #[serde(default = "default_ui_profile")]
    pub profile: String,
    #[serde(default)]
    pub show_model_picker: bool,
    #[serde(default)]
    pub show_reasoning_picker: bool,
    #[serde(default)]
    pub show_login_card: bool,
}

fn default_ui_profile() -> String {
    "external_standard".into()
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            profile: default_ui_profile(),
            show_model_picker: false,
            show_reasoning_picker: false,
            show_login_card: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlatformConfig {
    #[serde(default = "default_arp_min_version")]
    pub arp_min_version: u32,
    #[serde(default)]
    pub engine_kind: String,
    /// Ship / UI exposure (Wave 3). Default `catalog` = not offered as「可用」.
    #[serde(default)]
    pub ship: ShipStatus,
}

/// How far a Profile may be offered to end users.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShipStatus {
    /// Validation card green — RuntimeBinding picker「可用」.
    Verified,
    /// Detect path + honest caps; may appear as Beta in the picker.
    Beta,
    /// Catalog only — not listed as selectable until the card advances.
    #[default]
    Catalog,
}

fn default_arp_min_version() -> u32 {
    1
}

impl Default for PlatformConfig {
    fn default() -> Self {
        Self {
            arp_min_version: 1,
            engine_kind: String::new(),
            ship: ShipStatus::Catalog,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstructionsConfig {
    #[serde(default)]
    pub path_template: Option<String>,
}

impl EngineManifest {
    pub fn validate(&self, path_hint: &str) -> Result<(), String> {
        if self.schema_version != PROFILE_SCHEMA_VERSION {
            return Err(format!(
                "unsupported schema_version {} (expected {}) at {path_hint}",
                self.schema_version, PROFILE_SCHEMA_VERSION
            ));
        }
        if self.id.trim().is_empty() {
            return Err(format!("empty id at {path_hint}"));
        }
        if self.launch.command.trim().is_empty() {
            return Err(format!("empty launch.command at {path_hint}"));
        }
        if self.platform.engine_kind.is_empty() {
            return Err(format!("empty platform.engine_kind at {path_hint}"));
        }
        match self.ui.profile.as_str() {
            "external_standard" | "external_vendor_auth" | "external_provider_approval" => {}
            other => {
                return Err(format!(
                    "unknown ui.profile `{other}` at {path_hint}; register new profiles in design 40"
                ));
            }
        }
        Ok(())
    }
}

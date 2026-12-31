//! acowork-core — Shared types, protocols, and traits for ACowork.AI
//!
//! This crate contains all types shared across the ACowork workspace:
//! - Manifest structures (`.bot` package format)
//! - Protocol messages (MQTT payload types, JSON DTOs)
//! - Tool and Provider traits
//! - Permission, Identity, Budget types
//! - Unified error types

pub mod mqtt_proto {
    #![allow(clippy::large_enum_variant)]
    include!(concat!(env!("OUT_DIR"), "/acowork.mqtt.v1.rs"));

    /// Profile/account-change signal published by `acowork-user`
    /// (ADR-084 §决策 4b).
    ///
    /// QoS 1, **non-retained**, plain-text payload: the profile-list version
    /// the change produced. The signal deliberately carries no data —
    /// `user_profiles.json` is owned by `acowork-user`, so the Gateway's only
    /// correct response is to re-pull `GET /internal/user-profiles`, and a
    /// richer payload would just be a second copy of the truth to keep in
    /// sync. Non-retained because it is a *nudge*, not a value: a missed one
    /// is healed by the next mutation and by the Gateway's startup pull.
    ///
    /// Defined in the shared contract crate, not in either process: the
    /// topic string is a wire contract between two binaries, and a one-sided
    /// rename would break profile refresh **silently** (Runtimes keep a stale
    /// `last_user_profile`) instead of failing a build.
    pub const USER_PROFILES_CHANGED_TOPIC: &str = "acowork/user/profiles/changed";

    /// Topic of the per-account user-to-user chat wake-up signal, published by
    /// `acowork-user` when a thread changes (design doc 25 §8, ADR-076 §决策 8).
    ///
    /// QoS 1, **non-retained**, **empty payload**: a pure nudge. Every client
    /// that reacts to it re-reads `GET /api/users/{uid}/chats` (and, if a
    /// thread is open, its messages) over authenticated HTTP, which owns the
    /// truth. The topic is keyed by the account id so a client subscribes
    /// exactly its own mailbox, and the payload deliberately names nothing
    /// else — the embedded broker has no subscription-level ACL (rumqttd's
    /// only hook is CONNECT, `core/acowork-gateway/src/mqtt/broker.rs`), so
    /// any authenticated account can subscribe `acowork/users/#`. A `chat_id`
    /// in the payload would publish the contact graph: a `chat_id` IS the
    /// pair of user ids.
    ///
    /// Non-retained on purpose: retention would replay the last event to a
    /// client that already caught up during its own `phase=ready` reload.
    ///
    /// Built here rather than in the publisher because the string is a wire
    /// contract between the user service and two clients; a one-sided rename
    /// would silently stop chat push instead of failing a build.
    pub fn user_chat_changed_topic(user_id: &str) -> String {
        format!("acowork/users/{user_id}/chat/changed")
    }
}

/// Build stamp of the binary that compiled this in: git HEAD sha, plus
/// `-dirty` when the work tree had changes, or `unknown` when the build had
/// no git (source tarball). See `core/acowork-core/build.rs` for why the
/// version string cannot serve here.
///
/// **Reported, never enforced.** A fleet legitimately runs mixed builds —
/// the in-app updater replaces a core bundle file by file, and a BYO relay
/// deployment upgrades its two ends independently — so no process may refuse
/// another over its stamp. The freshness assertion lives in the e2e harness,
/// which knows it is testing one worktree.
pub const BUILD_STAMP: &str = env!("ACOWORK_BUILD_STAMP");

pub mod account;
pub mod addr;
pub mod agent_inbox;
pub mod agent_instance_id;
pub mod app;
pub mod auth;
pub mod avatar;
pub mod budget;
pub mod chat_prompt;
pub mod content_etag;
pub mod crlf;
pub mod defaults;
pub mod doc_layout;
pub mod embedding;
pub mod error;
pub mod error_codes;
pub mod event_bus;
pub mod health;
pub mod install;
pub mod intent;
pub mod logging;
pub mod local_plane;
pub mod list_page;
pub mod lsp;
pub mod manifest;
pub mod mcp_page;
pub mod memory;
pub mod message_origin;
pub mod message_ref;
pub mod model_caps;
pub mod node;
pub mod node_tunnel;
pub mod operation;
pub mod package_kind;
pub mod runtime_binding;
pub mod packaging;
pub mod path_utils;
pub mod permission;
pub mod process;
pub mod protocol;
pub mod providers;
pub mod rag;
pub mod relay;
pub mod retrieval;
pub mod session_meta;
pub mod shell_discovery;
pub mod shutdown;
pub mod storage;
pub mod supervisor;
pub mod textedit;
pub mod timeout_config;
pub mod tools;
pub mod turn_speaker;
pub mod update;
pub mod upload;
pub mod workspace;

// Re-exports for convenience
pub use agent_instance_id::{AgentInstanceId, InstanceIdError};
pub use lsp::{
    LSP_INSTALL_OUTPUT_LIMIT, LSP_REGISTRY_VERSION, LspInstallRecord, LspInstallState,
    LspRegistryFile, LspRuntimeEntry, LspServerEntry, LspServersConfig, LspSource,
};
pub use manifest::{
    AgentManifest, CapabilityDef, DraftCapability, LlmBudget, LlmConfig, ManifestConfigDefaults,
    ManifestDraft,
    ManifestConsolidationQuality, ManifestDedupQuality, ManifestGraphReport, ManifestMemoryQuality,
    McpServerDecl, McpSourceKind, ProviderConfig, RagToolConfig, RoutingConfig, SkillDecl, SkillMode,
    SkillsConfig, SubagentsConfig, ToolDeclaration,
};
pub use message_ref::{MessageRef, REF_KIND_CHAT_BACKGROUND, REF_KIND_REFERENCED_ROUND};
pub use model_caps::{DEFAULT_MAX_OUTPUT_TOKENS_LIMIT, ModelCatalog};
pub use protocol::{
    ConversationEntryDto, GatewayRequest, GatewayResponse, ModelCapabilitiesInfo, ModelCostInfo,
    ModelModalities, ProtocolType, SessionInfoDto, SessionStatusDto,
};

pub use budget::{Budget, UsageReport};
pub use embedding::{EmbeddingError, EmbeddingProvider};
pub use error::AcoworkError;
pub use error_codes::{RetryHint, StructuredErrorBody, StructuredErrorCode};
pub use operation::{OperationId, OperationRecord, OperationState};
pub use package_kind::{
    parse_package_kind, resolve_package_kind, PackageKind,
};
pub use runtime_binding::{
    default_binding_from_package, effective_runtime_binding, load_runtime_binding,
    package_engine_profile_ids, resolve_runtime_binding, runtime_binding_path,
    save_runtime_binding, RuntimeBinding,
};
pub use packaging::{
    PACKAGE_ALWAYS_EXCLUDE_DIRS, PACKAGE_DEFAULT_EXCLUDE_DIRS, PACKAGE_EXCLUDE_PATTERNS,
    PackageOptions, should_exclude_path,
};
pub use path_utils::{is_absolute, resolve};
pub use permission::{Permission, ShellApprovalThreshold};
pub use process::{
    IdleTimeoutError, OutputStream, ProcessOutput, run_command_with_idle_timeout,
    run_command_with_idle_timeout_with_output,
};
pub use providers::{
    ChatMessage, ChatRequest, ChatResponse, ContentPart, ImageUrlPart, Provider, ProviderError,
    ProviderErrorType, StreamEvent,
};
pub use rag::{
    AnnotatedRagResult, PROTOCOL_VERSION as RAG_PROTOCOL_VERSION, RagProvider, RagQueryRequest,
    RagQueryResponse, RagResultItem,
};
pub use shutdown::{Shutdown, install_signal_handlers};
pub use timeout_config::{RetryConfig, Timeouts};
pub use tools::{Tool, ToolResult, ToolSpec};

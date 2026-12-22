//! Gateway configuration
//!
//! Configuration can come from:
//! 1. CLI arguments (highest priority)
//! 2. Environment variables
//! 3. Config file (gateway.toml)
//! 4. Defaults (lowest priority)

use std::path::PathBuf;

use crate::cli::Cli;
use crate::error::GatewayError;
use acowork_core::{Timeouts, defaults};
use serde::{Deserialize, Serialize};

/// Compute the single application root directory for the gateway.
///
/// Layout (all platforms):
/// ```text
/// <root>/
/// ├── config/      # vault, packages, socket, gateway.toml, gateway logs
/// └── data/        # resource caches, models, gateway.pid, embed logs
/// ```
///
/// On Linux/macOS the default is `$HOME/.acowork/acowork-gateway/`.
/// On Windows the default is `%USERPROFILE%\.acowork\acowork-gateway\`.
///
/// Override with the `ACOWORK_HOME` environment variable or the
/// `--home` CLI flag (useful for tests and power users).
///
/// Replaces the previous `directories::ProjectDirs` setup which split
/// config and data across `~/.config/` and `~/.local/share/` on Linux,
/// `%APPDATA%` subdirs on Windows, and a single dir on macOS.
pub(crate) fn project_root() -> PathBuf {
    if let Ok(p) = std::env::var("ACOWORK_HOME")
        && !p.is_empty()
    {
        return PathBuf::from(p);
    }

    #[cfg(windows)]
    let home_var = std::env::var("USERPROFILE").ok();
    #[cfg(not(windows))]
    let home_var = std::env::var("HOME").ok();

    match home_var {
        Some(h) if !h.is_empty() => PathBuf::from(h).join(".acowork").join("acowork-gateway"),
        _ => PathBuf::from(".").join(".acowork-gateway"),
    }
}

/// Gateway configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GatewayConfig {
    /// Path to the TOML config file this was loaded from (if any).
    /// Used by `save()` to persist runtime config changes back to disk.
    /// Skipped in serialization — not stored in the TOML file itself.
    #[serde(skip)]
    pub config_source_path: Option<String>,
    /// Vault directory for encrypted key storage
    pub vault_dir: String,
    /// Packages directory for installed .bot packages
    pub packages_dir: String,
    /// Data directory for agent workspaces and the memory service
    pub data_dir: String,
    /// Root of the hosted-app tree (`apps/`, `app-data/`, `app-secrets/`, …).
    /// `None` (the default) resolves to a sibling of this Gateway's home
    /// directory, `acowork-apps` — deliberately NOT inside [`Self::data_dir`],
    /// because installed packages and their private data are not Gateway
    /// state. See [`GatewayConfig::apps_root`].
    #[serde(default)]
    pub apps_dir: Option<String>,
    /// Log level (trace/debug/info/warn/error)
    #[serde(default = "default_log_level")]
    pub log_level: String,
    /// Log file maximum size in MB before auto-split (0 = no split, default 10)
    #[serde(default = "default_log_file_size_mb")]
    pub log_file_size_mb: u64,
    /// Maximum number of log files to keep (0 = unlimited, default 20)
    #[serde(default = "default_log_file_count")]
    pub log_file_count: u64,
    /// Single-file upload ceiling in bytes (ADR-122 D6).
    ///
    /// One ceiling for every upload producer — chat attachments, workspace
    /// saves, intent attachments — instead of a per-MIME pair. The Gateway
    /// owns the value and pushes it to the processes that enforce it as
    /// `ACOWORK_MAX_UPLOAD_BYTES` (see `spawn_user`/`spawn_node_child`), so
    /// the TOML key and the runtime share one source rather than two mirrors.
    #[serde(default = "default_max_upload_bytes")]
    pub max_upload_bytes: u64,
    /// Centralized timeout configuration flattened into the historical TOML keys.
    #[serde(flatten)]
    pub timeouts: Timeouts,
    /// Default max iterations per agent run
    #[serde(default = "default_max_iterations")]
    pub max_iterations: u32,
    /// Development mode: allows unsigned packages, relaxed security
    #[serde(default)]
    pub dev_mode: bool,
    /// HTTP API configuration
    #[serde(default)]
    pub http: HttpConfig,
    /// Default LLM provider for agents
    /// When set, Gateway delivers this provider's config to agents via gRPC.
    /// If not set, falls back to the first key stored in Vault.
    #[serde(default)]
    pub default_provider: Option<String>,
    /// Default LLM model for agents
    /// When set, Gateway delivers this model to agents via gRPC.
    /// If not set, falls back to the Vault entry's default_model.
    #[serde(default)]
    pub default_model: Option<String>,
    /// Global max output tokens limit for all agents.
    /// When a model's max_output_tokens exceeds this value, the value is capped.
    /// Default: 16384 (16K = 1024×16). Set to 0 to disable the limit.
    #[serde(default = "default_max_output_tokens_limit")]
    pub max_output_tokens_limit: u64,
    /// HuggingFace mirror URLs for model downloads (tried in order before
    /// the official `huggingface.co`). Empty list = official site only.
    /// Example in TOML: `hf_mirrors = ["https://hf-mirror.com"]`
    #[serde(default)]
    pub hf_mirrors: Vec<String>,
    #[serde(default)]
    pub embedding_model: Option<String>,
    /// Data flow tuning parameters (ADR-020: channel capacities, thread counts).
    #[serde(default)]
    pub data_flow: DataFlowConfig,
    /// MQTT broker configuration (ADR-033).
    #[serde(default)]
    pub mqtt: MqttConfig,
    /// Intent delivery configuration (intent-delivery-tech-debt-plan).
    #[serde(default)]
    pub intent: IntentConfig,
    /// Advertise host: the address other machines should use to reach
    /// services on this Gateway host (embed / LSP / broker endpoints
    /// distributed to Runtime and Desktop via MQTT).
    ///
    /// Distinct from `mqtt.host` (bind address) — the standard split for
    /// distributed systems (Docker / K8s advertise-addr). Bind may be
    /// `0.0.0.0` while advertise must be a routable address.
    ///
    /// If unset at startup, Gateway auto-detects the first non-loopback
    /// IP and logs a WARN (ADR-055 D3 §6.3). Defaults to `127.0.0.1`
    /// when detection fails (single-machine compatibility).
    #[serde(default)]
    pub advertise_host: Option<String>,
    /// Optional override for the local node's reverse-proxy port
    /// (`acowork-node --proxy-port`, default 19900). Lets a second
    /// Gateway instance on the same machine (tests, previews) run its
    /// own node without clashing with the primary instance's proxy.
    #[serde(default)]
    pub node_proxy_port: Option<u16>,
    /// Optional override for the local node's LSP relay sidecar port
    /// (default 19878). See `node_proxy_port`.
    #[serde(default)]
    pub node_lsp_relay_port: Option<u16>,
    /// Local Node Agent configuration (ADR-055 §6.11).
    ///
    /// Controls whether the Gateway auto-spawns a `name=local` Node
    /// Agent on daemon startup. CLI override: `--no-spawn-local-node`.
    /// Env override: `ACOWORK_GATEWAY_NO_SPAWN_LOCAL_NODE=1`.
    #[serde(default)]
    pub local_node: LocalNodeConfig,
    /// PM 项目管理服务配置（ADR-064）。
    ///
    /// PM 作为**独立进程**运行（`acowork-pm` 二进制），由 Gateway supervisor
    /// 管理生命周期，Gateway 反向代理 `/api/pm/*` → `127.0.0.1:{pm.port}/*`。
    /// 本段只保留 Gateway 需要的字段（是否启用 / 端口 / MCP 注入）；PM 自身的
    /// 调优参数（max_task_depth 等）由 PM 进程独立解析（env / TOML / default）。
    #[serde(default)]
    pub pm: PmConfig,

    /// Online document library service (acowork-doc, standalone process).
    ///
    /// Mirrors the PM pattern (ADR-064): the doc service runs as an
    /// independent binary supervised by the Gateway, which reverse-proxies
    /// `/api/doc/*` → `127.0.0.1:{doc.port}/*`. This section only keeps the
    /// fields the Gateway needs to manage the process; the doc process
    /// itself parses its tuning parameters independently.
    #[serde(default)]
    pub doc: DocConfig,

    /// Account / profile / chat service (acowork-user, standalone process,
    /// ADR-084). Supervised by the Gateway, which reverse-proxies the user
    /// domain to it and verifies access tokens with its public key.
    #[serde(default)]
    pub user: UserConfig,

    /// Memory service config (acowork-memory, standalone process, ADR-101).
    ///
    /// Mirrors `DocConfig`: the Gateway spawns and supervises the binary and
    /// reverse-proxies `/api/memory/*` plus the agent-scoped panel routes to it.
    /// This section keeps only what the supervisor and the MCP catalog injection
    /// need — distiller thresholds, forgetting policy and the embedding endpoint
    /// are resolved by the service from its own `config.toml`.
    ///
    /// `enabled = false` is the pluggability switch: no process is spawned, the
    /// `memory` MCP server disappears from every catalog, and the Desktop hides
    /// its memory panel.
    #[serde(default)]
    pub memory: MemoryConfig,

    /// Peer IP allowlist — the "who may connect to this Gateway" backstop.
    ///
    /// `allowed_node_ips` restricts which peer IPs may reach the HTTP API
    /// and MQTT broker. Empty list = allow everyone (default). Entries may
    /// be exact IPs (`"192.168.1.20"`) or CIDR prefixes (`"10.0.0.0/24"`).
    /// Loopback is always allowed regardless of this list.
    ///
    /// **Boot-time only.** Read from `gateway.toml` / env when the config
    /// loads; deliberately NOT part of `PUT /api/config` or any runtime
    /// update path — an operator must edit the config file directly (or
    /// set the env var) and restart. This keeps it a true out-of-band
    /// security backstop that the Desktop UI / HTTP API can never relax.
    #[serde(default)]
    pub security: SecurityConfig,

    /// ADR-130: the device-node interactive shell channel.
    ///
    /// **Boot-time only**, like `security` — the kill switch must not be
    /// reachable from the Desktop UI or `PUT /api/config`, because the
    /// whole point of an emergency off is that a caller who is already
    /// authorized cannot talk you out of it.
    #[serde(default)]
    pub shell: ShellConfig,

    /// Cloud relay client (design doc 24 §8): outbound WSS tunnel to an
    /// acowork-relay server so Desktop clients on the public internet can
    /// reach this Gateway through device-domain byte pipes. Disabled by
    /// default; managed at runtime via `POST /api/relay/enable|disable`
    /// (which persists the change here) and auto-started at boot when
    /// `enabled = true`.
    #[serde(default)]
    pub relay: RelayClientConfig,

    /// Node data-plane reverse tunnel (ADR-134): accept outbound WS from
    /// external Nodes at `/node-tunnel`. Enabled by default so a remote /
    /// relay Gateway works out of the box; the handshake itself is gated by
    /// the Node's credential, and `enabled = false` makes the route answer
    /// 503.
    #[serde(default)]
    pub node_tunnel: NodeTunnelConfig,

    /// Hosted-application install trust knobs (ADR-116 / design doc 34 §6.6).
    #[serde(default)]
    pub apps: AppsConfig,

    /// Unified cache management + global disk-watermark alarm (ADR-123).
    #[serde(default)]
    pub cache: CacheConfig,

    /// Update-check target ([update]) — what the release channel currently
    /// publishes. See [`UpdateConfig`].
    #[serde(default)]
    pub update: UpdateConfig,
}

/// What the release channel currently publishes (`[update]` in `gateway.toml`).
///
/// The *target* is a config value, not a network fetch. Every component that
/// answers "am I outdated?" needs the same answer for the same instant, and a
/// per-component HTTPS call to GitHub would give them all a different one (and
/// none at all inside a network that cannot reach it). One target per Gateway
/// is the smallest thing that makes the fleet agree.
///
/// Fetching it from the release channel automatically is a later change; until
/// then an operator sets it after publishing a release, and an empty
/// `target_version` means "unknown" — every component then reports "no update",
/// which is the honest answer rather than a guess.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateConfig {
    /// Version the channel currently publishes (`0.2.0` or `v0.2.0`).
    #[serde(default)]
    pub target_version: String,
    /// Channel name, surfaced for display. Pre-release filtering is the
    /// publisher's job (whatever sets `target_version`), not this endpoint's:
    /// reporting a raw `0.2.0-rc1` target with no channel name would leave the
    /// client guessing why it is being offered a release candidate.
    #[serde(default = "default_update_channel")]
    pub channel: String,
}

fn default_update_channel() -> String {
    "stable".to_string()
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            target_version: String::new(),
            channel: default_update_channel(),
        }
    }
}

/// ADR-123 D5/D7: the global disk watermark.
///
/// A **volume-level** fact about the machine the Gateway runs on, sampled from
/// `data_dir` with `statfs`-style free-space queries — no service directory is
/// ever traversed to produce it (ADR-123 §1.3 red line 1's one other exception).
/// The Gateway's only action when the watermark trips is to alarm the Desktop
/// (D5): no write refusal, no automatic cleanup, and no per-store quota
/// (ADR-122 Q2 / ADR-123 §1.4).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheConfig {
    /// Alarm when the used share of the volume reaches this percent.
    #[serde(default = "default_disk_alarm_percent")]
    pub disk_alarm_percent: f64,
    /// How often the volume is sampled, in seconds.
    #[serde(default = "default_disk_check_interval_secs")]
    pub disk_check_interval_secs: u64,
    /// Minimum gap between two alarming publishes while the level stays above
    /// the threshold (ADR-123 §6 Q2: one dialog per crossing, not a storm).
    #[serde(default = "default_disk_alarm_cooldown_secs")]
    pub alarm_cooldown_secs: u64,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            disk_alarm_percent: default_disk_alarm_percent(),
            disk_check_interval_secs: default_disk_check_interval_secs(),
            alarm_cooldown_secs: default_disk_alarm_cooldown_secs(),
        }
    }
}

fn default_disk_alarm_percent() -> f64 {
    90.0
}

fn default_disk_check_interval_secs() -> u64 {
    300
}

fn default_disk_alarm_cooldown_secs() -> u64 {
    3600
}

/// Hosted-application packaging / install configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppsConfig {
    /// When true, unsigned `.app` packages are accepted with a warning.
    /// Default is false — installing an app starts a local process.
    #[serde(default)]
    pub allow_unsigned: bool,
}

/// Cloud relay client configuration (design doc 24 §8.2, Gateway side).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayClientConfig {
    /// Whether to maintain the tunnel (auto-connect at boot + reconnect
    /// with backoff at runtime).
    #[serde(default)]
    pub enabled: bool,

    /// Relay service endpoint, e.g. `wss://relay.example.com/tunnel`.
    /// Required when `enabled`. `ws://` is accepted for local testing.
    #[serde(default)]
    pub url: Option<String>,

    /// The loopback listener remote clients are piped into (design doc
    /// 24 §7.2 "origin-by-listener"): the second HTTP server with the
    /// remote-origin guard and the `/mqtt` WebSocket bridge. The tunnel
    /// client forwards `STREAM_TAG_HTTP` streams here.
    #[serde(default = "default_relay_remote_http_port")]
    pub remote_http_port: u16,

    /// The strict MQTT listener (§7.2): a second rumqttd v4 server,
    /// loopback-only, admitting ONLY `user:*:desktop:*` /
    /// `user:*:mobile:*` clients with a valid user access token. The
    /// `/mqtt` WebSocket bridge on the remote HTTP listener connects
    /// here; the relay client never talks to it directly.
    #[serde(default = "default_relay_remote_mqtt_port")]
    pub remote_mqtt_port: u16,
}

fn default_relay_remote_http_port() -> u16 {
    19877
}

fn default_relay_remote_mqtt_port() -> u16 {
    19874
}

impl Default for RelayClientConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            url: None,
            remote_http_port: default_relay_remote_http_port(),
            remote_mqtt_port: default_relay_remote_mqtt_port(),
        }
    }
}

/// Accept side of the Node reverse tunnel (ADR-134).
///
/// Default **on**: relay mode must work out of the box — a remote Gateway
/// serves `/node-tunnel` without a config edit. The route is not
/// unauthenticated: the handshake requires the Node's credential (node token
/// or a live enrollment token) plus an Ed25519 device-key proof before any
/// TOFU pin is written. Setting `enabled = false` answers 503 on the route
/// (the rollback switch for the whole feature).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeTunnelConfig {
    /// When false, `/node-tunnel` answers 503 and no handshake runs.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for NodeTunnelConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// Local Node Agent configuration (ADR-055 §6.11 / §6.13).
///
/// Gateway auto-spawns a `name=local` Node Agent (sibling binary, MQTT
/// localhost) by default to provide the same one-command-deploy UX
/// as pre-ADR-055 single-machine runs. Set `enabled = false` to skip
/// the spawn entirely — useful when:
///   - the local Node is started manually (CI / containers / multi-node
///     verification) and you don't want a duplicate `name=local` race
///   - the `acowork-node` binary is intentionally absent on this machine
///   - you're running Gateway in pure-orchestrator mode against remote
///     nodes only
///
/// CLI counterpart: `--no-spawn-local-node` (default false = spawn).
/// Env override: `ACOWORK_GATEWAY_NO_SPAWN_LOCAL_NODE=1`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalNodeConfig {
    /// Whether to auto-spawn the local Node Agent on daemon startup.
    ///
    /// Default `true`. Set `false` to skip spawn; the local Node
    /// identity is then either unused or provided by an externally
    /// started `acowork-node start --name local ...` process (which
    /// still wins the 500ms reuse window, §6.11).
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for LocalNodeConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
        }
    }
}

/// PM 服务配置（Gateway 侧，ADR-064）。
///
/// 仅包含 Gateway 管理 PM 独立进程所需的字段。PM 进程自身的完整配置
/// （数据目录、任务深度、附件限额等）由 `acowork-pm` 独立解析，不再嵌入
/// Gateway 配置树。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PmConfig {
    /// 是否启用 PM 服务（spawn 独立进程）。
    ///
    /// 默认 `true`。`false` 时 Gateway 不 spawn PM，`/api/pm/*` 返回 503。
    #[serde(default = "default_true")]
    pub enabled: bool,

    /// PM 独立进程监听端口。
    ///
    /// 默认 `18082`。端口冲突时 PM 自动递增（最多 +20），实际端口经
    /// `--port-file` 上报，Gateway supervisor 读取后写入 `pm_process`。
    #[serde(default = "default_pm_port")]
    pub port: u16,

    /// 是否自动把 pm MCP HTTP 端点注入每个 Agent 的 MCP catalog（设计 §6.1 / T3-4）。
    ///
    /// 默认 `true`：Gateway 在 `acowork/global/mcps` 资源下发中附带一个
    /// `name = "pm"`、transport = http 的 MCP server，Agent 启动后自动获得
    /// `pm_*` 工具。关闭后 Agent 需在 Tools 面板手动添加（通常无需关闭）。
    #[serde(default = "default_true")]
    pub auto_inject_mcp: bool,

    /// pm MCP HTTP 端点的公开路径（经 Gateway 反代）。默认 `/api/pm/mcp`（设计 §21）。
    #[serde(default = "default_pm_mcp_http_path")]
    pub mcp_http_path: String,

    /// 工作流 MCP 面（design 36 §6）的公开路径。默认 `/api/pm/workflow-mcp`。
    ///
    /// 它是 PM 进程内的**第二个 MCP 服务面**（独立的 manifest / 工具集 /
    /// serverInfo），不是 `pm` 面的子集：Agent 目录里以 `id = "workflow"`
    /// 单独下发，逐 (server, tool) 授权互不影响（ADR-069 D2）。路径留在
    /// `/api/pm/*` 前缀下，因为数据与 Run 物化出来的 `Task` 都归 PM 进程
    /// （design 36 D1/D4）——换进程就要跨服务改同一份数据。
    #[serde(default = "default_workflow_mcp_http_path")]
    pub workflow_mcp_http_path: String,
}

fn default_pm_port() -> u16 {
    18082
}

fn default_pm_mcp_http_path() -> String {
    "/api/pm/mcp".to_string()
}

pub(crate) fn default_workflow_mcp_http_path() -> String {
    "/api/pm/workflow-mcp".to_string()
}

impl Default for PmConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            port: default_pm_port(),
            auto_inject_mcp: default_true(),
            mcp_http_path: default_pm_mcp_http_path(),
            workflow_mcp_http_path: default_workflow_mcp_http_path(),
        }
    }
}

/// doc service config (Gateway side).
///
/// Only fields the Gateway needs to manage the acowork-doc standalone
/// process (spawn / port / MCP injection). The doc process resolves its own
/// full config independently (`$HOME/.acowork/acowork-doc/` defaults);
/// `data_dir` and `request_ttl_hours` are optional overrides forwarded to
/// the subprocess via CLI flags when present.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocConfig {
    /// Whether to spawn the acowork-doc subprocess.
    ///
    /// Default `true`. `false` → Gateway does not spawn doc and `/api/doc/*`
    /// returns 503.
    #[serde(default = "default_true")]
    pub enabled: bool,

    /// Desired doc listen port.
    ///
    /// Default `18081`. The doc process auto-increments on conflict (max
    /// +20); the actual port is reported via `--port-file` and read into
    /// `doc_process` by the supervisor.
    #[serde(default = "default_doc_port")]
    pub port: u16,

    /// Optional data-directory override forwarded to the subprocess
    /// (`--data-dir`). `None` → doc resolves `$HOME/.acowork/acowork-doc/`.
    #[serde(default)]
    pub data_dir: Option<PathBuf>,

    /// Whether to auto-inject the doc MCP HTTP endpoint into every Agent's
    /// MCP catalog (`auto_inject_mcp`, default `true`).
    #[serde(default = "default_true")]
    pub auto_inject_mcp: bool,

    /// Public path of the doc MCP endpoint (via Gateway reverse proxy).
    /// Default `/api/doc/mcp`.
    #[serde(default = "default_doc_mcp_http_path")]
    pub mcp_http_path: String,

    /// Optional update-request TTL override (hours) forwarded to the
    /// subprocess (`--request-ttl-hours`). `None` → doc default (72h).
    #[serde(default)]
    pub request_ttl_hours: Option<u32>,
}

fn default_doc_port() -> u16 {
    18081
}

fn default_doc_mcp_http_path() -> String {
    "/api/doc/mcp".to_string()
}

impl Default for DocConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            port: default_doc_port(),
            data_dir: None,
            auto_inject_mcp: default_true(),
            mcp_http_path: default_doc_mcp_http_path(),
            request_ttl_hours: None,
        }
    }
}

/// User service config (Gateway side, ADR-084).
///
/// Mirrors `DocConfig`: the account / profile / chat service runs as an
/// independent binary supervised by the Gateway, which reverse-proxies
/// `/api/auth/*`, `/api/users/*` and `/api/user/*` (prefix preserved).
/// This section only keeps what the Gateway needs to manage the process —
/// the service resolves its own tuning independently.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserConfig {
    /// Whether to spawn the `acowork-user` subprocess.
    ///
    /// Default `true`. `false` → the Gateway does not spawn it and every
    /// user-domain route returns 503.
    #[serde(default = "default_true")]
    pub enabled: bool,

    /// Desired listen port.
    ///
    /// Default `18083`. The service auto-increments on conflict (max +20);
    /// the actual port is reported via `--port-file` and read into
    /// `user_process` by the supervisor.
    #[serde(default = "default_user_port")]
    pub port: u16,

    /// Optional data-directory override forwarded to the subprocess
    /// (`--data-dir`). `None` → the service resolves
    /// `$HOME/.acowork/acowork-user/` itself (ADR-084 §决策 5:
    /// "默认由用户服务自解析").
    ///
    /// Deliberately an `Option` and never resolved here: the Gateway used to
    /// guess the default, and under `--home` the guess and the service's own
    /// default disagreed — so the Gateway loaded `auth/ed25519.pub` from a
    /// directory nothing wrote to and refused every token. The running
    /// service now reports its directory in `/health`, and that (not this
    /// field) is what the supervisor reads the key from.
    #[serde(default)]
    pub data_dir: Option<PathBuf>,

    /// TOML file forwarded to the service as `--config`.
    ///
    /// This is where an operator sets `bootstrap_admin`, `password_policy`
    /// and `registration_open`: those knobs describe the *service's* account
    /// system and moved with it (ADR-084 §决策 3). `gateway.toml` has no
    /// `[multi_user]` section any more (removed in M4) — a leftover one
    /// still parses, its keys are simply ignored.
    #[serde(default)]
    pub config: Option<PathBuf>,
}

fn default_user_port() -> u16 {
    18083
}

/// Memory service config (Gateway side, ADR-101).
///
/// Only what the Gateway needs to manage the `acowork-memory` process and to
/// advertise its MCP endpoint. The service owns its own defaults
/// (`$HOME/.acowork/acowork-memory/`), tuning knobs included.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryConfig {
    /// Whether to spawn the `acowork-memory` subprocess.
    ///
    /// Default `true`. `false` → the Gateway does not spawn it, no `memory` MCP
    /// server is injected, and every `/api/memory/*` route returns 503.
    #[serde(default = "default_true")]
    pub enabled: bool,

    /// Desired listen port.
    ///
    /// Default `18084` (18080 embed / 18081 doc / 18082 pm / 18083 user are
    /// taken). The service auto-increments on conflict (max +20); the actual
    /// port is reported via `--port-file` and read into `memory_process` by the
    /// supervisor.
    #[serde(default = "default_memory_port")]
    pub port: u16,

    /// Optional data-directory override forwarded to the subprocess
    /// (`--data-dir`). `None` → the service resolves
    /// `$HOME/.acowork/acowork-memory/` itself.
    #[serde(default)]
    pub data_dir: Option<PathBuf>,

    /// TOML file forwarded to the service as `--config`.
    ///
    /// This is where an operator sets `[distiller]`, `[forgetting]` and
    /// `[embedding]` — those knobs belong to the service, not to the Gateway.
    #[serde(default)]
    pub config: Option<PathBuf>,

    /// Whether to auto-inject the memory MCP HTTP endpoint into every Agent's
    /// MCP catalog. Default `true`.
    #[serde(default = "default_true")]
    pub auto_inject_mcp: bool,

    /// Public path of the memory MCP endpoint (via Gateway reverse proxy).
    /// Default `/api/memory/mcp`.
    #[serde(default = "default_memory_mcp_http_path")]
    pub mcp_http_path: String,
}

fn default_memory_port() -> u16 {
    18084
}

fn default_memory_mcp_http_path() -> String {
    "/api/memory/mcp".to_string()
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            port: default_memory_port(),
            data_dir: None,
            config: None,
            auto_inject_mcp: default_true(),
            mcp_http_path: default_memory_mcp_http_path(),
        }
    }
}

impl Default for UserConfig {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            port: default_user_port(),
            data_dir: None,
            config: None,
        }
    }
}

/// ADR-130: the device-node interactive shell channel.
///
/// One field only — the feature has no tunables the operator should have
/// to know about (per-node session ceiling, idle and hard-lifetime
/// timeouts are node-side safety limits, not deployment knobs). This is
/// the Gateway-wide kill switch, in the same spirit as `[security]`:
/// boot-time, out-of-band, not writable through the API.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellConfig {
    /// `false` ⇒ `/api/nodes/{id}/shell*` answers 404 and every node row
    /// reports `shell_access: gateway_disabled`.
    ///
    /// Default on: the feature ships enabled and the operator turns it
    /// off deliberately. Env override: `ACOWORK_SHELL_ENABLED=false`.
    ///
    /// For a *single* machine the faster lever is `acowork-node
    /// --no-shell` (no Gateway restart — and restarting the Gateway
    /// momentarily drops every node/runtime MQTT connection).
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl ShellConfig {
    /// Env override: `ACOWORK_SHELL_ENABLED=false|0|no|off` disables,
    /// anything else (or absence) leaves the TOML/default value alone.
    /// An unparseable value is logged and ignored rather than treated as
    /// `false`: silently killing a feature on a typo is worse than
    /// keeping the documented default.
    pub fn apply_env_overrides(&mut self) {
        let Ok(raw) = std::env::var("ACOWORK_SHELL_ENABLED") else {
            return;
        };
        let raw = raw.trim();
        if raw.is_empty() {
            return;
        }
        match raw.to_ascii_lowercase().as_str() {
            "false" | "0" | "no" | "off" => {
                self.enabled = false;
                tracing::info!("shell.enabled disabled from ACOWORK_SHELL_ENABLED");
            }
            "true" | "1" | "yes" | "on" => {
                self.enabled = true;
                tracing::info!("shell.enabled enabled from ACOWORK_SHELL_ENABLED");
            }
            other => {
                tracing::warn!(
                    value = other,
                    "ACOWORK_SHELL_ENABLED is not a boolean; ignoring it"
                );
            }
        }
    }
}

/// Security configuration — currently the peer IP allowlist.
///
/// This struct is **boot-time only**: it is populated from `gateway.toml`
/// (`[security]`) or the `ACOWORK_GATEWAY_ALLOWED_NODE_IPS` env var when
/// the config loads, and it is deliberately excluded from the runtime
/// `PUT /api/config` update surface (`UpdateConfigRequest` has no
/// `security` field). See the module docs of `crate::security` for the
/// rationale.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SecurityConfig {
    /// Peer IP / CIDR allowlist for Gateway inbound connections.
    ///
    /// Empty = allow everyone. Exact IPs and CIDR prefixes are accepted;
    /// loopback is always allowed. This applies to both the HTTP API
    /// (Axum middleware) and the MQTT broker (TCP pre-filter when the
    /// broker binds non-loopback).
    #[serde(default)]
    pub allowed_node_ips: Vec<String>,
}

impl SecurityConfig {
    /// Env override: `ACOWORK_GATEWAY_ALLOWED_NODE_IPS=ip1,ip2/cidr`
    /// Comma-separated, whitespace-trimmed. If set (non-empty after trim),
    /// it replaces the TOML list.
    pub fn apply_env_overrides(&mut self) {
        if let Ok(raw) = std::env::var("ACOWORK_GATEWAY_ALLOWED_NODE_IPS") {
            let raw = raw.trim();
            if !raw.is_empty() {
                let parsed: Vec<String> = raw
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                tracing::info!(
                    entries = parsed.len(),
                    source = "env",
                    "security.allowed_node_ips loaded from ACOWORK_GATEWAY_ALLOWED_NODE_IPS"
                );
                self.allowed_node_ips = parsed;
            }
        }
    }

    /// Parse the configured entries into a ready-to-test [`crate::security::IpAllowlist`].
    pub fn to_allowlist(&self) -> crate::security::IpAllowlist {
        crate::security::IpAllowlist::new(crate::security::parse_ip_allowlist(
            &self.allowed_node_ips,
        ))
    }
}

/// MQTT broker configuration (ADR-033).
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct MqttConfig {
    /// Whether the embedded MQTT broker is enabled.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Broker listen host (bind address).
    ///
    /// Defaults to `127.0.0.1` (localhost-only) — single-machine topology.
    /// For distributed deployments (ADR-055), set to `0.0.0.0` (all
    /// interfaces) or a specific NIC IP so remote Runtime / Desktop can
    /// connect. Pair with `advertise_host` so other machines know which
    /// routable address to use — bind may be `0.0.0.0` but advertise
    /// must be a specific routable IP (L3-7).
    #[serde(default = "default_mqtt_host")]
    pub host: String,
    /// Broker listen port.
    #[serde(default = "default_mqtt_port")]
    pub port: u16,
    /// ADR-055 Phase 5a: enable the CONNECT-layer authentication model
    /// (enrollment tokens + per-node tokens + internal publisher / HTTP
    /// credentials). Defaults to **false** — the deployment must turn
    /// it on explicitly (after issuing enrollment tokens via
    /// `nodes token create`).
    #[serde(default)]
    pub auth_enabled: bool,
}

impl Default for MqttConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            host: default_mqtt_host(),
            port: default_mqtt_port(),
            auth_enabled: false,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Intent delivery tuning (intent-delivery-tech-debt-plan D8).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntentConfig {
    /// Enforce manifest `intent:send` / `intent:receive` declarations
    /// at delivery time. Default **false** = warn-only gray rollout:
    /// denials are logged but the Intent is still delivered. Flip to
    /// true once existing packages declare their permissions (the plan
    /// makes the flip a separate reviewable step).
    #[serde(default)]
    pub enforce_permissions: bool,
    /// §6.5 R4: hard cap on `request` messages within one
    /// `conversation_id`. Counted by the mailbox (survives restart,
    /// §13-13); the delivery entry refuses beyond the cap and returns
    /// `conversation_limit_exceeded`. Default 6 per design doc 27.
    #[serde(default = "default_max_conversation_requests")]
    pub max_conversation_requests: u32,
    /// §7.1 / §13-12: how long the Gateway waits for the responder's
    /// turn-end write-back before the sweeper emits the `failed`
    /// crash-fallback receipt. Must exceed the longest legitimate turn
    /// (max_iterations × LLM latency); default 1 hour.
    #[serde(default = "default_response_timeout_secs")]
    pub response_timeout_secs: u64,
}

fn default_max_conversation_requests() -> u32 {
    6
}

fn default_response_timeout_secs() -> u64 {
    3600
}

impl Default for IntentConfig {
    fn default() -> Self {
        Self {
            enforce_permissions: false,
            max_conversation_requests: default_max_conversation_requests(),
            response_timeout_secs: default_response_timeout_secs(),
        }
    }
}
fn default_mqtt_host() -> String {
    "127.0.0.1".to_string()
}
/// Exposed as `pub(crate)` so the HTTP `/api/status` handler can report
/// the broker port to the Desktop without duplicating the constant
/// (ADR-055 D3 §6.3, L3-6).
pub(crate) fn default_mqtt_port() -> u16 {
    19875
}

/// Data flow tuning configuration (ADR-020).
///
/// Controls channel capacities and concurrency limits for the Gateway's
/// internal data pipelines. These values affect throughput and latency
/// under load — especially during LLM streaming (thinking mode).
///
/// P2 (ADR-020): Bridge channel split into data (L1: LLM chunks) and
/// ctrl (L2/L3/L4: tools, control, metadata) for physical isolation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataFlowConfig {
    /// Number of tokio async worker threads for the Gateway runtime.
    /// Default: 8 (increased from 4 per ADR-020 P0-2).
    #[serde(default = "default_worker_threads")]
    pub worker_threads: usize,
    /// Capacity of the Bridge control broadcast channel (all events:
    /// ToolCall, Done, Error, Stopped, SessionStateChanged, NewDataAvailable, etc.).
    /// ADR-021 Phase 2: data channel removed — single channel for all events.
    /// Default: 256 (control events are low-frequency; data events now via HTTP poll).
    #[serde(default = "default_bridge_ctrl_capacity")]
    pub bridge_ctrl_capacity: usize,
    /// Capacity of the capability broadcast channel.
    /// Default: 64.
    #[serde(default = "default_capability_broadcast_capacity")]
    pub capability_broadcast_capacity: usize,
}

fn default_worker_threads() -> usize {
    8
}
fn default_bridge_ctrl_capacity() -> usize {
    256
}
fn default_capability_broadcast_capacity() -> usize {
    64
}

impl Default for DataFlowConfig {
    fn default() -> Self {
        Self {
            worker_threads: default_worker_threads(),
            bridge_ctrl_capacity: default_bridge_ctrl_capacity(),
            capability_broadcast_capacity: default_capability_broadcast_capacity(),
        }
    }
}

/// HTTP API configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpConfig {
    /// Enable the HTTP API server
    #[serde(default = "default_http_enabled")]
    pub enabled: bool,
    /// Host to bind (typically 127.0.0.1 for localhost-only)
    #[serde(default = "default_http_host")]
    pub host: String,
    /// Port to listen on (0 = auto-assign, 19876 = default)
    #[serde(default = "default_http_port")]
    pub port: u16,
    /// Maximum port when auto-incrementing on conflict
    #[serde(default = "default_http_port_max")]
    pub port_max: u16,
    /// Enable auth token (generates random token on start)
    #[serde(default)]
    pub auth_enabled: bool,
}

fn default_http_enabled() -> bool {
    true
}
fn default_http_host() -> String {
    defaults::GATEWAY_HTTP_HOST.to_string()
}
/// Default HTTP listen port; `pub(crate)` so the liveness handler
/// (`/health`) can fall back to it when no config snapshot exists.
pub(crate) fn default_http_port() -> u16 {
    defaults::GATEWAY_HTTP_PORT
}
fn default_http_port_max() -> u16 {
    defaults::GATEWAY_HTTP_PORT_MAX
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            enabled: default_http_enabled(),
            host: default_http_host(),
            port: default_http_port(),
            port_max: default_http_port_max(),
            auth_enabled: false,
        }
    }
}

fn default_log_level() -> String {
    "info".to_string()
}
fn default_log_file_size_mb() -> u64 {
    10
}
fn default_log_file_count() -> u64 {
    20
}
/// An unset `max_upload_bytes` defaults to the shared upload ceiling
/// (`acowork_core::upload::max_file_bytes`): 1 GiB unless the deployment
/// pinned `ACOWORK_MAX_UPLOAD_BYTES`. Delegating keeps a Gateway started
/// without the key byte-identical to a service that never saw one.
fn default_max_upload_bytes() -> u64 {
    acowork_core::upload::max_file_bytes()
}
fn default_max_iterations() -> u32 {
    20
}
fn default_max_output_tokens_limit() -> u64 {
    16_384
}

impl GatewayConfig {
    /// Get the config directory: `<root>/config/`
    pub(crate) fn project_config_dir() -> std::path::PathBuf {
        project_root().join("config")
    }

    /// Get the data directory: `<root>/data/`
    pub(crate) fn project_data_dir() -> std::path::PathBuf {
        project_root().join("data")
    }

    /// Resolve the hosted-app root (ADR-116): `apps_dir` when configured,
    /// otherwise the sibling directory `acowork-apps` next to this Gateway's
    /// home (`acowork-gateway`) — never inside [`Self::data_dir`].
    pub fn apps_root(&self) -> std::path::PathBuf {
        match &self.apps_dir {
            Some(dir) if !dir.is_empty() => std::path::PathBuf::from(dir),
            _ => Self::default_apps_root(),
        }
    }

    /// Default app root: the sibling directory `acowork-apps`.
    pub(crate) fn default_apps_root() -> std::path::PathBuf {
        project_root()
            .parent()
            .map(|platform_root| platform_root.join(acowork_core::app::APPS_ROOT_DIR_NAME))
            .unwrap_or_else(|| std::path::PathBuf::from(acowork_core::app::APPS_ROOT_DIR_NAME))
    }

    /// Create config from CLI arguments
    pub fn from_cli(cli: &Cli) -> Result<Self, GatewayError> {
        // Try loading from config file first
        let file_config = if let Some(path) = &cli.config_path {
            Self::load_from_file(path)?
        } else {
            // Try default config location
            let default_path = Self::default_config_path()?;
            if default_path.exists() {
                Self::load_from_file(default_path.to_str().unwrap_or(""))?
            } else {
                None
            }
        };

        // Defaults
        let base_dir = Self::project_config_dir();
        let default_vault = base_dir.join("vault").to_string_lossy().to_string();
        // ADR-055: packages live under the Node Agent's home (Node owns
        // package management per §6.12). Default points at
        // `<node_home>/packages` so local Node (Gateway-spawned) and
        // standalone Node share the same on-disk layout.
        let default_packages = acowork_core::node::default_node_home()
            .join("packages")
            .to_string_lossy()
            .to_string();

        let data_dir = Self::project_data_dir();
        let default_data = data_dir.to_string_lossy().to_string();

        // Determine config source path (for runtime persistence)
        let config_path = if let Some(path) = &cli.config_path {
            Some(path.clone())
        } else {
            Self::default_config_path()
                .ok()
                .map(|p| p.to_string_lossy().to_string())
        };

        // Merge: CLI > env > file > defaults
        let config = Self {
            config_source_path: config_path,
            vault_dir: cli
                .vault_dir
                .clone()
                .or(file_config.as_ref().map(|c| c.vault_dir.clone()))
                .unwrap_or(default_vault),
            packages_dir: cli
                .packages_dir
                .clone()
                .or(file_config.as_ref().map(|c| c.packages_dir.clone()))
                .unwrap_or(default_packages),
            data_dir: file_config
                .as_ref()
                .map(|c| c.data_dir.clone())
                .unwrap_or(default_data),
            apps_dir: file_config.as_ref().and_then(|c| c.apps_dir.clone()),
            log_level: if cli.log_level != "info" {
                cli.log_level.clone()
            } else {
                file_config
                    .as_ref()
                    .map(|c| c.log_level.clone())
                    .unwrap_or_else(default_log_level)
            },
            log_file_size_mb: file_config
                .as_ref()
                .map(|c| c.log_file_size_mb)
                .unwrap_or_else(default_log_file_size_mb),
            log_file_count: file_config
                .as_ref()
                .map(|c| c.log_file_count)
                .unwrap_or_else(default_log_file_count),
            max_upload_bytes: file_config
                .as_ref()
                .map(|c| c.max_upload_bytes)
                .unwrap_or_else(default_max_upload_bytes),
            timeouts: file_config
                .as_ref()
                .map(|c| c.timeouts.clone())
                .unwrap_or_default(),
            max_iterations: file_config
                .as_ref()
                .map(|c| c.max_iterations)
                .unwrap_or_else(default_max_iterations),
            dev_mode: file_config.as_ref().map(|c| c.dev_mode).unwrap_or(true),
            http: {
                let mut http = file_config
                    .as_ref()
                    .map(|c| c.http.clone())
                    .unwrap_or_default();
                // Allow ACOWORK_GATEWAY_HTTP_PORT env var to override the
                // configured port (used by E2E tests and manual testing).
                if let Ok(port_str) = std::env::var("ACOWORK_GATEWAY_HTTP_PORT")
                    && let Ok(port) = port_str.parse::<u16>()
                {
                    http.port = port;
                    // Ensure port_max is at least port+10 to allow
                    // auto-increment on conflict.
                    if http.port_max < port + 10 {
                        http.port_max = port + 10;
                    }
                }
                // CLI `--addr HOST:PORT` is the highest-priority override
                // for the HTTP bind address (CLI > env > file > default).
                if let Some(addr_str) = &cli.addr {
                    let hp = acowork_core::addr::parse_host_port(addr_str, default_http_port())
                        .map_err(|e| {
                            GatewayError::Config(format!("invalid --addr '{addr_str}': {e}"))
                        })?;
                    http.host = hp.host;
                    http.port = hp.port;
                    if http.port_max < hp.port + 10 {
                        http.port_max = hp.port + 10;
                    }
                }
                http
            },
            default_provider: file_config
                .as_ref()
                .and_then(|c| c.default_provider.clone()),
            default_model: file_config.as_ref().and_then(|c| c.default_model.clone()),
            max_output_tokens_limit: file_config
                .as_ref()
                .map(|c| c.max_output_tokens_limit)
                .unwrap_or_else(default_max_output_tokens_limit),
            hf_mirrors: file_config
                .as_ref()
                .map(|c| c.hf_mirrors.clone())
                .unwrap_or_default(),
            embedding_model: file_config.as_ref().and_then(|c| c.embedding_model.clone()),
            data_flow: file_config
                .as_ref()
                .map(|c| c.data_flow.clone())
                .unwrap_or_default(),
            intent: file_config
                .as_ref()
                .map(|c| c.intent.clone())
                .unwrap_or_default(),
            mqtt: {
                let mut mqtt = file_config
                    .as_ref()
                    .map(|c| c.mqtt.clone())
                    .unwrap_or_default();
                // Allow ACOWORK_GATEWAY_MQTT_PORT env var to override the
                // configured broker port (used by E2E tests, manual
                // multi-instance runs, and the ADR-055 node topology
                // verification). Mirrors the HTTP port override.
                if let Ok(port_str) = std::env::var("ACOWORK_GATEWAY_MQTT_PORT")
                    && let Ok(port) = port_str.parse::<u16>()
                {
                    mqtt.port = port;
                }
                // CLI `--mqtt-addr HOST:PORT` is the highest-priority
                // override for the broker bind address.
                if let Some(addr_str) = &cli.mqtt_addr {
                    let hp = acowork_core::addr::parse_host_port(addr_str, default_mqtt_port())
                        .map_err(|e| {
                            GatewayError::Config(format!("invalid --mqtt-addr '{addr_str}': {e}"))
                        })?;
                    mqtt.host = hp.host;
                    mqtt.port = hp.port;
                }
                mqtt
            },
            advertise_host: cli
                .advertise_host
                .clone()
                .or(file_config.as_ref().and_then(|c| c.advertise_host.clone())),
            node_proxy_port: file_config.as_ref().and_then(|c| c.node_proxy_port),
            node_lsp_relay_port: file_config.as_ref().and_then(|c| c.node_lsp_relay_port),
            local_node: {
                // Merge order: CLI flag > env (parsed by clap) > TOML > default
                let mut local_node = file_config
                    .as_ref()
                    .map(|c| c.local_node.clone())
                    .unwrap_or_default();
                if cli.no_spawn_local_node {
                    local_node.enabled = false;
                }
                local_node
            },
            pm: file_config
                .as_ref()
                .map(|c| c.pm.clone())
                .unwrap_or_default(),
            doc: file_config
                .as_ref()
                .map(|c| c.doc.clone())
                .unwrap_or_default(),
            user: file_config
                .as_ref()
                .map(|c| c.user.clone())
                .unwrap_or_default(),
            memory: file_config
                .as_ref()
                .map(|c| c.memory.clone())
                .unwrap_or_default(),
            security: {
                // Boot-time only (see `SecurityConfig` docs). Env override
                // wins over TOML; never part of runtime update paths.
                let mut sec = file_config
                    .as_ref()
                    .map(|c| c.security.clone())
                    .unwrap_or_default();
                sec.apply_env_overrides();
                sec
            },
            shell: {
                // ADR-130: same boot-time-only rule as `security`.
                let mut shell = file_config
                    .as_ref()
                    .map(|c| c.shell.clone())
                    .unwrap_or_default();
                shell.apply_env_overrides();
                shell
            },
            relay: file_config
                .as_ref()
                .map(|c| c.relay.clone())
                .unwrap_or_default(),
            node_tunnel: file_config
                .as_ref()
                .map(|c| c.node_tunnel.clone())
                .unwrap_or_default(),
            apps: file_config
                .as_ref()
                .map(|c| c.apps.clone())
                .unwrap_or_default(),
            cache: file_config
                .as_ref()
                .map(|c| c.cache.clone())
                .unwrap_or_default(),
            update: file_config
                .as_ref()
                .map(|c| c.update.clone())
                .unwrap_or_default(),
        };

        config.validate()?;
        Ok(config)
    }

    /// Load config from a TOML file
    fn load_from_file(path: &str) -> Result<Option<Self>, GatewayError> {
        let content = std::fs::read_to_string(path).map_err(|e| {
            GatewayError::Config(format!("Failed to read config file '{}': {}", path, e))
        })?;
        let config: Self = toml::from_str(&content).map_err(|e| {
            GatewayError::Config(format!("Failed to parse config file '{}': {}", path, e))
        })?;
        Ok(Some(config))
    }

    /// Default config file path
    pub fn default_config_path() -> Result<std::path::PathBuf, GatewayError> {
        let base_dir = Self::project_config_dir();
        Ok(base_dir.join("gateway.toml"))
    }

    /// ADR-055 §3.2: the package registry — where uploaded `.bot`
    /// source files are stored for distribution to nodes. The Node
    /// downloads them via `GET /api/packages/{agent_id}/download`.
    ///
    /// Lives under `{data_dir}/package-registry` (a Gateway-private
    /// source-of-truth copy; the install directory proper belongs to
    /// the node).
    pub fn package_registry_dir(&self) -> std::path::PathBuf {
        std::path::PathBuf::from(&self.data_dir).join("package-registry")
    }

    /// Ensure the directories the Gateway owns exist.
    ///
    /// `packages_dir` is **not** created here: it is the node's package
    /// directory (ADR-055), owned by `acowork-node`, and the Gateway never
    /// writes into it (ADR-009 §V-O). The package *registry*
    /// (`package_registry_dir()`) is the Gateway's own store and is created
    /// below.
    pub fn ensure_dirs(&self) -> Result<(), GatewayError> {
        let registry = self.package_registry_dir();
        for dir in [&self.vault_dir, &self.data_dir] {
            std::fs::create_dir_all(dir).map_err(GatewayError::Io)?;
        }
        std::fs::create_dir_all(&registry).map_err(GatewayError::Io)?;
        Ok(())
    }

    /// Validate startup-sensitive configuration values.
    pub fn validate(&self) -> Result<(), GatewayError> {
        acowork_core::timeout_config::validate(&self.timeouts).map_err(GatewayError::Config)
    }

    /// Persist the current configuration to its source TOML file.
    /// Falls back to `default_config_path()` if `config_source_path` is not set.
    pub fn save(&self) -> Result<(), GatewayError> {
        let path = self
            .config_source_path
            .as_ref()
            .map(std::path::PathBuf::from)
            .or_else(|| Self::default_config_path().ok())
            .ok_or_else(|| GatewayError::Config("Cannot determine config file path".to_string()))?;

        // Ensure parent directory exists
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(GatewayError::Io)?;
        }

        let toml_str = toml::to_string_pretty(self)
            .map_err(|e| GatewayError::Config(format!("Failed to serialize config: {}", e)))?;

        std::fs::write(&path, &toml_str).map_err(|e| {
            GatewayError::Config(format!(
                "Failed to write config to '{}': {}",
                path.display(),
                e
            ))
        })?;

        tracing::info!(path = %path.display(), "Configuration persisted");
        Ok(())
    }
}

impl Default for GatewayConfig {
    fn default() -> Self {
        let base_dir = Self::project_config_dir();
        let data_dir = Self::project_data_dir();

        Self {
            config_source_path: None,
            vault_dir: base_dir.join("vault").to_string_lossy().to_string(),
            packages_dir: base_dir.join("packages").to_string_lossy().to_string(),
            data_dir: data_dir.to_string_lossy().to_string(),
            apps_dir: None,
            log_level: default_log_level(),
            log_file_size_mb: default_log_file_size_mb(),
            log_file_count: default_log_file_count(),
            max_upload_bytes: default_max_upload_bytes(),
            timeouts: Timeouts::default(),
            max_iterations: default_max_iterations(),
            dev_mode: true,
            http: HttpConfig::default(),
            default_provider: None,
            default_model: None,
            max_output_tokens_limit: default_max_output_tokens_limit(),
            hf_mirrors: Vec::new(),
            embedding_model: None,
            data_flow: DataFlowConfig::default(),
            mqtt: Default::default(),
            intent: IntentConfig::default(),
            advertise_host: None,
            node_proxy_port: None,
            node_lsp_relay_port: None,
            local_node: LocalNodeConfig::default(),
            pm: PmConfig::default(),
            doc: DocConfig::default(),
            user: UserConfig::default(),
            memory: MemoryConfig::default(),
            security: SecurityConfig::default(),
            shell: ShellConfig::default(),
            relay: RelayClientConfig::default(),
            node_tunnel: NodeTunnelConfig::default(),
            apps: AppsConfig::default(),
            cache: CacheConfig::default(),
            update: UpdateConfig::default(),
        }
    }
}

/// Resolve the advertise host for this Gateway (ADR-055 D3 §6.3).
///
/// Priority: configured `advertise_host` > auto-detected first non-loopback
/// IPv4 > `"127.0.0.1"` (single-machine fallback). Logs a WARN whenever the
/// auto-detected value is used so operators know the address is not pinned.
pub(crate) fn resolve_advertise_host(config: &GatewayConfig) -> String {
    if let Some(h) = &config.advertise_host
        && !h.trim().is_empty()
    {
        return h.trim().to_string();
    }
    if let Some(ip) = detect_non_loopback_ip() {
        tracing::warn!(
            ip = %ip,
            "advertise_host not configured — auto-detected non-loopback IP. \
             Set [advertise_host] in gateway.toml (or --advertise-host) for \
             deterministic behavior across restarts (ADR-055 D3)."
        );
        return ip;
    }
    "127.0.0.1".to_string()
}

/// Best-effort detection of the first non-loopback IPv4 address on this
/// host. Uses the UDP "connect" trick: `connect` on a datagram socket
/// does not send any packets — it only asks the kernel to resolve the
/// route and assign the local source address, which we then read via
/// `local_addr`. Targets the well-known anycast `1.1.1.1`; no traffic
/// is emitted.
/// Best-effort detection of the first non-loopback IPv4 address on this
/// host (ADR-080). Exposed `pub(crate)` so the advertise-watchdog can
/// re-run the same detection after an interface change event.
pub(crate) fn detect_non_loopback_ip() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // connect on UDP does not emit packets; it only resolves the route
    // and pins the local source address for subsequent sends.
    socket.connect("1.1.1.1:80").ok()?;
    let addr = socket.local_addr().ok()?;
    match addr.ip() {
        std::net::IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => {
            Some(v4.to_string())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::sync::Mutex;

    /// Serialize tests that mutate `ACOWORK_HOME` to prevent flaky failures
    /// from parallel env-var races.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn test_default_config() {
        let config = GatewayConfig::default();
        assert!(!config.vault_dir.is_empty());
        assert!(!config.packages_dir.is_empty());
        assert_eq!(config.log_level, "info");
        assert_eq!(config.max_iterations, 20);
        assert_eq!(config.timeouts.iteration_timeout_ms, 900_000);
        assert!(config.http.enabled);
        assert_eq!(config.http.port, 19876);
        assert_eq!(config.http.host, "127.0.0.1");
        // Local node spawning defaults to enabled
        assert!(config.local_node.enabled);
    }

    #[test]
    fn test_local_node_default_enabled() {
        let config = GatewayConfig::default();
        assert!(
            config.local_node.enabled,
            "default must be enabled — Gateway auto-spawns local node"
        );
    }

    /// ADR-114: the deployment auth mode is gone.
    ///
    /// The account system is always present; only its first-boot state
    /// (`uninitialized` / `needs_setup` / `ready`) varies, and that is read
    /// from the account store at runtime. This test pins the *absence* of
    /// the old knob: `GatewayConfig` has no `deny_unknown_fields`, so a
    /// stale TOML `auth_mode = "multi_user"` parses as an unknown key and
    /// cannot influence anything. It is not a compatibility shim — the
    /// field simply does not exist.
    #[test]
    fn the_deployment_auth_mode_knob_is_gone() {
        let toml = r#"
vault_dir = "/tmp/v"
packages_dir = "/tmp/p"
data_dir = "/tmp/d"
auth_mode = "multi_user"
"#;
        let parsed: GatewayConfig = toml::from_str(toml).unwrap();
        // Parsed without error — the key is simply not a field any more.
        assert_eq!(parsed.http.host, "127.0.0.1");

        // And the bind host no longer carries any account-regime meaning.
        let mut config = GatewayConfig::default();
        config.http.host = "0.0.0.0".to_string();
        assert_eq!(config.http.host, "0.0.0.0");
    }

    #[test]
    fn test_local_node_config_roundtrip() {
        // TOML with [local_node] enabled = false must round-trip
        let toml = r#"
log_level = "info"
vault_dir = "/tmp/test-vault"
packages_dir = "/tmp/test-packages"
data_dir = "/tmp/test-data"
[local_node]
enabled = false
"#;
        let parsed: GatewayConfig = toml::from_str(toml).unwrap();
        assert!(!parsed.local_node.enabled);

        // Serialize back and verify it's preserved
        let s = toml::to_string(&parsed).unwrap();
        assert!(s.contains("[local_node]"));
        assert!(s.contains("enabled = false"));

        // Default (no [local_node] section) is enabled = true
        let default_toml = r#"
vault_dir = "/tmp/test-vault"
packages_dir = "/tmp/test-packages"
data_dir = "/tmp/test-data"
"#;
        let parsed_default: GatewayConfig = toml::from_str(default_toml).unwrap();
        assert!(parsed_default.local_node.enabled);
    }

    #[test]
    fn test_packages_dir_default_points_at_node_home() {
        // ADR-055: packages live under the Node Agent's home so the
        // Gateway-spawned local node and a standalone node share the
        // same on-disk layout.
        let _lock = ENV_LOCK.lock().unwrap();
        let prev_home = std::env::var_os("ACOWORK_HOME");
        let prev_node_home = std::env::var_os("ACOWORK_NODE_HOME");
        let tmp = crate::test_support::unique_temp_dir("pkg-default");
        let _ = std::fs::create_dir_all(&tmp);
        unsafe { std::env::set_var("ACOWORK_HOME", &tmp) };
        unsafe { std::env::set_var("ACOWORK_NODE_HOME", "/tmp/sim-node-home") };

        let cli = Cli::parse_from(["acowork-gateway"]);
        let config = GatewayConfig::from_cli(&cli).unwrap();
        assert_eq!(
            config.packages_dir,
            std::path::PathBuf::from("/tmp/sim-node-home")
                .join("packages")
                .to_string_lossy()
                .to_string()
        );

        // Restore env
        match prev_home {
            Some(v) => unsafe { std::env::set_var("ACOWORK_HOME", v) },
            None => unsafe { std::env::remove_var("ACOWORK_HOME") },
        }
        match prev_node_home {
            Some(v) => unsafe { std::env::set_var("ACOWORK_NODE_HOME", v) },
            None => unsafe { std::env::remove_var("ACOWORK_NODE_HOME") },
        }
    }

    /// ADR-116: the hosted-app tree gets its own root next to the Gateway home.
    /// Installing an app must never write into `acowork-gateway/data`.
    #[test]
    fn apps_root_defaults_to_a_sibling_of_the_gateway_home() {
        let _lock = ENV_LOCK.lock().unwrap();
        let prev_home = std::env::var_os("ACOWORK_HOME");
        let tmp = crate::test_support::unique_temp_dir("apps-root");
        let gateway_home = tmp.join("acowork").join("acowork-gateway");
        let _ = std::fs::create_dir_all(&gateway_home);
        unsafe { std::env::set_var("ACOWORK_HOME", &gateway_home) };

        let cli = Cli::parse_from(["acowork-gateway"]);
        let config = GatewayConfig::from_cli(&cli).unwrap();
        assert_eq!(
            std::path::PathBuf::from(&config.data_dir),
            gateway_home.join("data")
        );
        assert_eq!(
            config.apps_root(),
            tmp.join("acowork")
                .join(acowork_core::app::APPS_ROOT_DIR_NAME)
        );

        // An explicit `apps_dir` wins over the default.
        let mut overridden = config.clone();
        overridden.apps_dir = Some(tmp.join("custom-apps").to_string_lossy().to_string());
        assert_eq!(overridden.apps_root(), tmp.join("custom-apps"));

        match prev_home {
            Some(v) => unsafe { std::env::set_var("ACOWORK_HOME", v) },
            None => unsafe { std::env::remove_var("ACOWORK_HOME") },
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_local_node_cli_overrides_toml() {
        let _lock = ENV_LOCK.lock().unwrap();
        let prev_home = std::env::var_os("ACOWORK_HOME");
        let tmp = crate::test_support::unique_temp_dir("cli-overrides-toml");
        let _ = std::fs::create_dir_all(&tmp);
        unsafe { std::env::set_var("ACOWORK_HOME", &tmp) };

        // TOML says enabled = true (default), CLI says --no-spawn-local-node
        // → CLI must win.
        let cli = Cli::parse_from(["acowork-gateway", "--no-spawn-local-node"]);
        let config = GatewayConfig::from_cli(&cli).unwrap();
        assert!(
            !config.local_node.enabled,
            "CLI flag must override TOML default"
        );

        match prev_home {
            Some(v) => unsafe { std::env::set_var("ACOWORK_HOME", v) },
            None => unsafe { std::env::remove_var("ACOWORK_HOME") },
        }
    }

    #[test]
    fn test_config_from_cli_defaults() {
        let _lock = ENV_LOCK.lock().unwrap();
        // Use a temp home directory so no real config file is read.
        let tmp = crate::test_support::unique_temp_dir("config-defaults");
        let _ = std::fs::create_dir_all(&tmp);
        unsafe { std::env::set_var("ACOWORK_HOME", tmp.to_str().unwrap()) };
        unsafe { std::env::set_var("ACOWORK_GATEWAY_LOG_LEVEL", "info") };

        let cli = Cli::parse_from(["acowork-gateway"]);
        let config = GatewayConfig::from_cli(&cli).unwrap();
        assert_eq!(config.log_level, "info");
    }

    #[test]
    fn test_config_from_cli_overrides() {
        let cli = Cli::parse_from(["acowork-gateway", "--log-level", "debug"]);
        let config = GatewayConfig::from_cli(&cli).unwrap();
        assert_eq!(config.log_level, "debug");
    }

    #[test]
    fn test_config_from_cli_addr_overrides_http_bind() {
        let _lock = ENV_LOCK.lock().unwrap();
        let prev_home = std::env::var_os("ACOWORK_HOME");
        let prev_http_port = std::env::var_os("ACOWORK_GATEWAY_HTTP_PORT");
        let tmp = crate::test_support::unique_temp_dir("cli-http-addr");
        let _ = std::fs::create_dir_all(&tmp);
        unsafe { std::env::set_var("ACOWORK_HOME", tmp.to_str().unwrap()) };
        unsafe { std::env::remove_var("ACOWORK_GATEWAY_HTTP_PORT") };

        let cli = Cli::parse_from(["acowork-gateway", "--addr", "0.0.0.0:21000"]);
        let config = GatewayConfig::from_cli(&cli).unwrap();
        assert_eq!(config.http.host, "0.0.0.0");
        assert_eq!(config.http.port, 21000);
        // port_max must stay above the explicit port (auto-increment).
        assert!(config.http.port_max >= 21010);
        // MQTT untouched by --addr → defaults.
        assert_eq!(config.mqtt.host, "127.0.0.1");
        assert_eq!(config.mqtt.port, 19875);

        match prev_home {
            Some(v) => unsafe { std::env::set_var("ACOWORK_HOME", v) },
            None => unsafe { std::env::remove_var("ACOWORK_HOME") },
        }
        match prev_http_port {
            Some(v) => unsafe { std::env::set_var("ACOWORK_GATEWAY_HTTP_PORT", v) },
            None => unsafe { std::env::remove_var("ACOWORK_GATEWAY_HTTP_PORT") },
        }
    }

    #[test]
    fn test_config_from_cli_addr_wins_over_env_port() {
        let _lock = ENV_LOCK.lock().unwrap();
        let prev_home = std::env::var_os("ACOWORK_HOME");
        let prev_http_port = std::env::var_os("ACOWORK_GATEWAY_HTTP_PORT");
        let tmp = crate::test_support::unique_temp_dir("cli-http-env-precedence");
        let _ = std::fs::create_dir_all(&tmp);
        unsafe { std::env::set_var("ACOWORK_HOME", tmp.to_str().unwrap()) };
        // env says 22000, CLI says 22100 → CLI (highest priority) wins.
        unsafe { std::env::set_var("ACOWORK_GATEWAY_HTTP_PORT", "22000") };

        let cli = Cli::parse_from(["acowork-gateway", "--addr", "192.168.1.9:22100"]);
        let config = GatewayConfig::from_cli(&cli).unwrap();
        assert_eq!(config.http.host, "192.168.1.9");
        assert_eq!(config.http.port, 22100);

        match prev_home {
            Some(v) => unsafe { std::env::set_var("ACOWORK_HOME", v) },
            None => unsafe { std::env::remove_var("ACOWORK_HOME") },
        }
        match prev_http_port {
            Some(v) => unsafe { std::env::set_var("ACOWORK_GATEWAY_HTTP_PORT", v) },
            None => unsafe { std::env::remove_var("ACOWORK_GATEWAY_HTTP_PORT") },
        }
    }

    #[test]
    fn test_config_from_cli_mqtt_addr_overrides_broker_bind() {
        let _lock = ENV_LOCK.lock().unwrap();
        let prev_home = std::env::var_os("ACOWORK_HOME");
        let prev_mqtt_port = std::env::var_os("ACOWORK_GATEWAY_MQTT_PORT");
        let tmp = crate::test_support::unique_temp_dir("cli-mqtt-addr");
        let _ = std::fs::create_dir_all(&tmp);
        unsafe { std::env::set_var("ACOWORK_HOME", tmp.to_str().unwrap()) };
        unsafe { std::env::remove_var("ACOWORK_GATEWAY_MQTT_PORT") };

        let cli = Cli::parse_from(["acowork-gateway", "--mqtt-addr", "[::]:21999"]);
        let config = GatewayConfig::from_cli(&cli).unwrap();
        assert_eq!(config.mqtt.host, "::");
        assert_eq!(config.mqtt.port, 21999);
        // HTTP untouched → defaults.
        assert_eq!(config.http.host, "127.0.0.1");
        assert_eq!(config.http.port, 19876);

        match prev_home {
            Some(v) => unsafe { std::env::set_var("ACOWORK_HOME", v) },
            None => unsafe { std::env::remove_var("ACOWORK_HOME") },
        }
        match prev_mqtt_port {
            Some(v) => unsafe { std::env::set_var("ACOWORK_GATEWAY_MQTT_PORT", v) },
            None => unsafe { std::env::remove_var("ACOWORK_GATEWAY_MQTT_PORT") },
        }
    }

    #[test]
    fn test_config_from_cli_invalid_addr_is_error() {
        let _lock = ENV_LOCK.lock().unwrap();
        let prev_home = std::env::var_os("ACOWORK_HOME");
        let tmp = crate::test_support::unique_temp_dir("cli-invalid-addr");
        let _ = std::fs::create_dir_all(&tmp);
        unsafe { std::env::set_var("ACOWORK_HOME", tmp.to_str().unwrap()) };

        for bad in ["host:notaport", "host:0", ":19876", "host:99999", ""] {
            let cli = Cli::parse_from(["acowork-gateway", "--addr", bad]);
            assert!(
                GatewayConfig::from_cli(&cli).is_err(),
                "--addr '{bad}' should be rejected"
            );
        }

        match prev_home {
            Some(v) => unsafe { std::env::set_var("ACOWORK_HOME", v) },
            None => unsafe { std::env::remove_var("ACOWORK_HOME") },
        }
    }

    #[test]
    fn test_ensure_dirs() {
        let config = GatewayConfig {
            config_source_path: None,
            vault_dir: format!("/tmp/test-gw-{}", std::process::id()),
            packages_dir: format!("/tmp/test-gw-pkg-{}", std::process::id()),
            data_dir: format!("/tmp/test-gw-data-{}", std::process::id()),
            dev_mode: false,
            ..Default::default()
        };
        config.ensure_dirs().unwrap();
        // Clean up
        let _ = std::fs::remove_dir_all(&config.vault_dir);
        let _ = std::fs::remove_dir_all(&config.packages_dir);
        let _ = std::fs::remove_dir_all(&config.data_dir);
    }

    #[test]
    fn test_project_root_default_layout() {
        let _lock = ENV_LOCK.lock().unwrap();
        // Clear override so we exercise the default path.
        // SAFETY: tests in this module run on a single test thread for
        // env-mutating work; concurrent tests don't touch ACOWORK_HOME.
        // (cargo test runs tests in parallel by default, so we accept
        // the small flake risk in exchange for keeping tests simple.)
        unsafe {
            std::env::remove_var("ACOWORK_HOME");
        }

        let cfg = GatewayConfig::default();
        let root = project_root();
        // config and data dirs must be siblings under the same root.
        assert!(cfg.vault_dir.starts_with(root.to_string_lossy().as_ref()));
        assert!(
            cfg.packages_dir
                .starts_with(root.to_string_lossy().as_ref())
        );
        // data_dir is its own sibling, not nested under config_dir.
        let root_str = root.to_string_lossy().to_string();
        assert!(
            cfg.data_dir.starts_with(&root_str),
            "data_dir should be under root ({root_str}), got {}",
            cfg.data_dir
        );
        // config/vault path: <root>/config/vault
        assert!(
            cfg.vault_dir.contains("/config/vault") || cfg.vault_dir.contains("\\config\\vault")
        );
        // data path: <root>/data
        assert!(cfg.data_dir.ends_with("/data") || cfg.data_dir.ends_with("\\data"));
    }

    #[test]
    fn test_project_root_respects_acowork_home() {
        let _lock = ENV_LOCK.lock().unwrap();
        // SAFETY: see comment in test_project_root_default_layout.
        unsafe {
            std::env::set_var("ACOWORK_HOME", "/tmp/acowork-home-test");
        }
        let root = project_root();
        assert_eq!(root, PathBuf::from("/tmp/acowork-home-test"));
        unsafe {
            std::env::remove_var("ACOWORK_HOME");
        }
    }

    // ── ADR-064: GatewayConfig.pm wiring ─────────────────────────────
    //
    // 覆盖 from_cli 解析 TOML `[pm]` 段。PM 作为独立进程，Gateway 侧
    // `[pm]` 只保留 enabled / port / auto_inject_mcp / mcp_http_path；
    // PM 自身调优参数（max_task_depth 等）由 acowork-pm 独立解析，不再
    // 嵌入 Gateway 配置树（`prepare_pm_data_dir` 已删除）。

    /// 临时写一份 TOML 配置文件,返回路径(测试结束由 caller 删除)。
    fn write_toml_config(label: &str, body: &str) -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = crate::test_support::unique_temp_dir(format!(
            "acowork-test-pm-config-{label}-{}-{unique}.toml",
            std::process::id(),
        ));
        std::fs::write(&path, body).expect("write toml");
        path
    }

    /// `[pm]` 段被显式配置时,TOML 反序列化应正确读取所有字段 (ADR-064)。
    #[test]
    fn test_from_cli_reads_explicit_pm_section() {
        let _lock = ENV_LOCK.lock().unwrap();
        // 让 default_config_path() 找不到,避免污染
        let tmp_home = crate::test_support::unique_temp_dir("pm-config-explicit-home");
        let _ = std::fs::remove_dir_all(&tmp_home);
        std::fs::create_dir_all(&tmp_home).unwrap();
        unsafe { std::env::set_var("ACOWORK_HOME", tmp_home.to_str().unwrap()) };

        let toml = r#"
vault_dir = "/tmp/gw-explicit-test-vault"
packages_dir = "/tmp/gw-explicit-test-packages"
data_dir = "/tmp/gw-explicit-test-data"

[pm]
enabled = false
port = 19082
auto_inject_mcp = false
mcp_http_path = "/custom/pm/mcp"
"#;
        let path = write_toml_config("explicit", toml);
        let cli = Cli::parse_from(["acowork-gateway", "--config-path", path.to_str().unwrap()]);
        let config = GatewayConfig::from_cli(&cli).expect("from_cli");

        assert!(!config.pm.enabled);
        assert_eq!(config.pm.port, 19082);
        assert!(!config.pm.auto_inject_mcp);
        assert_eq!(config.pm.mcp_http_path, "/custom/pm/mcp");

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&tmp_home);
    }

    /// `[pm]` 段被省略时,各字段走 `#[serde(default)]` (ADR-064)。
    #[test]
    fn test_from_cli_omitted_pm_section_uses_defaults() {
        let _lock = ENV_LOCK.lock().unwrap();
        let tmp_home = crate::test_support::unique_temp_dir("pm-config-omitted-home");
        let _ = std::fs::remove_dir_all(&tmp_home);
        std::fs::create_dir_all(&tmp_home).unwrap();
        unsafe { std::env::set_var("ACOWORK_HOME", tmp_home.to_str().unwrap()) };

        let toml = r#"
vault_dir = "/tmp/gw-omitted-test-vault"
packages_dir = "/tmp/gw-omitted-test-packages"
data_dir = "/tmp/gw-omitted-test-data"
"#;
        let path = write_toml_config("omitted", toml);
        let cli = Cli::parse_from(["acowork-gateway", "--config-path", path.to_str().unwrap()]);
        let config = GatewayConfig::from_cli(&cli).expect("from_cli");

        assert!(config.pm.enabled);
        assert_eq!(config.pm.port, 18082);
        assert!(config.pm.auto_inject_mcp);
        assert_eq!(config.pm.mcp_http_path, "/api/pm/mcp");

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&tmp_home);
    }

    /// `[pm]` 段存在但只覆盖部分字段 —— serde(default) 应补齐未出现的字段。
    #[test]
    fn test_from_cli_partial_pm_section_uses_serde_default() {
        let _lock = ENV_LOCK.lock().unwrap();
        let tmp_home = crate::test_support::unique_temp_dir("pm-config-partial-home");
        let _ = std::fs::remove_dir_all(&tmp_home);
        std::fs::create_dir_all(&tmp_home).unwrap();
        unsafe { std::env::set_var("ACOWORK_HOME", tmp_home.to_str().unwrap()) };

        let toml = r#"
vault_dir = "/tmp/gw-partial-test-vault"
packages_dir = "/tmp/gw-partial-test-packages"
data_dir = "/tmp/gw-partial-test-data"

[pm]
port = 20082
"#;
        let path = write_toml_config("partial", toml);
        let cli = Cli::parse_from(["acowork-gateway", "--config-path", path.to_str().unwrap()]);
        let config = GatewayConfig::from_cli(&cli).expect("from_cli");

        assert_eq!(config.pm.port, 20082);
        // 其他字段走默认
        assert!(config.pm.enabled);
        assert!(config.pm.auto_inject_mcp);
        assert_eq!(config.pm.mcp_http_path, "/api/pm/mcp");

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&tmp_home);
    }

    #[test]
    fn test_doc_config_omitted_section_defaults() {
        // No `[doc]` section at all → all fields take defaults.
        let toml = r#"
vault_dir = "/tmp/gw-doc-default-test-vault"
packages_dir = "/tmp/gw-doc-default-test-packages"
data_dir = "/tmp/gw-doc-default-test-data"
"#;
        let path = write_toml_config("doc-default", toml);
        let cli = Cli::parse_from(["acowork-gateway", "--config-path", path.to_str().unwrap()]);
        let config = GatewayConfig::from_cli(&cli).expect("from_cli");

        assert!(config.doc.enabled);
        assert_eq!(config.doc.port, 18081);
        assert!(config.doc.data_dir.is_none());
        assert!(config.doc.auto_inject_mcp);
        assert_eq!(config.doc.mcp_http_path, "/api/doc/mcp");
        assert!(config.doc.request_ttl_hours.is_none());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_doc_config_partial_section_merges_defaults() {
        // Partial `[doc]` section → provided fields honored, rest defaulted.
        let toml = r#"
vault_dir = "/tmp/gw-doc-partial-test-vault"
packages_dir = "/tmp/gw-doc-partial-test-packages"
data_dir = "/tmp/gw-doc-partial-test-data"

[doc]
port = 20181
request_ttl_hours = 48
"#;
        let path = write_toml_config("doc-partial", toml);
        let cli = Cli::parse_from(["acowork-gateway", "--config-path", path.to_str().unwrap()]);
        let config = GatewayConfig::from_cli(&cli).expect("from_cli");

        assert_eq!(config.doc.port, 20181);
        assert_eq!(config.doc.request_ttl_hours, Some(48));
        // 其余走默认
        assert!(config.doc.enabled);
        assert!(config.doc.auto_inject_mcp);
        assert_eq!(config.doc.mcp_http_path, "/api/doc/mcp");
        assert!(config.doc.data_dir.is_none());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_doc_config_full_section() {
        // Fully-specified `[doc]` section round-trips through from_cli.
        let toml = r#"
vault_dir = "/tmp/gw-doc-full-test-vault"
packages_dir = "/tmp/gw-doc-full-test-packages"
data_dir = "/tmp/gw-doc-full-test-data"

[doc]
enabled = false
port = 20281
data_dir = "D:/tmp/doc-override"
auto_inject_mcp = false
mcp_http_path = "/api/doc/mcp-custom"
request_ttl_hours = 24
"#;
        let path = write_toml_config("doc-full", toml);
        let cli = Cli::parse_from(["acowork-gateway", "--config-path", path.to_str().unwrap()]);
        let config = GatewayConfig::from_cli(&cli).expect("from_cli");

        assert!(!config.doc.enabled);
        assert_eq!(config.doc.port, 20281);
        assert_eq!(
            config.doc.data_dir,
            Some(PathBuf::from("D:/tmp/doc-override"))
        );
        assert!(!config.doc.auto_inject_mcp);
        assert_eq!(config.doc.mcp_http_path, "/api/doc/mcp-custom");
        assert_eq!(config.doc.request_ttl_hours, Some(24));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_doc_config_default_struct() {
        // Direct Default impl sanity (unit-level, mirrors pm precedent).
        let doc = DocConfig::default();
        assert!(doc.enabled);
        assert_eq!(doc.port, 18081);
        assert!(doc.data_dir.is_none());
        assert!(doc.auto_inject_mcp);
        assert_eq!(doc.mcp_http_path, "/api/doc/mcp");
        assert!(doc.request_ttl_hours.is_none());
    }

    // ── [security].allowed_node_ips ────────────────────────────────

    #[test]
    fn test_security_default_empty_allowlist() {
        let config = GatewayConfig::default();
        assert!(config.security.allowed_node_ips.is_empty());
        assert!(config.security.to_allowlist().is_empty());
        assert!(
            config
                .security
                .to_allowlist()
                .allows("10.1.2.3".parse::<std::net::IpAddr>().unwrap())
        );
    }

    #[test]
    fn test_security_toml_parses_allowlist() {
        let path = write_toml_config(
            "security-allowlist",
            r#"
vault_dir = "/tmp/v"
packages_dir = "/tmp/p"
data_dir = "/tmp/d"

[security]
allowed_node_ips = ["192.168.1.20", "10.0.0.0/24", "fd00::1"]
"#,
        );
        let config: GatewayConfig =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(config.security.allowed_node_ips.len(), 3);
        let allowlist = config.security.to_allowlist();
        assert!(allowlist.allows("192.168.1.20".parse().unwrap()));
        assert!(allowlist.allows("10.0.0.55".parse().unwrap()));
        assert!(allowlist.allows("fd00::1".parse().unwrap()));
        // 10.0.1.0 is outside 10.0.0.0/24
        assert!(!allowlist.allows("10.0.1.1".parse().unwrap()));
        // loopback always allowed
        assert!(allowlist.allows("127.0.0.1".parse().unwrap()));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_security_env_override_wins_over_toml() {
        let _guard = ENV_LOCK.lock().unwrap();
        unsafe {
            std::env::set_var(
                "ACOWORK_GATEWAY_ALLOWED_NODE_IPS",
                "192.168.5.10,172.16.0.0/12",
            );
        }
        let mut sec = SecurityConfig {
            allowed_node_ips: vec!["10.0.0.0/8".to_string()],
        };
        sec.apply_env_overrides();
        unsafe { std::env::remove_var("ACOWORK_GATEWAY_ALLOWED_NODE_IPS") };
        assert_eq!(sec.allowed_node_ips.len(), 2);
        let allowlist = sec.to_allowlist();
        assert!(allowlist.allows("192.168.5.10".parse().unwrap()));
        assert!(allowlist.allows("172.16.3.4".parse().unwrap()));
        // TOML value was replaced, not merged.
        assert!(!allowlist.allows("10.9.9.9".parse().unwrap()));
    }

    #[test]
    fn test_security_env_unset_leaves_toml_intact() {
        let _guard = ENV_LOCK.lock().unwrap();
        unsafe { std::env::remove_var("ACOWORK_GATEWAY_ALLOWED_NODE_IPS") };
        let mut sec = SecurityConfig {
            allowed_node_ips: vec!["10.0.0.0/8".to_string()],
        };
        sec.apply_env_overrides();
        assert_eq!(sec.allowed_node_ips.len(), 1);
    }
}

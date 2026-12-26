//! MCP (Model Context Protocol) HTTP Server —— JSON-RPC over streamable HTTP。
//!
//! ## 协议
//!
//! 服务端实现 [MCP streamable HTTP](https://modelcontextprotocol.io/) 子集，
//! 单一 `POST /mcp` 端点，请求/响应均为 JSON-RPC 2.0：
//!
//! | JSON-RPC method | 说明 |
//! |-----------------|------|
//! | `initialize` | 握手：返回协议版本 + `capabilities.tools` + `serverInfo` |
//! | `notifications/initialized` | 客户端初始化完成通知（**不**回响应，返回 202） |
//! | `tools/list` | 列出工具（见 [`manifest::PM_TOOL_MANIFEST`]） |
//! | `tools/call` | 调用工具（见 [`tools::dispatch`]） |
//!
//! 服务端**无状态**（不维护 `Mcp-Session-Id`），每次请求独立鉴权。
//! 响应始终为 `application/json`（客户端 `HttpTransport` 同时支持 JSON 与
//! SSE 响应，取 JSON 即可）。
//!
//! ## 与 REST API 的关系
//!
//! MCP 是 REST 的**语义等价**子集——所有 `pm_*` 工具背后调用同一个
//! [`PmStore`] trait。Agent 经 MCP 调用时服务端自动：
//!
//! - 从 `X-MCP-Actor` header 读取调用方 `agent_id`（由 Gateway catalog
//!   注入，见设计 §6.1 / T3-4）
//! - 执行身份校验（设计 §9.2 / §9.3）：匿名只读；状态变更工具校验
//!   调用者 == 任务 `assignee`；`pm_create_task` 校验 assignee 存在
//! - 返回精简 JSON（避免向 LLM 暴露内部 details）
//!
//! ## 错误语义
//!
//! - 协议级错误（parse / invalid request / method not found / invalid
//!   params）→ 标准 JSON-RPC error code（-32700 / -32600 / -32601 / -32602）
//! - 工具级业务错误（`PmError`，含 `Forbidden` / `DependencyNotSatisfied`
//!   等）→ JSON-RPC error，code 见 [`crate::error::PmError::mcp_error_code`]，
//!   message 为 `"{error_code}: {detail}"`。
//!
//!   之所以走 JSON-RPC error 而非 `isError:true` content：acowork-mcp
//!   `McpToolWrapper` 会把 error message 分类为 `[permission]` / `[permanent]`
//!   / `[transient]` 前缀返回给 LLM，Agent 才能做出正确决策（如 403 不重试、
//!   依赖未满足稍后重试）。
//!
//! ## 挂载
//!
//! `mcp_router` 返回 `Router<()>`（内部 `.with_state(McpState)` 注入 state），
//! 由 [`crate::server::PmService::router`] 与 REST `pm_router` 合并后，经
//! Gateway `nest_service("/api/pm", ...)` 挂载。公开端点：
//! `http://{gw}/api/pm/mcp`（设计 §6 / §8）。
//!
//! ## 设计参考
//!
//! [`docs/design/zh/21-pm-project-management.md`](../../docs/design/zh/21-pm-project-management.md) §6 / §8 / §9

pub mod agent_dir;
pub mod manifest;
pub mod tools;

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::error::{PmError, Result};
use crate::store::contract::PmStore;

/// One MCP **server face** served by this process.
///
/// A face is a (server name, tool manifest, tool dispatcher) triple — the
/// three things that make an MCP server an independent thing rather than a
/// subset of another. The JSON-RPC plumbing ([`jsonrpc_endpoint`]), the error
/// mapping and the pagination helpers are shared, because copying them per
/// face is how two servers drift in their protocol behaviour (a 401 that
/// becomes a 200, a `[permission]` prefix that only one of them sets).
///
/// **Why a separate face instead of more `pm_*` tools** (design 36 §6): the
/// workflow chain is 20+ tools that build and run a workflow — a different job
/// from "participate in project tasks". An agent that is handed a workflow
/// gets the `workflow` server only; an executor never sees canvas-editing
/// tools it must not use, and enabling one face does not implicitly enable
/// the other (per-server tool rows in `agent_mcp_tools.json`, ADR-069 D2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpFace {
    /// `pm` — projects, tasks, membership, participation (design 32).
    Project,
    /// `workflow` — node templates, canvas, runs (design 36).
    Workflow,
}

impl McpFace {
    /// Every face this process serves, in router-registration order.
    ///
    /// Exhaustive by construction (`[Self; 2]` fails to compile when a variant
    /// is added), so `path_uniqueness` / `face_paths_follow_the_naming_
    /// convention` in the tests below cannot be silently skipped for a new
    /// face — the failure mode they guard (a face the Gateway treats as REST)
    /// only appears at runtime, as every write tool answering 403.
    pub const ALL: [McpFace; 2] = [Self::Project, Self::Workflow];

    /// Path (relative to the PM app root) this face is served on.
    ///
    /// **Naming convention**: `mcp`, or a `*-mcp` suffix. The Gateway reverse
    /// proxy has no dependency on this crate (PM is a separate process), so it
    /// classifies an incoming path as "MCP face" or "REST" by that suffix
    /// alone — see `is_mcp_face_path` in `acowork-gateway/src/http/
    /// pm_proxy.rs`. A face that ignores the convention is proxied as REST:
    /// its `X-MCP-Actor` is stripped and `X-Actor` injected, so it runs with
    /// anonymous identity and every write answers 403 with no error anywhere.
    /// The test below enforces the convention from this side.
    pub const fn path(self) -> &'static str {
        match self {
            Self::Project => "/mcp",
            Self::Workflow => "/workflow-mcp",
        }
    }

    /// `serverInfo.name` reported on `initialize`.
    pub fn server_name(self) -> &'static str {
        match self {
            Self::Project => "acowork-pm",
            Self::Workflow => "acowork-workflow",
        }
    }

    /// The face's `tools/list` payload.
    fn manifest(self) -> Vec<Value> {
        match self {
            Self::Project => manifest::manifest_tools(),
            Self::Workflow => crate::workflow_mcp::manifest::manifest_tools(),
        }
    }

    /// The face's `tools/call` dispatcher.
    async fn dispatch(
        self,
        state: &McpState,
        actor: Option<&str>,
        source_session_id: Option<&str>,
        name: &str,
        args: Value,
    ) -> Result<Value> {
        match self {
            Self::Project => {
                tools::dispatch(state, actor, source_session_id, name, args).await
            }
            // Workflow tools do not record a source session today.
            Self::Workflow => crate::workflow_mcp::tools::dispatch(state, actor, name, args).await,
        }
    }
}

// ── 状态与契约 ────────────────────────────────────────────────────────────

/// MCP 服务端状态（axum `State<McpState>`）。
#[derive(Clone)]
pub struct McpState {
    pub store: Arc<dyn PmStore>,
    pub agent_dir: Arc<dyn AgentDirectory>,
    /// Gateway base URL + internal-service token, same value and same
    /// degradation rule as [`crate::api::ApiState::gateway`]: `None` (PM
    /// started without `--gateway-url`) skips project group chat sync.
    /// `pm_add_project_member` needs it so an agent-added member joins the
    /// group exactly like a human-added one.
    pub gateway: Option<(String, Option<String>)>,
}

/// Agent 目录契约（设计 §9.1）：查询某 `agent_id` 是否已安装/存在。
///
/// **依赖方向**：acowork-pm 只定义契约；Gateway 提供实现（基于其
/// `installed_agents`）。pm 侧不反向依赖 gateway。
///
/// `pm_create_task` 指派 `assignee` 时校验其存在；目录不可用（`Noop`）
/// 时跳过校验（保持当前宽松行为）。
#[async_trait]
pub trait AgentDirectory: Send + Sync {
    async fn agent_exists(&self, agent_id: &str) -> bool;

    /// 查 `instance_id` 对应的 Agent 元信息（包 ID + 显示名）。
    /// 找不到返回 `None`。`pm_get_project` 用它把 `ProjectMember` 投影成
    /// 包含 `agent_id` / `name` 的对象，让调用方（LLM）能从 agent name
    /// 反查到派任务需要的 `instance_id`。
    ///
    /// 默认实现返回 `None`（`Noop` 不持元信息；宽松模式仍允许派任务，
    /// 只是 `pm_get_project` 返回的成员不附 name/agent_id）。
    async fn agent_info(&self, _instance_id: &str) -> Option<AgentInfo> {
        None
    }

    /// The full list of installed agent instances — the only data source of
    /// `pm_list_agents`.
    ///
    /// **`None` means the directory is unavailable** (first refresh not
    /// finished / Gateway unreachable); `Some(vec![])` means "there really are
    /// no other agents". Callers must keep the two apart: reporting an
    /// unavailable directory as an empty one makes an agent conclude "nothing
    /// on this platform can be dispatched to" and abandon dispatching — a
    /// false negative far more expensive than one clear error (design 32 §3.3).
    ///
    /// Defaults to `None`: `NoopAgentDirectory` holds no directory data and
    /// reports unavailability honestly.
    async fn list_agents(&self) -> Option<Vec<AgentEntry>> {
        None
    }
}

/// One list item of [`AgentDirectory::list_agents`].
///
/// `instance_id` is **the only identity usable as `assignee`** (ADR-073);
/// `info` is best-effort and `None` when metadata is unavailable (existence is
/// already expressed by the key).
#[derive(Debug, Clone)]
pub struct AgentEntry {
    pub instance_id: String,
    pub info: Option<AgentInfo>,
}

/// Agent metadata returned by `AgentDirectory::agent_info`.
///
/// Fields are deliberately minimal: `pm_get_project` projects the roster with
/// `name` (the **instance's** name — what a human calls this agent and what
/// the agent calls itself) + `package_name` (which package it was installed
/// from) + `package_id` + `role`. `instance_id` is the lookup key and is not
/// repeated in the value.
///
/// **`name` source**: Gateway `AgentListResponse.name`, i.e. the instance's
/// own `agent_config.json` `name`. It is the *only* field that distinguishes
/// several instances of one package (`SSE.Cassie` vs `SSE.Kevin` are one
/// `com.acowork.senior-engineer`), and it is the same string the agent sees
/// in its own system prompt — the PM must quote it verbatim when it talks to
/// or about an agent, otherwise the two sides of the conversation use
/// different names for the same participant.
///
/// **`package_name` source**: Gateway `AgentListResponse.package_name`
/// (`manifest.name`). Package-level, therefore identical across instances of
/// one package — useful for "which kind of agent is this", never as a label.
///
/// **`role` source**: Gateway `AgentListResponse.role` (surfaced from
/// `manifest.role`; ADR-073 says the single source of truth is the Gateway's
/// `installed_agents`). `HttpAgentDirectory` fetches and caches both fields
/// during periodic refresh; a missing field / undeclared value → `None`, never
/// an error.
#[derive(Debug, Clone)]
pub struct AgentInfo {
    /// Package identity (`com.acowork.senior-engineer`): routing, capability
    /// lookups and logs. Not a label.
    pub agent_id: String,
    /// The instance's name (`"SSE.Kevin"`) — the one name, for humans and for
    /// the agent itself.
    pub name: String,
    /// `manifest.name` of the package it came from (`"SSE"`). Package-level,
    /// therefore identical across instances — answers "what kind of agent is
    /// this", never "which one". `None` when the Gateway did not report it.
    pub package_name: Option<String>,
    /// Agent role (manifest top-level `role`, e.g. `"Senior Software Engineer"`).
    /// Gateway list response missing the field, or the `.bot` package not
    /// declaring one → `None`.
    pub role: Option<String>,
    /// ADR-085 liveness, taken verbatim from Gateway `AgentListResponse.alive`
    /// (the retained MQTT `AgentStatus`, not a PID probe).
    ///
    /// `None` = the directory did not report it (older Gateway, or the field
    /// absent from an abnormal response). That is **not** "offline" — a
    /// directory that cannot see liveness must not be rendered to the LLM as a
    /// roster of dead agents.
    ///
    /// **Informational only.** It is not a dispatch gate and MUST NOT be
    /// described as one: intent delivery wakes a stopped target itself
    /// (`gateway/src/intent/delivery.rs` `wake_and_deliver` step 3 starts the
    /// agent on its hosting node and waits for the online flip). The one real
    /// exception is an instance whose hosting node is still the `"local"`
    /// sentinel — there is no node to ask for a start, so delivery fails with
    /// `NoHostingNode`.
    pub online: Option<bool>,
}

/// 默认（宽松）Agent 目录：不校验存在性。`PmService::new` 未注入目录时使用。
pub struct NoopAgentDirectory;

#[async_trait]
impl AgentDirectory for NoopAgentDirectory {
    async fn agent_exists(&self, _agent_id: &str) -> bool {
        true
    }
}

/// 构建 MCP HTTP Server 路由（JSON-RPC，`POST /mcp`）。
///
/// 返回 `Router<()>`（内部 `.with_state(McpState)`），与 REST `pm_router`
/// 合并后由 Gateway `nest_service("/api/pm", ...)` 挂载。
pub fn mcp_router(
    store: Arc<dyn PmStore>,
    agent_dir: Arc<dyn AgentDirectory>,
    gateway: Option<(String, Option<String>)>,
) -> Router {
    Router::new()
        .route(McpFace::Project.path(), post(jsonrpc_endpoint))
        .with_state(McpState {
            store,
            agent_dir,
            gateway,
        })
}

// ── JSON-RPC 协议常量 ────────────────────────────────────────────────────

/// MCP 协议版本（与 acowork-mcp `McpClient::connect` 握手版本一致）。
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// JSON-RPC 2.0 协议版本。
pub const JSONRPC_VERSION: &str = "2.0";

// JSON-RPC 标准错误码
const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const INTERNAL_ERROR: i32 = -32603;

// 自定义服务错误码（-32000..-32099 是协议保留的服务端错误区段）
const CODE_UNAUTHENTICATED: i32 = -32001;
const CODE_FORBIDDEN: i32 = -32002;

impl PmError {
    /// MCP JSON-RPC error code（协议级之外的业务错误映射）。
    ///
    /// - `Forbidden` / `Unauthenticated` → 自定义 -3200x，供客户端 `[permission]` 分类
    /// - 其余 `PmError` → -32603（内部错误）
    pub fn mcp_error_code(&self) -> i32 {
        match self {
            PmError::Unauthenticated(_) => CODE_UNAUTHENTICATED,
            PmError::Forbidden(_) => CODE_FORBIDDEN,
            _ => INTERNAL_ERROR,
        }
    }
}

// ── JSON-RPC 请求结构 ─────────────────────────────────────────────────────

/// 入站 JSON-RPC 请求（MCP 客户端 → 服务端）。
#[derive(Debug, serde::Deserialize)]
struct JsonRpcRequest {
    jsonrpc: String,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

// ── 端点 handler ──────────────────────────────────────────────────────────

/// `POST /mcp` —— 项目/任务 MCP 面的 JSON-RPC 入口。
///
/// 请求体：`{"jsonrpc":"2.0","id":1,"method":"...","params":{...}}`
/// 身份：`X-MCP-Actor` header（可选；缺失视为匿名）。
#[tracing::instrument(skip(state, body))]
pub async fn jsonrpc_endpoint(
    State(state): State<McpState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    endpoint_for(McpFace::Project, state, headers, body).await
}

/// `POST /workflow-mcp` —— 工作流 MCP 面的 JSON-RPC 入口（design 36 §6）。
///
/// Same protocol, same `X-MCP-Actor` identity contract, different tool
/// manifest and dispatcher: the two faces share the transport and nothing
/// else, so enabling one never exposes the other's tools.
#[tracing::instrument(skip(state, body))]
pub async fn workflow_jsonrpc_endpoint(
    State(state): State<McpState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    endpoint_for(McpFace::Workflow, state, headers, body).await
}

/// 解析 + 分发（两个面共用的协议实现）。
async fn endpoint_for(face: McpFace, state: McpState, headers: HeaderMap, body: Bytes) -> Response {
    let actor = extract_actor(&headers);
    let source_session_id = extract_source_session(&headers);

    // 解析失败 → -32700 Parse error
    let text = match std::str::from_utf8(&body) {
        Ok(t) => t,
        Err(e) => {
            return rpc_error(None, PARSE_ERROR, format!("request body is not UTF-8: {e}"));
        }
    };
    let parsed: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            return rpc_error(None, PARSE_ERROR, format!("parse error: {e}"));
        }
    };

    // 批处理不支持（客户端单发）→ -32600 Invalid Request
    if parsed.is_array() {
        return rpc_error(
            None,
            INVALID_REQUEST,
            "batch requests are not supported".into(),
        );
    }

    let req: JsonRpcRequest = match serde_json::from_value(parsed) {
        Ok(r) => r,
        Err(e) => return rpc_error(None, INVALID_REQUEST, format!("invalid request: {e}")),
    };

    if req.jsonrpc != JSONRPC_VERSION {
        return rpc_error(
            req.id.clone(),
            INVALID_REQUEST,
            "invalid jsonrpc version".into(),
        );
    }

    handle_request(face, state, actor, source_session_id, req).await
}

/// 从 header 提取调用方 agent_id（`X-MCP-Actor`）。缺失 → 匿名（None）。
fn extract_actor(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-mcp-actor")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Calling execution session (`X-MCP-Session`). Distinct from the MCP
/// protocol `Mcp-Session-Id` header on the HTTP transport.
fn extract_source_session(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-mcp-session")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod source_session_header_tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn extract_source_session_trims_and_rejects_blank() {
        let mut headers = HeaderMap::new();
        assert!(extract_source_session(&headers).is_none());
        headers.insert("x-mcp-session", HeaderValue::from_static("  sess-9  "));
        assert_eq!(extract_source_session(&headers).as_deref(), Some("sess-9"));
        headers.insert("x-mcp-session", HeaderValue::from_static("   "));
        assert!(extract_source_session(&headers).is_none());
    }
}

async fn handle_request(
    face: McpFace,
    state: McpState,
    actor: Option<String>,
    source_session_id: Option<String>,
    req: JsonRpcRequest,
) -> Response {
    let id = req.id.clone();

    match req.method.as_str() {
        "initialize" => {
            let result = json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": {
                    "name": face.server_name(),
                    "version": env!("CARGO_PKG_VERSION")
                }
            });
            rpc_result(id, result)
        }

        // 客户端初始化完成通知——按协议不回响应（202 空体）
        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),

        "tools/list" => {
            let tools = face.manifest();
            rpc_result(id, json!({ "tools": tools }))
        }

        "tools/call" => {
            let params = req.params.clone().unwrap_or(Value::Null);
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string);
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);

            let Some(name) = name else {
                return rpc_error(
                    id,
                    INVALID_PARAMS,
                    "tools/call requires a `name` field".into(),
                );
            };

            match face
                .dispatch(
                    &state,
                    actor.as_deref(),
                    source_session_id.as_deref(),
                    &name,
                    args,
                )
                .await
            {
                Ok(result) => {
                    // 规范化 MCP content 块：数据序列化为 JSON 文本
                    let text =
                        serde_json::to_string(&result).unwrap_or_else(|_| "null".to_string());
                    let envelope = json!({
                        "content": [ { "type": "text", "text": text } ],
                        "isError": false
                    });
                    rpc_result(id, envelope)
                }
                Err(e) => {
                    // 业务错误 → JSON-RPC error，message 带错误码前缀
                    // 使客户端 [permission]/[transient] 分类生效
                    let msg = format!("{}: {}", e.error_code(), e);
                    rpc_error(id, e.mcp_error_code(), msg)
                }
            }
        }

        // 未知 method：通知（无 id）按协议静默；请求回 -32601
        other => {
            if id.is_none() {
                StatusCode::ACCEPTED.into_response()
            } else {
                rpc_error(id, METHOD_NOT_FOUND, format!("method not found: {other}"))
            }
        }
    }
}

// ── 响应构造 ──────────────────────────────────────────────────────────────

/// 成功响应：`{"jsonrpc":"2.0","id":..,"result":..}`（application/json）。
fn rpc_result(id: Option<Value>, result: Value) -> Response {
    let body = json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "result": result,
    });
    (StatusCode::OK, Json(body)).into_response()
}

/// 错误响应：`{"jsonrpc":"2.0","id":..,"error":{code,message}}`。
fn rpc_error(id: Option<Value>, code: i32, message: String) -> Response {
    let body = json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "error": { "code": code, "message": message },
    });
    (StatusCode::OK, Json(body)).into_response()
}

// ── 测试 ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PmConfig;
    use crate::store::contract::PmStore;
    use crate::store::sqlite::SqlitePmStore;
    use crate::types::{ProjectId, ProjectStatus, TaskId, UpdateProject};
    use axum::routing::get;
    use std::time::Duration;
    use tower::ServiceExt;

    /// 将响应体 `Bytes` 解析为 `Value`。
    async fn body_to_value(resp: axum::response::Response) -> Value {
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    use axum::body::Body;

    /// 测试用最小状态：tempdir store + Noop AgentDirectory。
    pub(crate) async fn test_mcp_state() -> (McpState, tempfile::TempDir) {
        test_mcp_state_with_dir(Arc::new(NoopAgentDirectory)).await
    }

    /// 测试用最小状态（可注入自定义 Agent 目录）。
    pub(crate) async fn test_mcp_state_with_dir(
        agent_dir: Arc<dyn AgentDirectory>,
    ) -> (McpState, tempfile::TempDir) {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = PmConfig {
            data_dir: tmp.path().to_path_buf(),
            ..Default::default()
        };
        let store = Arc::new(SqlitePmStore::open(cfg).unwrap());
        (
            McpState {
                store,
                agent_dir,
                gateway: None,
            },
            tmp,
        )
    }

    #[tokio::test]
    async fn initialize_handshake_returns_server_info() {
        let (state, _tmp) = test_mcp_state().await;
        let router = Router::new()
            .route("/mcp", post(jsonrpc_endpoint))
            .with_state(state);

        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"test"}}}"#,
            ))
            .unwrap();

        let resp = router.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let v = body_to_value(resp).await;
        assert_eq!(v["id"], 1);
        assert_eq!(v["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(v["result"]["serverInfo"]["name"], "acowork-pm");
    }

    #[tokio::test]
    async fn notification_initialized_returns_202_empty() {
        let (state, _tmp) = test_mcp_state().await;
        let router = Router::new()
            .route("/mcp", post(jsonrpc_endpoint))
            .with_state(state);

        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            ))
            .unwrap();

        let resp = router.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::ACCEPTED);
    }

    #[tokio::test]
    async fn tools_list_returns_manifest_tools() {
        let (state, _tmp) = test_mcp_state().await;
        let router = Router::new()
            .route("/mcp", post(jsonrpc_endpoint))
            .with_state(state);

        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
            ))
            .unwrap();

        let resp = router.clone().oneshot(req).await.unwrap();
        let v = body_to_value(resp).await;
        let tools = v["result"]["tools"].as_array().unwrap();
        assert!(!tools.is_empty());
    }

    #[tokio::test]
    async fn unknown_method_returns_method_not_found() {
        let (state, _tmp) = test_mcp_state().await;
        let router = Router::new()
            .route("/mcp", post(jsonrpc_endpoint))
            .with_state(state);

        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"jsonrpc":"2.0","id":3,"method":"bogus/method","params":{}}"#,
            ))
            .unwrap();

        let resp = router.clone().oneshot(req).await.unwrap();
        let v = body_to_value(resp).await;
        assert_eq!(v["error"]["code"], METHOD_NOT_FOUND);
    }

    // ── P3 e2e：全生命周期 + 鉴权 ─────────────────────────────────────

    /// 便捷：向 router 发一次 `tools/call`，返回完整 JSON-RPC 响应。
    async fn call_tool(
        router: &Router,
        actor: Option<&str>,
        id: u64,
        name: &str,
        args: Value,
    ) -> Value {
        let mut builder = axum::http::Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json");
        if let Some(a) = actor {
            builder = builder.header("x-mcp-actor", a);
        }
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        });
        let req = builder.body(Body::from(body.to_string())).unwrap();
        let resp = router.clone().oneshot(req).await.unwrap();
        body_to_value(resp).await
    }

    /// 便捷：解析 `tools/call` 成功响应中的 `result.content[0].text`（JSON 文本）。
    fn tool_text(v: &Value) -> Value {
        let text = v["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("content[0].text should be a JSON string, got: {v}"));
        serde_json::from_str(text).expect("tool result text should be valid JSON")
    }

    /// 建 router + 空状态（Noop AgentDirectory：assignee 存在性恒真）。
    async fn test_router() -> Router {
        let (state, _tmp) = test_mcp_state().await;
        Router::new()
            .route("/mcp", post(jsonrpc_endpoint))
            .with_state(state)
    }

    /// 建 router（可注入自定义 Agent 目录）。
    async fn test_router_with_dir(agent_dir: Arc<dyn AgentDirectory>) -> Router {
        let (state, _tmp) = test_mcp_state_with_dir(agent_dir).await;
        Router::new()
            .route("/mcp", post(jsonrpc_endpoint))
            .with_state(state)
    }

    /// 建 router + 暴露 store（注入自定义 Agent 目录），用于需要走
    /// `store.add_project_member(...)` 等 store 接口的前置准备。
    async fn test_router_store_with_dir(
        agent_dir: Arc<dyn AgentDirectory>,
    ) -> (Router, Arc<dyn PmStore>) {
        let (state, _tmp) = test_mcp_state_with_dir(agent_dir).await;
        let router = Router::new()
            .route("/mcp", post(jsonrpc_endpoint))
            .with_state(state.clone());
        (router, state.store)
    }

    /// 建 router + 暴露 store（供 human review / archive 等 MCP 之外的
    /// 前置状态构造，模拟人类审批侧）。
    async fn test_router_and_store() -> (Router, Arc<dyn PmStore>) {
        let (state, _tmp) = test_mcp_state().await;
        let router = Router::new()
            .route("/mcp", post(jsonrpc_endpoint))
            .with_state(state.clone());
        (router, state.store)
    }

    /// ADR-125 修订（2026-12）：创建审批闸门恢复后，测试里"人类点批准"的
    /// 一步。MCP 面不暴露 review（不变量 3），只能走 store —— 与生产一致：
    /// 批准永远来自人类侧。
    async fn approve_creation(store: &Arc<dyn PmStore>, tid: &str) {
        store
            .review_task(&TaskId::parse(tid).unwrap(), true, "human", None)
            .await
            .unwrap();
    }

    async fn reject_review(store: &Arc<dyn PmStore>, tid: &str) {
        store
            .review_task(
                &TaskId::parse(tid).unwrap(),
                false,
                "human",
                Some("needs rework"),
            )
            .await
            .unwrap();
    }

    /// 白名单 Agent 目录（测试桩）：仅当 agent_id 在白名单内才返回 true。
    /// 用于验证 `pm_create_task` 的 assignee 存在性校验（设计 §9.1）。
    struct WhitelistAgentDirectory {
        allowed: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    }

    impl WhitelistAgentDirectory {
        fn new(ids: &[&str]) -> Self {
            Self {
                allowed: std::sync::Arc::new(std::sync::Mutex::new(
                    ids.iter().map(|s| s.to_string()).collect(),
                )),
            }
        }
    }

    #[async_trait::async_trait]
    impl AgentDirectory for WhitelistAgentDirectory {
        async fn agent_exists(&self, agent_id: &str) -> bool {
            self.allowed.lock().unwrap().contains(agent_id)
        }
    }

    /// 元信息 Agent 目录（测试桩）：同时支持存在性 + 元信息查询。
    /// 用于验证 `pm_get_project` 把 `instance_id` 投影成 `agent_id` + `name`。
    struct MapAgentDirectory {
        infos: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, AgentInfo>>>,
    }

    impl MapAgentDirectory {
        fn new(entries: &[(&str, &str, &str)]) -> Self {
            // entries: (instance_id, agent_id, name)
            // role 默认为 None — 仅当测试关心 role 时用 `with_role` / `set` 注入。
            let map = entries
                .iter()
                .map(|(iid, aid, n)| {
                    (
                        (*iid).to_string(),
                        AgentInfo {
                            agent_id: (*aid).to_string(),
                            // The fixture's third element is the instance name;
                            // the package name is only what the id says it is.
                            name: (*n).to_string(),
                            package_name: None,
                            role: None,
                            online: None,
                        },
                    )
                })
                .collect();
            Self {
                infos: std::sync::Arc::new(std::sync::Mutex::new(map)),
            }
        }

        /// 测试用：注入带 role 的元信息条目，覆盖已存在的 instance_id。
        fn set(&self, instance_id: &str, info: AgentInfo) {
            self.infos
                .lock()
                .unwrap()
                .insert(instance_id.to_string(), info);
        }
    }

    #[async_trait::async_trait]
    impl AgentDirectory for MapAgentDirectory {
        async fn agent_exists(&self, instance_id: &str) -> bool {
            self.infos.lock().unwrap().contains_key(instance_id)
        }
        async fn agent_info(&self, instance_id: &str) -> Option<AgentInfo> {
            self.infos.lock().unwrap().get(instance_id).cloned()
        }
        /// A fully available directory (the state of `HttpAgentDirectory`
        /// after its first successful refresh). Division of labour with
        /// [`WhitelistAgentDirectory`]: this one tests "has data", that one
        /// tests "directory not ready yet" — the two must behave oppositely.
        async fn list_agents(&self) -> Option<Vec<AgentEntry>> {
            let map = self.infos.lock().unwrap();
            Some(
                map.iter()
                    .map(|(instance_id, info)| AgentEntry {
                        instance_id: instance_id.clone(),
                        info: Some(info.clone()),
                    })
                    .collect(),
            )
        }
    }

    /// 断言 JSON-RPC 错误：返回 (code, message 前缀, 完整 message)。
    fn assert_rpc_error(v: &Value) -> (i32, String, String) {
        let msg = v["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let prefix = msg
            .split_once(':')
            .map(|(p, _)| p.trim().to_string())
            .unwrap_or_else(|| msg.clone());
        (v["error"]["code"].as_i64().unwrap_or(0) as i32, prefix, msg)
    }

    /// e2e：Agent 完整生命周期 —— create_project → create_task(assignee+due_at)
    /// → claim → submit → check。断言审核语义（agent 创建 → pending review，
    /// 人类批准前不可 claim）。
    #[tokio::test]
    async fn e2e_full_lifecycle_claim_submit_check() {
        let (router, store) = test_router_and_store().await;
        let agent = "agent-alpha";

        // 1. 创建项目
        let v = call_tool(
            &router,
            Some(agent),
            10,
            "pm_create_project",
            json!({ "title": "P1", "description": "desc" }),
        )
        .await;
        assert!(v["error"].is_null(), "create_project failed: {v}");
        let proj = tool_text(&v);
        let pid = proj["id"].as_str().unwrap().to_string();

        // 2. 创建任务（assignee = 自己 + due_at）
        let v = call_tool(
            &router,
            Some(agent),
            11,
            "pm_create_task",
            json!({
                "project_id": pid,
                "title": "T1",
                "description": "do it",
                "assignee": agent,
                "due_at": "2026-01-01T00:00:00Z",
            }),
        )
        .await;
        assert!(v["error"].is_null(), "create_task failed: {v}");
        let task = tool_text(&v);
        let tid = task["id"].as_str().unwrap().to_string();
        assert_eq!(task["status"], "pending");
        // ADR-125 修订（2026-12）：Agent 建的卡以 `review_status=pending`
        // 落库，等待人类批准开工。
        assert_eq!(task["review_status"], "pending");
        assert_eq!(task["assignee"], agent);

        // 3. The creation gate holds first: claim before approval is a 409.
        let v = call_tool(
            &router,
            Some(agent),
            12,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(
            msg.starts_with("review_not_approved"),
            "claim before approval must name the gate: {v}"
        );

        // 3b. A human approves; the claim then goes through.
        store
            .review_task(&TaskId::parse(&tid).unwrap(), true, "human", None)
            .await
            .unwrap();
        let v = call_tool(
            &router,
            Some(agent),
            13,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(v["error"].is_null(), "claim failed: {v}");
        assert_eq!(tool_text(&v)["status"], "in_progress");

        // 5. submit
        let v = call_tool(
            &router,
            Some(agent),
            15,
            "pm_submit_task",
            json!({ "task_id": tid, "text": "done" }),
        )
        .await;
        assert!(v["error"].is_null(), "submit failed: {v}");
        assert_eq!(tool_text(&v)["status"], "submitted");

        // 6. check：the submission is what puts a task in the acceptance
        // backlog, so `review_status` flips to `pending` exactly here (D6).
        let v = call_tool(
            &router,
            Some(agent),
            16,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(v["error"].is_null(), "check failed: {v}");
        let chk = tool_text(&v);
        assert_eq!(chk["status"], "submitted");
        assert_eq!(chk["review_status"], "pending");
    }

    /// 鉴权 403：非 assignee 调用 claim/submit/update 一律拒绝。
    #[tokio::test]
    async fn e2e_non_assignee_mutation_forbidden() {
        let router = test_router().await;
        let owner = "agent-owner";
        let intruder = "agent-intruder";

        let v = call_tool(
            &router,
            Some(owner),
            20,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();

        let v = call_tool(
            &router,
            Some(owner),
            21,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T", "assignee": owner }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();

        // 非 assignee：claim / submit / update 均 403
        let v = call_tool(
            &router,
            Some(intruder),
            22,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert_eq!(
            v["error"]["code"], CODE_FORBIDDEN,
            "claim by non-assignee: {v}"
        );

        let v = call_tool(
            &router,
            Some(intruder),
            23,
            "pm_submit_task",
            json!({ "task_id": tid, "text": "x" }),
        )
        .await;
        assert_eq!(
            v["error"]["code"], CODE_FORBIDDEN,
            "submit by non-assignee: {v}"
        );

        let v = call_tool(
            &router,
            Some(intruder),
            24,
            "pm_update_task",
            json!({ "task_id": tid, "title": "hijack" }),
        )
        .await;
        assert_eq!(
            v["error"]["code"], CODE_FORBIDDEN,
            "update by non-assignee: {v}"
        );

        // G1-b: an unassigned task is no longer frozen. A project MEMBER may
        // claim it; a NON-member still cannot, and the rejection now names the
        // real reason ("not a member") rather than the old "task has no
        // assignee". `owner` is a member (creator), `intruder` is not.
        let v = call_tool(
            &router,
            Some(owner),
            25,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T2" }),
        )
        .await;
        let tid2 = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(intruder),
            26,
            "pm_claim_task",
            json!({ "task_id": tid2 }),
        )
        .await;
        assert_eq!(
            v["error"]["code"], CODE_FORBIDDEN,
            "claim unassigned by non-member: {v}"
        );
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("not a member"),
            "non-member claim must say why: {v}"
        );
    }

    /// G1-b / A1 + A3: a project member may claim an unassigned task, and the
    /// claim atomically writes `assignee = actor`. ADR-125 修订（2026-12）:
    /// the creation gate stands, so the human approval step is back before
    /// the claim can succeed.
    #[tokio::test]
    async fn e2e_member_claims_unassigned_task() {
        let (router, store) = test_router_and_store().await;
        let owner = "agent-owner";

        let v = call_tool(
            &router,
            Some(owner),
            40,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(owner),
            41,
            "pm_create_task",
            json!({ "project_id": pid, "title": "unassigned" }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();
        assert!(
            tool_text(&v)["assignee"].is_null(),
            "fresh task has no assignee: {v}"
        );

        // A1: after the human approves the creation, the member claims it and
        // becomes the assignee.
        approve_creation(&store, &tid).await;
        let v = call_tool(
            &router,
            Some(owner),
            43,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(
            v["error"].is_null(),
            "member claim of unassigned failed: {v}"
        );
        let claimed = tool_text(&v);
        assert_eq!(
            claimed["status"], "in_progress",
            "claim → in_progress: {claimed}"
        );
        assert_eq!(
            claimed["assignee"], owner,
            "claim wrote assignee = actor: {claimed}"
        );
    }

    /// G1-b / A2: a non-member may not claim an unassigned task; the rejection
    /// names the real reason ("not a member"), never the old "no assignee", and
    /// the task is left untouched.
    #[tokio::test]
    async fn e2e_non_member_cannot_claim_unassigned() {
        let (router, store) = test_router_and_store().await;
        let owner = "agent-owner";
        let stranger = "agent-stranger";

        let v = call_tool(
            &router,
            Some(owner),
            44,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(owner),
            45,
            "pm_create_task",
            json!({ "project_id": pid, "title": "unassigned" }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();
        // Approve so the ONLY thing that can reject the stranger is membership.
        approve_creation(&store, &tid).await;

        let v = call_tool(
            &router,
            Some(stranger),
            46,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert_eq!(v["error"]["code"], CODE_FORBIDDEN, "stranger claim: {v}");
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(msg.contains("not a member"), "must say not-a-member: {v}");
        assert!(
            !msg.contains("no assignee"),
            "must NOT say no-assignee: {v}"
        );

        let v = call_tool(
            &router,
            Some(owner),
            47,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(
            tool_text(&v)["assignee"].is_null(),
            "stranger claim must not assign: {v}"
        );
    }

    /// G1-b / A4: the dependency gate still fires for a member claiming an
    /// approved, unassigned task that is blocked by an open task.
    #[tokio::test]
    async fn e2e_claim_dependency_gate_preserved() {
        let (router, store) = test_router_and_store().await;
        let owner = "agent-owner";

        let v = call_tool(
            &router,
            Some(owner),
            48,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(owner),
            49,
            "pm_create_task",
            json!({ "project_id": pid, "title": "blocker" }),
        )
        .await;
        let blocker = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(owner),
            50,
            "pm_create_task",
            json!({ "project_id": pid, "title": "blocked",
                     "depends_on": [{ "task_id": blocker, "kind": "blocks" }] }),
        )
        .await;
        let blocked = tool_text(&v)["id"].as_str().unwrap().to_string();

        // The creation gate stands (ADR-125 revision): approve the blocked
        // card so the ONLY thing that can reject the claim is the dependency.
        approve_creation(&store, &blocked).await;
        let v = call_tool(
            &router,
            Some(owner),
            51,
            "pm_claim_task",
            json!({ "task_id": blocked }),
        )
        .await;
        let (_, prefix, _) = assert_rpc_error(&v);
        assert_eq!(prefix, "dependency_not_satisfied", "blocked claim: {v}");
    }

    /// G1-b / A6: claiming a task assigned to someone else is still forbidden,
    /// with the unchanged "assigned to instance X" wording.
    #[tokio::test]
    async fn e2e_claim_assigned_to_other_still_forbidden() {
        let (router, store) = test_router_and_store().await;
        let owner = "agent-owner";
        let other = "agent-other";

        let v = call_tool(
            &router,
            Some(owner),
            52,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        store
            .add_project_member(
                &pid.parse().unwrap(),
                other,
                crate::types::MemberKind::Agent,
            )
            .await
            .unwrap();
        let v = call_tool(
            &router,
            Some(owner),
            53,
            "pm_create_task",
            json!({ "project_id": pid, "title": "for other", "assignee": other }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();

        // owner is a member but not the assignee → still forbidden, "assigned to".
        let v = call_tool(
            &router,
            Some(owner),
            54,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert_eq!(
            v["error"]["code"], CODE_FORBIDDEN,
            "claim assigned-to-other: {v}"
        );
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(
            msg.contains("assigned to instance"),
            "must name the assignee: {v}"
        );
    }

    // ── G1-c: owner-level adoption of unassigned / orphaned tasks ──────

    /// G1-c / A1 + A8: the project owner may set `assignee` on an
    /// **unassigned** task (adoption), and the hand-over is recorded in the
    /// activity stream — otherwise "how did this task change hands" is
    /// unanswerable after the fact.
    #[tokio::test]
    async fn e2e_owner_adopts_unassigned_task_with_audit_trail() {
        let (router, store) = test_router_and_store().await;
        let owner = "agent-owner";
        let target = "agent-target";

        let v = call_tool(
            &router,
            Some(owner),
            60,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        store
            .add_project_member(
                &pid.parse().unwrap(),
                target,
                crate::types::MemberKind::Agent,
            )
            .await
            .unwrap();
        let v = call_tool(
            &router,
            Some(owner),
            61,
            "pm_create_task",
            json!({ "project_id": pid, "title": "orphan-by-default" }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();
        assert!(tool_text(&v)["assignee"].is_null());

        // The frozen call from the bug report: same actor, same task, now legal.
        let v = call_tool(
            &router,
            Some(owner),
            62,
            "pm_update_task",
            json!({ "task_id": tid, "assignee": target }),
        )
        .await;
        assert!(v["error"].is_null(), "owner adoption failed: {v}");
        assert_eq!(tool_text(&v)["assignee"], target);

        // A8: the reassignment left a trace.
        let history = store.list_activity(&tid.parse().unwrap()).await.unwrap();
        let trace = history
            .iter()
            .find(|a| a.text.contains("[reassign]"))
            .expect("adoption must write an activity entry");
        assert_eq!(trace.actor, owner);
        assert!(
            trace.text.contains("(unassigned)") && trace.text.contains(target),
            "the trace must name old and new owner: {:?}",
            trace.text
        );
    }

    /// G1-c / A3: an **orphaned** task — `assignee` points at an instance the
    /// directory no longer knows (reinstall changes the UUID, ADR-073) — is
    /// adoptable by the owner. The old assignee cannot act (it is gone), the
    /// new instance does not self-claim, so without this path the task is
    /// frozen forever.
    #[tokio::test]
    async fn e2e_owner_adopts_task_orphaned_by_reinstall() {
        let ghost = "agent-ghost-uninstalled";
        let target = "agent-target";
        let (router, store) =
            test_router_store_with_dir(Arc::new(WhitelistAgentDirectory::new(&[
                "agent-owner",
                target,
            ])))
            .await;
        let owner = "agent-owner";

        let v = call_tool(
            &router,
            Some(owner),
            63,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        // Seed the orphan state at the store level: the store's gate is
        // membership-only, so a since-uninstalled member can still be written
        // there — exactly the situation a reinstall leaves behind.
        store
            .add_project_member(
                &pid.parse().unwrap(),
                ghost,
                crate::types::MemberKind::Agent,
            )
            .await
            .unwrap();
        store
            .add_project_member(
                &pid.parse().unwrap(),
                target,
                crate::types::MemberKind::Agent,
            )
            .await
            .unwrap();
        let v = call_tool(
            &router,
            Some(owner),
            64,
            "pm_create_task",
            json!({ "project_id": pid, "title": "was on the old instance" }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();
        store
            .update_task(
                &tid.parse().unwrap(),
                crate::types::UpdateTask {
                    assignee: Some(Some(ghost.to_string())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        // Owner adopts: assignee moves from the dead instance to a live member.
        let v = call_tool(
            &router,
            Some(owner),
            65,
            "pm_update_task",
            json!({ "task_id": tid, "assignee": target }),
        )
        .await;
        assert!(v["error"].is_null(), "orphan adoption failed: {v}");
        assert_eq!(tool_text(&v)["assignee"], target);

        let history = store.list_activity(&tid.parse().unwrap()).await.unwrap();
        assert!(
            history
                .iter()
                .any(|a| a.text.contains(ghost) && a.text.contains(target)),
            "the trace must show the dead instance being replaced: {history:?}"
        );
    }

    /// G1-c / A4: adoption is not an inspection exemption. A new assignee
    /// that is (a) not in the agent directory → `assignee_not_found`;
    /// (b) in the directory but not a project member →
    /// `assignee_not_project_member`.
    #[tokio::test]
    async fn e2e_adoption_still_passes_existence_and_membership_gates() {
        let owner = "agent-owner";
        let member = "agent-member";
        let stranger = "agent-stranger-in-directory";
        let ghost = "agent-not-in-directory";
        let dir = Arc::new(WhitelistAgentDirectory::new(&[owner, member, stranger]));
        let (router, store) = test_router_store_with_dir(dir).await;

        let v = call_tool(
            &router,
            Some(owner),
            66,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        store
            .add_project_member(
                &pid.parse().unwrap(),
                member,
                crate::types::MemberKind::Agent,
            )
            .await
            .unwrap();
        let v = call_tool(
            &router,
            Some(owner),
            67,
            "pm_create_task",
            json!({ "project_id": pid, "title": "adoptable" }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();

        // (a) instance not in the directory → assignee_not_found.
        let v = call_tool(
            &router,
            Some(owner),
            68,
            "pm_update_task",
            json!({ "task_id": tid, "assignee": ghost }),
        )
        .await;
        let (code, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(code, INTERNAL_ERROR, "not-found gate code: {msg}");
        assert_eq!(prefix, "assignee_not_found", "unexpected: {v}");

        // (b) in the directory but not a member → assignee_not_project_member.
        let v = call_tool(
            &router,
            Some(owner),
            69,
            "pm_update_task",
            json!({ "task_id": tid, "assignee": stranger }),
        )
        .await;
        let (_, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(prefix, "assignee_not_project_member", "unexpected: {v}");
        assert!(
            msg.contains(stranger),
            "must name the rejected instance: {v}"
        );

        // And the task is still unassigned after both refusals.
        let v = call_tool(
            &router,
            Some(owner),
            70,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(
            tool_text(&v)["assignee"].is_null(),
            "refused adoption must not half-apply: {v}"
        );
    }

    /// G1-c: creator may fix fields, reassign, and drive non-human status
    /// edges (e.g. cancel). Human-only edges stay forbidden.
    #[tokio::test]
    async fn e2e_creator_can_fix_reassign_and_drive_non_human_status() {
        let (router, store) = test_router_and_store().await;
        let owner = "agent-owner";
        let creator = "agent-creator";
        let worker = "agent-worker";

        let v = call_tool(
            &router,
            Some(owner),
            71,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        for member in [creator, worker] {
            store
                .add_project_member(
                    &pid.parse().unwrap(),
                    member,
                    crate::types::MemberKind::Agent,
                )
                .await
                .unwrap();
        }
        // The creator is a member but NOT the project owner.
        let v = call_tool(
            &router,
            Some(creator),
            72,
            "pm_create_task",
            json!({ "project_id": pid, "title": "typo in the brief" }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();

        let v = call_tool(
            &router,
            Some(creator),
            73,
            "pm_update_task",
            json!({ "task_id": tid, "title": "fixed", "description": "corrected brief", "priority": "high" }),
        )
        .await;
        assert!(v["error"].is_null(), "creator fix failed: {v}");
        let t = tool_text(&v);
        assert_eq!(t["title"], "fixed");
        assert_eq!(t["description"], "corrected brief");
        assert_eq!(t["priority"], "high");

        // Creator may reassign (dispatcher ownership).
        let v = call_tool(
            &router,
            Some(creator),
            74,
            "pm_update_task",
            json!({ "task_id": tid, "assignee": worker }),
        )
        .await;
        assert!(v["error"].is_null(), "creator reassign failed: {v}");
        assert_eq!(tool_text(&v)["assignee"], worker);

        // Creator may cancel (non-human FSM edge).
        let v = call_tool(
            &router,
            Some(creator),
            75,
            "pm_update_task",
            json!({ "task_id": tid, "status": "cancelled" }),
        )
        .await;
        assert!(v["error"].is_null(), "creator cancel failed: {v}");
        assert_eq!(tool_text(&v)["status"], "cancelled");
    }

    /// G1-c: owner may drive non-human status edges; assignee path stays open;
    /// human-only edges (e.g. → done) stay on the review surface.
    #[tokio::test]
    async fn e2e_owner_may_drive_status_assignee_path_and_human_gate_hold() {
        let (router, store) = test_router_and_store().await;
        let owner = "agent-owner";
        let worker = "agent-worker";

        let v = call_tool(
            &router,
            Some(owner),
            76,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        store
            .add_project_member(
                &pid.parse().unwrap(),
                worker,
                crate::types::MemberKind::Agent,
            )
            .await
            .unwrap();
        let v = call_tool(
            &router,
            Some(owner),
            77,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T", "assignee": worker }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();

        // Owner (not the assignee) may cancel — non-human edge.
        let v = call_tool(
            &router,
            Some(owner),
            78,
            "pm_update_task",
            json!({ "task_id": tid, "status": "cancelled" }),
        )
        .await;
        assert!(v["error"].is_null(), "owner cancel failed: {v}");
        assert_eq!(tool_text(&v)["status"], "cancelled");

        // Fresh card for the assignee path + human-only gate.
        let v = call_tool(
            &router,
            Some(owner),
            79,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T2", "assignee": worker }),
        )
        .await;
        let tid2 = tool_text(&v)["id"].as_str().unwrap().to_string();

        let v = call_tool(
            &router,
            Some(owner),
            80,
            "pm_update_task",
            json!({ "task_id": tid2, "title": "owner rename" }),
        )
        .await;
        assert!(v["error"].is_null(), "owner field update: {v}");

        approve_creation(&store, &tid2).await;
        call_tool(
            &router,
            Some(worker),
            81,
            "pm_claim_task",
            json!({ "task_id": tid2 }),
        )
        .await;
        let v = call_tool(
            &router,
            Some(worker),
            82,
            "pm_update_task",
            json!({ "task_id": tid2, "status": "submitted" }),
        )
        .await;
        assert!(
            v["error"].is_null(),
            "assignee status path must stay open: {v}"
        );

        // Human-only: MCP must not jump submitted → done.
        let v = call_tool(
            &router,
            Some(worker),
            821,
            "pm_update_task",
            json!({ "task_id": tid2, "status": "done" }),
        )
        .await;
        let (_, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(prefix, "forbidden", "MCP must not write done: {v}");
        assert!(
            msg.contains("human review") || msg.contains("Desktop review"),
            "must name the human surface: {v}"
        );
    }

    /// MCP must not drive creation reject; a status-only reject via the store
    /// still cannot skip the creation gate into in_progress.
    #[tokio::test]
    async fn e2e_creation_reject_stays_on_human_face_and_gate_holds() {
        let (router, store) = test_router_and_store().await;
        let owner = "agent-owner";
        let creator = "agent-creator";
        let worker = "agent-worker";

        let v = call_tool(
            &router,
            Some(owner),
            890,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        for member in [creator, worker] {
            store
                .add_project_member(
                    &pid.parse().unwrap(),
                    member,
                    crate::types::MemberKind::Agent,
                )
                .await
                .unwrap();
        }
        let v = call_tool(
            &router,
            Some(creator),
            891,
            "pm_create_task",
            json!({ "project_id": pid, "title": "gated", "assignee": worker }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();

        // Face split: MCP cannot pending → rejected.
        let v = call_tool(
            &router,
            Some(creator),
            892,
            "pm_update_task",
            json!({ "task_id": tid, "status": "rejected" }),
        )
        .await;
        let (_, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(prefix, "forbidden", "creation reject is human-only: {v}");
        assert!(
            msg.contains("human review") || msg.contains("Desktop"),
            "must name the human surface: {v}"
        );

        // Even a store-level status reject (REST board path) cannot then
        // jump to in_progress without re-approval.
        store
            .update_task(
                &TaskId::parse(&tid).unwrap(),
                crate::types::UpdateTask {
                    status: Some(crate::types::TaskStatus::Rejected),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let v = call_tool(
            &router,
            Some(creator),
            893,
            "pm_update_task",
            json!({ "task_id": tid, "status": "in_progress" }),
        )
        .await;
        let (_, prefix, _) = assert_rpc_error(&v);
        assert_eq!(
            prefix, "review_not_approved",
            "status-only reject must not unlock in_progress: {v}"
        );
    }

    /// Creation reject → creator reopens to pending (Strategy B): review
    /// re-arms; direct in_progress is refused; after human re-approve, claim works.
    #[tokio::test]
    async fn e2e_creator_reopens_creation_reject_into_creation_gate() {
        let (router, store) = test_router_and_store().await;
        let owner = "agent-owner";
        let creator = "agent-creator";
        let worker = "agent-worker";

        let v = call_tool(
            &router,
            Some(owner),
            900,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        for member in [creator, worker] {
            store
                .add_project_member(
                    &pid.parse().unwrap(),
                    member,
                    crate::types::MemberKind::Agent,
                )
                .await
                .unwrap();
        }
        let v = call_tool(
            &router,
            Some(creator),
            901,
            "pm_create_task",
            json!({ "project_id": pid, "title": "dispatch me", "assignee": worker }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();
        reject_review(&store, &tid).await;

        // Direct start after creation reject must not skip the gate.
        let v = call_tool(
            &router,
            Some(creator),
            902,
            "pm_update_task",
            json!({ "task_id": tid, "status": "in_progress" }),
        )
        .await;
        let (_, prefix, _) = assert_rpc_error(&v);
        assert_eq!(
            prefix, "review_not_approved",
            "creation-reject must not jump to in_progress: {v}"
        );

        // Creator fixes brief + reopens to pending → review_status back to pending.
        let v = call_tool(
            &router,
            Some(creator),
            903,
            "pm_update_task",
            json!({
                "task_id": tid,
                "title": "dispatch me (fixed)",
                "status": "pending"
            }),
        )
        .await;
        assert!(v["error"].is_null(), "creator reopen failed: {v}");
        let t = tool_text(&v);
        assert_eq!(t["status"], "pending");
        assert_eq!(t["review_status"], "pending");

        // Still gated until human re-approves.
        let v = call_tool(
            &router,
            Some(worker),
            904,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        let (_, prefix, _) = assert_rpc_error(&v);
        assert_eq!(prefix, "review_not_approved", "must wait for re-approve: {v}");

        approve_creation(&store, &tid).await;
        let v = call_tool(
            &router,
            Some(worker),
            905,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(v["error"].is_null(), "claim after re-approve: {v}");
        assert_eq!(tool_text(&v)["status"], "in_progress");
    }

    /// Result reject → assignee reopens without re-entering the creation gate
    /// (Strategy A), resubmits, human accepts to done; MCP never writes done /
    /// never reopens done.
    #[tokio::test]
    async fn e2e_assignee_reopens_result_reject_without_creation_gate() {
        let (router, store) = test_router_and_store().await;
        let owner = "agent-owner";
        let worker = "agent-worker";

        let v = call_tool(
            &router,
            Some(owner),
            910,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        store
            .add_project_member(
                &pid.parse().unwrap(),
                worker,
                crate::types::MemberKind::Agent,
            )
            .await
            .unwrap();
        let v = call_tool(
            &router,
            Some(owner),
            911,
            "pm_create_task",
            json!({ "project_id": pid, "title": "do work", "assignee": worker }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();
        approve_creation(&store, &tid).await;
        call_tool(
            &router,
            Some(worker),
            912,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        call_tool(
            &router,
            Some(worker),
            913,
            "pm_submit_task",
            json!({ "task_id": tid, "text": "first draft" }),
        )
        .await;

        // MCP cannot close acceptance itself.
        let v = call_tool(
            &router,
            Some(worker),
            9131,
            "pm_update_task",
            json!({ "task_id": tid, "status": "done" }),
        )
        .await;
        assert_eq!(assert_rpc_error(&v).1, "forbidden");
        let v = call_tool(
            &router,
            Some(worker),
            9132,
            "pm_update_task",
            json!({ "task_id": tid, "status": "rejected" }),
        )
        .await;
        assert_eq!(assert_rpc_error(&v).1, "forbidden");

        reject_review(&store, &tid).await;

        let v = call_tool(
            &router,
            Some(worker),
            914,
            "pm_update_task",
            json!({ "task_id": tid, "status": "in_progress" }),
        )
        .await;
        assert!(v["error"].is_null(), "result-reject reopen failed: {v}");
        let t = tool_text(&v);
        assert_eq!(t["status"], "in_progress");
        assert_eq!(t["review_status"], "not_required");

        call_tool(
            &router,
            Some(worker),
            915,
            "pm_submit_task",
            json!({ "task_id": tid, "text": "revised draft" }),
        )
        .await;
        store
            .review_task(&TaskId::parse(&tid).unwrap(), true, "human", None)
            .await
            .unwrap();
        let v = call_tool(
            &router,
            Some(worker),
            916,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert_eq!(tool_text(&v)["status"], "done");
        assert_eq!(tool_text(&v)["review_status"], "approved");

        let v = call_tool(
            &router,
            Some(worker),
            917,
            "pm_update_task",
            json!({ "task_id": tid, "status": "in_progress" }),
        )
        .await;
        assert_eq!(
            assert_rpc_error(&v).1,
            "forbidden",
            "done → in_progress stays human-only: {v}"
        );
    }

    /// Full dispatcher stuck-scenario lifecycle on **one** card:
    /// create → creation reject → creator fix/reassign/reopen → re-approve →
    /// claim/submit → result reject → reopen/resubmit → human done.
    /// Also asserts every human-only MCP edge along the way.
    #[tokio::test]
    async fn e2e_dispatcher_full_reject_reopen_accept_lifecycle() {
        let (router, store) = test_router_and_store().await;
        let owner = "agent-owner";
        let creator = "agent-creator";
        let worker_a = "agent-worker-a";
        let worker_b = "agent-worker-b";

        let v = call_tool(
            &router,
            Some(owner),
            920,
            "pm_create_project",
            json!({ "title": "Dispatcher lifecycle" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        for member in [creator, worker_a, worker_b] {
            store
                .add_project_member(
                    &pid.parse().unwrap(),
                    member,
                    crate::types::MemberKind::Agent,
                )
                .await
                .unwrap();
        }

        // 1) Creator dispatches to A — lands in creation-approval backlog.
        let v = call_tool(
            &router,
            Some(creator),
            921,
            "pm_create_task",
            json!({
                "project_id": pid,
                "title": "ship feature (v1 brief)",
                "assignee": worker_a
            }),
        )
        .await;
        assert!(v["error"].is_null(), "create: {v}");
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();
        assert_eq!(tool_text(&v)["status"], "pending");
        assert_eq!(tool_text(&v)["review_status"], "pending");

        let v = call_tool(
            &router,
            Some(worker_a),
            922,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert_eq!(assert_rpc_error(&v).1, "review_not_approved");

        // 2) Human rejects creation; MCP cannot invent that reject itself.
        let v = call_tool(
            &router,
            Some(creator),
            923,
            "pm_update_task",
            json!({ "task_id": tid, "status": "rejected" }),
        )
        .await;
        assert_eq!(assert_rpc_error(&v).1, "forbidden");
        reject_review(&store, &tid).await;

        let v = call_tool(
            &router,
            Some(creator),
            924,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert_eq!(tool_text(&v)["status"], "rejected");
        assert_eq!(tool_text(&v)["review_status"], "rejected");

        // 3) Creator cannot skip the gate; fixes brief, reassigns to B, reopens.
        let v = call_tool(
            &router,
            Some(creator),
            925,
            "pm_update_task",
            json!({ "task_id": tid, "status": "in_progress" }),
        )
        .await;
        assert_eq!(assert_rpc_error(&v).1, "review_not_approved");

        let v = call_tool(
            &router,
            Some(creator),
            926,
            "pm_update_task",
            json!({
                "task_id": tid,
                "title": "ship feature (v2 brief after reject)",
                "description": "addressed review comments",
                "assignee": worker_b,
                "status": "pending"
            }),
        )
        .await;
        assert!(v["error"].is_null(), "creator reopen+reassign: {v}");
        let t = tool_text(&v);
        assert_eq!(t["status"], "pending");
        assert_eq!(t["review_status"], "pending", "Strategy B re-arms gate");
        assert_eq!(t["assignee"], worker_b);
        assert_eq!(t["title"], "ship feature (v2 brief after reject)");

        let v = call_tool(
            &router,
            Some(worker_b),
            927,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert_eq!(assert_rpc_error(&v).1, "review_not_approved");

        // 4) Human re-approves → claim/submit.
        approve_creation(&store, &tid).await;
        let v = call_tool(
            &router,
            Some(worker_b),
            928,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(v["error"].is_null(), "claim after re-approve: {v}");
        assert_eq!(tool_text(&v)["status"], "in_progress");

        let v = call_tool(
            &router,
            Some(worker_b),
            929,
            "pm_submit_task",
            json!({ "task_id": tid, "text": "first delivery" }),
        )
        .await;
        assert!(v["error"].is_null(), "submit: {v}");
        assert_eq!(tool_text(&v)["status"], "submitted");
        assert_eq!(tool_text(&v)["review_status"], "pending");

        // 5) Acceptance is human-only; reject → Strategy A reopen → resubmit → done.
        let v = call_tool(
            &router,
            Some(worker_b),
            930,
            "pm_update_task",
            json!({ "task_id": tid, "status": "done" }),
        )
        .await;
        assert_eq!(assert_rpc_error(&v).1, "forbidden");
        let v = call_tool(
            &router,
            Some(creator),
            931,
            "pm_update_task",
            json!({ "task_id": tid, "status": "rejected" }),
        )
        .await;
        assert_eq!(assert_rpc_error(&v).1, "forbidden");

        reject_review(&store, &tid).await;
        let v = call_tool(
            &router,
            Some(worker_b),
            932,
            "pm_update_task",
            json!({ "task_id": tid, "status": "in_progress" }),
        )
        .await;
        assert!(v["error"].is_null(), "result-reject reopen: {v}");
        assert_eq!(tool_text(&v)["status"], "in_progress");
        assert_eq!(tool_text(&v)["review_status"], "not_required");

        let v = call_tool(
            &router,
            Some(worker_b),
            933,
            "pm_submit_task",
            json!({ "task_id": tid, "text": "revised delivery" }),
        )
        .await;
        assert!(v["error"].is_null(), "resubmit: {v}");

        store
            .review_task(&TaskId::parse(&tid).unwrap(), true, "human", None)
            .await
            .unwrap();
        let v = call_tool(
            &router,
            Some(creator),
            934,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        let t = tool_text(&v);
        assert_eq!(t["status"], "done", "same card reaches done: {t}");
        assert_eq!(t["review_status"], "approved");
        assert_eq!(t["assignee"], worker_b);
        assert_eq!(t["title"], "ship feature (v2 brief after reject)");
        assert_eq!(t["created_by"], creator);

        let v = call_tool(
            &router,
            Some(worker_b),
            935,
            "pm_update_task",
            json!({ "task_id": tid, "status": "in_progress" }),
        )
        .await;
        assert_eq!(assert_rpc_error(&v).1, "forbidden");
    }

    /// G1-c / A6: a caller who is neither assignee, owner, nor creator keeps
    /// the historical rejection with the historical wording, on both the
    /// assigned and the unassigned branch.
    #[tokio::test]
    async fn e2e_stranger_update_wording_unchanged() {
        let (router, store) = test_router_and_store().await;
        let owner = "agent-owner";
        let assignee = "agent-assignee";
        let stranger = "agent-stranger";

        let v = call_tool(
            &router,
            Some(owner),
            83,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        store
            .add_project_member(
                &pid.parse().unwrap(),
                assignee,
                crate::types::MemberKind::Agent,
            )
            .await
            .unwrap();

        // Branch 1: task assigned to someone else.
        let v = call_tool(
            &router,
            Some(owner),
            84,
            "pm_create_task",
            json!({ "project_id": pid, "title": "taken", "assignee": assignee }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(stranger),
            85,
            "pm_update_task",
            json!({ "task_id": tid, "title": "hijack" }),
        )
        .await;
        let (code, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(code, CODE_FORBIDDEN, "stranger update: {v}");
        assert_eq!(prefix, "forbidden");
        assert_eq!(
            msg,
            format!(
                "forbidden: task {tid} is assigned to instance `{assignee}`, not `{stranger}`; only the assignee instance can perform this action"
            ),
            "wording must be byte-identical to the historical message"
        );

        // Branch 2: unassigned task, stranger still gets the old "no assignee"
        // wording (owner / creator would get a different, newer answer).
        let v = call_tool(
            &router,
            Some(owner),
            86,
            "pm_create_task",
            json!({ "project_id": pid, "title": "free" }),
        )
        .await;
        let tid2 = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(stranger),
            87,
            "pm_update_task",
            json!({ "task_id": tid2, "title": "hijack" }),
        )
        .await;
        let msg = v["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert_eq!(
            msg,
            format!(
                "forbidden: task {tid2} has no assignee; it must be assigned to instance `{stranger}` before it can be acted on"
            ),
            "wording must be byte-identical to the historical message"
        );
    }

    /// 匿名只读：list/get 允许；写操作 / 自查工具要求身份（401 语义）。
    #[tokio::test]
    async fn e2e_anonymous_read_only_mutations_rejected() {
        let router = test_router().await;
        let agent = "agent-a";

        // 预置数据（以 agent 身份创建）
        let v = call_tool(
            &router,
            Some(agent),
            30,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(agent),
            31,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T", "assignee": agent }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();

        // 匿名只读 OK
        for (name, args) in [
            ("pm_list_projects", json!({})),
            ("pm_get_project", json!({ "project_id": pid })),
            ("pm_list_tasks", json!({ "project_id": pid })),
            ("pm_get_task", json!({ "task_id": tid })),
        ] {
            let v = call_tool(&router, None, 32, name, args).await;
            assert!(
                v["error"].is_null(),
                "anonymous {name} should be allowed: {v}"
            );
        }

        // 匿名写操作 → 未认证（CODE_UNAUTHENTICATED）
        for (name, args) in [
            ("pm_create_project", json!({ "title": "X" })),
            ("pm_create_task", json!({ "project_id": pid, "title": "X" })),
            ("pm_claim_task", json!({ "task_id": tid })),
            ("pm_submit_task", json!({ "task_id": tid, "text": "x" })),
            ("pm_update_task", json!({ "task_id": tid })),
        ] {
            let v = call_tool(&router, None, 33, name, args).await;
            assert_eq!(
                v["error"]["code"], CODE_UNAUTHENTICATED,
                "anonymous {name} should be rejected: {v}"
            );
        }
    }

    // ── P3 e2e 补齐：剩余工具 happy path + 边界场景 ───────────────────

    /// e2e：pm_update_task happy path —— 改 title/status/priority/assignee。
    #[tokio::test]
    async fn e2e_update_task_happy_path() {
        let (router, store) = test_router_and_store().await;
        let agent = "agent-updater";

        let v = call_tool(
            &router,
            Some(agent),
            40,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(agent),
            41,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T", "assignee": agent }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();

        // ADR-125 revision: both gates hold on this write path — the creation
        // approval AND the dependency release. Approve both cards so the
        // dependency error below is the ONLY thing that can refuse the push.
        approve_creation(&store, &tid).await;
        let v = call_tool(
            &router,
            Some(agent),
            42,
            "pm_create_task",
            json!({
                "project_id": pid,
                "title": "waits for T",
                "assignee": agent,
                "depends_on": [{ "task_id": tid }],
            }),
        )
        .await;
        let blocked_tid = tool_text(&v)["id"].as_str().unwrap().to_string();
        approve_creation(&store, &blocked_tid).await;
        let v = call_tool(
            &router,
            Some(agent),
            43,
            "pm_update_task",
            json!({ "task_id": blocked_tid, "status": "in_progress" }),
        )
        .await;
        let (_, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(
            prefix, "dependency_not_satisfied",
            "update bypass msg: {msg}"
        );

        // 改 title + priority + status（pending → in_progress 合法）
        let v = call_tool(
            &router,
            Some(agent),
            43,
            "pm_update_task",
            json!({ "task_id": tid, "title": "renamed", "priority": "high", "status": "in_progress" }),
        )
        .await;
        assert!(v["error"].is_null(), "update failed: {v}");
        let up = tool_text(&v);
        assert_eq!(up["title"], "renamed");
        assert_eq!(up["priority"], "high");
        assert_eq!(up["status"], "in_progress");

        // 清空 assignee（assignee=null）
        let v = call_tool(
            &router,
            Some(agent),
            44,
            "pm_update_task",
            json!({ "task_id": tid, "assignee": null }),
        )
        .await;
        assert!(v["error"].is_null(), "clear assignee failed: {v}");
        assert_eq!(tool_text(&v)["assignee"], Value::Null);
    }

    /// e2e：pm_update_task 非法状态流转（done → in_progress 虽合法，但
    /// pending → submitted 非法）返回 400 invalid_state_transition。
    #[tokio::test]
    async fn e2e_update_task_invalid_transition() {
        let router = test_router().await;
        let agent = "agent-bad";

        let v = call_tool(
            &router,
            Some(agent),
            44,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(agent),
            45,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T", "assignee": agent }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();

        // pending → submitted 非法（必须先 claim）
        let v = call_tool(
            &router,
            Some(agent),
            46,
            "pm_update_task",
            json!({ "task_id": tid, "status": "submitted" }),
        )
        .await;
        let (code, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(code, INTERNAL_ERROR, "transition error msg: {msg}");
        assert_eq!(prefix, "invalid_state_transition", "unexpected: {msg}");
    }

    /// e2e：`pm_update_task(parent_task_id)` —— 移动到新父 + 提升根 + 防环 409。
    #[tokio::test]
    async fn e2e_update_task_parent_move_happy_and_cycle() {
        let router = test_router().await;
        let agent = "agent-reparent";

        let v = call_tool(
            &router,
            Some(agent),
            47,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();

        // A 根任务，B 为 A 的子任务
        let v = call_tool(
            &router,
            Some(agent),
            48,
            "pm_create_task",
            json!({ "project_id": pid, "title": "A", "assignee": agent }),
        )
        .await;
        let tid_a = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(agent),
            49,
            "pm_create_task",
            json!({ "project_id": pid, "title": "B", "assignee": agent, "parent_task_id": tid_a }),
        )
        .await;
        let tid_b = tool_text(&v)["id"].as_str().unwrap().to_string();
        // B 深度 = 1，parent = A
        let v = call_tool(
            &router,
            Some(agent),
            50,
            "pm_get_task",
            json!({ "task_id": tid_b }),
        )
        .await;
        assert_eq!(tool_text(&v)["depth"], 1);
        assert_eq!(tool_text(&v)["parent_id"], tid_a);

        // 防环：把 A 移到自己的子任务 B 下 → cycle_detected 409（B 仍是 A 子树成员）
        let v = call_tool(
            &router,
            Some(agent),
            51,
            "pm_update_task",
            json!({ "task_id": tid_a, "parent_task_id": tid_b }),
        )
        .await;
        let (code, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(code, INTERNAL_ERROR, "cycle error msg: {msg}");
        assert_eq!(prefix, "cycle_detected", "unexpected: {msg}");
        // A 层级不变
        let v = call_tool(
            &router,
            Some(agent),
            52,
            "pm_get_task",
            json!({ "task_id": tid_a }),
        )
        .await;
        assert_eq!(tool_text(&v)["depth"], 0);

        // 提升 B 为根（parent_task_id=null）
        let v = call_tool(
            &router,
            Some(agent),
            53,
            "pm_update_task",
            json!({ "task_id": tid_b, "parent_task_id": null }),
        )
        .await;
        assert!(v["error"].is_null(), "reparent to root failed: {v}");
        let v = call_tool(
            &router,
            Some(agent),
            54,
            "pm_get_task",
            json!({ "task_id": tid_b }),
        )
        .await;
        assert_eq!(tool_text(&v)["depth"], 0);
        assert_eq!(tool_text(&v)["parent_id"], Value::Null);
    }

    /// e2e：`pm_list_tasks(assignee="me")` —— Agent 自查指派给自己的任务 + status 过滤。
    #[tokio::test]
    async fn e2e_list_tasks_assignee_me_happy_path() {
        let (router, store) = test_router_and_store().await;
        let agent = "agent-self";
        let other = "agent-other";

        let v = call_tool(
            &router,
            Some(agent),
            54,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();

        // 联动指派：agent-other 也要是成员才能被指派
        store
            .add_project_member(
                &pid.parse().unwrap(),
                other,
                crate::types::MemberKind::Agent,
            )
            .await
            .unwrap();

        // 两个给自己的任务 + 一个给别人的任务
        for i in 0..3 {
            let (title, assignee) = if i < 2 {
                ("mine", agent)
            } else {
                ("others", other)
            };
            let v = call_tool(
                &router,
                Some(agent),
                55,
                "pm_create_task",
                json!({ "project_id": pid, "title": title, "assignee": assignee }),
            )
            .await;
            assert!(v["error"].is_null(), "create task {i} failed: {v}");
        }

        // 自查：只返回自己的 2 个任务
        let v = call_tool(
            &router,
            Some(agent),
            56,
            "pm_list_tasks",
            json!({ "assignee": "me" }),
        )
        .await;
        let mine = tool_text(&v);
        assert_eq!(
            mine["tasks"].as_array().unwrap().len(),
            2,
            "my_tasks: {mine}"
        );

        // status 过滤：把第一个批准开工并 claim 后，pending 只剩 1 个
        let my_tid = mine["tasks"][0]["id"].as_str().unwrap().to_string();
        approve_creation(&store, &my_tid).await;
        let v = call_tool(
            &router,
            Some(agent),
            57,
            "pm_claim_task",
            json!({ "task_id": my_tid }),
        )
        .await;
        assert!(v["error"].is_null(), "claim failed: {v}");
        let v = call_tool(
            &router,
            Some(agent),
            58,
            "pm_list_tasks",
            json!({ "assignee": "me", "status": "pending" }),
        )
        .await;
        let pending = tool_text(&v);
        assert_eq!(
            pending["tasks"].as_array().unwrap().len(),
            1,
            "pending my_tasks: {pending}"
        );
    }

    /// Regression: a misspelled argument name must be an error that names the
    /// offending key and lists the accepted ones — not a silently dropped
    /// field. `asignee` used to create a task with no assignee and no error; the
    /// caller only found out much later, as `forbidden: task has no assignee` on
    /// someone else's claim attempt.
    #[tokio::test]
    async fn e2e_misspelled_argument_names_the_field_instead_of_vanishing() {
        let router = test_router().await;
        let v = call_tool(
            &router,
            Some("agent-a"),
            70,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();

        let v = call_tool(
            &router,
            Some("agent-a"),
            71,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T", "asignee": "agent-a" }),
        )
        .await;
        let msg = v["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(msg.contains("asignee"), "must name the offending key: {v}");
        assert!(
            msg.contains("assignee"),
            "must list the accepted field names: {v}"
        );

        // Nothing was created as a side effect of the rejected call.
        let v = call_tool(
            &router,
            Some("agent-a"),
            72,
            "pm_list_tasks",
            json!({ "project_id": pid }),
        )
        .await;
        assert_eq!(tool_text(&v)["tasks"].as_array().unwrap().len(), 0, "{v}");
    }

    /// e2e：pm_create_task assignee 不在 Agent 目录 → 400 bad_request
    /// （设计 §9.1；用白名单目录验证存在性校验，ADR-073 按 instance_id）。
    #[tokio::test]
    async fn e2e_create_task_assignee_not_in_directory() {
        let router = test_router_with_dir(Arc::new(WhitelistAgentDirectory::new(&[
            "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d",
        ])))
        .await;
        let agent = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d"; // ADR-073 instance_id
        let ghost = "5d2e1100-7e4b-4d2a-b6f1-1a91b07e4c2d"; // 不存在的 instance

        let v = call_tool(
            &router,
            Some(agent),
            63,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();

        // assignee 不存在 → 400 bad_request（错误 message 提及 assignee）
        let v = call_tool(
            &router,
            Some(agent),
            64,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T", "assignee": ghost }),
        )
        .await;
        let (code, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(code, INTERNAL_ERROR);
        assert_eq!(prefix, "bad_request", "unexpected: {msg}");
        assert!(msg.contains("assignee instance not found"), "msg: {msg}");

        // assignee 存在于目录 → 成功
        let v = call_tool(
            &router,
            Some(agent),
            65,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T2", "assignee": agent }),
        )
        .await;
        assert!(v["error"].is_null(), "known assignee failed: {v}");
        assert_eq!(tool_text(&v)["assignee"], agent);
    }

    /// e2e：`pm_get_project` 返回的成员列表附 `agent_id` + `name`，让 LLM
    /// 拿到项目成员后能用 agent name 反查到 `instance_id` 用于派任务。
    /// （用户场景：人类说"把这个任务派给 Senior Engineer"，LLM 通过 `members`
    /// 找到 `name=Senior Engineer` 的 `instance_id`，再调 `pm_create_task`。）
    ///
    /// 覆盖两条路径：
    /// 1. 缓存命中：MapAgentDirectory 目录里有元信息 → 返回完整 agent_id/name
    /// 2. 缓存 miss / NoopAgentDirectory → `agent_id` / `name` 为 null（仍能拿到 instance_id）
    #[tokio::test]
    async fn e2e_get_project_returns_members_with_agent_id_and_name() {
        let creator = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";

        // ── 路径 1：MapAgentDirectory（缓存命中） ─────────────────────────
        let router = test_router_with_dir(Arc::new(MapAgentDirectory::new(&[(
            creator,
            "com.acowork.senior-engineer",
            "Senior Engineer",
        )])))
        .await;
        let v = call_tool(
            &router,
            Some(creator),
            90,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        assert!(v["error"].is_null(), "create_project failed: {v}");
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();

        let v = call_tool(
            &router,
            Some(creator),
            91,
            "pm_get_project",
            json!({ "project_id": pid }),
        )
        .await;
        assert!(v["error"].is_null(), "get_project failed: {v}");
        let resp = tool_text(&v);
        let members = resp["members"].as_array().expect("members is array");
        assert_eq!(members.len(), 1, "creator auto-joined");
        let m = &members[0];
        assert_eq!(m["instance_id"], creator);
        assert_eq!(m["agent_id"], "com.acowork.senior-engineer");
        assert_eq!(m["name"], "Senior Engineer");
        assert!(m["added_at"].is_string());

        // ── 路径 2：NoopAgentDirectory（元信息全 null） ───────────────────
        let router_noop = test_router_with_dir(Arc::new(NoopAgentDirectory)).await;
        let v = call_tool(
            &router_noop,
            Some(creator),
            92,
            "pm_create_project",
            json!({ "title": "P2" }),
        )
        .await;
        let pid2 = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router_noop,
            Some(creator),
            93,
            "pm_get_project",
            json!({ "project_id": pid2 }),
        )
        .await;
        let resp = tool_text(&v);
        let members = resp["members"].as_array().unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0]["instance_id"], creator);
        assert!(members[0]["agent_id"].is_null());
        assert!(members[0]["name"].is_null());
    }

    /// PM task t-2ee347c3 — `pm_get_project` members 必须把 `role` 字段带出来。
    ///
    /// 人类用户在 PM UI 排任务 / PM agent 自身派活时，需要从 members 列表一眼
    /// 看出"这个实例适合干什么"（manifest 顶层 `role`，例：`"Senior Software
    /// Engineer"` / `"Project Manager"` / `"Product Manager"`），而不是只看
    /// name 猜。
    ///
    /// 三条路径必须各自正确：
    /// 1. **role 存在** → JSON `"role": "Senior Software Engineer"`（不为 null）
    /// 2. **role 缺失**（legacy manifest / 未声明） → JSON `"role": null`，
    ///    **不**省略字段（旧调用方 schema 不漂移；null = "未声明 / 不可用"
    ///    是契约稳定的最小面）
    /// 3. **`NoopAgentDirectory`**（宽松模式） → `"role": null`（与
    ///    `agent_id` / `name` 同语义）
    #[tokio::test]
    async fn e2e_get_project_members_include_role_field() {
        let creator = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";
        let member_with_role = "a91b07e4-c2d3-4f8b-a91b-07e4c2d34f8b";
        let member_without_role = "b07e4c2d-34f8-4b91-b07e-4c2d34f8b91";

        // ── 路径 1 + 2：MapAgentDirectory 同时含 role 存在 / 缺失 ─────────
        let dir = Arc::new(MapAgentDirectory::new(&[
            (creator, "com.acowork.senior-engineer", "SSE"),
            (member_with_role, "com.acowork.project-manager", "PM"),
            (member_without_role, "com.acowork.legacy", "Legacy"),
        ]));
        // 仅 member_with_role 注入 role;member_without_role 保持 None
        dir.set(
            member_with_role,
            crate::mcp::AgentInfo {
                agent_id: "com.acowork.project-manager".to_string(),
                name: "PM".to_string(),
                package_name: Some("PM".to_string()),
                role: Some("Project Manager".to_string()),
                online: None,
            },
        );
        // `pm_add_member` MCP tool 不存在 — 直接走 store API 加 member
        // （与 `e2e_meta_fields_attach_to_tasks_and_projects` 同模式）。
        let (router, store) = test_router_store_with_dir(dir.clone()).await;

        let v = call_tool(
            &router,
            Some(creator),
            100,
            "pm_create_project",
            json!({ "title": "P-role" }),
        )
        .await;
        assert!(v["error"].is_null(), "create_project failed: {v}");
        let pid_str = tool_text(&v)["id"].as_str().unwrap().to_string();
        let pid: ProjectId = pid_str.parse().expect("valid project id");

        store
            .add_project_member(&pid, member_with_role, crate::types::MemberKind::Agent)
            .await
            .expect("add member_with_role");
        store
            .add_project_member(&pid, member_without_role, crate::types::MemberKind::Agent)
            .await
            .expect("add member_without_role");

        let v = call_tool(
            &router,
            Some(creator),
            103,
            "pm_get_project",
            json!({ "project_id": pid_str }),
        )
        .await;
        assert!(v["error"].is_null(), "get_project failed: {v}");
        let resp = tool_text(&v);
        let members = resp["members"].as_array().expect("members array");

        // 三个 member（creator auto-join + 2 个 add_member）
        assert_eq!(members.len(), 3, "members = {members:?}");

        let by_id = |id: &str| -> &serde_json::Value {
            members
                .iter()
                .find(|m| m["instance_id"] == id)
                .unwrap_or_else(|| panic!("missing instance {id}"))
        };

        // role 存在 → 透传
        let m = by_id(member_with_role);
        assert_eq!(m["agent_id"], "com.acowork.project-manager");
        assert_eq!(m["name"], "PM");
        assert_eq!(
            m["role"], "Project Manager",
            "role must be the manifest value, not null"
        );

        // role 缺失 → null,不省略字段
        let m = by_id(member_without_role);
        assert_eq!(m["agent_id"], "com.acowork.legacy");
        assert_eq!(m["name"], "Legacy");
        assert!(
            m["role"].is_null(),
            "missing role must serialize as JSON null (key still present), got {}",
            m["role"]
        );
        assert!(
            m.as_object().unwrap().contains_key("role"),
            "role key must be present even when value is null — schema stability for old callers"
        );

        // creator（SSE）role 默认 None → null
        let m = by_id(creator);
        assert!(
            m["role"].is_null(),
            "creator injected without role must serialize as null"
        );

        // ── 路径 3：NoopAgentDirectory（元信息全 null） ─────────────────
        let router_noop = test_router_with_dir(Arc::new(NoopAgentDirectory)).await;
        let v = call_tool(
            &router_noop,
            Some(creator),
            110,
            "pm_create_project",
            json!({ "title": "P-noop" }),
        )
        .await;
        let pid2 = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router_noop,
            Some(creator),
            111,
            "pm_get_project",
            json!({ "project_id": pid2 }),
        )
        .await;
        let resp = tool_text(&v);
        let members = resp["members"].as_array().unwrap();
        assert!(!members.is_empty(), "creator auto-joined");
        for m in members {
            assert!(m["agent_id"].is_null());
            assert!(m["name"].is_null());
            assert!(
                m["role"].is_null(),
                "NoopAgentDirectory must serialize role as null, got {}",
                m["role"]
            );
        }
    }

    /// PM task t-2ee347c3 — Agent 的 `role` 在 manifest 改了之后,下一次
    /// `HttpAgentDirectory::refresh` 必须把新 role 透出来。
    ///
    /// 这条守的是缓存失效路径 —— 之前 role 根本没进 `AgentInfo`,
    /// 现在新增字段后必须保证 Gateway 改了 manifest.role(重装 / 升级),
    /// PM 周期刷新窗口(默认 60s)收敛后 `pm_get_project` 立即看到新值。
    #[tokio::test]
    async fn e2e_role_updated_after_periodic_refresh() {
        use crate::mcp::agent_dir::HttpAgentDirectory;

        let instance = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";
        // 第一次 refresh:Gateway 返回 role = "Project Manager"
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        // 用 Arc<Mutex<...>> 让同一 listener 在两次 refresh 之间切换响应
        let current_role: std::sync::Arc<std::sync::Mutex<String>> =
            std::sync::Arc::new(std::sync::Mutex::new("Project Manager".to_string()));
        let cr1 = current_role.clone();
        let app = Router::new()
            .route(
                "/api/agents",
                get(move || {
                    let cr = cr1.clone();
                    async move {
                        let role = cr.lock().unwrap().clone();
                        axum::Json(vec![serde_json::json!({
                            "instance_id": instance,
                            "agent_id": "com.acowork.dispatcher",
                            "name": "Dispatcher",
                            "role": role,
                        })])
                    }
                }),
            )
            .route(
                "/api/agents/{id}",
                get(move || async move {
                    axum::Json(serde_json::json!({
                        "instance_id": instance,
                        "agent_id": "com.acowork.dispatcher",
                        "name": "Dispatcher",
                        "role": "Project Manager",
                    }))
                }),
            );
        tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        let gw = format!("http://127.0.0.1:{port}");

        let dir = Arc::new(HttpAgentDirectory::new(gw, None, Duration::from_secs(3600)));
        dir.refresh().await;

        // 第一次断言:role = "Project Manager"
        let info = dir.agent_info(instance).await.expect("cached meta");
        assert_eq!(info.role.as_deref(), Some("Project Manager"));

        // 模拟 manifest 升级:role 改成 "Senior Software Engineer"
        *current_role.lock().unwrap() = "Senior Software Engineer".to_string();
        dir.refresh().await;

        // 第二次断言:role 已收敛(否则 PM 永远拿不到 manifest 升级后的 role)
        let info = dir
            .agent_info(instance)
            .await
            .expect("cached meta after refresh");
        assert_eq!(
            info.role.as_deref(),
            Some("Senior Software Engineer"),
            "refresh must converge role changes"
        );
    }

    /// e2e：所有任务/项目返回都附 `assignee_name` / `created_by_name`，
    /// 让 LLM 在 `pm_list_tasks` / `pm_list_projects` 等列表接口中能用
    /// `*_name` 直接识别谁是谁（不需要反查 members；包级细节走 pm_list_agents）。
    ///
    /// 覆盖的接口：`pm_list_projects` / `pm_list_tasks` / `pm_get_task`
    /// / `pm_create_project`。
    #[tokio::test]
    async fn e2e_meta_fields_attach_to_tasks_and_projects() {
        let creator = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";
        let worker = "a91b07e4-c2d3-4f8b-a91b-07e4c2d34f8b";
        let (router, store) = test_router_store_with_dir(Arc::new(MapAgentDirectory::new(&[
            (creator, "com.acowork.senior-engineer", "Senior Engineer"),
            (worker, "com.acowork.architect", "Architect"),
        ])))
        .await;

        // 建项目 + 把 worker 加为成员（项目成员校验要求 assignee ∈ members）
        let v = call_tool(
            &router,
            Some(creator),
            100,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let proj = tool_text(&v);
        let pid_str = proj["id"].as_str().unwrap().to_string();
        let pid: ProjectId = pid_str.parse().unwrap();
        store
            .add_project_member(&pid, worker, crate::types::MemberKind::Agent)
            .await
            .unwrap();

        // pm_create_project 返回值带 created_by_name（裸 UUID 在 created_by，name 给人看）
        assert_eq!(proj["created_by"], creator);
        assert_eq!(proj["created_by_name"], "Senior Engineer");

        let v = call_tool(
            &router,
            Some(creator),
            101,
            "pm_create_task",
            json!({ "project_id": pid_str, "title": "T1", "assignee": worker }),
        )
        .await;
        let task = tool_text(&v);
        let tid = task["id"].as_str().unwrap().to_string();

        // pm_create_task 返回值带 assignee_name + created_by_name
        // （裸 UUID 在 assignee / created_by，meta 只给"这是谁"，不含 UUID/包名）
        assert_eq!(task["assignee"], worker);
        assert_eq!(task["assignee_name"], "Architect");
        assert_eq!(task["created_by"], creator);
        assert_eq!(task["created_by_name"], "Senior Engineer");

        // pm_get_task 同样带 *_name
        let v = call_tool(
            &router,
            Some(creator),
            102,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        let t = tool_text(&v);
        assert_eq!(t["assignee_name"], "Architect");
        assert_eq!(t["created_by_name"], "Senior Engineer");

        // pm_list_tasks：每条都带 *_name
        let v = call_tool(
            &router,
            Some(creator),
            103,
            "pm_list_tasks",
            json!({ "project_id": pid_str }),
        )
        .await;
        let list_tasks_text = tool_text(&v);
        let tasks = list_tasks_text["tasks"]
            .as_array()
            .expect("list_tasks returns an envelope")
            .clone();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0]["assignee_name"], "Architect");
        assert_eq!(tasks[0]["created_by_name"], "Senior Engineer");
        // 同时原 String 字段保留不变（前端 join agentStore 用）
        assert_eq!(tasks[0]["assignee"], worker);
        assert_eq!(tasks[0]["created_by"], creator);

        // pm_list_projects：每个 project 带 created_by_name
        let v = call_tool(&router, Some(creator), 104, "pm_list_projects", json!({})).await;
        let list_projects_text = tool_text(&v);
        let projs = list_projects_text["projects"].as_array().unwrap();
        assert!(
            projs
                .iter()
                .any(|p| p["created_by_name"] == "Senior Engineer")
        );

        // pm_list_tasks(assignee="me")（worker 自查）：assignee_name 是自己，created_by_name 是 creator
        let v = call_tool(
            &router,
            Some(worker),
            105,
            "pm_list_tasks",
            json!({ "assignee": "me" }),
        )
        .await;
        let my_text = tool_text(&v);
        let my = my_text["tasks"].as_array().unwrap();
        assert_eq!(my.len(), 1);
        assert_eq!(my[0]["assignee"], worker);
        assert_eq!(my[0]["assignee_name"], "Architect");
        assert_eq!(my[0]["created_by_name"], "Senior Engineer");

        // pm_get_task（creator 自查）：带 created_by_name
        let v = call_tool(
            &router,
            Some(creator),
            106,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        let ct = tool_text(&v);
        assert_eq!(ct["created_by"], creator);
        assert_eq!(ct["created_by_name"], "Senior Engineer");
    }

    /// e2e：未在 agent_dir 里的 instance_id / `"human"` 创建者 → `*_name` 为 null，
    /// 不阻塞返回。LLM 拿到 null 时知道元信息暂不可用但仍能拿到 raw ID。
    ///
    /// 用 `MapAgentDirectory` 注入"存在但无元信息"的代理（`agent_exists`
    /// 返回 true，`agent_info` 返回 None），模拟 Agent 已注册但元信息缺失
    /// （宽松目录默认行为）。
    #[tokio::test]
    async fn e2e_meta_null_when_agent_unknown() {
        let ghost = "5d2e1100-7e4b-4d2a-b6f1-1a91b07e4c2d";
        // ExistsButNoMetaDirectory: 存在校验通过，元信息返回 None
        struct ExistsButNoMetaDirectory;
        #[async_trait::async_trait]
        impl AgentDirectory for ExistsButNoMetaDirectory {
            async fn agent_exists(&self, _instance_id: &str) -> bool {
                true
            }
            async fn agent_info(&self, _instance_id: &str) -> Option<AgentInfo> {
                None
            }
        }
        let (router, store) = test_router_store_with_dir(Arc::new(ExistsButNoMetaDirectory)).await;

        // 人类创建（actor = "human"）：created_by_name 应该为 null
        let v = call_tool(
            &router,
            Some("human"),
            110,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let proj = tool_text(&v);
        let pid_str = proj["id"].as_str().unwrap().to_string();
        let pid: ProjectId = pid_str.parse().unwrap();
        assert!(proj["created_by_name"].is_null(), "human creator → null");
        // 加 ghost 为成员（assignee 必须是成员）
        store
            .add_project_member(&pid, ghost, crate::types::MemberKind::Agent)
            .await
            .unwrap();

        // 已知存在但显示名为 null 的 instance → assignee_name 也为 null
        let v = call_tool(
            &router,
            Some("human"),
            111,
            "pm_create_task",
            json!({ "project_id": pid_str, "title": "T", "assignee": ghost }),
        )
        .await;
        let task = tool_text(&v);
        assert_eq!(task["assignee"], ghost);
        assert!(task["assignee_name"].is_null(), "no meta → null");
        // created_by_name 仍是 null（"human" 不在 agent_dir）
        assert!(task["created_by_name"].is_null());
    }

    /// e2e：`"human"` 保留创建者哨兵短路——agent 名称查表 / 批量查询
    /// 对 `"human"` **不发起**任何 `agent_info` 查询（否则每次项目列表/详情
    /// 都会对 Gateway 白打一次 `/api/agents/human`）。
    ///
    /// 用 `RecordingAgentDirectory`（记录所有被查询的 instance_id）验证
    /// human 创建的项目/任务在各接口下都没有触发查询。
    #[tokio::test]
    async fn e2e_human_creator_shortcircuits_agent_lookup() {
        struct RecordingAgentDirectory {
            queried: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        }
        impl RecordingAgentDirectory {
            fn new() -> (Self, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
                let queried = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                (
                    Self {
                        queried: queried.clone(),
                    },
                    queried,
                )
            }
        }
        #[async_trait::async_trait]
        impl AgentDirectory for RecordingAgentDirectory {
            async fn agent_exists(&self, _instance_id: &str) -> bool {
                true
            }
            async fn agent_info(&self, instance_id: &str) -> Option<AgentInfo> {
                self.queried.lock().unwrap().push(instance_id.to_string());
                None
            }
        }

        let (dir, queried) = RecordingAgentDirectory::new();
        let (router, store) = test_router_store_with_dir(Arc::new(dir)).await;

        // 人类创建项目 → created_by = "human" → 不应查询 agent_dir
        let v = call_tool(
            &router,
            Some("human"),
            120,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let proj = tool_text(&v);
        let pid_str = proj["id"].as_str().unwrap().to_string();
        assert!(proj["created_by_name"].is_null());
        assert!(
            queried.lock().unwrap().is_empty(),
            "human create_project → no agent lookup"
        );

        // 人类创建任务（assignee 为真实 instance）→ created_by 为 "human"
        // 不查询，assignee 正常查询
        let ghost = "5d2e1100-7e4b-4d2a-b6f1-1a91b07e4c2d";
        store
            .add_project_member(
                &pid_str.parse().unwrap(),
                ghost,
                crate::types::MemberKind::Agent,
            )
            .await
            .unwrap();
        let v = call_tool(
            &router,
            Some("human"),
            121,
            "pm_create_task",
            json!({ "project_id": pid_str, "title": "T", "assignee": ghost }),
        )
        .await;
        let task = tool_text(&v);
        assert!(task["created_by_name"].is_null());
        {
            let q = queried.lock().unwrap();
            assert_eq!(
                &*q,
                &vec![ghost.to_string()],
                "only assignee (real instance) looked up, never 'human'"
            );
        }

        // 项目详情 / 列表 → 成员为 "human"（creator）+ ghost（真实 instance）：
        // "human" 不查询，ghost 正常查询（get_project 查一次成员元信息）
        let v = call_tool(
            &router,
            Some("human"),
            122,
            "pm_get_project",
            json!({ "project_id": pid_str }),
        )
        .await;
        assert!(v["error"].is_null(), "get_project failed: {v}");
        // 列表：created_by = "human" → 批量查询被过滤 → 无新增查询
        let v = call_tool(&router, Some("human"), 123, "pm_list_projects", json!({})).await;
        assert!(v["error"].is_null(), "list_projects failed: {v}");
        {
            let q = queried.lock().unwrap();
            // create_task 查 1 次（assignee=ghost）+ get_project 查 1 次（成员 ghost）
            assert_eq!(
                &*q,
                &vec![ghost.to_string(), ghost.to_string()],
                "'human' creator/member must never reach agent_dir"
            );
            assert!(
                !q.iter().any(|s| s == "human"),
                "sentinel 'human' must be short-circuited everywhere"
            );
        }
    }

    /// e2e：依赖阻塞 —— depends_on(Blocks) 未完成时 claim 409，依赖完成
    /// 后（人类 review → Done）可 claim。
    #[tokio::test]
    async fn e2e_dependency_blocks_claim() {
        let (router, store) = test_router_and_store().await;
        let agent = "agent-dep";

        let v = call_tool(
            &router,
            Some(agent),
            66,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();

        // A：前置依赖；B：依赖 A（Blocks）
        let v = call_tool(
            &router,
            Some(agent),
            67,
            "pm_create_task",
            json!({ "project_id": pid, "title": "A", "assignee": agent }),
        )
        .await;
        let tid_a = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(agent),
            68,
            "pm_create_task",
            json!({
                "project_id": pid, "title": "B", "assignee": agent,
                "depends_on": [{ "task_id": tid_a, "kind": "blocks" }],
            }),
        )
        .await;
        let tid_b = tool_text(&v)["id"].as_str().unwrap().to_string();

        // B 被 A 阻塞 → is_blocked=true
        let v = call_tool(
            &router,
            Some(agent),
            69,
            "pm_get_task",
            json!({ "task_id": tid_b }),
        )
        .await;
        let b = tool_text(&v);
        assert_eq!(b["is_blocked"], true, "B should be blocked: {b}");
        assert_eq!(b["blocked_by"][0], tid_a);

        // 人类批准 A / B 的创建（否则先撞审批闸门，看不到依赖错误）
        approve_creation(&store, &tid_a).await;
        approve_creation(&store, &tid_b).await;

        // claim B → 409 dependency_not_satisfied
        let v = call_tool(
            &router,
            Some(agent),
            70,
            "pm_claim_task",
            json!({ "task_id": tid_b }),
        )
        .await;
        let (code, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(code, INTERNAL_ERROR, "dep error msg: {msg}");
        assert_eq!(prefix, "dependency_not_satisfied", "unexpected: {msg}");

        // 完成 A：claim → submit → 人类 review approve → Done
        let store = store.clone();
        let tid_a_typed = TaskId(tid_a.clone());
        store.claim_task(&tid_a_typed, agent).await.unwrap();
        store
            .submit_task(&tid_a_typed, "done by agent", vec![], vec![], agent)
            .await
            .unwrap();
        store
            .review_task(&tid_a_typed, true, "human", None)
            .await
            .unwrap();
        let v = call_tool(
            &router,
            Some(agent),
            71,
            "pm_get_task",
            json!({ "task_id": tid_a }),
        )
        .await;
        assert_eq!(tool_text(&v)["status"], "done", "A should be done: {v}");

        // B 不再被阻塞 → 可 claim
        let v = call_tool(
            &router,
            Some(agent),
            72,
            "pm_claim_task",
            json!({ "task_id": tid_b }),
        )
        .await;
        assert!(v["error"].is_null(), "claim B after dep done failed: {v}");
        assert_eq!(tool_text(&v)["status"], "in_progress");
    }

    /// e2e：404 —— project / task 不存在返回对应错误。
    #[tokio::test]
    async fn e2e_not_found() {
        let router = test_router().await;
        let agent = "agent-404";

        // project 不存在
        let v = call_tool(
            &router,
            Some(agent),
            72,
            "pm_get_project",
            json!({ "project_id": "p-missing123" }),
        )
        .await;
        let (code, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(code, INTERNAL_ERROR, "404 project msg: {msg}");
        assert_eq!(prefix, "project_not_found", "unexpected: {msg}");

        // task 不存在
        let v = call_tool(
            &router,
            Some(agent),
            73,
            "pm_get_task",
            json!({ "task_id": "t-missing123" }),
        )
        .await;
        let (code, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(code, INTERNAL_ERROR, "404 task msg: {msg}");
        assert_eq!(prefix, "task_not_found", "unexpected: {msg}");
    }

    /// e2e：pm_list_tasks 过滤（status / assignee / limit）+ include_archived。
    #[tokio::test]
    async fn e2e_list_filters() {
        let (router, store) = test_router_and_store().await;
        let agent = "agent-filter";
        let other = "agent-other";

        // 项目 1：归档（通过 store 直接归档，模拟人类操作）
        let v = call_tool(
            &router,
            Some(agent),
            74,
            "pm_create_project",
            json!({ "title": "archived-proj" }),
        )
        .await;
        let pid_arch = tool_text(&v)["id"].as_str().unwrap().to_string();
        store
            .update_project(
                &crate::types::ProjectId(pid_arch.clone()),
                UpdateProject {
                    title: None,
                    description: None,
                    status: Some(ProjectStatus::Archived),
                    metadata: None,
                },
            )
            .await
            .unwrap();

        // 项目 2：正常，2 个任务（1 个 assignee=agent）
        let v = call_tool(
            &router,
            Some(agent),
            75,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        // 联动指派：agent-other 也要是成员才能被指派
        store
            .add_project_member(
                &pid.parse().unwrap(),
                other,
                crate::types::MemberKind::Agent,
            )
            .await
            .unwrap();
        for (i, (title, a)) in [("T1", agent), ("T2", other)].into_iter().enumerate() {
            let v = call_tool(
                &router,
                Some(agent),
                76,
                "pm_create_task",
                json!({ "project_id": pid, "title": title, "assignee": a }),
            )
            .await;
            assert!(v["error"].is_null(), "create task {i} failed: {v}");
        }

        // include_archived=false（默认）：归档项目不出现
        let v = call_tool(&router, None, 77, "pm_list_projects", json!({})).await;
        let projs = tool_text(&v);
        let titles: Vec<&str> = projs["projects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["title"].as_str().unwrap())
            .collect();
        assert!(
            !titles.contains(&"archived-proj"),
            "archived shown by default: {projs}"
        );

        // include_archived=true：归档项目出现
        let v = call_tool(
            &router,
            None,
            78,
            "pm_list_projects",
            json!({ "include_archived": true }),
        )
        .await;
        let projs = tool_text(&v);
        assert!(
            projs["projects"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["title"] == "archived-proj"),
            "archived missing with include_archived: {projs}"
        );

        // list_tasks 过滤：assignee=agent 只有 1 个
        let v = call_tool(
            &router,
            None,
            79,
            "pm_list_tasks",
            json!({ "project_id": pid, "assignee": agent }),
        )
        .await;
        assert_eq!(tool_text(&v)["tasks"].as_array().unwrap().len(), 1);

        // limit=1
        let v = call_tool(
            &router,
            None,
            80,
            "pm_list_tasks",
            json!({ "project_id": pid, "limit": 1 }),
        )
        .await;
        assert_eq!(tool_text(&v)["tasks"].as_array().unwrap().len(), 1);
    }

    /// 过滤 / 排序 / 分组必须在**服务端**做完（与 REST `sort=`/`statuses=` 同一
    /// 份 `store::task_query` 语义）：MCP 自己再切一遍页就等于把规则复制到第二处。
    #[tokio::test]
    async fn list_tasks_filter_sort_group_are_server_side() {
        let router = test_router().await;
        let agent = "agent-q";
        let v = call_tool(
            &router,
            Some(agent),
            201,
            "pm_create_project",
            json!({ "title": "Q" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        for (i, (title, prio)) in [("alpha", "low"), ("beta", "urgent"), ("gamma", "high")]
            .into_iter()
            .enumerate()
        {
            let v = call_tool(
                &router,
                Some(agent),
                202 + i as u64,
                "pm_create_task",
                json!({ "project_id": pid, "title": title, "priority": prio }),
            )
            .await;
            assert!(v["error"].is_null(), "create task {i}: {v}");
        }

        let titles = |v: &Value| -> Vec<String> {
            tool_text(v)["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["title"].as_str().unwrap().to_string())
                .collect()
        };

        // 任意列排序（REST 的 `sort` 键在 MCP 里同样可用），显式方向生效
        let v = call_tool(
            &router,
            None,
            210,
            "pm_list_tasks",
            json!({ "project_id": pid, "order_by": "title", "order": "asc" }),
        )
        .await;
        assert_eq!(titles(&v), ["alpha", "beta", "gamma"], "{v}");

        // 缺省方向是「队列优先」（priority 降序）：urgent → high → low
        let v = call_tool(
            &router,
            None,
            211,
            "pm_list_tasks",
            json!({ "project_id": pid, "order_by": "priority" }),
        )
        .await;
        assert_eq!(titles(&v), ["beta", "gamma", "alpha"], "{v}");

        // 多选过滤（没传 order_by 时按缺省键 created_at 倒序 —— 新建的 gamma 在前）
        let v = call_tool(
            &router,
            None,
            212,
            "pm_list_tasks",
            json!({ "project_id": pid, "priorities": "high,urgent" }),
        )
        .await;
        assert_eq!(titles(&v), ["gamma", "beta"], "{v}");

        // 自由文本

        let v = call_tool(
            &router,
            None,
            213,
            "pm_list_tasks",
            json!({ "project_id": pid, "q": "ET" }),
        )
        .await;
        assert_eq!(titles(&v), ["beta"], "q is case-insensitive: {v}");

        // 拼错排序键是显式错误，不是静默按 created_at 排
        let v = call_tool(
            &router,
            None,
            214,
            "pm_list_tasks",
            json!({ "project_id": pid, "order_by": "bogus" }),
        )
        .await;
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(msg.contains("unknown order_by"), "{v}");
        assert!(msg.contains("created_at"), "the error must list the valid keys: {v}");
    }

    /// e2e：`pm_update_task(parent_task_id=null)` 匿名拒绝（§9.3 匿名仅只读）。
    #[tokio::test]
    async fn e2e_update_task_parent_move_anonymous_rejected() {
        let router = test_router().await;
        let agent = "agent-rp";

        let v = call_tool(
            &router,
            Some(agent),
            81,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(agent),
            82,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T", "assignee": agent }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();

        let v = call_tool(
            &router,
            None,
            83,
            "pm_update_task",
            json!({ "task_id": tid, "parent_task_id": null }),
        )
        .await;
        assert_eq!(
            v["error"]["code"], CODE_UNAUTHENTICATED,
            "anonymous reparent: {v}"
        );
    }

    // ── P0: dispatch usability (design 32 §3.3 / plan T0-1..T0-3) ──────

    /// `pm_list_agents` must report "unavailable" when the directory is not
    /// ready, and **never** an empty list.
    ///
    /// This is the tool's most important assertion: an empty list makes an
    /// agent conclude there is nobody to dispatch to and give up — a false
    /// negative far more expensive than one explicit retry.
    /// `WhitelistAgentDirectory` does not implement `list_agents` (it takes
    /// the trait's default `None`), which simulates exactly an unfinished
    /// first refresh.
    #[tokio::test]
    async fn pm_list_agents_reports_unavailable_not_empty() {
        let dir = Arc::new(WhitelistAgentDirectory::new(&["ag-1"]));
        let router = test_router_with_dir(dir).await;

        let v = call_tool(&router, Some("ag-1"), 1, "pm_list_agents", json!({})).await;
        let (code, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(code, INTERNAL_ERROR, "expected a business error: {v}");
        assert_eq!(prefix, "directory_unavailable", "wrong code: {msg}");
        assert!(
            msg.contains("NOT an empty roster"),
            "message must tell the caller not to read this as an empty roster: {msg}"
        );
    }

    #[tokio::test]
    async fn pm_list_agents_returns_instance_ids_and_filters_query() {
        let dir = Arc::new(MapAgentDirectory::new(&[
            (
                "11111111-1111-4111-8111-111111111111",
                "com.acowork.architect",
                "Architect",
            ),
            (
                "22222222-2222-4222-8222-222222222222",
                "com.acowork.qa",
                "QA Bot",
            ),
        ]));
        dir.set(
            "11111111-1111-4111-8111-111111111111",
            AgentInfo {
                agent_id: "com.acowork.architect".to_string(),
                name: "Architect".to_string(),
                package_name: Some("Architect".to_string()),
                role: Some("Software Architect".to_string()),
                online: Some(true),
            },
        );
        let router = test_router_with_dir(dir).await;

        let v = call_tool(&router, Some("pm-actor"), 1, "pm_list_agents", json!({})).await;
        let got = tool_text(&v);
        assert_eq!(got["total"], 2, "{got}");
        assert_eq!(
            got["mode"], "directory",
            "no project_id = the invitable set"
        );
        assert_eq!(got["directory_available"], true);
        assert_eq!(
            got["agents"][0]["online"], true,
            "ADR-085 liveness must reach the caller instead of being dropped"
        );
        // `instance_id` must be present and is the only assignable value.
        let ids: Vec<&str> = got["agents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["instance_id"].as_str().unwrap())
            .collect();
        assert!(
            ids.contains(&"11111111-1111-4111-8111-111111111111"),
            "{ids:?}"
        );
        assert_eq!(
            got["agents"][0]["agent_id"].as_str(),
            Some("com.acowork.architect"),
            "agent_id is display-only but must be present for recognition"
        );

        // `query` filters on role — the way a caller finds "who does X".
        let v = call_tool(
            &router,
            Some("pm-actor"),
            2,
            "pm_list_agents",
            json!({ "query": "architect" }),
        )
        .await;
        let got = tool_text(&v);
        assert_eq!(got["returned"], 1, "role substring should match one: {got}");
        assert_eq!(
            got["agents"][0]["instance_id"],
            "11111111-1111-4111-8111-111111111111"
        );
    }

    /// 同一个包安装两个实例时，`pm_list_agents` 必须能让调用方区分它们。
    ///
    /// Regression: `agent_id`、`package_name`、`role` 三者全是**包级**字段，
    /// 两个实例逐字相同（这正是 `SSE.Cassie` / `SSE.Kevin` 的现实情形）——
    /// 实例的 `name` 是唯一的实例级标签。此前 `AgentInfo` 把 `name` 当包名用，
    /// 工具返回两行完全相同的记录，调用方只能靠猜或去问人。
    ///
    /// 四条断言各自锁一个面：
    /// 1. 每行都带实例 `name`（`package_name` 缺失 → `null`，字段不省略：schema 稳定）
    /// 2. `query` 能按实例 `name` 命中（人输入的是 "kevin"，不是包名 "SSE"）
    /// 3. 排序键是实例 `name` —— 否则同包分组内顺序看起来是随机的
    /// 4. `pm_get_project` 的 members 投影同样带实例 `name`
    #[tokio::test]
    async fn pm_list_agents_distinguishes_instances_of_one_package() {
        let cassie = "422c3696-c762-4e19-b8fd-bdec5eb6b1bb";
        let kevin = "bd68e6a7-7dd4-4ca7-82a2-e65745c4d198";
        let legacy = "b07e4c2d-34e4-4b91-b07e-4c2d34f8b91a1";

        let dir = Arc::new(MapAgentDirectory::new(&[
            (cassie, "com.acowork.senior-engineer", "SSE.Cassie"),
            (kevin, "com.acowork.senior-engineer", "SSE.Kevin"),
            // 包级字段缺失的实例：必须序列化为 null，而不是空串
            (legacy, "com.acowork.legacy", "Legacy"),
        ]));
        dir.set(
            cassie,
            AgentInfo {
                agent_id: "com.acowork.senior-engineer".to_string(),
                name: "SSE.Cassie".to_string(),
                package_name: Some("SSE".to_string()),
                role: Some("Senior Software Engineer".to_string()),
                online: Some(true),
            },
        );
        dir.set(
            kevin,
            AgentInfo {
                agent_id: "com.acowork.senior-engineer".to_string(),
                name: "SSE.Kevin".to_string(),
                package_name: Some("SSE".to_string()),
                role: Some("Senior Software Engineer".to_string()),
                online: Some(true),
            },
        );
        let (router, store) = test_router_store_with_dir(dir.clone()).await;

        let v = call_tool(&router, Some("pm-actor"), 200, "pm_list_agents", json!({})).await;
        let got = tool_text(&v);
        assert_eq!(got["total"], 3, "{got}");

        let by_id = |id: &str| -> &serde_json::Value {
            got["agents"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["instance_id"] == id)
                .unwrap_or_else(|| panic!("missing instance {id}: {got}"))
        };

        // 1. 实例名透传，包级字段保持相同（说明区分只能靠 name）
        assert_eq!(by_id(cassie)["name"], "SSE.Cassie");
        assert_eq!(by_id(kevin)["name"], "SSE.Kevin");
        assert_eq!(by_id(cassie)["package_name"], by_id(kevin)["package_name"]);
        assert_eq!(by_id(cassie)["agent_id"], by_id(kevin)["agent_id"]);
        // 无值 → 显式 null，字段不省略
        assert!(
            by_id(legacy)["package_name"].is_null(),
            "absent package_name must be null, not a missing key: {}",
            by_id(legacy)
        );
        assert!(
            by_id(legacy)
                .as_object()
                .unwrap()
                .contains_key("package_name"),
            "package_name key must be present even when null — schema stability"
        );

        // 2. 按显示名检索命中唯一实例
        let v = call_tool(
            &router,
            Some("pm-actor"),
            201,
            "pm_list_agents",
            json!({ "query": "kevin" }),
        )
        .await;
        let got_q = tool_text(&v);
        assert_eq!(
            got_q["returned"], 1,
            "the instance name is searchable: {got_q}"
        );
        assert_eq!(got_q["agents"][0]["instance_id"], kevin);

        // 3. 排序键 = 实例名：SSE.Cassie 在 SSE.Kevin 之前
        let order: Vec<&str> = got["agents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["instance_id"].as_str().unwrap())
            .collect();
        let pos = |id: &str| order.iter().position(|x| *x == id).unwrap();
        assert!(
            pos(cassie) < pos(kevin),
            "order must follow the instance name, got {order:?}"
        );

        // 4. 项目成员投影同样带实例名（任务/成员视图与列表同一套命名）
        let v = call_tool(
            &router,
            Some("pm-actor"),
            202,
            "pm_create_project",
            json!({ "title": "P-display" }),
        )
        .await;
        let pid_str = tool_text(&v)["id"].as_str().unwrap().to_string();
        let pid: ProjectId = pid_str.parse().expect("valid project id");
        store
            .add_project_member(&pid, kevin, crate::types::MemberKind::Agent)
            .await
            .expect("add kevin");

        let v = call_tool(
            &router,
            Some("pm-actor"),
            203,
            "pm_get_project",
            json!({ "project_id": pid_str }),
        )
        .await;
        let resp = tool_text(&v);
        let kevin_member = resp["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["instance_id"] == kevin)
            .expect("kevin is a member");
        assert_eq!(
            kevin_member["name"], "SSE.Kevin",
            "pm_get_project members must carry the instance name: {kevin_member}"
        );
        assert_eq!(
            kevin_member["package_name"], "SSE",
            "and the package name as a separate field: {kevin_member}"
        );
    }

    /// Design 32 §3.3 / Q5, the positive lock: with `project_id` the tool
    /// returns **the assignable set**. Every id it lists really can be
    /// dispatched to (asserted below by dispatching), and an agent that is
    /// installed but outside the project is not listed at all — the whole
    /// point of reusing the roster as the query boundary is that a caller
    /// cannot assemble a call the platform will reject.
    #[tokio::test]
    async fn pm_list_agents_scoped_to_project_returns_the_assignable_set() {
        let dir = Arc::new(MapAgentDirectory::new(&[
            ("pm-inst", "com.pm", "PM"),
            ("eng-inst", "com.acowork.engineer", "Engineer"),
            ("stranger-inst", "com.acowork.qa", "QA"),
        ]));
        dir.set(
            "eng-inst",
            AgentInfo {
                agent_id: "com.acowork.engineer".to_string(),
                name: "Engineer".to_string(),
                package_name: Some("Engineer".to_string()),
                role: Some("Senior Software Engineer".to_string()),
                online: Some(false),
            },
        );
        let router = test_router_with_dir(dir).await;
        let pid = project_with_owner(&router, "pm-inst", "Dispatch").await;
        let v = call_tool(
            &router,
            Some("pm-inst"),
            2,
            "pm_add_project_member",
            json!({ "project_id": pid, "instance_id": "eng-inst" }),
        )
        .await;
        assert!(v["error"].is_null(), "invite: {v}");

        let v = call_tool(
            &router,
            Some("pm-inst"),
            3,
            "pm_list_agents",
            json!({ "project_id": pid }),
        )
        .await;
        let got = tool_text(&v);
        assert_eq!(got["mode"], "project_members", "{got}");
        assert_eq!(got["returned"], 2, "owner + invited engineer: {got}");
        let ids: Vec<&str> = got["agents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["instance_id"].as_str().unwrap())
            .collect();
        assert!(ids.contains(&"eng-inst"), "{ids:?}");
        assert!(
            !ids.contains(&"stranger-inst"),
            "an installed non-member must not be listed — it is not assignable (M7): {ids:?}"
        );

        let eng = got["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["instance_id"] == "eng-inst")
            .unwrap();
        assert_eq!(
            eng["role"], "Senior Software Engineer",
            "roster rows carry directory metadata"
        );
        assert_eq!(
            eng["online"], false,
            "`false` is a real answer, distinct from null"
        );

        // The contract is proven by acting on it, not by reading it.
        let v = call_tool(
            &router,
            Some("pm-inst"),
            4,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T", "assignee": "eng-inst" }),
        )
        .await;
        assert!(
            v["error"].is_null(),
            "a listed member must be dispatchable: {v}"
        );
    }

    /// Roster mode must NOT inherit directory mode's 503. The assignable keys
    /// come from the PM store, so an unreachable Gateway may not stop a PM
    /// agent from dispatching to members it already knows — the rows simply
    /// lose their display metadata and say so via `directory_available`.
    #[tokio::test]
    async fn pm_list_agents_roster_mode_survives_directory_outage() {
        // WhitelistAgentDirectory answers existence but not the listing.
        let dir = Arc::new(WhitelistAgentDirectory::new(&["ag-1"]));
        let router = test_router_with_dir(dir).await;
        let pid = project_with_owner(&router, "ag-1", "Outage").await;

        let v = call_tool(
            &router,
            Some("ag-1"),
            2,
            "pm_list_agents",
            json!({ "project_id": pid }),
        )
        .await;
        assert!(v["error"].is_null(), "roster mode must not 503: {v}");
        let got = tool_text(&v);
        assert_eq!(got["directory_available"], false, "{got}");
        assert_eq!(got["returned"], 1, "{got}");
        assert!(
            got["agents"][0]["instance_id"].is_string(),
            "the id is still usable even with no metadata: {got}"
        );
        assert!(
            got["agents"][0]["name"].is_null(),
            "unreported metadata is null, not invented"
        );
    }

    /// Creates a project owned by `actor` and returns its project_id.
    async fn project_with_owner(router: &Router, actor: &str, title: &str) -> String {
        let v = call_tool(
            router,
            Some(actor),
            1,
            "pm_create_project",
            json!({ "title": title }),
        )
        .await;
        assert!(v["error"].is_null(), "create_project: {v}");
        tool_text(&v)["id"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn pm_add_project_member_requires_governance() {
        let dir = Arc::new(MapAgentDirectory::new(&[
            ("owner-inst", "com.pm", "PM"),
            ("stranger-inst", "com.other", "Other"),
            ("target-inst", "com.acowork.engineer", "Engineer"),
        ]));
        let router = test_router_with_dir(dir).await;
        // `owner-inst` creates the project, so it is the owner.
        let pid = project_with_owner(&router, "owner-inst", "Governed").await;

        // A non-member, non-owner cannot widen someone else's project.
        let v = call_tool(
            &router,
            Some("stranger-inst"),
            2,
            "pm_add_project_member",
            json!({ "project_id": pid, "instance_id": "target-inst" }),
        )
        .await;
        let (code, _, msg) = assert_rpc_error(&v);
        assert_eq!(code, CODE_FORBIDDEN, "non-owner invite: {v}");
        assert!(
            msg.contains("governance"),
            "error must explain why inviting is not a membership right: {msg}"
        );

        // The owner can.
        let v = call_tool(
            &router,
            Some("owner-inst"),
            3,
            "pm_add_project_member",
            json!({ "project_id": pid, "instance_id": "target-inst" }),
        )
        .await;
        assert!(v["error"].is_null(), "owner invite failed: {v}");
        let got = tool_text(&v);
        assert_eq!(got["already_member"], false, "{got}");
        assert_eq!(got["member"]["name"], "Engineer", "{got}");
    }

    /// Re-inviting is not an error (an agent may retry after a lost response),
    /// but it must stay observable.
    #[tokio::test]
    async fn pm_add_project_member_is_idempotent_and_flags_it() {
        let dir = Arc::new(MapAgentDirectory::new(&[
            ("owner-inst", "com.pm", "PM"),
            ("target-inst", "com.acowork.engineer", "Engineer"),
        ]));
        let router = test_router_with_dir(dir).await;
        let pid = project_with_owner(&router, "owner-inst", "Idempotent").await;

        for i in 1..=2 {
            let v = call_tool(
                &router,
                Some("owner-inst"),
                i,
                "pm_add_project_member",
                json!({ "project_id": pid, "instance_id": "target-inst" }),
            )
            .await;
            assert!(v["error"].is_null(), "attempt {i} failed: {v}");
        }
        let got = tool_text(
            &call_tool(
                &router,
                Some("owner-inst"),
                3,
                "pm_add_project_member",
                json!({ "project_id": pid, "instance_id": "target-inst" }),
            )
            .await,
        );
        assert_eq!(
            got["already_member"], true,
            "second add must be observable: {got}"
        );

        // And the roster really has them once — not twice.
        let v = call_tool(
            &router,
            Some("owner-inst"),
            4,
            "pm_get_project",
            json!({ "project_id": pid }),
        )
        .await;
        let proj = tool_text(&v);
        let targets = proj["members"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["instance_id"] == "target-inst")
            .count();
        assert_eq!(targets, 1, "duplicate member row: {proj}");
    }

    #[tokio::test]
    async fn pm_add_project_member_rejects_unknown_instance_and_points_to_the_roster() {
        let dir = Arc::new(MapAgentDirectory::new(&[("owner-inst", "com.pm", "PM")]));
        let router = test_router_with_dir(dir).await;
        let pid = project_with_owner(&router, "owner-inst", "Strict").await;

        let v = call_tool(
            &router,
            Some("owner-inst"),
            2,
            "pm_add_project_member",
            json!({ "project_id": pid, "instance_id": "does-not-exist" }),
        )
        .await;
        let (_, _, msg) = assert_rpc_error(&v);
        assert!(
            msg.contains("pm_list_agents"),
            "error must name the tool that yields valid ids: {msg}"
        );
    }

    /// **M7 regression lock**: an agent that exists in the directory but is
    /// not a project member is still refused as assignee, and the error must
    /// name the unlock path (invite first) — otherwise the agent can only go
    /// back to a human.
    #[tokio::test]
    async fn pm_create_task_rejects_non_member_and_names_the_unlock_path() {
        let dir = Arc::new(MapAgentDirectory::new(&[
            ("pm-inst", "com.pm", "PM"),
            ("eng-inst", "com.acowork.engineer", "Engineer"),
        ]));
        let router = test_router_with_dir(dir).await;
        let pid = project_with_owner(&router, "pm-inst", "Dispatch").await;

        let v = call_tool(
            &router,
            Some("pm-inst"),
            2,
            "pm_create_task",
            json!({
                "project_id": pid,
                "title": "implement",
                "assignee": "eng-inst",
                "start_at": "2026-12-01T09:00:00Z"
            }),
        )
        .await;
        let (_, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(prefix, "assignee_not_project_member", "M7: {v}");
        assert!(
            msg.contains("pm_add_project_member") || msg.contains("member"),
            "error must be actionable: {msg}"
        );

        // Invite, then the same dispatch succeeds — the loop closes.
        let v = call_tool(
            &router,
            Some("pm-inst"),
            3,
            "pm_add_project_member",
            json!({ "project_id": pid, "instance_id": "eng-inst" }),
        )
        .await;
        assert!(v["error"].is_null(), "invite failed: {v}");

        let v = call_tool(
            &router,
            Some("pm-inst"),
            4,
            "pm_create_task",
            json!({
                "project_id": pid,
                "title": "implement",
                "assignee": "eng-inst",
                "start_at": "2026-12-01T09:00:00Z"
            }),
        )
        .await;
        assert!(v["error"].is_null(), "dispatch after invite: {v}");
        let task = tool_text(&v);
        // ADR-125 修订（2026-12）：Agent 建的卡以 `pending` 审批态落库，
        // 等人类（批量）批准开工。
        assert_eq!(task["review_status"], "pending", "{task}");
    }

    /// The core value of `pm_add_activity`: the party that dispatched the work
    /// (creator) is **not** the assignee and must still be able to leave
    /// context on the task. Gating on the assignee alone would push it to edit
    /// the description instead.
    #[tokio::test]
    async fn pm_add_activity_allows_the_creator_who_is_not_the_assignee() {
        let dir = Arc::new(MapAgentDirectory::new(&[
            ("pm-inst", "com.pm", "PM"),
            ("eng-inst", "com.acowork.engineer", "Engineer"),
        ]));
        let (router, _store) = test_router_store_with_dir(dir).await;
        let pid = project_with_owner(&router, "pm-inst", "Context").await;
        call_tool(
            &router,
            Some("pm-inst"),
            2,
            "pm_add_project_member",
            json!({ "project_id": pid, "instance_id": "eng-inst" }),
        )
        .await;

        let v = call_tool(
            &router,
            Some("pm-inst"),
            3,
            "pm_create_task",
            json!({ "project_id": pid, "title": "build it", "assignee": "eng-inst" }),
        )
        .await;
        assert!(v["error"].is_null(), "create_task: {v}");
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();

        // PM (creator, not assignee) leaves context.
        let v = call_tool(
            &router,
            Some("pm-inst"),
            4,
            "pm_add_activity",
            json!({ "task_id": tid, "text": "PRD is at Projects/p-1/PRD.md" }),
        )
        .await;
        assert!(v["error"].is_null(), "creator comment: {v}");

        // The assignee can too.
        call_tool(
            &router,
            Some("eng-inst"),
            5,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        let v = call_tool(
            &router,
            Some("eng-inst"),
            6,
            "pm_add_activity",
            json!({ "task_id": tid, "text": "blocked on the API contract" }),
        )
        .await;
        assert!(v["error"].is_null(), "assignee comment: {v}");

        // A stranger cannot.
        let v = call_tool(
            &router,
            Some("nobody-inst"),
            7,
            "pm_add_activity",
            json!({ "task_id": tid, "text": "injected" }),
        )
        .await;
        assert_eq!(v["error"]["code"], CODE_FORBIDDEN, "stranger comment: {v}");

        // Both notes are readable, oldest first.
        let v = call_tool(
            &router,
            Some("pm-inst"),
            8,
            "pm_list_activity",
            json!({ "task_id": tid }),
        )
        .await;
        let got = tool_text(&v);
        let texts: Vec<&str> = got["activity"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["text"].as_str().unwrap())
            .collect();
        assert!(texts.contains(&"PRD is at Projects/p-1/PRD.md"), "{got}");
        assert!(texts.contains(&"blocked on the API contract"), "{got}");
    }

    /// G1-c review F2: the project owner — neither the task's assignee nor
    /// its creator — may leave the adoption/reassignment reason on the task.
    /// The auto-generated `[reassign]` trail is reason-free; without this
    /// right the owner had no channel to explain the hand-over at all.
    #[tokio::test]
    async fn pm_add_activity_allows_the_project_owner() {
        let (router, store) = test_router_and_store().await;
        let owner = "agent-owner";
        let worker = "agent-worker";

        let v = call_tool(
            &router,
            Some(owner),
            90,
            "pm_create_project",
            json!({ "title": "P" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        store
            .add_project_member(
                &pid.parse().unwrap(),
                worker,
                crate::types::MemberKind::Agent,
            )
            .await
            .unwrap();
        // The task's creator is `worker`, its assignee is `worker` after the
        // claim below — `owner` is neither, and must still be able to comment.
        let v = call_tool(
            &router,
            Some(worker),
            91,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T", "assignee": worker }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();

        let v = call_tool(
            &router,
            Some(owner),
            92,
            "pm_add_activity",
            json!({ "task_id": tid, "text": "reassigning because the worker instance was reinstalled" }),
        )
        .await;
        assert!(v["error"].is_null(), "owner comment must be allowed: {v}");

        // And a plain non-member is still refused (wording names all three roles).
        let v = call_tool(
            &router,
            Some("agent-outsider"),
            93,
            "pm_add_activity",
            json!({ "task_id": tid, "text": "injected" }),
        )
        .await;
        let (_, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(prefix, "forbidden", "outsider comment: {v}");
        assert!(
            msg.contains("assignee, the creator, or the project owner"),
            "refusal must list the three roles: {v}"
        );
    }

    /// Truncation of the activity stream must be explicit: reading a partial
    /// stream as the whole history is a mistake agents make.
    #[tokio::test]
    async fn pm_list_activity_marks_truncation_and_returns_the_tail() {
        let router = test_router().await;
        let pid = project_with_owner(&router, "pm-inst", "Long history").await;
        let v = call_tool(
            &router,
            Some("pm-inst"),
            2,
            "pm_create_task",
            json!({ "project_id": pid, "title": "noisy" }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();

        for i in 0..5 {
            call_tool(
                &router,
                Some("pm-inst"),
                10 + i,
                "pm_add_activity",
                json!({ "task_id": tid, "text": format!("note-{i}") }),
            )
            .await;
        }

        let v = call_tool(
            &router,
            Some("pm-inst"),
            99,
            "pm_list_activity",
            json!({ "task_id": tid, "limit": 2 }),
        )
        .await;
        let got = tool_text(&v);
        assert_eq!(got["total"], 5, "{got}");
        assert_eq!(got["returned"], 2, "{got}");
        assert_eq!(
            got["truncated"], true,
            "must flag that older entries exist: {got}"
        );
        // The tail (most recent), oldest-first within the page.
        assert_eq!(got["activity"][0]["text"], "note-3", "{got}");
        assert_eq!(got["activity"][1]["text"], "note-4", "{got}");
    }

    /// **Plan P0 acceptance, made executable**: a PM agent that knows only a
    /// project *title* runs the whole chain — find the project → get the
    /// assignable set → invite the right agent → create a task with `start_at`
    /// → leave context → read the review state back — with **no human in the
    /// loop and no hand-typed ids**.
    ///
    /// This is written as one test on purpose. T0-1..T0-6 each pass in
    /// isolation without ever closing this loop, and an unclosed loop is
    /// exactly the bug being fixed: the pieces existed, the path did not.
    #[tokio::test]
    async fn p0_acceptance_dispatch_chain_needs_no_human_and_no_hand_typed_ids() {
        let dir = Arc::new(MapAgentDirectory::new(&[
            ("pm-inst", "com.acowork.project-manager", "PM"),
            ("eng-inst", "com.acowork.senior-engineer", "SSE"),
        ]));
        dir.set(
            "eng-inst",
            AgentInfo {
                agent_id: "com.acowork.senior-engineer".to_string(),
                name: "SSE".to_string(),
                package_name: Some("SSE".to_string()),
                role: Some("Senior Software Engineer".to_string()),
                online: Some(false),
            },
        );
        let (router, _store) = test_router_store_with_dir(dir.clone()).await;

        // Precondition the scenario starts from: a project exists, owned by the
        // PM agent, and the engineer is not in it yet.
        let _ = call_tool(
            &router,
            Some("pm-inst"),
            1,
            "pm_create_project",
            json!({ "title": "Q4 Billing" }),
        )
        .await;

        // 1. Only the title is known. Find the project — no id was typed by a
        //    human anywhere in this test.
        let v = call_tool(&router, Some("pm-inst"), 2, "pm_list_projects", json!({})).await;
        let projects = tool_text(&v);
        let pid = projects["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["title"] == "Q4 Billing")
            .and_then(|p| p["id"].as_str())
            .expect("project found by title")
            .to_string();

        // 2. The assignable set does not contain the engineer yet.
        let v = call_tool(
            &router,
            Some("pm-inst"),
            3,
            "pm_get_project",
            json!({ "project_id": pid }),
        )
        .await;
        let roster = tool_text(&v)["members"].as_array().unwrap().clone();
        assert!(
            !roster.iter().any(|m| m["instance_id"] == "eng-inst"),
            "precondition: {roster:?}"
        );

        // 3. Discover *whom to invite* by role text, not by an id someone
        //    dictated.
        let v = call_tool(
            &router,
            Some("pm-inst"),
            4,
            "pm_list_agents",
            json!({ "query": "engineer" }),
        )
        .await;
        let found = tool_text(&v);
        assert_eq!(
            found["returned"], 1,
            "role query should find the engineer: {found}"
        );
        let target = found["agents"][0]["instance_id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(target, "eng-inst");

        // 4. Invite — the M7 unlock, no human needed.
        let v = call_tool(
            &router,
            Some("pm-inst"),
            5,
            "pm_add_project_member",
            json!({ "project_id": pid, "instance_id": target }),
        )
        .await;
        assert!(v["error"].is_null(), "invite: {v}");

        // 5. The assignable set now contains it: the query boundary and the
        //    permission boundary are the same thing.
        let v = call_tool(
            &router,
            Some("pm-inst"),
            6,
            "pm_list_agents",
            json!({ "project_id": pid }),
        )
        .await;
        let scoped = tool_text(&v);
        assert_eq!(scoped["mode"], "project_members", "{scoped}");
        assert!(
            scoped["agents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["instance_id"] == "eng-inst"),
            "roster mode must list what create_task will now accept: {scoped}"
        );

        // 6. Dispatch with a scheduled wake-up.
        let v = call_tool(
            &router,
            Some("pm-inst"),
            7,
            "pm_create_task",
            json!({
                "project_id": pid,
                "title": "Fix invoice rounding",
                "description": "Round to cents at line level, not at total.",
                "assignee": target,
                "start_at": "2027-01-04T09:00:00Z",
            }),
        )
        .await;
        assert!(v["error"].is_null(), "dispatch after invite: {v}");
        let task = tool_text(&v);
        let tid = task["id"].as_str().unwrap().to_string();

        // 7. Context that must not overwrite the acceptance criteria.
        let v = call_tool(
            &router,
            Some("pm-inst"),
            8,
            "pm_add_activity",
            json!({
                "task_id": tid,
                "text": "Spec is at 产品设计/Q4 Billing/invoice-rounding.md; blocked on finance sign-off.",
            }),
        )
        .await;
        assert!(
            v["error"].is_null(),
            "the dispatcher must be able to comment: {v}"
        );

        // 8. Follow-up: an agent-created task lands in the human's
        //    approval-to-start queue (ADR-125 revision 2026-12) — the chain
        //    needs no hand-typed ids, but it does stop for the bulk approval
        //    before the flow runs, and the tool result says so honestly.
        let v = call_tool(
            &router,
            Some("pm-inst"),
            9,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        let task = tool_text(&v);
        assert_eq!(task["review_status"], "pending", "{task}");
        assert_eq!(task["assignee"], "eng-inst", "{task}");
        assert_eq!(task["start_at"], "2027-01-04T09:00:00Z", "{task}");
        assert_eq!(
            task["dispatched_at"],
            Value::Null,
            "a future start_at must not be marked dispatched: {task}"
        );

        let v = call_tool(
            &router,
            Some("pm-inst"),
            10,
            "pm_list_activity",
            json!({ "task_id": tid }),
        )
        .await;
        let stream = tool_text(&v);
        assert_eq!(stream["total"], 1, "the note is in the stream: {stream}");
    }

    /// **Design 32 §5.5, published instead of instructed.** The document
    /// directory of a project must reach the agent through a tool *result*:
    /// a path written only into prompts is lost at the first context
    /// compaction, and it never reaches the agents we did not rewrite.
    ///
    /// Every projection of a project (`create` / `get` / `list`) carries the
    /// same string, and it is the one [`acowork_core::doc_layout`] owns — a
    /// second copy of the convention elsewhere would be the drift this test
    /// is here to prevent.
    #[tokio::test]
    async fn every_project_read_publishes_the_document_directory() {
        let router = test_router().await;
        let v = call_tool(
            &router,
            Some("pm-a"),
            1,
            "pm_create_project",
            json!({ "title": "Billing" }),
        )
        .await;
        let created = tool_text(&v);
        let pid = created["id"].as_str().unwrap().to_string();
        let expected = acowork_core::doc_layout::project_doc_dir(&pid);
        assert_eq!(
            created["doc_path"], expected,
            "create must publish the directory: {created}"
        );

        let v = call_tool(
            &router,
            Some("pm-a"),
            2,
            "pm_get_project",
            json!({ "project_id": pid }),
        )
        .await;
        assert_eq!(tool_text(&v)["doc_path"], expected, "get must agree");

        let v = call_tool(&router, Some("pm-a"), 3, "pm_list_projects", json!({})).await;
        let listed = tool_text(&v);
        let row = listed["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == pid.as_str())
            .expect("project in list");
        assert_eq!(row["doc_path"], expected, "list must agree: {row}");

        // A retitle does not move the directory — that is the whole point of
        // deriving it from the id.
        let v = call_tool(
            &router,
            Some("pm-a"),
            4,
            "pm_update_project",
            json!({ "project_id": pid, "title": "Billing (renamed)" }),
        )
        .await;
        assert_eq!(
            tool_text(&v)["doc_path"],
            expected,
            "retitle must not move the directory"
        );
    }

    // ── T1-1: pm_list_tasks is the single task query ─────────────────────
    //
    // The guards here are what makes the cross-project mode safe to expose to
    // an agent: without them one call reads the whole PM database and the
    // answer is silently truncated, which is the exact shape of a wrong
    // report.

    async fn create_task(router: &Router, actor: &str, id: u64, args: Value) -> String {
        let v = call_tool(router, Some(actor), id, "pm_create_task", args).await;
        tool_text(&v)["id"].as_str().unwrap().to_string()
    }

    /// ADR-125 修订（2026-12）：create + 人类批准开工。给"claim 之后的事才是
    /// 被测点"的测试用；闸门本身有专门的用例钉着，不在这里重复。
    async fn approved_task(
        router: &Router,
        store: &Arc<dyn PmStore>,
        actor: &str,
        id: u64,
        args: Value,
    ) -> String {
        let tid = create_task(router, actor, id, args).await;
        approve_creation(store, &tid).await;
        tid
    }

    #[tokio::test]
    async fn list_tasks_cross_project_refuses_an_unfiltered_dump() {
        let router = test_router().await;
        project_with_owner(&router, "pm-a", "One").await;

        let v = call_tool(&router, Some("pm-a"), 2, "pm_list_tasks", json!({})).await;
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(
            msg.contains("narrowing filter"),
            "no project + no filter must be refused, not answered: {v}"
        );

        // With a filter the same call is fine.
        let v = call_tool(
            &router,
            Some("pm-a"),
            3,
            "pm_list_tasks",
            json!({ "assignee": "me" }),
        )
        .await;
        assert_eq!(v["error"]["code"].as_i64(), None, "filtered: {v}");
    }

    /// 统一分页策略：一行最多 20 条，`limit` 上调无效，被截断时响应用
    /// `truncated` + `notice` 明说"还有下一页、从哪个 offset 继续"。
    /// 静默截断会被 LLM 当成"就这么多"。
    #[tokio::test]
    async fn list_projects_pages_at_twenty_and_says_so() {
        let (router, store) = test_router_and_store().await;
        let actor = "pager";
        for i in 0..25 {
            let v = call_tool(
                &router,
                Some(actor),
                i,
                "pm_create_project",
                json!({ "title": format!("P{i}") }),
            )
            .await;
            assert!(v["error"].is_null(), "create project {i}: {v}");
        }
        let _ = &store;

        // 调用方要 50 条：仍然只有 20 条，而且明说被截断。
        let v = call_tool(
            &router,
            Some(actor),
            100,
            "pm_list_projects",
            json!({ "limit": 50 }),
        )
        .await;
        let first = tool_text(&v);
        assert_eq!(first["total"], 25);
        assert_eq!(first["limit"], 20, "limit must be capped at 20: {first}");
        assert_eq!(first["returned"], 20);
        assert_eq!(first["has_more"], true);
        assert_eq!(first["truncated"], true);
        assert!(
            first["notice"].as_str().unwrap().contains("offset=20"),
            "the notice must say where to resume: {first}"
        );

        // 第二页：剩下的 5 条，不再标记截断。
        let v = call_tool(
            &router,
            Some(actor),
            101,
            "pm_list_projects",
            json!({ "offset": 20 }),
        )
        .await;
        let second = tool_text(&v);
        assert_eq!(second["returned"], 5);
        assert_eq!(second["has_more"], false);
        assert!(second.get("truncated").is_none(), "{second}");
    }

    /// 活动流里的 `Submitted` 条目带着完整提交记录：列表只回 500 字符片段
    /// 并标记截断，全文仍在 `pm_get_task().result.text`。
    #[tokio::test]
    async fn list_activity_snippets_long_text() {
        let (router, store) = test_router_and_store().await;
        let actor = "activity-eng";
        let pid = project_with_owner(&router, actor, "Activity").await;
        let tid = approved_task(
            &router,
            &store,
            actor,
            2,
            json!({ "project_id": pid, "title": "t", "assignee": actor }),
        )
        .await;
        call_tool(
            &router,
            Some(actor),
            3,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        let v = call_tool(
            &router,
            Some(actor),
            4,
            "pm_submit_task",
            json!({ "task_id": tid, "text": "R".repeat(5_000) }),
        )
        .await;
        assert!(v["error"].is_null(), "submit: {v}");

        let v = call_tool(
            &router,
            Some(actor),
            5,
            "pm_list_activity",
            json!({ "task_id": tid }),
        )
        .await;
        let acts = tool_text(&v);
        let submitted = acts["activity"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["kind"] == "submitted")
            .expect("the submission is in the stream")
            .clone();
        assert_eq!(submitted["text"].as_str().unwrap().chars().count(), 500);
        assert_eq!(submitted["text_truncated"], true);
        assert_eq!(submitted["text_total_chars"], 5_000);
    }

    /// 回归：一次 `limit=50` 的 `pm_list_tasks` 曾把每条任务的 `description`
    /// 和上一次 submit 的 `result.text`（各 ≤20000 字符）一起回给调用方，
    /// 直接把 agent 的上下文压爆。列表只回摘要，全量只走 `pm_get_task`。
    /// 简报已收紧到 4000 字符（`store::rules::BRIEF_MAX_CHARS`），夹具用满上限——
    /// 要证明的仍然是"列表不回正文"，与那个数字本身无关。
    #[tokio::test]
    async fn list_tasks_returns_summaries_not_full_records() {
        let (router, store) = test_router_and_store().await;
        let actor = "summary-eng";
        let pid = project_with_owner(&router, actor, "Summary").await;
        let tid = approved_task(
            &router,
            &store,
            actor,
            2,
            json!({
                "project_id": pid,
                "title": "long",
                "assignee": actor,
                "description": "D".repeat(crate::store::rules::BRIEF_MAX_CHARS),
            }),
        )
        .await;
        let v = call_tool(
            &router,
            Some(actor),
            3,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(v["error"].is_null(), "claim: {v}");
        let v = call_tool(
            &router,
            Some(actor),
            4,
            "pm_submit_task",
            json!({ "task_id": tid, "text": "R".repeat(20_000) }),
        )
        .await;
        assert!(v["error"].is_null(), "submit: {v}");

        let v = call_tool(
            &router,
            Some(actor),
            5,
            "pm_list_tasks",
            json!({ "project_id": pid, "limit": 50 }),
        )
        .await;
        let list = tool_text(&v);
        let rows = list["tasks"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["title"], "long");
        assert_eq!(rows[0]["status"], "submitted");
        assert_eq!(rows[0]["assignee"], actor);
        assert_eq!(rows[0]["project_id"], pid);
        for heavy in ["description", "result", "attachments", "depends_on"] {
            assert!(
                rows[0].get(heavy).is_none(),
                "a list row must not carry `{heavy}`: {}",
                rows[0]
            );
        }
        // 摘要行的大小上限：40000 字符的正文曾让一行就超过 40KB。
        assert!(
            list.to_string().len() < 4096,
            "list response bloat: {} bytes",
            list.to_string().len()
        );

        // 全量记录仍在 get_task 里（否则这一刀就是丢数据）。
        let v = call_tool(
            &router,
            Some(actor),
            6,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        let full = tool_text(&v);
        assert_eq!(
            full["description"].as_str().unwrap().len(),
            crate::store::rules::BRIEF_MAX_CHARS
        );
        assert_eq!(full["result"]["text"].as_str().unwrap().len(), 20_000);
    }

    #[tokio::test]
    async fn list_tasks_cross_project_caps_the_limit_it_reports_back() {
        let router = test_router().await;
        project_with_owner(&router, "pm-a", "One").await;

        let v = call_tool(
            &router,
            Some("pm-a"),
            2,
            "pm_list_tasks",
            json!({ "status": "done", "limit": 10_000 }),
        )
        .await;
        let t = tool_text(&v);
        // The envelope must state the effective limit, not the requested one:
        // a caller that believes it got 10000 rows stops paging.
        assert!(
            t["limit"].as_u64().unwrap_or(u64::MAX) <= 50,
            "cross-project limit must be capped: {t}"
        );
    }

    #[tokio::test]
    async fn list_tasks_sentinel_me_resolves_to_the_caller() {
        let router = test_router().await;
        let actor = "inst-me-sentinel";
        let pid = project_with_owner(&router, actor, "Sentinel").await;
        create_task(
            &router,
            actor,
            2,
            json!({ "project_id": pid, "title": "mine", "assignee": actor }),
        )
        .await;

        let v = call_tool(
            &router,
            Some(actor),
            3,
            "pm_list_tasks",
            json!({ "project_id": pid, "assignee": "me" }),
        )
        .await;
        let t = tool_text(&v);
        assert_eq!(t["total"], 1, "sentinel should resolve to the actor: {t}");
        assert_eq!(t["tasks"][0]["assignee"], actor);
    }

    // ── G1-a: `pm_create_task(assignee = "me")` ────────────────────────────
    //
    // An agent cannot read its own instance id from anywhere (ADR-073 §1.2:
    // the identity lives in the Gateway, not in the agent's context), so
    // `"me"` is the only spelling it can use to name itself. What lands in
    // the task must be its UUID — a stored `"me"` would be a task nobody can
    // ever claim.

    /// The stored assignee is the caller's UUID, not the literal `"me"`.
    #[tokio::test]
    async fn create_task_sentinel_me_stores_the_caller_instance_id() {
        let router = test_router().await;
        let actor = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d"; // ADR-073 instance_id
        let pid = project_with_owner(&router, actor, "Self assign").await;

        let v = call_tool(
            &router,
            Some(actor),
            2,
            "pm_create_task",
            json!({ "project_id": pid, "title": "mine", "assignee": "me" }),
        )
        .await;
        assert!(v["error"].is_null(), "create_task(assignee=me) failed: {v}");
        let task = tool_text(&v);
        assert_eq!(
            task["assignee"], actor,
            "the sentinel must resolve to the caller: {task}"
        );
        assert_ne!(
            task["assignee"], "me",
            "the literal sentinel must never be stored"
        );

        // The persisted task — not just the response projection — carries the UUID.
        let tid = task["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(actor),
            3,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert_eq!(tool_text(&v)["assignee"], actor);
    }

    /// Closed loop: a task created with `assignee="me"` is findable with
    /// `pm_list_tasks(assignee="me")`. A self-assign nobody can look up
    /// again is a write-only fact.
    #[tokio::test]
    async fn create_task_sentinel_me_is_found_by_list_tasks_me() {
        let router = test_router().await;
        let actor = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";
        let pid = project_with_owner(&router, actor, "Closed loop").await;
        create_task(
            &router,
            actor,
            2,
            json!({ "project_id": pid, "title": "mine", "assignee": "me" }),
        )
        .await;

        let v = call_tool(
            &router,
            Some(actor),
            3,
            "pm_list_tasks",
            json!({ "project_id": pid, "assignee": "me" }),
        )
        .await;
        let t = tool_text(&v);
        assert_eq!(
            t["total"], 1,
            "the self-assigned task must be findable: {t}"
        );
        assert_eq!(t["tasks"][0]["assignee"], actor);
    }

    /// `"me"` is not a pass. The caller still has to be in the project —
    /// otherwise the sentinel would be a way around the membership gate.
    #[tokio::test]
    async fn create_task_sentinel_me_still_requires_project_membership() {
        let router = test_router().await;
        let owner = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";
        let stranger = "5d2e1100-7e4b-4d2a-b6f1-1a91b07e4c2d";
        let pid = project_with_owner(&router, owner, "Members only").await;

        let v = call_tool(
            &router,
            Some(stranger),
            2,
            "pm_create_task",
            json!({ "project_id": pid, "title": "not mine", "assignee": "me" }),
        )
        .await;
        let (code, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(prefix, "author_not_project_member", "unexpected: {msg}");
        assert_eq!(code, INTERNAL_ERROR, "unexpected: {msg}");
    }

    /// `"me"` is not a pass around the directory gate either: a caller that
    /// is not installed in the Gateway's agent directory cannot self-assign.
    #[tokio::test]
    async fn create_task_sentinel_me_still_passes_the_directory_gate() {
        // The directory knows nobody, the caller included.
        let router = test_router_with_dir(Arc::new(WhitelistAgentDirectory::new(&[]))).await;
        let actor = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";
        let pid = project_with_owner(&router, actor, "Directory gate").await;

        let v = call_tool(
            &router,
            Some(actor),
            2,
            "pm_create_task",
            json!({ "project_id": pid, "title": "mine", "assignee": "me" }),
        )
        .await;
        let (_, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(prefix, "bad_request", "unexpected: {msg}");
        assert!(
            msg.contains("assignee instance not found"),
            "the directory gate must still apply to the resolved id: {msg}"
        );
        // The gate must see the *resolved* id, not the literal: only a
        // resolution that happens before the check puts the UUID in the error.
        assert!(
            msg.contains(actor),
            "the gate must run on the caller's UUID, not on `me`: {msg}"
        );
    }

    /// The sentinel is normalized, not guessed: `"ME"` and `" me "` mean the
    /// same as `"me"` (instance ids are UUIDs — nothing else can collide).
    #[tokio::test]
    async fn create_task_sentinel_me_normalizes_case_and_whitespace() {
        let router = test_router().await;
        let actor = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";
        let pid = project_with_owner(&router, actor, "Normalized").await;

        for (i, spelling) in ["ME", " me ", "Me"].iter().enumerate() {
            let v = call_tool(
                &router,
                Some(actor),
                10 + i as u64,
                "pm_create_task",
                json!({ "project_id": pid, "title": format!("t{i}"), "assignee": spelling }),
            )
            .await;
            assert!(v["error"].is_null(), "`{spelling}` must resolve: {v}");
            assert_eq!(
                tool_text(&v)["assignee"],
                actor,
                "`{spelling}` must resolve to the caller"
            );
        }
    }

    /// The sentinel changed nothing about how a bogus assignee is rejected:
    /// an unknown UUID and a package id both still fail the directory gate.
    #[tokio::test]
    async fn create_task_invalid_assignee_still_rejected() {
        let router = test_router_with_dir(Arc::new(WhitelistAgentDirectory::new(&[
            "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d",
        ])))
        .await;
        let agent = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";
        let pid = project_with_owner(&router, agent, "Gates").await;

        for (i, bogus) in ["5d2e1100-7e4b-4d2a-b6f1-1a91b07e4c2d", "com.acowork.foo"]
            .iter()
            .enumerate()
        {
            let v = call_tool(
                &router,
                Some(agent),
                20 + i as u64,
                "pm_create_task",
                json!({ "project_id": pid, "title": "t", "assignee": bogus }),
            )
            .await;
            let (code, prefix, msg) = assert_rpc_error(&v);
            assert_eq!(code, INTERNAL_ERROR, "unexpected: {msg}");
            assert_eq!(prefix, "bad_request", "unexpected: {msg}");
            assert!(msg.contains("assignee instance not found"), "msg: {msg}");
        }
    }

    #[tokio::test]
    async fn list_tasks_type_and_review_status_answer_the_backlogs() {
        let (router, store) = test_router_and_store().await;
        let actor = "pm-types";
        let pid = project_with_owner(&router, actor, "Types").await;
        // ADR-125 修订（2026-12）：`review_status=pending` 由 `status` 消歧——
        // pending 卡上是创建积压，submitted 卡上才是验收积压。
        let gate_tid = create_task(
            &router,
            actor,
            2,
            json!({ "project_id": pid, "title": "gate", "type": "checkpoint" }),
        )
        .await;
        create_task(
            &router,
            actor,
            3,
            json!({ "project_id": pid, "title": "normal", "type": "feature" }),
        )
        .await;

        let v = call_tool(
            &router,
            Some(actor),
            4,
            "pm_list_tasks",
            json!({ "project_id": pid, "type": "checkpoint" }),
        )
        .await;
        let t = tool_text(&v);
        assert_eq!(t["total"], 1, "type filter: {t}");
        assert_eq!(t["tasks"][0]["type"], "checkpoint");

        let v = call_tool(
            &router,
            Some(actor),
            5,
            "pm_list_tasks",
            json!({ "project_id": pid, "review_status": "pending" }),
        )
        .await;
        assert_eq!(
            tool_text(&v)["total"],
            2,
            "both fresh agent cards sit in the creation backlog: {v}"
        );
        let v = call_tool(
            &router,
            Some(actor),
            7,
            "pm_list_tasks",
            json!({ "project_id": pid, "review_status": "pending", "status": "submitted" }),
        )
        .await;
        assert_eq!(
            tool_text(&v)["total"],
            0,
            "no submission yet — the acceptance backlog is empty: {v}"
        );

        // Submit one of them: now — and only now — it is in the backlog.
        approve_creation(&store, &gate_tid).await;
        let v = call_tool(
            &router,
            Some(actor),
            8,
            "pm_claim_task",
            json!({ "task_id": gate_tid }),
        )
        .await;
        assert!(v["error"].is_null(), "claim failed: {v}");
        let v = call_tool(
            &router,
            Some(actor),
            9,
            "pm_submit_task",
            json!({ "task_id": gate_tid, "text": "done" }),
        )
        .await;
        assert!(v["error"].is_null(), "submit failed: {v}");

        let v = call_tool(
            &router,
            Some(actor),
            10,
            "pm_list_tasks",
            json!({ "project_id": pid, "review_status": "pending", "status": "submitted" }),
        )
        .await;
        assert_eq!(tool_text(&v)["total"], 1, "acceptance backlog: {v}");

        let v = call_tool(
            &router,
            Some(actor),
            11,
            "pm_list_tasks",
            json!({ "project_id": pid, "review_status": "approved" }),
        )
        .await;
        assert_eq!(tool_text(&v)["total"], 0, "nothing is accepted yet");

        let v = call_tool(
            &router,
            Some(actor),
            6,
            "pm_list_tasks",
            json!({ "project_id": pid, "type": "bug" }),
        )
        .await;
        assert_eq!(tool_text(&v)["total"], 0, "an unused type matches nothing");
    }

    #[tokio::test]
    async fn list_tasks_parent_and_query_walk_the_tree_and_titles() {
        let router = test_router().await;
        let actor = "pm-tree";
        let pid = project_with_owner(&router, actor, "Tree").await;
        let root = create_task(
            &router,
            actor,
            2,
            json!({ "project_id": pid, "title": "Release checklist" }),
        )
        .await;
        create_task(
            &router,
            actor,
            3,
            json!({
                "project_id": pid,
                "title": "draft notes",
                "parent_task_id": root
            }),
        )
        .await;

        let v = call_tool(
            &router,
            Some(actor),
            4,
            "pm_list_tasks",
            json!({ "project_id": pid, "parent_task_id": root }),
        )
        .await;
        let t = tool_text(&v);
        assert_eq!(t["total"], 1, "children of root: {t}");
        assert_eq!(
            t["tasks"][0]["parent_id"], root,
            "rows expose the link as parent_id"
        );

        let v = call_tool(
            &router,
            Some(actor),
            5,
            "pm_list_tasks",
            json!({ "project_id": pid, "only_roots": true }),
        )
        .await;
        assert_eq!(tool_text(&v)["total"], 1, "only_roots hides the child");

        let v = call_tool(
            &router,
            Some(actor),
            6,
            "pm_list_tasks",
            json!({ "project_id": pid, "query": "checklist" }),
        )
        .await;
        let t = tool_text(&v);
        assert_eq!(t["total"], 1, "query is a title substring: {t}");
        assert_eq!(t["tasks"][0]["id"], root);
    }

    #[tokio::test]
    async fn list_tasks_envelope_admits_there_is_more() {
        let router = test_router().await;
        let actor = "pm-page";
        let pid = project_with_owner(&router, actor, "Paging").await;
        for i in 0..3 {
            create_task(
                &router,
                actor,
                10 + i,
                json!({ "project_id": pid, "title": format!("task-{i}") }),
            )
            .await;
        }

        let v = call_tool(
            &router,
            Some(actor),
            20,
            "pm_list_tasks",
            json!({ "project_id": pid, "limit": 2 }),
        )
        .await;
        let t = tool_text(&v);
        assert_eq!(t["total"], 3, "total counts before paging: {t}");
        assert_eq!(t["returned"], 2);
        assert_eq!(t["has_more"], true, "a bare limit must not look complete");

        let v = call_tool(
            &router,
            Some(actor),
            21,
            "pm_list_tasks",
            json!({ "project_id": pid, "limit": 2, "offset": 2 }),
        )
        .await;
        let t = tool_text(&v);
        assert_eq!(t["returned"], 1);
        assert_eq!(t["has_more"], false, "the last page says so: {t}");
    }

    #[tokio::test]
    async fn list_tasks_order_by_rejects_a_typo_instead_of_ignoring_it() {
        let router = test_router().await;
        let actor = "pm-sort";
        let pid = project_with_owner(&router, actor, "Sort").await;

        let v = call_tool(
            &router,
            Some(actor),
            2,
            "pm_list_tasks",
            json!({ "project_id": pid, "order_by": "updated" }),
        )
        .await;
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(
            msg.contains("unknown order_by") && msg.contains("due_at"),
            "a silent default would sort a report wrongly: {v}"
        );

        let v = call_tool(
            &router,
            Some(actor),
            3,
            "pm_list_tasks",
            json!({ "project_id": pid, "order_by": "priority" }),
        )
        .await;
        assert_eq!(v["error"]["code"].as_i64(), None, "valid sort: {v}");
    }

    // ── G6: updated_since — the delta query (plan §7) ────────────────────

    /// "What changed since my last read" without re-reading everything.
    /// The boundary is inclusive (`updated_at >= since`): a caller that
    /// re-sends its own last-seen timestamp loses nothing, and a duplicate
    /// row is cheaper than a silently dropped task.
    #[tokio::test]
    async fn list_tasks_updated_since_returns_only_recently_changed() {
        let router = test_router().await;
        let actor = "pm-delta";
        let pid = project_with_owner(&router, actor, "Delta").await;
        create_task(
            &router,
            actor,
            2,
            json!({ "project_id": pid, "title": "untouched" }),
        )
        .await;
        create_task(
            &router,
            actor,
            3,
            json!({ "project_id": pid, "title": "touched" }),
        )
        .await;

        // A timestamp in the near past: both rows are newer than it.
        let recent = (chrono::Utc::now() - chrono::Duration::seconds(5))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let v = call_tool(
            &router,
            Some(actor),
            4,
            "pm_list_tasks",
            json!({ "project_id": pid, "updated_since": recent }),
        )
        .await;
        assert_eq!(tool_text(&v)["total"], 2, "recent window: {v}");

        // A timestamp in the future: nothing changed after it.
        let future = (chrono::Utc::now() + chrono::Duration::seconds(3600))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let v = call_tool(
            &router,
            Some(actor),
            5,
            "pm_list_tasks",
            json!({ "project_id": pid, "updated_since": future }),
        )
        .await;
        assert_eq!(
            tool_text(&v)["total"],
            0,
            "empty delta is a legal answer: {v}"
        );

        // The delta composes with the other filters — a status filter on
        // the same window still answers from the index, not a re-read.
        let v = call_tool(
            &router,
            Some(actor),
            7,
            "pm_list_tasks",
            json!({ "project_id": pid, "updated_since": recent, "status": "pending" }),
        )
        .await;
        assert_eq!(tool_text(&v)["total"], 2, "composed filters: {v}");
    }

    /// An unparseable timestamp must be refused loudly — silently ignoring
    /// `updated_since` would turn a delta read into a full dump, the exact
    /// cost the field exists to avoid.
    #[tokio::test]
    async fn list_tasks_updated_since_rejects_a_malformed_timestamp() {
        let router = test_router().await;
        let actor = "pm-delta-bad";
        let pid = project_with_owner(&router, actor, "DeltaBad").await;
        let v = call_tool(
            &router,
            Some(actor),
            2,
            "pm_list_tasks",
            json!({ "project_id": pid, "updated_since": "yesterday" }),
        )
        .await;
        assert!(
            v["error"].is_object(),
            "a malformed RFC3339 must not be ignored: {v}"
        );
    }

    /// Cross-project scoping: `updated_since` narrows on its own — the
    /// question "everything updated since X" is exactly the cross-project
    /// question the field exists to answer.
    #[tokio::test]
    async fn list_tasks_updated_since_alone_narrows_a_cross_project_scan() {
        let router = test_router().await;
        let actor = "pm-delta-x";
        project_with_owner(&router, actor, "DeltaX").await;
        let recent = (chrono::Utc::now() - chrono::Duration::seconds(5))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let v = call_tool(
            &router,
            Some(actor),
            2,
            "pm_list_tasks",
            json!({ "updated_since": recent }),
        )
        .await;
        assert_eq!(
            v["error"]["code"].as_i64(),
            None,
            "updated_since is a narrowing filter: {v}"
        );
    }

    // ── T1-2: pm_update_task owns the tree position ──────────────────────

    #[tokio::test]
    async fn update_task_reparents_and_promotes_to_root() {
        let router = test_router().await;
        let actor = "pm-reparent";
        let pid = project_with_owner(&router, actor, "Reparent").await;
        let root = create_task(
            &router,
            actor,
            2,
            json!({ "project_id": pid, "title": "root", "assignee": actor }),
        )
        .await;
        let leaf = create_task(
            &router,
            actor,
            3,
            json!({ "project_id": pid, "title": "leaf", "assignee": actor }),
        )
        .await;

        // Attach — and rename in the same call, which is the point of folding
        // the structural move into the one update tool.
        let v = call_tool(
            &router,
            Some(actor),
            4,
            "pm_update_task",
            json!({ "task_id": leaf, "title": "leaf renamed", "parent_task_id": root }),
        )
        .await;
        let t = tool_text(&v);
        assert_eq!(t["parent_id"], root, "attach via update: {t}");
        assert_eq!(t["title"], "leaf renamed");

        // The tree agrees, read the designed way: children come from
        // pm_list_tasks(parent_task_id), not from a field on the parent row.
        let v = call_tool(
            &router,
            Some(actor),
            5,
            "pm_list_tasks",
            json!({ "project_id": pid, "parent_task_id": root }),
        )
        .await;
        assert_eq!(tool_text(&v)["total"], 1, "one child under root");

        // Detach — explicit null, not omission.
        let v = call_tool(
            &router,
            Some(actor),
            6,
            "pm_update_task",
            json!({ "task_id": leaf, "parent_task_id": null }),
        )
        .await;
        assert_eq!(
            tool_text(&v)["parent_id"],
            Value::Null,
            "null promotes to root"
        );

        // Omitting the key leaves the position alone.
        create_task(
            &router,
            actor,
            7,
            json!({ "project_id": pid, "title": "other" }),
        )
        .await;
        let v = call_tool(
            &router,
            Some(actor),
            8,
            "pm_update_task",
            json!({ "task_id": leaf, "priority": "high" }),
        )
        .await;
        assert_eq!(
            tool_text(&v)["parent_id"],
            Value::Null,
            "an unrelated field write must not move the task"
        );
    }

    #[tokio::test]
    async fn update_task_refuses_to_bury_a_task_under_its_own_descendant() {
        let router = test_router().await;
        let actor = "pm-cycle";
        let pid = project_with_owner(&router, actor, "Cycle").await;
        let root = create_task(
            &router,
            actor,
            2,
            json!({ "project_id": pid, "title": "root" }),
        )
        .await;
        let child = create_task(
            &router,
            actor,
            3,
            json!({
                "project_id": pid,
                "title": "child",
                "parent_task_id": root
            }),
        )
        .await;

        let v = call_tool(
            &router,
            Some(actor),
            4,
            "pm_update_task",
            json!({ "task_id": root, "parent_task_id": child }),
        )
        .await;
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(
            msg.contains("cycle"),
            "re-parenting under a descendant must be refused, not silently\n            done — the subtree would be unreachable from the root: {v}"
        );

        // And the refused write did not half-apply.
        let v = call_tool(
            &router,
            Some(actor),
            5,
            "pm_get_task",
            json!({ "task_id": root }),
        )
        .await;
        assert_eq!(
            tool_text(&v)["parent_id"],
            Value::Null,
            "the cycle attempt must leave the tree as it was"
        );
    }

    // ── T1-3: pm_update_project ──────────────────────────────────────────

    #[tokio::test]
    async fn update_project_renames_archives_and_enforces_ownership() {
        let router = test_router().await;
        let owner = "pm-owner";
        let pid = project_with_owner(&router, owner, "Original").await;

        // Owner renames.
        let v = call_tool(
            &router,
            Some(owner),
            2,
            "pm_update_project",
            json!({ "project_id": pid, "title": "Renamed", "description": "why" }),
        )
        .await;
        let t = tool_text(&v);
        assert_eq!(t["title"], "Renamed");
        assert_eq!(t["description"], "why");

        // A stranger cannot — the REST rule, not a second model.
        let v = call_tool(
            &router,
            Some("pm-stranger"),
            3,
            "pm_update_project",
            json!({ "project_id": pid, "title": "hijacked" }),
        )
        .await;
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("forbidden"),
            "non-owner must be refused: {v}"
        );

        // A call that changes nothing is an error, not a silent 200.
        let v = call_tool(
            &router,
            Some(owner),
            4,
            "pm_update_project",
            json!({ "project_id": pid }),
        )
        .await;
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("at least one"),
            "empty update must say so: {v}"
        );

        // Archiving is a status write and keeps the title.
        let v = call_tool(
            &router,
            Some(owner),
            5,
            "pm_update_project",
            json!({ "project_id": pid, "status": "archived" }),
        )
        .await;
        let t = tool_text(&v);
        assert_eq!(t["status"], "archived");
        assert_eq!(t["title"], "Renamed", "an unrelated field must survive");
    }

    // ── T1-6: a rejected transition names the moves that are legal ───────

    #[tokio::test]
    async fn invalid_transition_error_lists_the_legal_moves() {
        let (router, store) = test_router_and_store().await;
        let agent = "pm-fsm";
        let v = call_tool(
            &router,
            Some(agent),
            2,
            "pm_create_project",
            json!({ "title": "FSM" }),
        )
        .await;
        let pid = tool_text(&v)["id"].as_str().unwrap().to_string();
        let v = call_tool(
            &router,
            Some(agent),
            3,
            "pm_create_task",
            json!({ "project_id": pid, "title": "T", "assignee": agent }),
        )
        .await;
        let tid = tool_text(&v)["id"].as_str().unwrap().to_string();
        approve_creation(&store, &tid).await;
        call_tool(
            &router,
            Some(agent),
            4,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;

        // in_progress → done is a human-only edge (MCP refuses before the FSM).
        let v = call_tool(
            &router,
            Some(agent),
            5,
            "pm_update_task",
            json!({ "task_id": tid, "status": "done" }),
        )
        .await;
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(
            msg.starts_with("forbidden:") && msg.contains("human review"),
            "MCP must refuse → done as a human review transition: {v}"
        );

        // in_progress → rejected is illegal in the FSM — error lists legal moves.
        let v = call_tool(
            &router,
            Some(agent),
            51,
            "pm_update_task",
            json!({ "task_id": tid, "status": "rejected" }),
        )
        .await;
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(
            msg.contains("in_progress") && msg.contains("submitted"),
            "the error must name the current status and where it may go: {v}"
        );

        // Cancelled is terminal: say so instead of listing nothing.
        call_tool(
            &router,
            Some(agent),
            6,
            "pm_update_task",
            json!({ "task_id": tid, "status": "cancelled" }),
        )
        .await;
        let v = call_tool(
            &router,
            Some(agent),
            7,
            "pm_update_task",
            json!({ "task_id": tid, "status": "in_progress" }),
        )
        .await;
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(
            msg.contains("terminal"),
            "a terminal status must say 'no legal moves', not print an empty list: {v}"
        );
    }

    // ── T4-1a: the dispatch chain, end to end inside this crate ──────────    //
    // The P0 acceptance test stops where the interesting part starts: it
    // creates a task and reads it back, so nothing proves the *loop* runs —
    // that the scanner actually wakes the assignee, that it does so exactly
    // once, and that the wake-up leads through claim → submit → done.
    //
    // A live Gateway is not needed for that (and would make the test
    // unrunnable in CI): the scanner's only outside-world dependency is one
    // HTTP POST, so the test serves that POST itself and asserts on the
    // payload. What the stub proves is what the agent receives; what the
    // store proves is that the agent's own tools can act on it.

    /// A Gateway stand-in: records every `POST /api/intents/task-dispatch`
    /// body and answers `delivered`, which is the contract
    /// [`crate::gateway_client::GatewayClient`] parses.
    async fn stub_gateway() -> (String, Arc<std::sync::Mutex<Vec<Value>>>) {
        let seen: Arc<std::sync::Mutex<Vec<Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        let app = Router::new().route(
            "/api/intents/task-dispatch",
            post(move |body: axum::Json<Value>| {
                let sink = sink.clone();
                async move {
                    sink.lock().unwrap().push(body.0);
                    axum::Json(json!({
                        "status": "delivered",
                        "message_id": "stub-message-id",
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), seen)
    }

    #[tokio::test]
    async fn dispatch_chain_wakes_the_assignee_once_then_claim_submit_done() {
        let dir = Arc::new(MapAgentDirectory::new(&[
            ("pm-inst", "com.acowork.project-manager", "PM"),
            ("eng-inst", "com.acowork.senior-engineer", "SSE"),
        ]));
        let (router, store) = test_router_store_with_dir(dir).await;
        let pid = project_with_owner(&router, "pm-inst", "Q4 Billing").await;
        call_tool(
            &router,
            Some("pm-inst"),
            2,
            "pm_add_project_member",
            json!({ "project_id": pid, "instance_id": "eng-inst" }),
        )
        .await;

        // Scheduled in the past so the M2 gate (`start_at <= now`) is open;
        // a future `start_at` is covered at the store level already.
        let past = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
        let v = call_tool(
            &router,
            Some("pm-inst"),
            3,
            "pm_create_task",
            json!({
                "project_id": pid,
                "title": "Fix invoice rounding",
                "description": "Round to cents at line level.",
                "assignee": "eng-inst",
                "start_at": past,
            }),
        )
        .await;
        let task = tool_text(&v);
        let tid = task["id"].as_str().unwrap().to_string();
        // ADR-125 修订（2026-12）: an Agent-created card waits for the
        // human's approval-to-start; the scanner must not wake anyone before
        // that click.
        assert_eq!(task["review_status"], "pending", "{task}");

        let (base, seen) = stub_gateway().await;
        let shutdown = acowork_core::shutdown::Shutdown::new();
        crate::dispatch::spawn_scanner(
            store.clone(),
            (base, None),
            Duration::from_millis(25),
            10,
            shutdown.clone(),
        );

        // 0. The gate holds: several ticks pass, no push.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            seen.lock().unwrap().is_empty(),
            "an unapproved card must not be dispatched: {:?}",
            seen.lock().unwrap()
        );
        approve_creation(&store, &tid).await;

        // 1. The scanner pushes exactly one wake-up, within a human-scale
        //    window (the tick is 25 ms; 5 s is the failure floor, not a wait).
        let mut waited = 0u64;
        while seen.lock().unwrap().is_empty() && waited < 5_000 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            waited += 20;
        }
        let pushes = seen.lock().unwrap().clone();
        assert_eq!(
            pushes.len(),
            1,
            "one wake-up per task generation: {pushes:?}"
        );
        let push = &pushes[0];

        // 2. The envelope addresses the right agent and identifies itself —
        //    `message_id` is the dedupe key across retries and restarts.
        assert_eq!(push["task_id"], tid.as_str(), "{push}");
        assert_eq!(push["target_agent"], "eng-inst", "{push}");
        assert_eq!(
            push["owner"], "pm-inst",
            "the dispatcher, not the assignee sent it: {push}"
        );
        assert_eq!(push["project_id"], pid.as_str(), "{push}");
        assert!(
            !push["message_id"].as_str().unwrap_or_default().is_empty(),
            "{push}"
        );
        let message = push["message"].as_str().unwrap();
        assert!(message.contains("Fix invoice rounding"), "{message}");
        assert!(
            message.contains("Round to cents at line level."),
            "{message}"
        );

        // 3. The brief is the playbook: exact tool names, both 409 branches,
        //    and the doc leg — a stripped-down brief is what sends an agent
        //    into a claim retry loop, or into writing deliverables to a local
        //    file instead of the project's document library (plan §7-G3).
        let brief = push["assignment_brief"].as_str().unwrap();
        for needle in [
            tid.as_str(),
            "pm_claim_task",
            "pm_submit_task",
            "409 dependency_not_satisfied",
            // ADR-125 修订（2026-12）：创建闸门回来了，brief 必须预告它的 409。
            "409 review_not_approved",
            "count as met once they are *submitted*",
            "pm_get_project",
            "`doc_path`",
            "no doc_path",
            "Never fall back to writing local files",
        ] {
            assert!(
                brief.contains(needle),
                "brief is missing `{needle}`: {brief}"
            );
        }
        assert!(
            !brief.contains("repository attached to this conversation"),
            "the repo-as-delivery-venue instruction must be gone: {brief}"
        );

        // 4. Delivery is stamped, so the same generation cannot be pushed
        //    twice — a second tick must stay silent.
        //
        // The stamp is persisted only *after* the stub replies (it pushes
        // the body into `seen` before sending the response), so a single
        // read right after step 1 can land in that window. Poll instead,
        // with the same 20 ms ticks and 5 s failure floor as step 1.
        let mut waited = 0u64;
        let task = loop {
            let v = call_tool(
                &router,
                Some("pm-inst"),
                4,
                "pm_get_task",
                json!({ "task_id": tid }),
            )
            .await;
            let task = tool_text(&v);
            if task["dispatched_at"].is_string() || waited >= 5_000 {
                break task; // stamped, or the failure floor: assert below
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            waited += 20;
        };
        assert!(task["dispatched_at"].is_string(), "stamp: {task}");
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "an idempotent dispatch must not be re-pushed on the next tick"
        );

        // 5. The wake-up is actionable: the assignee claims it (this is the
        //    first moment the task becomes `in_progress`), submits, and the
        //    human's approval closes it.
        let v = call_tool(
            &router,
            Some("eng-inst"),
            5,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(v["error"].is_null(), "claim: {v}");
        assert_eq!(tool_text(&v)["status"], "in_progress", "{v}");

        let v = call_tool(
            &router,
            Some("eng-inst"),
            6,
            "pm_submit_task",
            json!({ "task_id": tid, "text": "Rounded at line level; tests added." }),
        )
        .await;
        assert!(v["error"].is_null(), "submit: {v}");
        assert_eq!(tool_text(&v)["status"], "submitted", "{v}");

        // The claimed task leaves the candidate set, so no further push.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "claimed tasks are not re-pushed"
        );

        store
            .review_task(&TaskId::parse(&tid).unwrap(), true, "human", None)
            .await
            .unwrap();
        let v = call_tool(
            &router,
            Some("pm-inst"),
            7,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert_eq!(tool_text(&v)["status"], "done", "the chain must close: {v}");

        shutdown.request();
    }

    // ── G4: `pm_submit_task` doc_refs (plan §7) ──────────────────────────

    /// Stub doc service for `GatewayClient::validate_doc_refs`: each entry
    /// is `(ref, canonical_doc_id)` — refs not listed come back
    /// `not_found`. The canonical id deliberately **differs** from the
    /// submitted path: the G4 fix records what the doc service resolved,
    /// and a stub that echoed the input could not tell that apart from the
    /// old store-the-string behavior.
    ///
    /// The path comes from `DOC_REFS_VALIDATE_GATEWAY_PATH`, the same
    /// shared constant the implementation builds its URL from — so by
    /// construction this stub can no longer catch a wrong path (the old
    /// stub mounted the same wrong literal the code did, and the two
    /// agreed with each other while production 404'd). The path itself is
    /// checked against the **real** doc router in
    /// `tests/doc_refs_route_e2e.rs`; what this stub checks is the
    /// payload/verdict handling, which needs no real service.
    async fn stub_doc(found: &[(&'static str, &'static str)]) -> String {
        let found: Vec<(String, String)> = found
            .iter()
            .map(|(r, id)| (r.to_string(), id.to_string()))
            .collect();
        let app = Router::new().route(
            acowork_core::doc_layout::DOC_REFS_VALIDATE_GATEWAY_PATH,
            post(move |Json(body): Json<Value>| {
                let found = found.clone();
                async move {
                    let refs = body["refs"].as_array().cloned().unwrap_or_default();
                    let results: Vec<Value> = refs
                        .iter()
                        .map(|r| {
                            let s = r.as_str().unwrap_or_default();
                            match found.iter().find(|(f, _)| f == s) {
                                Some((_, id)) => json!({
                                    "ref": s, "status": "found", "doc_id": id, "path": s
                                }),
                                None => json!({"ref": s, "status": "not_found"}),
                            }
                        })
                        .collect();
                    let all = results.iter().all(|o| o["status"] == "found");
                    axum::Json(json!({"results": results, "all_found": all}))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        format!("http://{addr}")
    }

    /// Stub that answers the validation call itself a 4xx — the doc side
    /// refusing the request (oversized batch, malformed body), which is a
    /// broken call, not an outage.
    async fn stub_doc_rejecting() -> String {
        let app = Router::new().route(
            acowork_core::doc_layout::DOC_REFS_VALIDATE_GATEWAY_PATH,
            post(|| async {
                (
                    axum::http::StatusCode::BAD_REQUEST,
                    axum::Json(json!({"error": "too many refs: 51 (max 50)"})),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        format!("http://{addr}")
    }

    /// MCP state wired to a gateway URL (the doc-validation stub), with the
    /// store handle exposed — G4 tests need both the tool surface and the
    /// human-side store operations the tool surface deliberately lacks.
    async fn mcp_state_with_gateway(gateway_url: String) -> (Router, Arc<dyn PmStore>) {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = PmConfig {
            data_dir: tmp.path().to_path_buf(),
            ..Default::default()
        };
        let store: Arc<dyn PmStore> = Arc::new(SqlitePmStore::open(cfg).unwrap());
        let state = McpState {
            store: store.clone(),
            agent_dir: Arc::new(NoopAgentDirectory),
            gateway: Some((gateway_url, None)),
        };
        let router = Router::new()
            .route("/mcp", post(jsonrpc_endpoint))
            .with_state(state);
        // The tempdir must outlive this function (the store writes into it
        // for the rest of the test); leaking it is the test-module's
        // cheapest honest lifetime management.
        std::mem::forget(tmp);
        (router, store)
    }

    /// Claimable task for `actor`: created and assigned to self. Since
    /// ADR-125 D5 there is no approval step to perform first.
    async fn claimable_task(
        router: &Router,
        store: &Arc<dyn PmStore>,
        actor: &str,
        id: u64,
    ) -> String {
        let pid = project_with_owner(router, actor, "G4").await;
        let tid = create_task(
            router,
            actor,
            id,
            json!({ "project_id": pid, "title": "t", "assignee": actor }),
        )
        .await;
        // ADR-125 revision (2026-12): an agent-created card waits for the
        // creation approval. These tests are about submit/doc-refs, not the
        // gate — the helper walks the card through it, as a human would.
        store
            .review_task(&TaskId::parse(&tid).unwrap(), true, "human", None)
            .await
            .unwrap();
        tid
    }

    /// G4 happy path: validated refs are recorded **as the canonical doc
    /// ids the doc service resolved** and readable back from `pm_get_task`
    /// (`result.doc_refs`) — that read-back is what lets the desktop panel
    /// render the deliverables as links that survive a rename.
    #[tokio::test(flavor = "multi_thread")]
    async fn submit_with_doc_refs_records_and_reads_back() {
        let (router, store) =
            mcp_state_with_gateway(stub_doc(&[("Projects/p-1/技术方案/x.md", "doc-4f2a")]).await)
                .await;
        let actor = "g4-eng";
        let tid = claimable_task(&router, &store, actor, 2).await;

        let v = call_tool(
            &router,
            Some(actor),
            3,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(v["error"].is_null(), "claim: {v}");

        let v = call_tool(
            &router,
            Some(actor),
            4,
            "pm_submit_task",
            json!({
                "task_id": tid,
                "text": "delivered",
                "doc_refs": ["Projects/p-1/技术方案/x.md"],
            }),
        )
        .await;
        assert!(v["error"].is_null(), "submit: {v}");
        assert_eq!(
            tool_text(&v)["result"]["doc_refs"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        let v = call_tool(
            &router,
            Some(actor),
            5,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        let chk = tool_text(&v);
        assert_eq!(chk["status"], "submitted");
        assert_eq!(
            chk["result"]["doc_refs"][0], "doc-4f2a",
            "the canonical id is recorded, not the submitted path"
        );
    }

    /// G4 review fix: two refs naming one document (the path and its id)
    /// collapse into one recorded entry — the panel must not render the
    /// same deliverable twice because the submitter spelled it two ways.
    #[tokio::test(flavor = "multi_thread")]
    async fn submit_doc_refs_collapse_to_canonical_ids() {
        let (router, store) = mcp_state_with_gateway(
            stub_doc(&[
                ("Projects/p-1/技术方案/x.md", "doc-4f2a"),
                ("doc-4f2a", "doc-4f2a"),
            ])
            .await,
        )
        .await;
        let actor = "g4-eng-dup";
        let tid = claimable_task(&router, &store, actor, 2).await;
        let v = call_tool(
            &router,
            Some(actor),
            3,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(v["error"].is_null(), "claim: {v}");

        let v = call_tool(
            &router,
            Some(actor),
            4,
            "pm_submit_task",
            json!({
                "task_id": tid,
                "text": "delivered",
                "doc_refs": ["Projects/p-1/技术方案/x.md", "doc-4f2a"],
            }),
        )
        .await;
        assert!(v["error"].is_null(), "submit: {v}");
        let refs = tool_text(&v)["result"]["doc_refs"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(refs, vec![json!("doc-4f2a")], "one doc, one entry");
    }

    /// G4 review fix: a 4xx from the doc validation call is a broken call,
    /// not an outage — it must surface as `bad_request`, never as the
    /// "retry later" `doc_service_unavailable` (retrying identical input
    /// fails identically).
    #[tokio::test(flavor = "multi_thread")]
    async fn submit_doc_refs_validation_rejection_is_bad_request() {
        let (router, store) = mcp_state_with_gateway(stub_doc_rejecting().await).await;
        let actor = "g4-eng-4xx";
        let tid = claimable_task(&router, &store, actor, 2).await;
        let v = call_tool(
            &router,
            Some(actor),
            3,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(v["error"].is_null(), "claim: {v}");

        let v = call_tool(
            &router,
            Some(actor),
            4,
            "pm_submit_task",
            json!({ "task_id": tid, "text": "x", "doc_refs": ["a.md"] }),
        )
        .await;
        let (_, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(prefix, "bad_request", "msg: {msg}");
        assert!(
            msg.contains("too many refs"),
            "doc's own text must survive: {msg}"
        );

        let v = call_tool(
            &router,
            Some(actor),
            5,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert_eq!(
            tool_text(&v)["status"],
            "in_progress",
            "refusal must not transition"
        );
    }

    /// G4 refusal: an unresolved ref fails the submission loudly — it is
    /// never silently dropped — and the task state is untouched (the
    /// validation happens before the transition).
    #[tokio::test(flavor = "multi_thread")]
    async fn submit_with_unresolved_doc_ref_is_refused() {
        let (router, store) = mcp_state_with_gateway(stub_doc(&[]).await).await;
        let actor = "g4-eng2";
        let tid = claimable_task(&router, &store, actor, 2).await;
        let v = call_tool(
            &router,
            Some(actor),
            3,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(v["error"].is_null(), "claim: {v}");

        let v = call_tool(
            &router,
            Some(actor),
            4,
            "pm_submit_task",
            json!({ "task_id": tid, "text": "x", "doc_refs": ["不存在的.md"] }),
        )
        .await;
        let (_, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(prefix, "bad_request", "msg: {msg}");
        assert!(msg.contains("doc_refs_unresolved"), "msg: {msg}");
        assert!(
            msg.contains("不存在的.md"),
            "the offending ref must be named: {msg}"
        );

        let v = call_tool(
            &router,
            Some(actor),
            5,
            "pm_get_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert_eq!(
            tool_text(&v)["status"],
            "in_progress",
            "refusal must not transition"
        );
    }

    /// G4 without a Gateway connection (dev mode): `doc_refs` cannot be
    /// validated at all — refuse explicitly rather than accept unchecked.
    #[tokio::test]
    async fn submit_doc_refs_without_gateway_is_refused() {
        let (router, store) = test_router_and_store().await;
        let actor = "g4-noweb";
        let tid = claimable_task(&router, &store, actor, 2).await;
        let v = call_tool(
            &router,
            Some(actor),
            3,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(v["error"].is_null(), "claim: {v}");

        let v = call_tool(
            &router,
            Some(actor),
            4,
            "pm_submit_task",
            json!({ "task_id": tid, "text": "x", "doc_refs": ["a.md"] }),
        )
        .await;
        let (_, prefix, msg) = assert_rpc_error(&v);
        assert_eq!(prefix, "doc_service_unavailable", "msg: {msg}");
    }

    /// G4 backward compatibility: a submission without `doc_refs` behaves
    /// exactly as before — no doc call, and the recorded result carries the
    /// field as an empty list.
    #[tokio::test(flavor = "multi_thread")]
    async fn submit_without_doc_refs_is_unchanged() {
        // The stub would refuse any ref; a refs-less submit must never reach
        // it, so a green submit here IS the assertion.
        let (router, store) = mcp_state_with_gateway(stub_doc(&[]).await).await;
        let actor = "g4-legacy";
        let tid = claimable_task(&router, &store, actor, 2).await;
        let v = call_tool(
            &router,
            Some(actor),
            3,
            "pm_claim_task",
            json!({ "task_id": tid }),
        )
        .await;
        assert!(v["error"].is_null(), "claim: {v}");

        let v = call_tool(
            &router,
            Some(actor),
            4,
            "pm_submit_task",
            json!({ "task_id": tid, "text": "plain result" }),
        )
        .await;
        assert!(v["error"].is_null(), "legacy submit: {v}");
        assert_eq!(tool_text(&v)["status"], "submitted");
        assert_eq!(
            tool_text(&v)["result"]["doc_refs"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
    }
}

/// The Gateway classification convention (see `McpFace::path`'s doc): a face
/// path is `mcp` or ends in `-mcp`. Asserted here because the proxy that
/// depends on it lives in another crate and cannot import this list.
#[cfg(test)]
mod face_path_tests {
    use super::McpFace;

    fn classifies_as_mcp_path(path: &str) -> bool {
        let first = path
            .trim_start_matches('/')
            .split('/')
            .next()
            .unwrap_or_default();
        first == "mcp" || first.ends_with("-mcp")
    }

    #[test]
    fn face_paths_follow_the_naming_convention() {
        for face in McpFace::ALL {
            assert!(
                classifies_as_mcp_path(face.path()),
                "{}: face path {:?} must be \"mcp\" or end in \"-mcp\", else the                  Gateway reverse proxy classifies it as REST, strips X-MCP-Actor                  and every write tool 403s with anonymous identity",
                face.server_name(),
                face.path()
            );
        }
    }

    #[test]
    fn face_paths_and_server_names_are_unique() {
        let mut paths: Vec<&str> = McpFace::ALL.iter().map(|f| f.path()).collect();
        paths.sort_unstable();
        let unique = paths.len();
        paths.dedup();
        assert_eq!(paths.len(), unique, "two faces share one path");

        let mut names: Vec<&str> = McpFace::ALL.iter().map(|f| f.server_name()).collect();
        names.sort_unstable();
        let unique = names.len();
        names.dedup();
        assert_eq!(names.len(), unique, "two faces share one serverInfo.name");
    }
}

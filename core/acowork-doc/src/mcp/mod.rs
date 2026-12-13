//! MCP (Model Context Protocol) HTTP Server — JSON-RPC over HTTP.
//!
//! Mirrors the acowork-pm MCP server (same protocol subset + error
//! mapping) so Agents get a uniform `doc_*` tool experience.
//!
//! ## Protocol
//!
//! Single `POST /mcp` endpoint, JSON-RPC 2.0:
//!
//! | JSON-RPC method | 说明 |
//! |-----------------|------|
//! | `initialize` | 握手：返回协议版本 + `capabilities.tools` + `serverInfo` |
//! | `notifications/initialized` | 客户端初始化完成通知（不回响应，202） |
//! | `tools/list` | 列出工具（见 [`manifest::DOC_TOOL_MANIFEST`]） |
//! | `tools/call` | 调用工具（见 [`tools::dispatch`]） |
//!
//! The server is **stateless** — every request authenticates on its own
//! via the `X-MCP-Actor` header (populated by the Gateway catalog with the
//! `{instance_id}` template, see Gateway `build_available_mcps`). The
//! header value is the runtime instance identity — a UUID (ADR-073),
//! not the package id (reverse-DNS).
//!
//! ## Layering (ADR-040 style)
//!
//! `tools.rs` dispatches to the **service traits** only (`DocumentService`,
//! `DirectoryService`, `RequestService`, `SearchService` via [`crate::state::DocState`]) —
//! never to `store`/`types` directly, same rule as the REST layer. The MCP
//! layer additionally maps human-readable `path` arguments (`项目A/纪要.md`)
//! onto the library's `dir_id` + filename addressing, because Agents do not
//! see internal `dir-*` ids.
//!
//! ## Security (design §9)
//!
//! - Anonymous (`X-MCP-Actor` absent): read-only tools only
//!   (`doc_list` / `doc_read` / `doc_stat` / `doc_search` /
//!   `doc_check_request`) — mutation tools return 403 `forbidden`, and the
//!   read tools skip the node ACL (the Gateway proxy is the boundary that
//!   keeps anonymous callers out; see `service::acl`).
//! - **Reads are ACL-gated too**, by the agent's own instance identity:
//!   `doc_list` / `doc_read` / `doc_stat` / `doc_search` and the review /
//!   trash listings answer an ACL denial for a node the agent holds no
//!   `view` on. Without this, a user with no access to a document could
//!   read it through their own agent — the proxy is one prompt away. A
//!   grant is issued the way any share is: add the agent as a principal in
//!   the document's permission card.
//! - Writes carry the authenticated **runtime instance identity** (UUID,
//!   ADR-073) and record it as `submitted_by` /
//!   `ImportSource.instance_id`. The Gateway doc_proxy validates the
//!   header value against `installed_agents` (which is keyed by
//!   instance_id), so an attacker cannot forge it from the client side.
//! - **Governance is orthogonal to the verb** (`service::policy`): every
//!   content write goes through `doc_write`, and `gate_write` decides
//!   whether it applies now or becomes a `pending` review request.
//!   Structural operations (`doc_move` / `doc_remove`) are ownership-gated.
//! - Version concurrency (`if_version`) and the PR review flow are enforced
//!   by the service layer (design §5.4).
//!
//! ## Mounting
//!
//! `mcp_router(state)` returns `Router<()>` merged by
//! [`crate::server::DocService::router`] alongside the REST router. Public
//! endpoint: `http://{gw}/api/doc/mcp` (Gateway reverse proxy strips
//! `/api/doc` and forwards `X-MCP-Actor` only when the agent is installed).
//!
//! Design ref: `docs/design/zh/20-doc-online-document.md` §6 / §9.

pub mod manifest;
pub mod tools;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::api::ApiError;
use crate::error::DocError;
use crate::limit::transport_ceiling;
use crate::state::DocState;

/// MCP 协议版本（与 acowork-mcp 客户端握手版本一致）。
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
/// JSON-RPC 2.0 版本。
pub const JSONRPC_VERSION: &str = "2.0";

// JSON-RPC 标准错误码
const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const INTERNAL_ERROR: i32 = -32603;
// 自定义服务错误码（-32000.. 服务端错误区段）——客户端按 [permission] 分类
const CODE_FORBIDDEN: i32 = -32002;

impl DocError {
    /// MCP JSON-RPC error code（协议级之外的业务错误映射）。
    ///
    /// - `Forbidden` / `AclDenied` → -32002（客户端分类为 `[permission]`，不重试）
    /// - 其余 `DocError` → -32603（内部错误）
    ///
    /// `AclDenied` 必须走权限码：它是**节点 ACL** 的拒绝（"你能看但不能改"），
    /// 而 `-32603` 会让客户端把一次权限拒绝当成服务端故障去重试——正是这类写入
    /// 最不该重试。早先只有 `Forbidden` 在映射里，ACL 拒绝因此一直被误分类。
    pub fn mcp_error_code(&self) -> i32 {
        match self {
            DocError::Forbidden(_)
            | DocError::AclDenied { .. }
            | DocError::RootLibraryForbidden
            | DocError::RootDocumentForbidden => CODE_FORBIDDEN,
            _ => INTERNAL_ERROR,
        }
    }
}

/// 构建 MCP HTTP Server 路由（JSON-RPC，`POST /mcp`）。
pub fn mcp_router(state: DocState) -> Router {
    Router::new()
        .route("/mcp", post(jsonrpc_endpoint))
        .with_state(state)
}

/// Calling execution session (`X-MCP-Session`). Distinct from the MCP
/// protocol `Mcp-Session-Id` header on the HTTP transport — same contract
/// as acowork-pm so a `pending_review` can wake its proposer later.
fn extract_source_session(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-mcp-session")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 从 header 读取可信调用方 **runtime instance id**（UUID, ADR-073）。
///
/// 由 Gateway catalog 通过 `{instance_id}` 模板注入（仅在 agent 已安装且
/// `is_installed(instance_id)` 通过时才会被 doc_proxy 转发）；缺失或
/// 未通过校验 = 匿名（只读工具）。
///
/// 返回的字符串语义上是 *runtime instance*，不是 package id — 它必须能在
/// `state.actors` 等缓存里被当作 HashMap key 直接查表。
fn extract_actor(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-mcp-actor")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
}

/// 入站 JSON-RPC 请求（MCP 客户端 → 服务端）。
#[derive(Debug, serde::Deserialize)]
struct JsonRpcRequest {
    jsonrpc: String,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

/// `POST /mcp` —— JSON-RPC 单一入口。
///
/// 请求体：`{"jsonrpc":"2.0","id":1,"method":"...","params":{...}}`
/// 身份：`X-MCP-Actor` header（可选；缺失视为匿名只读）。
///
/// 请求体由本函数自己按 [`transport_ceiling`] 限长（而不是交给
/// `DefaultBodyLimit` 层）：工具参数里可能带着整篇文档内容，超限时必须
/// 回与 REST 相同的 `payload_too_large` JSON 信封，而不是 axum 的纯文本
/// 拒绝——否则调用方分不清「太大了」和「JSON 坏了」。
#[tracing::instrument(skip(state, req))]
pub async fn jsonrpc_endpoint(
    State(state): State<DocState>,
    headers: HeaderMap,
    req: Request,
) -> Response {
    let actor = extract_actor(&headers);
    let source_session_id = extract_source_session(&headers);

    let ceiling = transport_ceiling(state.config.max_doc_size_bytes);
    let body = match axum::body::to_bytes(req.into_body(), ceiling).await {
        Ok(b) => b,
        Err(_) => {
            return ApiError::from(DocError::PayloadTooLarge {
                size: None,
                max: state.config.max_doc_size_bytes,
            })
            .into_response();
        }
    };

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
    let request_id = parsed.get("id").cloned();

    // 批处理不支持（acowork 客户端单发）
    let req: JsonRpcRequest = match serde_json::from_value(parsed) {
        Ok(r) => r,
        Err(e) => {
            return rpc_error(request_id, INVALID_REQUEST, format!("invalid request: {e}"));
        }
    };

    if req.jsonrpc != JSONRPC_VERSION {
        return rpc_error(
            req.id,
            INVALID_REQUEST,
            "jsonrpc version must be 2.0".into(),
        );
    }

    mcp_guarded(
        req.id.clone(),
        handle_request(state, actor, source_session_id, req),
    )
    .await
}

/// 分发 JSON-RPC 方法到协议处理，并在 handler panic 时给出 JSON-RPC 错误。
///
/// A panic inside a tool unwinds the connection's task, and hyper then
/// closes the socket **without a response** — the caller sees a transport
/// failure and no error code at all. The guard turns that into a normal
/// JSON-RPC error, so a broken tool is reported as a broken tool instead of
/// looking like a dead server. See [`crate::panic_guard`].
async fn mcp_guarded<F>(id: Option<Value>, fut: F) -> Response
where
    F: std::future::Future<Output = Response>,
{
    match crate::panic_guard::catch_panic(fut).await {
        Ok(resp) => resp,
        Err(msg) => {
            tracing::error!(
                panic = %msg,
                "MCP request panicked — answered with a JSON-RPC error instead of dropping the connection"
            );
            rpc_error(id, INTERNAL_ERROR, format!("internal error: {msg}"))
        }
    }
}

/// 分发 JSON-RPC 方法到协议处理。
async fn handle_request(
    state: DocState,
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
                    "name": "acowork-doc",
                    "version": env!("CARGO_PKG_VERSION")
                }
            });
            rpc_result(id, result)
        }

        // 客户端初始化完成通知——按协议不回响应（202 空体）
        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),

        "tools/list" => {
            let tools = manifest::manifest_tools();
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

            match tools::dispatch(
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
                    // 业务错误 → JSON-RPC error，message 带错误码前缀使
                    // 客户端 [permission]/[permanent] 分类生效
                    let msg = format!("{}: {}", e.code(), e);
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

// ── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use tower::ServiceExt;

    async fn raw(body: &str, actor: Option<&str>) -> (StatusCode, Value) {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg = crate::config::DocConfig {
            data_dir: tmp.path().to_path_buf(),
            ..Default::default()
        };
        let state = DocState::new(cfg).await.unwrap();
        let router = mcp_router(state);
        let mut builder = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json");
        if let Some(a) = actor {
            builder = builder.header("x-mcp-actor", a);
        }
        let resp = router
            .oneshot(builder.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    /// Same as [`raw`], but against a caller-owned router.
    ///
    /// [`raw`] builds a fresh temporary library per call, which is fine for
    /// single-call shapes and useless for a scenario: creating a directory and
    /// then listing the root cannot be observed across two isolated libraries.
    async fn raw_shared(
        router: &axum::Router,
        body: &str,
        actor: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json");
        if let Some(a) = actor {
            builder = builder.header("x-mcp-actor", a);
        }
        let resp = router
            .clone()
            .oneshot(builder.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    /// A router over one durable temporary library, for multi-step tests.
    async fn shared_router() -> (axum::Router, tempfile::TempDir) {
        let (router, tmp, _state) = shared_router_with_state().await;
        (router, tmp)
    }

    /// Same, plus the state handle — for tests that must seed a library the
    /// MCP face refuses to create (see [`seed_library`]).
    async fn shared_router_with_state() -> (axum::Router, tempfile::TempDir, DocState) {
        let tmp = tempfile::TempDir::new().unwrap();
        let cfg = crate::config::DocConfig {
            data_dir: tmp.path().to_path_buf(),
            ..Default::default()
        };
        let state = DocState::new(cfg).await.unwrap();
        (mcp_router(state.clone()), tmp, state)
    }

    /// A panicking tool must still produce a **response**: a JSON-RPC error
    /// the caller can read, not a dropped connection.
    ///
    /// This is the shape the `doc_search` panic had — the caller saw the MCP
    /// server as unreachable and could not tell a broken tool from a dead
    /// service.
    #[tokio::test]
    async fn a_panicking_request_answers_with_a_jsonrpc_error() {
        let resp = mcp_guarded(Some(json!(7)), async { panic!("boom") }).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["id"], json!(7));
        assert_eq!(v["error"]["code"], json!(INTERNAL_ERROR));
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(msg.contains("boom"), "message should name the panic: {msg}");
    }

    /// The guard must not change the answer of a request that works.
    #[tokio::test]
    async fn a_working_request_is_untouched_by_the_guard() {
        let resp = mcp_guarded(Some(json!(8)), async { rpc_result(Some(json!(8)), json!({"ok": true})) }).await;
        let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["result"]["ok"], json!(true));
    }

    /// Seed a top-level library the way the human client does it
    /// (`POST /api/doc/libraries`), bypassing MCP.
    ///
    /// The MCP face now refuses root-level creation outright
    /// (`RootLibraryForbidden`), so a multi-step test that needs a library has
    /// to build it here. `creator` is the ownership stamp the structural gates
    /// read — pass the actor that has to manage the library.
    async fn seed_library(state: &DocState, name: &str, creator: Option<&str>) -> String {
        use crate::service::directory::{CreateDirectoryInput, DirectoryService};
        state
            .dirs
            .create(CreateDirectoryInput {
                parent_dir_id: crate::types::ROOT_DIR_ID.to_string(),
                name: name.to_string(),
                creator: creator.map(str::to_string),
                icon: None,
                description: None,
            })
            .await
            .unwrap_or_else(|e| panic!("seed library {name}: {e:?}"))
            .dir_id
    }

    async fn call_shared(
        router: &axum::Router,
        name: &str,
        args: Value,
        actor: Option<&str>,
    ) -> Value {
        let payload = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": args }
        });
        let (_status, value) = raw_shared(router, &payload.to_string(), actor).await;
        value
    }

    async fn call(name: &str, args: Value, actor: Option<&str>) -> Value {
        let payload = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": args }
        });
        let (_status, value) = raw(&payload.to_string(), actor).await;
        value
    }

    /// 解析成功调用响应中的 `result.content[0].text`（JSON 文本）。
    fn content(value: &Value) -> Value {
        let text = value["result"]["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text).unwrap()
    }

    const TEST_ACTOR: &str = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";

    /// 回归：文档上限是 MB 级，`doc_read` 一次回全文就是上下文炸弹。
    /// 正文按 `MAX_TEXT_CHUNK` 字符分块，截断时明说下一个 offset。
    #[tokio::test]
    async fn doc_read_windows_long_content() {
        let (router, _tmp, state) = shared_router_with_state().await;
        seed_library(&state, "库", Some(TEST_ACTOR)).await;
        let v = call_shared(
            &router,
            "doc_write",
            json!({ "ref": "库/big.md", "mode": "create", "content": "字".repeat(30_000) }),
            Some(TEST_ACTOR),
        )
        .await;
        assert!(v["error"].is_null(), "write: {v}");

        let v = call_shared(&router, "doc_read", json!({ "ref": "库/big.md" }), None).await;
        let first = content(&v);
        assert_eq!(
            first["content"].as_str().unwrap().chars().count(),
            acowork_core::mcp_page::MAX_TEXT_CHUNK
        );
        assert_eq!(first["content_chars"], 30_000);
        assert_eq!(first["truncated"], true);
        assert!(
            first["notice"].as_str().unwrap().contains("offset=20000"),
            "the notice must say where to continue: {first}"
        );

        let v = call_shared(
            &router,
            "doc_read",
            json!({ "ref": "库/big.md", "offset": 20_000 }),
            None,
        )
        .await;
        let second = content(&v);
        assert_eq!(second["content"].as_str().unwrap().chars().count(), 10_000);
        assert!(second.get("truncated").is_none(), "{second}");
    }

    /// 目录列表同样受统一页大小约束：要 500 条也只给 20 条，并说明下一页。
    #[tokio::test]
    async fn doc_list_pages_at_twenty_and_says_so() {
        let (router, _tmp, state) = shared_router_with_state().await;
        seed_library(&state, "库", Some(TEST_ACTOR)).await;
        for i in 0..25 {
            let v = call_shared(
                &router,
                "doc_write",
                json!({ "ref": format!("库/n{i:02}.md"), "mode": "create", "content": "x" }),
                Some(TEST_ACTOR),
            )
            .await;
            assert!(v["error"].is_null(), "write {i}: {v}");
        }

        let v = call_shared(
            &router,
            "doc_list",
            json!({ "path": "库", "limit": 500 }),
            None,
        )
        .await;
        let first = content(&v);
        assert_eq!(first["limit"], 20, "{first}");
        assert_eq!(first["returned"], 20);
        assert_eq!(first["total"], 25);
        assert_eq!(first["truncated"], true);
        assert!(
            first["notice"].as_str().unwrap().contains("offset=20"),
            "{first}"
        );

        let v = call_shared(
            &router,
            "doc_list",
            json!({ "path": "库", "offset": 20 }),
            None,
        )
        .await;
        let second = content(&v);
        assert_eq!(second["returned"], 5);
        assert_eq!(second["has_more"], false);
        assert!(second.get("truncated").is_none(), "{second}");
    }

    #[tokio::test]
    async fn initialize_returns_server_info() {
        let (status, value) = raw(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(value["result"]["serverInfo"]["name"], "acowork-doc");
        assert_eq!(value["result"]["protocolVersion"], "2024-11-05");
    }

    #[tokio::test]
    async fn tools_list_returns_manifest() {
        let (status, value) = raw(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let tools = value["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 15);
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        for expected in [
            "doc_list",
            "doc_read",
            "doc_stat",
            "doc_grep",
            "doc_write",
            "doc_edit",
            "doc_move",
            "doc_remove",
            "doc_check_request",
            "doc_mkdir",
            "doc_search",
        ] {
            assert!(names.contains(&expected), "missing {expected}: {names:?}");
        }
    }

    #[tokio::test]
    async fn unknown_method_returns_method_not_found() {
        let (status, value) = raw(
            r#"{"jsonrpc":"2.0","id":3,"method":"bogus","params":{}}"#,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK); // JSON-RPC errors ride in 200 bodies
        assert_eq!(value["error"]["code"], METHOD_NOT_FOUND);
    }

    /// A misspelled argument name must be an error naming the key, not a
    /// silently dropped field (which would "succeed" while writing nothing).
    #[tokio::test]
    async fn misspelled_argument_names_the_field_instead_of_vanishing() {
        let (router, _tmp) = shared_router().await;
        let v = call_shared(
            &router,
            "doc_write",
            json!({ "ref": "a.md", "mode": "create", "conten": "typo" }),
            Some("3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d"),
        )
        .await;
        let msg = v["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(msg.contains("conten"), "must name the offending key: {v}");
        assert!(msg.contains("content"), "must list accepted names: {v}");
        // And nothing was created.
        let v = call_shared(&router, "doc_list", json!({}), None).await;
        assert_eq!(content(&v)["items"].as_array().unwrap().len(), 0, "{v}");
    }

    #[tokio::test]
    async fn anonymous_write_tool_is_forbidden() {
        let value = call("doc_mkdir", json!({ "path": "新目录" }), None).await;
        assert_eq!(value["error"]["code"], CODE_FORBIDDEN, "{value}");
        assert!(
            value["error"]["message"]
                .as_str()
                .unwrap()
                .contains("forbidden"),
            "{value}"
        );
    }

    /// The root layer is human-only: a `doc_mkdir` path with no `/` would
    /// create a library. The refusal carries the permission code (not an
    /// internal error), so a model classifies it as `[permission]` and does
    /// not spend another tool call retrying it.
    #[tokio::test]
    async fn mkdir_at_the_root_is_refused_as_forbidden() {
        let (router, _tmp) = shared_router().await;
        let v = call_shared(
            &router,
            "doc_mkdir",
            json!({ "path": "研发" }),
            Some("3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d"),
        )
        .await;
        assert_eq!(v["error"]["code"], CODE_FORBIDDEN, "{v}");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("human client"),
            "the message must say who creates a library: {v}"
        );
        // Nothing was planted at the root.
        let v = call_shared(&router, "doc_list", json!({}), None).await;
        assert_eq!(content(&v)["total"], 0, "{v}");
    }

    #[tokio::test]
    async fn anonymous_read_tool_is_allowed() {
        let value = call("doc_list", json!({}), None).await;
        assert!(value.get("error").is_none(), "{value}");
        let payload = content(&value);
        let items = payload["items"].as_array().unwrap();
        assert!(items.is_empty());
    }

    // ── P2: review queue, trash, and directory pruning ───────────────────

    const P2_ACTOR: Option<&str> = Some("3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d");

    #[tokio::test]
    async fn rmdir_refuses_a_non_empty_directory_and_never_cascades() {
        let (router, _tmp, state) = shared_router_with_state().await;
        let actor = P2_ACTOR;

        // One level at a time: the parent must exist first. The library itself
        // is human-only (MCP refuses root-level creation), so seed it.
        seed_library(&state, "p2-rmdir", actor).await;
        let v = call_shared(
            &router,
            "doc_mkdir",
            json!({ "path": "p2-rmdir/empty" }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "mkdir child: {v}");

        // Empty: removable.
        let v = call_shared(
            &router,
            "doc_rmdir",
            json!({ "path": "p2-rmdir/empty" }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "empty dir should be removable: {v}");
        assert_eq!(content(&v)["removed"], true);

        // Non-empty: refused, and the refusal names the contents.
        let v = call_shared(
            &router,
            "doc_mkdir",
            json!({ "path": "p2-rmdir/busy" }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "mkdir busy: {v}");
        let v = call_shared(
            &router,
            "doc_write",
            json!({
                "ref": "p2-rmdir/busy/note.md",
                "mode": "create",
                "content": "keep me"
            }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "write: {v}");

        let v = call_shared(
            &router,
            "doc_rmdir",
            json!({ "path": "p2-rmdir/busy" }),
            actor,
        )
        .await;
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(
            msg.contains("not empty"),
            "a populated directory must be refused: {v}"
        );

        // The document is still there: nothing cascaded.
        let v = call_shared(
            &router,
            "doc_read",
            json!({ "ref": "p2-rmdir/busy/note.md" }),
            actor,
        )
        .await;
        assert!(
            v["error"].is_null(),
            "doc must survive the refused rmdir: {v}"
        );
        assert_eq!(content(&v)["content"], "keep me");

        // The root is never removable.
        let v = call_shared(&router, "doc_rmdir", json!({ "path": "" }), actor).await;
        assert!(!v["error"].is_null(), "root removal must be refused: {v}");
    }

    /// Regression: `{"removed": true}` must mean the directory is gone from the
    /// tree, not just that the handler returned. The service used to mark only
    /// the subtree beneath the target, never the target's own entry in its
    /// parent index, so `doc_list` kept listing it and a second `doc_rmdir`
    /// reported success again.
    #[tokio::test]
    async fn rmdir_really_removes_the_directory_from_the_tree() {
        let (router, _tmp, state) = shared_router_with_state().await;
        let actor = P2_ACTOR;

        seed_library(&state, "p3-gone", actor).await;
        let v = call_shared(
            &router,
            "doc_mkdir",
            json!({ "path": "p3-gone/leaf" }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "mkdir leaf: {v}");
        let v = call_shared(
            &router,
            "doc_rmdir",
            json!({ "path": "p3-gone/leaf" }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "rmdir: {v}");
        assert_eq!(content(&v)["removed"], true);

        // 1. no longer listed under its parent …
        let v = call_shared(&router, "doc_list", json!({ "path": "p3-gone" }), actor).await;
        assert!(v["error"].is_null(), "list: {v}");
        let names: Vec<String> = content(&v)["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["name"].as_str().unwrap_or_default().to_string())
            .collect();
        assert!(
            !names.contains(&"leaf".to_string()),
            "removed dir still listed: {names:?}"
        );

        // 2. a second removal fails instead of reporting success twice …
        let v = call_shared(
            &router,
            "doc_rmdir",
            json!({ "path": "p3-gone/leaf" }),
            actor,
        )
        .await;
        assert!(!v["error"].is_null(), "second rmdir must fail: {v}");

        // 3. … and the name is free again.
        let v = call_shared(
            &router,
            "doc_mkdir",
            json!({ "path": "p3-gone/leaf" }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "name must be reusable: {v}");
    }

    /// Regression: pruning a directory is a structural op, so it carries the
    /// same ownership gate as `doc_move` / `doc_remove` — and the same one the
    /// REST face (`DELETE /api/dirs/:id` → `AclTarget::Dir` + `Edit`) applies.
    /// The gate governs directories *inside* a library; a root-level directory
    /// is a library, and the shelf is not ownership's to decide (see the last
    /// block).
    #[tokio::test]
    async fn rmdir_is_ownership_gated() {
        let (router, _tmp, state) = shared_router_with_state().await;
        const OWNER: Option<&str> = Some("11111111-2222-4333-8444-555555555555");
        const OTHER: Option<&str> = Some("99999999-8888-4777-8666-555555555555");

        seed_library(&state, "p3-mine", OWNER).await;
        let v = call_shared(
            &router,
            "doc_mkdir",
            json!({ "path": "p3-mine/bucket" }),
            OWNER,
        )
        .await;
        assert!(v["error"].is_null(), "mkdir bucket: {v}");

        // Someone else cannot remove it …
        let v = call_shared(
            &router,
            "doc_rmdir",
            json!({ "path": "p3-mine/bucket" }),
            OTHER,
        )
        .await;
        assert_eq!(v["error"]["code"], CODE_FORBIDDEN, "{v}");
        // … and it is still there afterwards.
        let v = call_shared(&router, "doc_list", json!({ "path": "p3-mine" }), OWNER).await;
        let names: Vec<String> = content(&v)["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["name"].as_str().unwrap_or_default().to_string())
            .collect();
        assert!(
            names.contains(&"bucket".to_string()),
            "dir must survive: {names:?}"
        );

        // The owner can.
        let v = call_shared(
            &router,
            "doc_rmdir",
            json!({ "path": "p3-mine/bucket" }),
            OWNER,
        )
        .await;
        assert!(v["error"].is_null(), "owner rmdir: {v}");

        // The shelf outranks ownership: the agent that created the library
        // cannot prune it, and is told so by the rule rather than by an ACL.
        let v = call_shared(&router, "doc_rmdir", json!({ "path": "p3-mine" }), OWNER).await;
        assert_eq!(v["error"]["code"], CODE_FORBIDDEN, "{v}");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("human"),
            "the refusal must name the rule: {v}"
        );
        let v = call_shared(&router, "doc_list", json!({}), OWNER).await;
        let names: Vec<String> = content(&v)["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["name"].as_str().unwrap_or_default().to_string())
            .collect();
        assert!(
            names.contains(&"p3-mine".to_string()),
            "a library must survive any agent rmdir: {names:?}"
        );
    }

    /// Regression: "empty" counts the recycle bin. Otherwise pruning strands
    /// the slot and `doc_restore` resurrects a document into a directory that
    /// no listing can show.
    #[tokio::test]
    async fn rmdir_refuses_while_the_recycle_bin_still_targets_it() {
        let (router, _tmp, state) = shared_router_with_state().await;
        let actor = P2_ACTOR;

        seed_library(&state, "p3-bin", actor).await;
        let v = call_shared(
            &router,
            "doc_mkdir",
            json!({ "path": "p3-bin/inner" }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "mkdir inner: {v}");
        let v = call_shared(
            &router,
            "doc_write",
            json!({ "ref": "p3-bin/inner/x.md", "mode": "create", "content": "body" }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "write: {v}");
        let v = call_shared(
            &router,
            "doc_remove",
            json!({ "ref": "p3-bin/inner/x.md" }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "remove: {v}");

        // The directory looks empty to `doc_list`, but the slot still owns it.
        let v = call_shared(
            &router,
            "doc_rmdir",
            json!({ "path": "p3-bin/inner" }),
            actor,
        )
        .await;
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(
            msg.contains("recycle bin"),
            "a bin-backed dir must be refused: {v}"
        );

        // Restore still works, and reports where the document landed.
        let v = call_shared(&router, "doc_list_trash", json!({}), actor).await;
        assert!(v["error"].is_null(), "list_trash: {v}");
        let trash_id = content(&v)["entries"][0]["trash_id"]
            .as_str()
            .unwrap()
            .to_string();
        let v = call_shared(
            &router,
            "doc_restore",
            json!({ "trash_id": trash_id }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "restore: {v}");
        let payload = content(&v);
        assert_eq!(
            payload["path"], "p3-bin/inner/x.md",
            "restore must report the real path: {v}"
        );
    }

    #[tokio::test]
    async fn trash_is_listable_and_restorable() {
        let (router, _tmp, state) = shared_router_with_state().await;
        let actor = P2_ACTOR;

        seed_library(&state, "p2-trash", actor).await;
        let v = call_shared(
            &router,
            "doc_write",
            json!({
                "ref": "p2-trash/doomed.md",
                "mode": "create",
                "content": "bring me back"
            }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "write: {v}");

        let v = call_shared(
            &router,
            "doc_remove",
            json!({ "ref": "p2-trash/doomed.md" }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "remove: {v}");

        // Gone from the library...
        let v = call_shared(
            &router,
            "doc_read",
            json!({ "ref": "p2-trash/doomed.md" }),
            actor,
        )
        .await;
        assert!(
            !v["error"].is_null(),
            "removed doc must not be readable: {v}"
        );

        // ...but the trash lists it, with the id needed to undo.
        let v = call_shared(&router, "doc_list_trash", json!({}), actor).await;
        assert!(v["error"].is_null(), "list_trash: {v}");
        let listed = content(&v);
        let entry = listed["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["original_name"] == "doomed")
            .cloned()
            .expect("the deleted document must be in the trash");
        let trash_id = entry["trash_id"].as_str().unwrap().to_string();
        assert!(trash_id.starts_with("tr-"), "trash id shape: {trash_id}");

        // Restore puts the body back where it came from.
        let v = call_shared(
            &router,
            "doc_restore",
            json!({ "trash_id": trash_id }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "restore: {v}");
        assert_eq!(content(&v)["restored"], true);

        let v = call_shared(
            &router,
            "doc_read",
            json!({ "ref": "p2-trash/doomed.md" }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "restored doc must be readable: {v}");
        assert_eq!(content(&v)["content"], "bring me back");

        // A second restore is a clear not-found, not a silent success.
        let v = call_shared(
            &router,
            "doc_restore",
            json!({ "trash_id": trash_id }),
            actor,
        )
        .await;
        assert!(
            !v["error"].is_null(),
            "restoring the same slot twice must fail: {v}"
        );
    }

    #[tokio::test]
    async fn list_requests_answers_the_pending_queue() {
        let (router, _tmp, state) = shared_router_with_state().await;
        let actor = P2_ACTOR;

        // Whatever the policy decided, the tool must answer with an envelope —
        // this is the recovery path for a request_id lost to compaction.
        let v = call_shared(&router, "doc_list_requests", json!({}), actor).await;
        assert!(v["error"].is_null(), "list_requests: {v}");
        let listed = content(&v);
        assert!(
            listed["requests"].is_array(),
            "must return a request list: {listed}"
        );
        assert!(listed["total"].is_number());

        // A typo in the filter is named, not silently defaulted.
        let v = call_shared(
            &router,
            "doc_list_requests",
            json!({ "status": "pendng" }),
            actor,
        )
        .await;
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(
            msg.contains("unknown status"),
            "a bad status must be reported: {v}"
        );

        // Malformed arguments are named, not swallowed into a default answer:
        // "status": 5 used to fall back to the pending queue, which looks like
        // a correct answer to a question that was never understood.
        let v = call_shared(&router, "doc_list_requests", json!({ "status": 5 }), actor).await;
        let msg = v["error"]["message"].as_str().unwrap_or_default();
        assert!(
            msg.contains("invalid arguments"),
            "a wrongly-typed argument must be rejected: {v}"
        );
        let v = call_shared(&router, "doc_list_trash", json!({ "limit": "many" }), actor).await;
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("invalid arguments"),
            "a wrongly-typed limit must be rejected: {v}"
        );

        // Filtered by document: the reference is resolved, not passed through.
        seed_library(&state, "p2-req", actor).await;
        let v = call_shared(
            &router,
            "doc_write",
            json!({ "ref": "p2-req/x.md", "mode": "create", "content": "x" }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "write: {v}");
        let v = call_shared(
            &router,
            "doc_list_requests",
            json!({ "reference": "p2-req/x.md", "status": "all" }),
            actor,
        )
        .await;
        assert!(v["error"].is_null(), "per-doc list: {v}");
        assert!(content(&v)["requests"].is_array());
    }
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

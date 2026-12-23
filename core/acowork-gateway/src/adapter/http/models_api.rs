//! Models API — provider model lists and model discovery
//!
//! Endpoints:
//!   GET  /api/models              — list all providers with models
//!   POST /api/models/discover     — discover models from a custom base URL
//!   GET  /api/models/{provider}   — get models for a specific provider
//!
//! Data source: offline_providers.json loaded at startup into a static cache.

use axum::{
    Json, Router,
    extract::{Path, State},
    Extension,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};

use crate::http::auth_middleware::AuthContext;
use crate::http::routes::AppState;

// ── Local provider registry ───────────────────────────────────────────

/// Static registry of local (self-hosted) LLM providers.
///
/// Local providers do NOT require an API key and are NOT listed on
/// models.dev. Their models must be discovered at runtime by querying
/// the local server (e.g. ollama `/api/tags`, LMStudio `/v1/models`).
///
/// To add a new local provider, add a tuple here — no other changes needed.
///   (id, display_name, default_base_url)
const LOCAL_PROVIDERS: &[(&str, &str, &str)] = &[
    ("ollama", "Ollama (Local)", "http://localhost:11434"),
    ("lmstudio", "LM Studio (Local)", "http://localhost:1234/v1"),
];

/// Check whether a provider ID refers to a local (self-hosted) provider.
///
/// Used by provider_api.rs to skip API key validation for local providers,
/// and by the frontend to determine UI treatment (no key input, local badge).
pub fn is_local_provider(id: &str) -> bool {
    LOCAL_PROVIDERS.iter().any(|(pid, _, _)| *pid == id)
}

/// Get the default base URL for a local provider, if it exists in the registry.
pub fn local_provider_default_url(id: &str) -> Option<&'static str> {
    LOCAL_PROVIDERS
        .iter()
        .find_map(|(pid, _, url)| if *pid == id { Some(*url) } else { None })
}

/// Derive the protocol type for a local provider.
///
/// ollama → Ollama (native API), lmstudio → OpenAI (OpenAI-compatible).
/// Other local providers default to OpenAI-compatible.
fn local_protocol_type(id: &str) -> acowork_core::protocol::ProtocolType {
    use acowork_core::protocol::ProtocolType;
    match id {
        "ollama" => ProtocolType::Ollama,
        _ => ProtocolType::OpenAI,
    }
}

// ── CN variant helpers ────────────────────────────────────────────────

/// Providers that have both international and CN variants on models.dev
const CN_VARIANT_PROVIDERS: &[&str] = &["minimax", "zhipuai", "moonshotai", "alibaba"];

// ── Response types ────────────────────────────────────────────────────

/// A single model from models.dev
///
/// `Default` exists so the many "discovery placeholder" construction sites
/// (which fill only `id` / `name`) do not have to enumerate every optional
/// field — new capability/protocol fields can then be added without touching
/// them all.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub family: Option<String>,
    #[serde(default)]
    pub reasoning: Option<bool>,
    #[serde(default)]
    pub tool_call: Option<bool>,
    #[serde(default)]
    pub attachment: Option<bool>,
    #[serde(default)]
    pub temperature: Option<bool>,
    #[serde(default)]
    pub release_date: Option<String>,
    /// Context window size (total tokens: input + output)
    #[serde(default)]
    pub context_window: Option<u64>,
    /// Maximum output tokens
    #[serde(default)]
    pub max_tokens: Option<u64>,
    /// Maximum input tokens (from models.dev limit.input)
    #[serde(default)]
    pub max_input_tokens: Option<u64>,
    /// Knowledge cutoff date (e.g. "2025-04")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knowledge: Option<String>,
    /// Input cost per million tokens (USD)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_cost: Option<f64>,
    /// Output cost per million tokens (USD)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_cost: Option<f64>,
    /// Input modalities (e.g. ["text", "image"])
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_modalities: Option<Vec<String>>,
    /// Output modalities (e.g. ["text"])
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_modalities: Option<Vec<String>>,
    /// Reasoning effort levels this model actually supports (models.dev
    /// `reasoning_options[].values` for the `effort` option), e.g.
    /// `["low", "medium", "high", "xhigh", "max"]`.
    ///
    /// `None` = unknown (custom model / no catalog entry) — the frontend
    /// then shows the generic level set. The list drives two things: the
    /// levels offered in the effort dropdown, and the Runtime-side clamping
    /// of a chosen level into the model's supported set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_efforts: Option<Vec<String>>,

    // ── ADR-103 D11: the three protocol surfaces the UI consumes ──────────
    //
    // These three (plus `protocol_selected`, see below) are filled in by
    // [`project_model_protocol`] — the single boundary between the Gateway's
    // protocol decision and the frontend. The frontend MUST NOT derive any of
    // them from offline data itself (D11 red line).
    /// Offline declaration for this (provider, model): `"responses"` /
    /// `"completions"` / `None` (not tagged). A pure UI hint — it never
    /// participates in the D1 gate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<String>,
    /// The **provider-level** protocol of this provider: `"anthropic"`,
    /// `"openai"`, `"responses"`, `"google"`, `"ollama"`.
    ///
    /// ADR-103 D14: the UI needs this to know whether a per-model protocol
    /// dropdown is meaningful at all. A provider that speaks exactly one wire
    /// protocol (Anthropic) has nothing to choose between, so the dropdown is
    /// hidden for it.
    ///
    /// It is a **projection**, not a derivation: the frontend MUST NOT
    /// re-derive it from offline data (D11 red line). `None` = the provider
    /// is not configured yet (catalog browsing), in which case the frontend
    /// shows the dropdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_protocol: Option<String>,
    /// The protocol the user hand-picked for this model (`provider_list.json`
    /// `models[].protocol_type`). `None` = "follow the data" (no selection).
    ///
    /// Not part of D11's original three fields, but required by it: without
    /// the raw selection the dropdown cannot show "Responses" when the choice
    /// failed the gate, and the yellow "selected but not enabled" badge (D11)
    /// cannot be derived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_selected: Option<String>,
    /// The protocol that is actually in effect right now (D1 result: the
    /// selection gated by the probe verdict and the global switch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_active: Option<String>,
    /// Probe verdict for this model (D10). `None` when the model was never
    /// probed or is not configured on the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_probe: Option<acowork_core::protocol::ProtocolProbe>,
}

/// Provider info with its models
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderModels {
    pub id: String,
    pub name: String,
    pub models: Vec<ModelInfo>,
}

// ── Route builder ─────────────────────────────────────────────────────

pub fn models_routes() -> Router<AppState> {
    Router::new()
        .route("/api/models", get(list_all_providers))
        .route("/api/models/discover", post(discover_models))
        .route("/api/models/refresh-catalog", post(refresh_catalog))
        .route("/api/models/{provider}", get(get_provider_models))
}

// ── Model discovery ─────────────────────────────────────────────────

/// Request body for `POST /api/models/discover`.
///
/// Queries an OpenAI-compatible `{base_url}/models` endpoint to discover
/// available models. Used by the frontend when adding a custom provider.
#[derive(Deserialize)]
struct DiscoverModelsRequest {
    /// Base URL of the OpenAI-compatible API (e.g. "https://my-proxy.com/v1")
    base_url: String,
    /// Optional API key for authentication
    #[serde(default)]
    api_key: Option<String>,
}

/// Discover models from an OpenAI-compatible API.
///
/// Core logic shared by `POST /api/models/discover` and
/// `GET /api/models/{provider}` (for custom providers).
///
/// Queries `{base_url}/models` with a 5-second timeout.
/// If `api_key` is provided, sends `Authorization: Bearer {api_key}` header.
/// Returns the discovered model list (enriched from offline data when available).
async fn discover_models_from_url(
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<ModelInfo>, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {}", e))?;

    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let mut req = client.get(&url);
    if let Some(key) = api_key
        && !key.is_empty()
    {
        req = req.bearer_auth(key);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("Failed to reach {}: {}", url, e))?;

    if !resp.status().is_success() {
        return Err(format!("Upstream returned HTTP {}", resp.status()));
    }

    let body_val: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("Failed to parse response: {}", e))?;

    let data = body_val
        .get("data")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "Response missing 'data' array".to_string())?;

    let mut models: Vec<ModelInfo> = data
        .iter()
        .filter_map(|m| {
            let id = m.get("id")?.as_str()?;
            Some(ModelInfo {
                id: id.to_string(),
                name: id.to_string(),
                ..Default::default()
            })
        })
        .collect();

    // Enrich discovered models with offline capabilities when available. The
    // provider id is unknown here (the user is still adding the provider), so
    // the endpoint-scoped fields stay unset rather than guessed.
    for model in &mut models {
        enrich_model_from_offline(model, None);
    }

    // Sort: reasoning models first, then alphabetically by id
    models.sort_by(|a, b| {
        let a_reasoning = a.reasoning.unwrap_or(false);
        let b_reasoning = b.reasoning.unwrap_or(false);
        b_reasoning.cmp(&a_reasoning).then(a.id.cmp(&b.id))
    });

    Ok(models)
}

/// `POST /api/models/discover` — discover models from an OpenAI-compatible API.
///
/// Queries `{base_url}/models` with a 5-second timeout.
/// If `api_key` is provided, sends `Authorization: Bearer {api_key}` header.
/// Returns the discovered model list (enriched from offline data when available).
async fn discover_models(
    Json(body): Json<DiscoverModelsRequest>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    if body.base_url.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "base_url must not be empty"})),
        ));
    }

    let models = discover_models_from_url(&body.base_url, body.api_key.as_deref())
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({"error": e})),
            )
        })?;

    Ok(Json(serde_json::json!({"models": models})))
}

// ── Catalog refresh ────────────────────────────────────────────────────

/// Default source URL for the offline provider catalog. Override with the
/// `ACOWORK_CATALOG_URL` env var (e.g. for internal mirrors).
fn catalog_source_url() -> String {
    std::env::var("ACOWORK_CATALOG_URL")
        .unwrap_or_else(|_| "https://models.dev/catalog.json".to_string())
}

/// Request body for `POST /api/models/refresh-catalog` (all fields optional).
#[derive(Deserialize, Default)]
#[serde(default)]
struct RefreshCatalogRequest {
    /// Override the catalog source URL for this call (env var wins if unset).
    url: Option<String>,
    /// Overall wall-clock cap in seconds (default 600, clamped 10..=1800).
    /// Per-attempt stalls are caught separately (`CATALOG_STALL_SECS`) and
    /// retried, so this is only the budget for the whole retry sequence.
    timeout_secs: Option<u64>,
}

/// Summary returned to the caller after a successful refresh.
#[derive(Serialize)]
struct RefreshCatalogResponse {
    url: String,
    providers: usize,
    models: usize,
    bytes: usize,
    path: String,
}

/// `POST /api/models/refresh-catalog` — download the latest provider
/// catalog, persist it to `data_dir/offline_providers.json`, and swap the
/// in-memory cache so subsequent requests see the new data immediately.
///
/// Returns 502 on network/parse failure (the on-disk file and in-memory
/// cache are left untouched on failure).
async fn refresh_catalog(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    body: Option<Json<RefreshCatalogRequest>>,
) -> Response {
    let req = body.map(|Json(r)| r).unwrap_or_default();
    let url = req
        .url
        .filter(|s| !s.is_empty())
        .unwrap_or_else(catalog_source_url);
    let budget = std::time::Duration::from_secs(req.timeout_secs.unwrap_or(600).clamp(10, 1800));
    let sse = wants_sse(&headers);

    // Timeouts are split on purpose. A dead connect or a stalled socket is
    // caught by `connect_timeout` / `read_timeout` and retried, so the old
    // single client-wide `.timeout()` — which aborted a slow but perfectly
    // alive body read halfway through and forced the next attempt to start
    // from zero — is gone. `budget` now only caps the total wall clock.
    let client = match reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .read_timeout(std::time::Duration::from_secs(CATALOG_STALL_SECS))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("build http client: {e}"),
            );
        }
    };

    if sse {
        return refresh_catalog_sse(state, client, url, budget).await;
    }

    match download_catalog(&client, &url, budget, None).await {
        Ok(bytes) => match finalize_refresh(state, url, bytes).await {
            Ok(summary) => Json(summary).into_response(),
            Err((code, msg)) => error_response(code, msg),
        },
        Err(msg) => error_response(StatusCode::BAD_GATEWAY, msg),
    }
}

/// True if the client wants SSE (`Accept: text/event-stream`).
fn wants_sse(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get(axum::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.contains("text/event-stream"))
        .unwrap_or(false)
}

fn error_response(code: StatusCode, message: impl Into<String>) -> Response {
    (code, Json(serde_json::json!({ "error": message.into() }))).into_response()
}

/// Attempts per refresh (first try + retries) before the refresh is failed.
const CATALOG_MAX_ATTEMPTS: u32 = 5;
/// A single attempt that receives no bytes for this long is abandoned and
/// retried.
const CATALOG_STALL_SECS: u64 = 20;

/// Backoff before attempt `attempt` (2-based): 0.5s, 1s, 2s, 4s.
fn catalog_backoff(attempt: u32) -> std::time::Duration {
    std::time::Duration::from_millis(500 * (1 << (attempt.saturating_sub(2)).min(4)))
}

/// Progress tick pushed to a listener while the catalog body streams in.
/// `bytes` counts what arrived on the wire (compressed when the origin gzips).
struct CatalogProgress {
    bytes: u64,
    total: Option<u64>,
}

/// Download the catalog, retrying a broken transfer from scratch.
///
/// There is deliberately NO byte-level resume: `models.dev` answers every
/// `Range` request with `200` and the whole body (verified — no `206`, no
/// `Content-Range`, with `If-Range` or without), so a partial can never be
/// continued against the default origin. What actually makes a refresh finish
/// over a slow link is `Accept-Encoding: gzip` — the catalog is 7.3 MB of JSON
/// but 765 KB on the wire, and the same link that could not deliver 7.3 MB in
/// two minutes delivers the compressed form in ~11 s. A retry is therefore
/// cheap enough to simply start over.
///
/// `budget` caps the total wall clock across all attempts; `progress` (when
/// given) receives a tick per chunk and a closed channel cancels the download.
///
/// ponytail: an attempt always starts from byte 0, so a failure at 90% pays for
/// the transfer again (compressed, so ~11 s). Ceiling accepted because the
/// origin cannot resume; the upgrade path is a partial persisted next to
/// `offline_providers.json` plus `Range`/`If-Range`, which only pays off behind
/// a Range-capable mirror set through `ACOWORK_CATALOG_URL`.
async fn download_catalog(
    client: &reqwest::Client,
    url: &str,
    budget: std::time::Duration,
    progress: Option<tokio::sync::mpsc::UnboundedSender<CatalogProgress>>,
) -> Result<Vec<u8>, String> {
    match tokio::time::timeout(budget, download_catalog_inner(client, url, progress)).await {
        Ok(r) => r,
        Err(_) => Err(format!(
            "catalog download timed out after {}s",
            budget.as_secs()
        )),
    }
}

/// `{e}` on a transport error only says "error sending request", so the
/// source chain is appended — it carries the actual cause (DNS, TLS,
/// connection refused, reset) that makes a refresh failure diagnosable.
fn error_chain(e: &(dyn std::error::Error + 'static)) -> String {
    let mut s = e.to_string();
    let mut cur = e.source();
    while let Some(c) = cur {
        s.push_str(": ");
        s.push_str(&c.to_string());
        cur = c.source();
    }
    s
}

async fn download_catalog_inner(
    client: &reqwest::Client,
    url: &str,
    progress: Option<tokio::sync::mpsc::UnboundedSender<CatalogProgress>>,
) -> Result<Vec<u8>, String> {
    use futures_util::stream::StreamExt;

    let mut last_err = String::from("catalog download failed");

    for attempt in 1..=CATALOG_MAX_ATTEMPTS {
        if attempt > 1 {
            tokio::time::sleep(catalog_backoff(attempt)).await;
        }

        let resp = match client
            .get(url)
            .header(reqwest::header::ACCEPT_ENCODING, "gzip")
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("fetch catalog failed: {}", error_chain(&e));
                continue;
            }
        };

        let status = resp.status();
        if !status.is_success() {
            last_err = format!("upstream returned HTTP {status}");
            let retryable = status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS;
            if !retryable {
                return Err(last_err);
            }
            continue;
        }

        let total = resp.content_length();
        let gzipped = resp
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.contains("gzip"))
            .unwrap_or(false);

        let mut raw: Vec<u8> = Vec::with_capacity(total.unwrap_or(1 << 20) as usize);
        let mut body = resp.bytes_stream();
        let mut clean_eof = true;
        while let Some(chunk) = body.next().await {
            match chunk {
                Ok(bytes) => {
                    raw.extend_from_slice(&bytes);
                    if let Some(tx) = &progress {
                        let tick = CatalogProgress {
                            bytes: raw.len() as u64,
                            total,
                        };
                        if tx.send(tick).is_err() {
                            return Err("catalog download cancelled".to_string());
                        }
                    }
                }
                Err(e) => {
                    last_err = format!("read body: {}", error_chain(&e));
                    clean_eof = false;
                    break;
                }
            }
        }
        if !clean_eof {
            continue;
        }
        if let Some(expected) = total
            && (raw.len() as u64) < expected
        {
            last_err = format!("truncated body: {} of {expected} bytes", raw.len());
            continue;
        }
        if !gzipped {
            return Ok(raw);
        }
        // A transfer cut short surfaces here rather than at the socket: the
        // gzip stream ends mid-symbol, which is why a decode failure is
        // retryable and not a final error.
        match gunzip(&raw) {
            Ok(json) => return Ok(json),
            Err(e) => {
                last_err = format!("{} ({} compressed bytes)", e, raw.len());
                continue;
            }
        }
    }

    Err(format!(
        "{last_err} (after {CATALOG_MAX_ATTEMPTS} attempts)"
    ))
}

/// Inflate the catalog body.
///
/// `reqwest`'s own `gzip` feature is not enabled in this crate — it is a
/// crate-wide switch that would also change how every proxy path here talks to
/// its upstream — so the one request that asks for gzip decodes it explicitly.
fn gunzip(raw: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut out = Vec::with_capacity(raw.len() * 8);
    flate2::read::GzDecoder::new(raw)
        .read_to_end(&mut out)
        .map_err(|e| format!("gunzip catalog: {e}"))?;
    Ok(out)
}

/// Streaming variant of the refresh — runs `download_catalog` and forwards its
/// progress ticks as `progress` events, then persists + swaps the cache
/// (`done`) or reports the failure (`error` + `done {ok:false}`).
///
/// The producer task drives the whole download; the consumer stream forwards
/// events to the client, and on disconnect the producer is dropped via the
/// trailing `.chain` join.
async fn refresh_catalog_sse(
    state: AppState,
    client: reqwest::Client,
    url: String,
    budget: std::time::Duration,
) -> Response {
    use axum::response::sse::{Event, KeepAlive, Sse};
    use futures_util::stream::StreamExt;
    use tokio::sync::mpsc;

    fn event(name: &'static str, data: serde_json::Value) -> Event {
        Event::default()
            .event(name)
            .json_data(data)
            .unwrap_or_else(|_| Event::default().event(name).data("{}"))
    }

    let (tx, rx) = mpsc::channel::<Result<Event, std::convert::Infallible>>(32);

    let producer = tokio::spawn(async move {
        let (ptx, mut prx) = mpsc::unbounded_channel::<CatalogProgress>();
        let download_url = url.clone();
        let download = tokio::spawn(async move {
            download_catalog(&client, &download_url, budget, Some(ptx)).await
        });

        while let Some(tick) = prx.recv().await {
            let payload = serde_json::json!({ "bytes": tick.bytes, "total": tick.total });
            if tx.send(Ok(event("progress", payload))).await.is_err() {
                download.abort();
                return; // client disconnected
            }
        }

        let outcome = match download.await {
            Ok(r) => r,
            Err(e) => Err(format!("download task failed: {e}")),
        };
        let result = match outcome {
            Ok(bytes) => finalize_refresh(state, url, bytes).await,
            Err(msg) => Err((StatusCode::BAD_GATEWAY, msg)),
        };
        match result {
            Ok(summary) => {
                let _ = tx.send(Ok(event("done", serde_json::json!(summary)))).await;
            }
            Err((code, msg)) => {
                let payload = serde_json::json!({ "error": msg, "status": code.as_u16() });
                let _ = tx.send(Ok(event("error", payload))).await;
                let _ = tx
                    .send(Ok(event("done", serde_json::json!({ "ok": false }))))
                    .await;
            }
        }
    });

    // Bridge tokio mpsc Receiver into the SSE response stream. After the
    // channel closes (producer finished or client dropped), wait for the
    // spawned task to clean up so we don't leak a JoinHandle.
    let mut rx = rx;
    let consumer = futures_util::stream::poll_fn(move |cx| {
        let r = std::pin::Pin::new(&mut rx).poll_recv(cx);
        match r {
            std::task::Poll::Ready(Some(event)) => std::task::Poll::Ready(Some(Some(event))),
            std::task::Poll::Ready(None) => std::task::Poll::Ready(None),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    })
    .chain(futures_util::stream::once(async move {
        // Drain the producer after the channel closed so the task is
        // awaited (no leaked JoinHandle). Yields no event.
        let _ = producer.await;
        None
    }))
    .filter_map(|x| async move { x });

    Sse::new(consumer)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// Persist `bytes` to `data_dir/offline_providers.json` and swap the
/// in-memory cache. Shared by the JSON and SSE code paths.
async fn finalize_refresh(
    state: AppState,
    url: String,
    bytes: Vec<u8>,
) -> Result<RefreshCatalogResponse, (StatusCode, String)> {
    let raw: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("invalid JSON: {e}")))?;
    let providers_val = raw
        .get("providers")
        .and_then(|v| v.as_object())
        .ok_or_else(|| {
            (
                StatusCode::BAD_GATEWAY,
                "catalog missing 'providers' object".to_string(),
            )
        })?;
    let models_val = raw.get("models").and_then(|v| v.as_object());
    let providers_count = providers_val.len();
    let models_count = models_val.map(|m| m.len()).unwrap_or(0);

    let target_dir = refresh_target_dir();
    std::fs::create_dir_all(&target_dir).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("create data dir: {e}"),
        )
    })?;
    let target = target_dir.join("offline_providers.json");
    let tmp = target.with_extension("json.tmp");
    std::fs::write(&tmp, &bytes)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("write tmp: {e}")))?;
    std::fs::rename(&tmp, &target)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("rename: {e}")))?;

    let cached = match raw.get("providers") {
        Some(serde_json::Value::Object(p)) => serde_json::Value::Object(p.clone()),
        _ => raw,
    };
    replace_offline_providers(cached);

    // The catalog just changed, so capabilities captured when the user added a
    // provider may be stale. Refresh them for the providers that already exist.
    let caps_updated = resync_configured_capabilities(&state).await;

    tracing::info!(
        url = %url,
        providers = providers_count,
        models = models_count,
        bytes = bytes.len(),
        path = %target.display(),
        caps_updated,
        "Refreshed offline provider catalog"
    );

    if let Some(sig) = state.mqtt_signal.as_ref() {
        sig.republish_resources();
    }

    Ok(RefreshCatalogResponse {
        url,
        providers: providers_count,
        models: models_count,
        bytes: bytes.len(),
        path: target.display().to_string(),
    })
}

/// Refresh the stored capabilities of already-configured providers from the
/// catalog that was just swapped in.
///
/// Without this, `provider_list.json` keeps the context windows / costs /
/// capability flags captured when the user added the provider, so a catalog
/// refresh would never reach the configured entries (nor the runtimes fed from
/// them).
///
/// Returns the number of model entries updated.
async fn resync_configured_capabilities(state: &AppState) -> usize {
    let mut gw = state.gateway_state.write().await;
    let updated = resync_capabilities_in_place(
        &mut gw.resource_cache.provider_list.providers,
        lookup_model_capabilities,
    );
    if updated > 0 {
        let data_dir = crate::http::provider_api::get_data_dir_from_gw(&gw);
        crate::service::resource_cache::persist_provider_cache(&mut gw, &data_dir);
    }
    updated
}

/// Pure core of [`resync_configured_capabilities`]; kept separate so it can be
/// tested without a `GatewayState`.
///
/// Skips custom providers (absent from the catalog — their capabilities are
/// hand-written) and local providers (limits depend on the user's hardware and
/// are editable in the UI, so the catalog must not overwrite them). Model
/// *selection*, `base_url` and `max_output_tokens_limit` are
/// never touched — only `capabilities`.
fn resync_capabilities_in_place(
    providers: &mut [acowork_core::protocol::ProviderListItem],
    lookup: impl Fn(&str, &str) -> Option<acowork_core::protocol::ModelCapabilitiesInfo>,
) -> usize {
    let mut updated = 0;
    for cfg in providers.iter_mut() {
        if cfg.custom || is_local_provider(&cfg.id) {
            continue;
        }
        for entry in cfg.models.iter_mut() {
            if let Some(caps) = lookup(&cfg.id, &entry.id)
                && caps != entry.capabilities
            {
                entry.capabilities = caps;
                updated += 1;
            }
        }
    }
    updated
}

// ── Offline data ──────────────────────────────────────────────────────

/// Load offline provider data from a file on disk.
///
/// Search order:
///   1. $CARGO_MANIFEST_DIR/../../assets/offline_providers.json  (dev / test via cargo)
///   2. {exe_dir}/offline_providers.json                          (installer-provided)
///   3. {cwd}/offline_providers.json                              (dev convenience)
///
/// Static cache holding the offline providers map. Wrapped in `Arc<Value>`
/// so a refresh can swap the inner `Value` atomically without invalidating
/// outstanding references, and so callers can hold an `Arc<Value>` cheaply
/// instead of cloning the multi-MB tree.
static OFFLINE_PROVIDERS: OnceLock<RwLock<Arc<serde_json::Value>>> = OnceLock::new();

/// `data_dir` captured at startup so the read candidates and refresh writes
/// agree on a single, writable location. `None` = test/dev only (no refresh).
static OFFLINE_DATA_DIR: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();

/// Initialise the offline providers cache. Must be called once during
/// Gateway startup, before the HTTP server begins serving requests, with
/// the resolved `data_dir`. Safe to call multiple times — only the first
/// call wins.
pub fn init_offline_providers(data_dir: &std::path::Path) {
    let _ = OFFLINE_DATA_DIR.set(Some(data_dir.to_path_buf()));
    let _ = OFFLINE_PROVIDERS.get_or_init(|| {
        let v = load_offline_providers_from_file(Some(data_dir))
            .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));
        RwLock::new(Arc::new(v))
    });
}

fn offline_providers_cache() -> &'static RwLock<Arc<serde_json::Value>> {
    OFFLINE_PROVIDERS.get_or_init(|| {
        let v = load_offline_providers_from_file(OFFLINE_DATA_DIR.get().and_then(|o| o.as_deref()))
            .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));
        RwLock::new(Arc::new(v))
    })
}

/// Returns the current offline providers map (clones the Arc, cheap).
fn offline_providers() -> Arc<serde_json::Value> {
    offline_providers_cache().read().clone()
}

/// Atomically swap the cached offline providers map (used by
/// `POST /api/models/refresh-catalog`).
fn replace_offline_providers(new_value: serde_json::Value) {
    *offline_providers_cache().write() = Arc::new(new_value);
}

/// `data_dir` to use as the writable refresh target. Falls back to the
/// first existing candidate (or cwd) so dev/test without `init` still work.
fn refresh_target_dir() -> std::path::PathBuf {
    if let Some(Some(d)) = OFFLINE_DATA_DIR.get() {
        return d.clone();
    }
    if let Ok(cwd) = std::env::current_dir() {
        return cwd;
    }
    std::path::PathBuf::from(".")
}

/// Catalog file shape (models.dev catalog.json):
///
/// ```json
/// { "models": { ... }, "providers": { "<provider_id>": { id, env, npm, api, name, doc, models: {...} } } }
/// ```
///
/// We keep the filename as `offline_providers.json` for backward compat with
/// installer/tauri bundling, but its content follows the catalog schema.
/// Downstream code consumes a flat `{ provider_id: provider_obj }` map, so the
/// loader unwraps `.providers` here — one boundary, no caller changes.
fn load_offline_providers_from_file(
    data_dir: Option<&std::path::Path>,
) -> Option<serde_json::Value> {
    let candidates = build_offline_file_candidates(data_dir);

    for path in &candidates {
        if path.exists() {
            match std::fs::read_to_string(path) {
                Ok(content) => match serde_json::from_str::<serde_json::Value>(&content) {
                    Ok(raw) => {
                        // Adapt catalog.json wrapper `{ models, providers }` → flat provider map.
                        // Fall back to treating the root itself as the provider map for
                        // backward compat with the pre-catalog flat layout.
                        let data = match raw.get("providers") {
                            Some(serde_json::Value::Object(p)) => {
                                serde_json::Value::Object(p.clone())
                            }
                            Some(other) => {
                                tracing::warn!(
                                    "offline_providers.json: 'providers' is not an object ({:?}), using empty",
                                    other
                                );
                                serde_json::Value::Object(serde_json::Map::new())
                            }
                            None => raw,
                        };
                        tracing::info!(
                            "Loaded offline providers from: {} (providers={})",
                            path.display(),
                            data.as_object().map(|m| m.len()).unwrap_or(0)
                        );
                        return Some(data);
                    }
                    Err(e) => {
                        tracing::warn!(
                            "Failed to parse offline_providers.json at {}: {}",
                            path.display(),
                            e
                        );
                    }
                },
                Err(e) => {
                    tracing::warn!(
                        "Failed to read offline_providers.json at {}: {}",
                        path.display(),
                        e
                    );
                }
            }
        }
    }

    tracing::warn!("offline_providers.json not found in any candidate path, using empty data");
    None
}

fn build_offline_file_candidates(data_dir: Option<&std::path::Path>) -> Vec<std::path::PathBuf> {
    let mut candidates = Vec::new();

    // 0. data_dir/offline_providers.json (highest priority — written by
    //    POST /api/models/refresh-catalog, survives Gateway restarts).
    if let Some(d) = data_dir {
        candidates.push(d.join("offline_providers.json"));
    }

    // 1. CARGO_MANIFEST_DIR ../../assets/  (dev and test via cargo)
    if let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR") {
        let assets = std::path::PathBuf::from(&manifest_dir)
            .join("..")
            .join("..")
            .join("assets")
            .join("offline_providers.json");
        if assets.exists() {
            candidates.push(assets);
        }
    }

    // 2. Same directory as the executable (installer-provided, read-only)
    if let Ok(exe_path) = std::env::current_exe()
        && let Some(exe_dir) = exe_path.parent()
    {
        candidates.push(exe_dir.join("offline_providers.json"));
    }

    // 3. Current working directory (dev convenience)
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("offline_providers.json"));
    }

    candidates
}

// ── CN variant helpers ────────────────────────────────────────────────

/// Build the list of provider IDs to query for a given provider_id.
///
/// For providers with CN variants, both the base and `-cn` suffixed IDs
/// are returned. For zhipuai, the `zhipuai-coding-plan` variant is also
/// included. No legacy alias mapping (qwen→alibaba, etc.) is performed —
/// callers should use the canonical models.dev provider ID directly.
fn provider_ids_to_query(provider_id: &str) -> Vec<String> {
    let mut ids = vec![provider_id.to_string()];
    if CN_VARIANT_PROVIDERS.contains(&provider_id) {
        ids.push(format!("{}-cn", provider_id));
    }
    // zhipuai also has zhipuai-coding-plan variant
    if provider_id == "zhipuai" {
        ids.push("zhipuai-coding-plan".to_string());
    }
    ids
}

// ── Helpers ───────────────────────────────────────────────────────────

/// Extract models from a provider JSON object.
/// Works with both models.dev API response and offline_providers.json format.
/// Extract the reasoning effort levels a catalog model declares.
///
/// The catalog stores them as `reasoning_options: [{ type: "effort",
/// values: [...] }]` (plus `toggle` / `budget_tokens` entries that carry no
/// level list). Only the `effort` option contributes levels.
fn reasoning_effort_levels(model_data: &serde_json::Value) -> Option<Vec<String>> {
    let values = model_data
        .get("reasoning_options")
        .and_then(|v| v.as_array())
        .and_then(|opts| {
            opts.iter()
                .find(|o| o.get("type").and_then(|t| t.as_str()) == Some("effort"))
                .and_then(|o| o.get("values"))
                .and_then(|v| v.as_array())
        })?;
    let levels: Vec<String> = values
        .iter()
        .filter_map(|v| v.as_str().map(|s| s.to_string()))
        .collect();
    if levels.is_empty() {
        None
    } else {
        Some(levels)
    }
}

fn extract_models(provider_data: &serde_json::Value) -> Vec<ModelInfo> {
    let models_obj = match provider_data.get("models") {
        Some(serde_json::Value::Object(m)) => m,
        _ => return Vec::new(),
    };

    let mut models: Vec<ModelInfo> = models_obj
        .iter()
        .map(|(id, model_data)| model_info_from_catalog_entry(id, model_data))
        .collect();

    // Sort: reasoning models first, then alphabetically by id
    models.sort_by(|a, b| {
        let a_reasoning = a.reasoning.unwrap_or(false);
        let b_reasoning = b.reasoning.unwrap_or(false);
        b_reasoning.cmp(&a_reasoning).then(a.id.cmp(&b.id))
    });

    models
}

/// Project one catalog `models.<id>` object into a `ModelInfo`.
///
/// `id` is the catalog key, which is the authoritative model id (the object's
/// own `id` field is a duplicate and is not consulted).
fn model_info_from_catalog_entry(id: &str, model_data: &serde_json::Value) -> ModelInfo {
    let context_window = model_data
        .get("limit")
        .and_then(|v| v.get("context"))
        .and_then(|v| v.as_u64());

    let max_tokens = model_data
        .get("limit")
        .and_then(|v| v.get("output"))
        .and_then(|v| v.as_u64());

    let max_input_tokens = model_data
        .get("limit")
        .and_then(|v| v.get("input"))
        .and_then(|v| v.as_u64());

    ModelInfo {
        id: id.to_string(),
        name: model_data
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(id)
            .to_string(),
        family: model_data
            .get("family")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        reasoning: model_data.get("reasoning").and_then(|v| v.as_bool()),
        tool_call: model_data.get("tool_call").and_then(|v| v.as_bool()),
        attachment: model_data.get("attachment").and_then(|v| v.as_bool()),
        temperature: model_data.get("temperature").and_then(|v| v.as_bool()),
        release_date: model_data
            .get("release_date")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        context_window,
        max_tokens,
        max_input_tokens,
        knowledge: model_data
            .get("knowledge")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        input_cost: model_data
            .get("cost")
            .and_then(|v| v.get("input"))
            .and_then(|v| v.as_f64()),
        output_cost: model_data
            .get("cost")
            .and_then(|v| v.get("output"))
            .and_then(|v| v.as_f64()),
        input_modalities: model_data
            .get("modalities")
            .and_then(|v| v.get("input"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            }),
        output_modalities: model_data
            .get("modalities")
            .and_then(|v| v.get("output"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            }),
        // ADR-103 D11: offline shape declaration (pure UI hint).
        shape: model_data
            .get("shape")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        // Reasoning effort levels the model declares (the `effort` entry of
        // `reasoning_options`). Endpoint-scoped: consumers that project this
        // for another provider drop it (ADR-103 D13).
        reasoning_efforts: reasoning_effort_levels(model_data),
        ..Default::default()
    }
}

/// Resolve provider data from the given JSON value, querying all variant IDs.
/// Returns (provider_name, models) or None if no data found.
fn resolve_provider(
    data: &serde_json::Value,
    provider_id: &str,
) -> Option<(String, Vec<ModelInfo>)> {
    let providers = data.as_object()?;
    let query_ids = provider_ids_to_query(provider_id);
    let mut all_models = Vec::new();
    let mut provider_name: Option<String> = None;

    for qid in &query_ids {
        if let Some(provider_data) = providers.get(qid) {
            if provider_name.is_none() {
                provider_name = Some(
                    provider_data
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or(provider_id)
                        .to_string(),
                );
            }
            let models = extract_models(provider_data);
            all_models.extend(models);
        }
    }

    if all_models.is_empty() && provider_name.is_none() {
        return None;
    }

    // Deduplicate by model id
    let mut seen = std::collections::HashSet::new();
    all_models.retain(|m| seen.insert(m.id.clone()));

    Some((
        provider_name.unwrap_or_else(|| provider_id.to_string()),
        all_models,
    ))
}

// ── Handlers ──────────────────────────────────────────────────────────

/// GET /api/models — list all providers with model counts
///
/// Returns offline provider data from the static in-memory cache, plus
/// custom providers from resource_cache (user-defined OpenAI-compatible
/// endpoints) so the frontend can display them in the providers list.
pub(crate) async fn list_all_providers(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let data = offline_providers().clone();

    let providers = match data.as_object() {
        Some(obj) => obj,
        None => {
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"error": "Invalid provider data"})),
            ));
        }
    };

    let mut result = Vec::new();
    for (id, provider_data) in providers {
        let name = provider_data
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(id)
            .to_string();
        let model_count = provider_data
            .get("models")
            .and_then(|v| v.as_object())
            .map(|m| m.len())
            .unwrap_or(0);

        let mut entry = serde_json::json!({
            "id": id,
            "name": name,
            "model_count": model_count,
            "local": false,
        });
        // Include the provider's base API URL when available (from models.dev or offline data)
        if let Some(api_url) = provider_data.get("api").and_then(|v| v.as_str()) {
            entry["api"] = serde_json::json!(api_url);
        }
        result.push(entry);
    }

    // Append / overlay local providers from the static registry.
    // Most local providers don't appear in models.dev, but some (e.g. lmstudio) do.
    for (id, name, default_url) in LOCAL_PROVIDERS {
        if let Some(existing) = result
            .iter_mut()
            .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(id))
        {
            // Already present in models.dev data — override to mark as local
            existing["local"] = serde_json::json!(true);
            existing["name"] = serde_json::json!(name);
            if existing.get("api").is_none() {
                existing["api"] = serde_json::json!(default_url);
            }
        } else {
            result.push(serde_json::json!({
                "id": id,
                "name": name,
                "model_count": 0,
                "local": true,
                "api": default_url,
            }));
        }
    }

    // Stamp row ownership onto the catalog/local entries. A configured
    // provider's id is in the static catalog whether or not its row is
    // private, so without this pass a private row looks ownerless here and the
    // Settings page files it under 公共 — and the catalog would hand another
    // account the id of a row it may not see.
    {
        let gw = state.gateway_state.read().await;
        let caller = crate::http::permission::Caller::of(&auth);
        let list = &gw.resource_cache.provider_list;
        result.retain_mut(|entry| {
            let id = entry.get("id").and_then(|v| v.as_str()).unwrap_or_default();
            match list.owner_of(id) {
                Some(owner) if !caller.can_see(Some(owner)) => false,
                Some(owner) => {
                    entry["owner_user_id"] = serde_json::json!(owner);
                    true
                }
                None => true,
            }
        });
    }

    // Append custom providers from resource_cache (user-defined OpenAI-compatible
    // endpoints). These are NOT in offline_providers.json, so without this they
    // would be invisible in the provider list on the frontend.
    {
        let gw = state.gateway_state.read().await;
        let caller = crate::http::permission::Caller::of(&auth);
        for cfg in &gw.resource_cache.provider_list.providers {
            if cfg.custom {
                // Per-user privacy: a custom row belongs to whoever defined it;
                // anyone else only sees the public ones.
                if !caller.can_see(gw.resource_cache.provider_list.owner_of(&cfg.id)) {
                    continue;
                }
                // Skip if already present (shouldn't happen, but defensive)
                if result
                    .iter()
                    .any(|e| e.get("id").and_then(|v| v.as_str()) == Some(&cfg.id))
                {
                    continue;
                }
                let mut entry = serde_json::json!({
                    "id": cfg.id,
                    "name": cfg.id,
                    "model_count": cfg.models.len(),
                    "local": false,
                    "custom": true,
                    "api": cfg.base_url,
                });
                if let Some(owner) = gw.resource_cache.provider_list.owner_of(&cfg.id) {
                    entry["owner_user_id"] = serde_json::json!(owner);
                }
                result.push(entry);
            }
        }
    }

    // Sort by id
    result.sort_by(|a, b| {
        a.get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .cmp(b.get("id").and_then(|v| v.as_str()).unwrap_or(""))
    });

    Ok(Json(serde_json::json!({"providers": result})))
}

/// GET /api/models/{provider} — get models for a specific provider
///
/// Resolution order:
///   0. (local providers only) Query the running local server directly
///   1. (custom providers only) Discover models live from the stored base_url
///      using the decrypted API key from Vault
///   2. Built-in offline data (instant, always available)
///   3. Empty result
///
/// For local providers (ollama, lmstudio), their models depend on what the
/// user has actually loaded in their local server. We query the server first
/// (with a short timeout), then return empty if unreachable.
///
/// For custom providers (user-defined OpenAI-compatible endpoints), models are
/// discovered live by querying `{base_url}/models` with the stored API key.
/// If discovery fails (network error, auth error), we fall back to the models
/// stored in provider_list.json so the edit dialog can still show configured models.
///
/// For remote providers, returns offline data only.
///
/// The ADR-103 D11 protocol fields (`shape` / `protocol_selected` /
/// `protocol_active` / `protocol_probe`) are projected onto every row here —
/// after resolution, before responding — so no resolution path can forget them.
pub(crate) async fn get_provider_models(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Path(provider_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    // A private row is invisible to every account but its owner. Discovery
    // below would spend the row's stored API key and echo its model list, so
    // the gate sits here — and answers exactly like an unknown id (empty
    // list), leaving no oracle for probing which ids exist.
    {
        let gw = state.gateway_state.read().await;
        let caller = crate::http::permission::Caller::of(&auth);
        if !caller.can_see(gw.resource_cache.provider_list.owner_of(&provider_id)) {
            return Ok(Json(ProviderModels {
                id: provider_id.clone(),
                name: provider_id,
                models: vec![],
            }));
        }
    }

    let mut resp = resolve_provider_models(&state, &provider_id).await?;
    annotate_protocol_fields(&state, &provider_id, &mut resp.models).await;
    Ok(Json(resp))
}

/// Resolve the model list for one provider (see [`get_provider_models`] for the
/// resolution order). Returns the row set before the ADR-103 protocol
/// projection.
pub(crate) async fn resolve_provider_models(
    state: &AppState,
    provider_id: &str,
) -> Result<ProviderModels, (StatusCode, Json<serde_json::Value>)> {
    // 0. For local providers, try querying the running server first
    if is_local_provider(provider_id) {
        if let Some(models) = fetch_local_server_models(provider_id).await {
            let name = LOCAL_PROVIDERS
                .iter()
                .find(|(pid, _, _)| *pid == provider_id)
                .map(|(_, n, _)| n.to_string())
                .unwrap_or_else(|| provider_id.to_string());
            return Ok(ProviderModels {
                id: provider_id.to_string(),
                name,
                models,
            });
        }
        // Server unreachable — offline data is meaningless for local
        // providers (user didn't download those models), return empty.
        tracing::debug!(
            "Local provider {} server not reachable, returning empty model list",
            provider_id
        );
        let name = LOCAL_PROVIDERS
            .iter()
            .find(|(pid, _, _)| *pid == provider_id)
            .map(|(_, n, _)| n.to_string())
            .unwrap_or_else(|| provider_id.to_string());
        return Ok(ProviderModels {
            id: provider_id.to_string(),
            name,
            models: vec![],
        });
    }

    // 1. For custom providers, discover models live from the stored base_url.
    //
    // Custom providers are NOT in offline_providers.json, so the offline
    // lookup below would return empty. Instead, we use the base_url and
    // API key stored in the Gateway (provider_list.json + Vault) to query
    // the provider's OpenAI-compatible /v1/models endpoint.
    {
        let gw = state.gateway_state.read().await;
        let custom_cfg = gw
            .resource_cache
            .provider_list
            .providers
            .iter()
            .find(|p| p.id == provider_id && p.custom);

        if let Some(cfg) = custom_cfg {
            let base_url = cfg.base_url.clone();
            let provider_name = cfg.id.clone();

            // Capture stored capabilities from provider_list.json before
            // dropping the lock. These are the user-saved capabilities that
            // must be merged into the live-discovered models (the /v1/models
            // endpoint does not return capability info).
            //
            // We clone the capabilities (not hold references) so the read
            // lock can be safely dropped before the outbound HTTP call.
            let stored_caps: std::collections::HashMap<
                String,
                acowork_core::protocol::ModelCapabilitiesInfo,
            > = cfg
                .models
                .iter()
                .map(|m| (m.id.clone(), m.capabilities.clone()))
                .collect();
            let stored_model_ids: Vec<String> = cfg.models.iter().map(|m| m.id.clone()).collect();

            // Retrieve the decrypted API key from Vault.
            let api_key = gw.vault.get_key(provider_id).ok();

            // Drop the read lock before making the outbound HTTP request
            // to avoid holding it during the 5-second discovery timeout.
            drop(gw);

            tracing::info!(
                provider = %provider_id,
                base_url = %base_url,
                has_key = api_key.is_some(),
                "Custom provider: discovering models live"
            );

            match discover_models_from_url(&base_url, api_key.as_deref()).await {
                Ok(mut models) => {
                    // Merge stored capabilities from provider_list.json into
                    // the live-discovered models. The /v1/models endpoint
                    // returns only model IDs — context_window, max_tokens,
                    // modalities, etc. come from the user's saved config.
                    for model in &mut models {
                        if let Some(caps) = stored_caps.get(&model.id) {
                            if model.context_window.is_none() {
                                model.context_window = Some(caps.context_window);
                            }
                            if model.max_tokens.is_none() {
                                model.max_tokens = Some(caps.max_output_tokens);
                            }
                            if model.tool_call.is_none() {
                                model.tool_call = Some(caps.supports_tool_calling);
                            }
                            if model.reasoning.is_none() {
                                model.reasoning = caps.supports_reasoning;
                            }
                            // Level sets are endpoint-scoped, and for a custom
                            // provider the catalog has nothing to say (ADR-103
                            // D13) — the saved capability is the only source.
                            if model.reasoning_efforts.is_none() {
                                model.reasoning_efforts = caps.reasoning_efforts.clone();
                            }
                            if model.attachment.is_none() {
                                model.attachment = caps.supports_attachment;
                            }
                            if model.input_modalities.is_none() {
                                model.input_modalities =
                                    caps.modalities.as_ref().map(|m| m.input.clone());
                            }
                            if model.output_modalities.is_none() {
                                model.output_modalities =
                                    caps.modalities.as_ref().map(|m| m.output.clone());
                            }
                        }
                    }
                    return Ok(ProviderModels {
                        id: provider_id.to_string(),
                        name: provider_name,
                        models,
                    });
                }
                Err(e) => {
                    // Discovery failed (server down, auth error, etc.).
                    // Fall back to the stored model list so the edit dialog
                    // can still show previously configured models with their
                    // saved capabilities.
                    tracing::warn!(
                        provider = %provider_id,
                        error = %e,
                        "Custom provider model discovery failed, falling back to stored models"
                    );
                    let fallback_models: Vec<ModelInfo> = stored_model_ids
                        .iter()
                        .map(|id| {
                            let caps = stored_caps.get(id);
                            ModelInfo {
                                id: id.clone(),
                                name: id.clone(),
                                family: None,
                                reasoning: caps.and_then(|c| c.supports_reasoning),
                                tool_call: caps.map(|c| c.supports_tool_calling),
                                attachment: caps.and_then(|c| c.supports_attachment),
                                temperature: None,
                                release_date: None,
                                context_window: caps.map(|c| c.context_window),
                                max_tokens: caps.map(|c| c.max_output_tokens),
                                max_input_tokens: caps.and_then(|c| c.max_input_tokens),
                                knowledge: None,
                                input_cost: None,
                                output_cost: None,
                                input_modalities: caps
                                    .and_then(|c| c.modalities.as_ref())
                                    .map(|m| m.input.clone()),
                                output_modalities: caps
                                    .and_then(|c| c.modalities.as_ref())
                                    .map(|m| m.output.clone()),
                                reasoning_efforts: caps.and_then(|c| c.reasoning_efforts.clone()),
                                ..Default::default()
                            }
                        })
                        .collect();
                    return Ok(ProviderModels {
                        id: provider_id.to_string(),
                        name: provider_name,
                        models: fallback_models,
                    });
                }
            }
        }
    }

    // 2. Try offline data (instant, no network)
    if let Some((name, models)) = resolve_provider(&offline_providers(), provider_id) {
        return Ok(ProviderModels {
            id: provider_id.to_string(),
            name,
            models,
        });
    }

    // 3. Provider not found — return empty model list
    Ok(ProviderModels {
        id: provider_id.to_string(),
        name: provider_id.to_string(),
        models: vec![],
    })
}

/// Try to discover models from a running local provider server.
///
/// Returns `Some(models)` on success (server responded), `None` if the
/// server is not reachable or the response cannot be parsed.
///
/// Supported providers & endpoints:
///   - lmstudio: `GET {base_url}/models` (OpenAI-compatible)
///   - ollama:   `GET {base_url}/api/tags`
async fn fetch_local_server_models(provider_id: &str) -> Option<Vec<ModelInfo>> {
    let base_url = local_provider_default_url(provider_id)?;

    // Shared HTTP client with a short timeout — if the local server isn't
    // running we don't want the caller hanging for more than 2 seconds.
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(2))
        .build()
        .ok()?;

    let mut models = match provider_id {
        "lmstudio" => fetch_lmstudio_models(&client, base_url).await,
        "ollama" => fetch_ollama_models(&client, base_url).await,
        _ => None,
    }?;

    // Enrich each model with known capabilities from offline_providers.json.
    // LM Studio / Ollama only returns model IDs — context_window, max_tokens,
    // tool_call support etc. come from the offline data when available.
    for model in &mut models {
        enrich_model_from_offline(model, Some(provider_id));
    }

    Some(models)
}

/// Parse an OpenAI-compatible `/v1/models` response into `ModelInfo`.
async fn fetch_lmstudio_models(client: &reqwest::Client, base_url: &str) -> Option<Vec<ModelInfo>> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let resp = client.get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: serde_json::Value = resp.json().await.ok()?;
    let data = body.get("data")?.as_array()?;

    Some(
        data.iter()
            .filter_map(|m| {
                let id = m.get("id")?.as_str()?;
                Some(ModelInfo {
                    id: id.to_string(),
                    name: id.to_string(),
                    ..Default::default()
                })
            })
            .collect(),
    )
}

/// Parse an Ollama `/api/tags` response into `ModelInfo`.
async fn fetch_ollama_models(client: &reqwest::Client, base_url: &str) -> Option<Vec<ModelInfo>> {
    let url = format!("{}/api/tags", base_url.trim_end_matches('/'));
    let resp = client.get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: serde_json::Value = resp.json().await.ok()?;
    let models = body.get("models")?.as_array()?;

    Some(
        models
            .iter()
            .filter_map(|m| {
                let name = m.get("name")?.as_str()?;
                // Strip `:latest` suffix for cleaner display
                let id = name.strip_suffix(":latest").unwrap_or(name).to_string();
                Some(ModelInfo {
                    id: id.clone(),
                    name: id,
                    ..Default::default()
                })
            })
            .collect(),
    )
}

/// Which catalog entry speaks for a `(provider, model)` pair, and how far it is
/// trusted.
///
/// Precedence is also the `Ord` order, so "the best available tier" is simply
/// the smallest discriminant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CatalogMatch {
    /// The configured provider's own entry — the endpoint itself speaks.
    SameProvider,
    /// The first-party vendor's entry for the same model. The catalog names the
    /// vendor in `canonical_model_id` (`"<vendor>/<canonical model id>"`,
    /// declared by 85% of its 8848 entries), so this needs no brand guessing.
    Vendor,
    /// Some other provider that happens to list the same model id (a reseller).
    /// Reproducible — ordered by provider id — but it only says what *that*
    /// reseller ships.
    ThirdParty,
}

/// The catalog model entry selected for a `(provider, model)` pair.
struct CatalogHit<'a> {
    /// Catalog provider the entry lives under.
    provider_id: &'a str,
    /// The entry itself: a `models.<model id>` object of the catalog.
    model: &'a serde_json::Value,
    /// Match quality — callers decide which tiers they trust.
    quality: CatalogMatch,
}

/// Model ids to try for `model_id`, most specific first: the id as given, then
/// its bare last path segment (`"google/gemma-4-26b-a4b"` → `"gemma-4-26b-a4b"`).
///
/// NOTE: suffix-based matching (adding `-it`, stripping `-instruct`) is
/// deliberately NOT done — that is unreliable guessing.
fn catalog_candidates(model_id: &str) -> Vec<&str> {
    match model_id.rsplit('/').next() {
        Some(bare) if bare != model_id => vec![model_id, bare],
        _ => vec![model_id],
    }
}

/// `providers.<provider>.models.<model_id>`, when the catalog has it.
fn catalog_model<'a>(
    providers: &'a serde_json::Map<String, serde_json::Value>,
    provider: &str,
    model_id: &str,
) -> Option<&'a serde_json::Value> {
    providers.get(provider)?.get("models")?.get(model_id)
}

/// Resolve the catalog entry that speaks for `(provider_id, model_id)`.
///
/// Precedence (ADR-103 D13): the configured provider itself, then the vendor
/// named by `canonical_model_id`, then any other declaring provider — the last
/// one picked by provider id, so the answer never depends on the catalog's key
/// order.
///
/// `provider_id` is the provider being configured. `None` means "not known yet"
/// (model discovery while a provider is still being added and has no id), in
/// which case the same-provider tier cannot apply.
fn resolve_catalog_entry<'a>(
    data: &'a serde_json::Value,
    provider_id: Option<&'a str>,
    model_id: &str,
) -> Option<CatalogHit<'a>> {
    let providers = data.as_object()?;
    catalog_candidates(model_id)
        .into_iter()
        .find_map(|candidate| resolve_catalog_candidate(providers, provider_id, candidate))
}

fn resolve_catalog_candidate<'a>(
    providers: &'a serde_json::Map<String, serde_json::Value>,
    provider_id: Option<&'a str>,
    candidate: &str,
) -> Option<CatalogHit<'a>> {
    if let Some(provider_id) = provider_id
        && let Some(model) = catalog_model(providers, provider_id, candidate)
    {
        return Some(CatalogHit {
            provider_id,
            model,
            quality: CatalogMatch::SameProvider,
        });
    }

    // Both remaining tiers come out of one pass: the vendor id named by the
    // first entry that declares one, and the smallest declaring provider id.
    let mut canonical: Option<&str> = None;
    let mut third_party: Option<(&str, &serde_json::Value)> = None;
    for pid in providers.keys() {
        let Some(model) = catalog_model(providers, pid, candidate) else {
            continue;
        };
        if canonical.is_none() {
            canonical = model.get("canonical_model_id").and_then(|v| v.as_str());
        }
        // Insertion order is the catalog's own, which says nothing about
        // relevance; the smallest provider id is at least reproducible.
        match third_party {
            Some((best, _)) if best <= pid.as_str() => {}
            _ => third_party = Some((pid.as_str(), model)),
        }
    }

    if let Some(canonical) = canonical
        && let Some((vendor, canonical_model)) = canonical.split_once('/')
        && let Some(model) = catalog_model(providers, vendor, canonical_model)
            .or_else(|| catalog_model(providers, vendor, candidate))
    {
        return Some(CatalogHit {
            provider_id: vendor,
            model,
            quality: CatalogMatch::Vendor,
        });
    }

    third_party.map(|(provider_id, model)| CatalogHit {
        provider_id,
        model,
        quality: CatalogMatch::ThirdParty,
    })
}

/// Look up a model ID in `offline_providers.json` and copy known capabilities
/// (context_window, max_tokens, tool_call, reasoning, modalities, ...) into the
/// model.
///
/// Which entry is consulted is decided by [`resolve_catalog_entry`]. One field
/// is *not* a property of the model but of the endpoint serving it:
/// `reasoning_efforts`. The catalog declares it per provider because it is the
/// subset that endpoint exposes, so it is copied only from the configured
/// provider's own entry (ADR-103 D13) — a vendor's or a reseller's list is not
/// evidence about the endpoint being configured, and a wrong set there would
/// both hide legitimate levels in the UI and silently clamp real requests.
///
/// This lets locally-discovered models (which only have an ID) inherit known
/// capabilities.
fn enrich_model_from_offline(model: &mut ModelInfo, provider_id: Option<&str>) {
    let data = offline_providers();
    enrich_model_from_catalog(model, provider_id, &data);
}

/// [`enrich_model_from_offline`] against an explicit catalog, so the resolution
/// rules are testable without the process-wide cache.
fn enrich_model_from_catalog(
    model: &mut ModelInfo,
    provider_id: Option<&str>,
    catalog: &serde_json::Value,
) {
    let Some(hit) = resolve_catalog_entry(catalog, provider_id, &model.id) else {
        return;
    };
    let model_data = hit.model;

    // Found a match — copy capabilities
    if let Some(cw) = model_data
        .get("limit")
        .and_then(|l| l.get("context"))
        .and_then(|v| v.as_u64())
    {
        model.context_window = Some(cw);
    }
    if let Some(mt) = model_data
        .get("limit")
        .and_then(|l| l.get("output"))
        .and_then(|v| v.as_u64())
    {
        model.max_tokens = Some(mt);
    }
    if let Some(tc) = model_data.get("tool_call").and_then(|v| v.as_bool()) {
        model.tool_call = Some(tc);
    }
    if let Some(r) = model_data.get("reasoning").and_then(|v| v.as_bool()) {
        model.reasoning = Some(r);
    }
    // Reasoning effort levels: only the endpoint's own declaration counts
    // (ADR-103 D13) — see the doc comment above.
    if hit.quality == CatalogMatch::SameProvider && model.reasoning_efforts.is_none() {
        model.reasoning_efforts = reasoning_effort_levels(model_data);
    }
    if let Some(a) = model_data.get("attachment").and_then(|v| v.as_bool()) {
        model.attachment = Some(a);
    }
    if let Some(name) = model_data.get("name").and_then(|v| v.as_str()) {
        model.name = name.to_string();
    }
    if let Some(family) = model_data.get("family").and_then(|v| v.as_str()) {
        model.family = Some(family.to_string());
    }
    // Copy modalities (input/output) when not already set
    if model.input_modalities.is_none() {
        model.input_modalities = model_data
            .get("modalities")
            .and_then(|v| v.get("input"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            });
    }
    if model.output_modalities.is_none() {
        model.output_modalities = model_data
            .get("modalities")
            .and_then(|v| v.get("output"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            });
    }
    // ADR-103 D11: offline shape declaration is a model property, so it travels
    // with the capability enrichment (pure UI hint; never participates in the
    // D1 gate).
    if model.shape.is_none() {
        model.shape = model_data
            .get("shape")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
    }
}

// ── Tests ─────────────────────────────────────────────────────────────

// ── Model capabilities lookup (used by gRPC and vault hot-push) ──────────

/// Look up model capabilities for a specific provider + model_id.
/// Uses built-in offline provider data (always available, no network required).
/// Returns None if the model is not found in the offline data.
pub fn lookup_model_capabilities(
    provider: &str,
    model_id: &str,
) -> Option<acowork_core::protocol::ModelCapabilitiesInfo> {
    let data = offline_providers();
    lookup_model_capabilities_from_data(&data, provider, model_id)
}

/// Internal helper: look up model capabilities from a JSON data source.
fn lookup_model_capabilities_from_data(
    data: &serde_json::Value,
    provider: &str,
    model_id: &str,
) -> Option<acowork_core::protocol::ModelCapabilitiesInfo> {
    // 1. Try exact provider match first
    if let Some((_, models)) = resolve_provider(data, provider)
        && let Some(model) = models.iter().find(|m| m.id == model_id)
    {
        return model_to_capabilities(model);
    }
    // 2. Fallback: cross-provider search by model ID
    //    This handles cases like alibaba-cn proxying moonshotai/kimi-k2.6
    cross_provider_lookup(data, provider, model_id)
}

/// Search all providers for a model matching the given model_id.
/// Strips provider prefix if present (e.g. "moonshotai/kimi-k2.6" -> "kimi-k2.6").
fn cross_provider_lookup(
    data: &serde_json::Value,
    provider: &str,
    model_id: &str,
) -> Option<acowork_core::protocol::ModelCapabilitiesInfo> {
    let hit = resolve_catalog_entry(data, Some(provider), model_id)?;
    tracing::debug!(
        model_id = model_id,
        requested_provider = %provider,
        found_in_provider = %hit.provider_id,
        quality = ?hit.quality,
        "Cross-provider model capabilities lookup succeeded"
    );
    let entry_id = hit
        .model
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or(model_id);
    let mut caps = model_to_capabilities(&model_info_from_catalog_entry(entry_id, hit.model))?;
    // Endpoint-scoped: a projection taken from another provider's entry must
    // not claim which levels *this* provider accepts (ADR-103 D13).
    if hit.quality != CatalogMatch::SameProvider {
        caps.reasoning_efforts = None;
    }
    Some(caps)
}

// ── Protocol type lookup (used by gRPC to derive protocol from npm field) ──────

/// Derive protocol type from models.dev npm field.
///
/// Mapping rules:
/// - npm contains "anthropic" → ProtocolType::Anthropic
/// - npm contains "google"    → ProtocolType::Google
/// - npm contains "ollama"    → ProtocolType::Ollama
/// - everything else          → ProtocolType::OpenAI (default)
fn derive_protocol_type(npm: Option<&str>) -> acowork_core::protocol::ProtocolType {
    use acowork_core::protocol::ProtocolType;
    match npm {
        Some(s) if s.contains("anthropic") => ProtocolType::Anthropic,
        Some(s) if s.contains("google") => ProtocolType::Google,
        Some(s) if s.contains("ollama") => ProtocolType::Ollama,
        _ => ProtocolType::OpenAI,
    }
}

// ── ADR-103 D1: effective-protocol resolution (the single decision point) ─────

/// ADR-103 D1 — the gate: does the user's model-level choice actually take
/// effect, or does the model fall back to the npm-derived default?
///
/// This is the ONLY arbitration function for the effective wire protocol.
/// Runtime and frontend consume its result and MUST NOT re-derive it
/// (§3 red line 1). The gate lives at *configuration time*: a session never
/// re-probes, and network flapping cannot flip a model's protocol
/// mid-conversation.
///
/// Decision table (D1 + ADR-103 D14):
///
/// | `choice` | differs from `npm_default`? | `probe` | result |
/// |---|---|---|---|
/// | `Responses` | — | `verified` / `degraded` | `Responses` |
/// | `Responses` | — | `failed` / `stale` / `unverified` / absent | `npm_default` |
/// | `None` | — | any | `npm_default` |
/// | known value | **no** (same as default) | any | the chosen value (no gate needed) |
/// | known value | **yes** | `verified` / `degraded` | the chosen value |
/// | known value | **yes** | `failed` / `stale` / `unverified` / absent | `npm_default` |
/// | `Unknown` (unrecognized wire value) | — | any | `npm_default` + warn (never guess) |
///
/// **Why a *differing* selection needs a probe (ADR-103 D14).** The gate used
/// to apply only to `Responses`, on the assumption that the other protocols
/// are "just wire formats" that any provider can speak. That assumption is
/// false, and the failure is silent: an Anthropic provider whose base URL is
/// `https://api.minimax.cn/anthropic/v1` has no `/chat/completions` route at
/// all. Selecting `Chat Completions` on that model produced a 404 from the
/// gateway's default handler — "404 page not found" — which the error
/// classifier reported as "the request was malformed", sending the user
/// hunting for a parameter that was never wrong.
///
/// A protocol selection is therefore a **claim about an endpoint**, and the
/// only way to know whether the claim holds is to ask the endpoint. The probe
/// is that question, and it is the same question the `Responses` gate already
/// asked — which is why D14 generalises the gate instead of adding a second
/// mechanism.
///
/// A selection that *matches* the provider-level protocol needs no probe: it
/// is the status quo, the endpoint already serves it, and probing would bill
/// every unchanged row for a verdict that cannot differ.
///
/// There is deliberately **no global switch** in front of this gate: the
/// selection is the user's own explicit act, and the probe is what confirms
/// it, so the two together are already a per-model, opt-in gate. A blanket
/// kill switch would only add a second, invisible way for a selection to
/// silently not take effect (ADR-103 §4.4, revised).
pub fn resolve_effective_protocol(
    choice: Option<&acowork_core::protocol::ProtocolType>,
    probe: Option<&acowork_core::protocol::ProtocolProbe>,
    npm_default: acowork_core::protocol::ProtocolType,
) -> acowork_core::protocol::ProtocolType {
    use acowork_core::protocol::ProtocolType;

    let Some(chosen) = choice else {
        return npm_default; // no explicit selection → npm derivation (status quo)
    };

    match chosen {
        // An unrecognized wire value: never guess a concrete protocol from
        // it — fall back to the npm-derived default (D1 MUST).
        ProtocolType::Unknown => {
            tracing::warn!(
                "resolve_protocol: model-level protocol_type is an unrecognized wire value \
                 (deserialized to Unknown); falling back to the npm-derived default '{}'",
                npm_default
            );
            npm_default
        }
        other => {
            // The selection agrees with the provider-level protocol: this is
            // the status quo, so no gate applies.
            if *other == npm_default {
                return other.clone();
            }

            // Protocols with no probe shape (`Google` / `Ollama`) take no
            // part in the override gate (ADR-103 D14.3): the Runtime serves
            // them through the compatible adapters, and there is no new
            // route to ask about. Gating them anyway would make the override
            // *permanently* unreachable — a silent fallback the ADR forbids.
            if !crate::service::probe::is_probeable(other) {
                return other.clone();
            }

            // The selection overrides the provider-level protocol. That is a
            // claim about an endpoint, so it must be verified before it
            // takes effect — by a verdict about **that** protocol (D14): a
            // `Chat Completions` verdict says nothing about the Anthropic
            // route.
            match probe {
                Some(p) if p.gates_protocol(other) => other.clone(),
                verdict => {
                    tracing::info!(
                        selected = %other,
                        npm_default = %npm_default,
                        probe_state = ?verdict.map(|p| &p.state),
                        probe_protocol = ?verdict.map(|p| p.protocol()),
                        "resolve_protocol: model-level protocol selection overrides the \
                         provider-level protocol but the probe does not pass the gate; \
                         falling back to the provider-level default '{}'",
                        npm_default
                    );
                    npm_default
                }
            }
        }
    }
}

/// ADR-103 D2/D14 — resolve the effective protocol (and per-model base URL
/// override) for one model of a cached provider entry.
///
/// `npm_default` is the provider-level `protocol_type` already derived from
/// offline models.dev data when the provider entry was built. The
/// per-model `protocol_type` / `protocol_probe` fields carry the user's
/// selection and the Gateway probe verdict.
///
/// Returns `(effective_protocol, model_base_url_override)`.
///
/// **ADR-103 D14 — when the override is delivered.** The override belongs to
/// the *selection* that produced it, so it travels with that selection and
/// only with it:
///
/// - the model has **no** explicit selection → the effective protocol is the
///   provider-level one, and the override is the user's URL for *that*
///   protocol → deliver it;
/// - the model has an explicit selection and it **took effect** → the
///   override is the URL for the selected protocol → deliver it;
/// - the model has an explicit selection and the D1/D14 gate **rejected** it
///   → the effective protocol is the provider-level one, but the override
///   still describes the rejected selection → **do not** deliver it. Handing
///   the Runtime the provider-level protocol *and* the rejected selection's
///   URL would produce exactly the mismatched-endpoint 404 this ADR exists
///   to prevent — the URL would come from one protocol and the request path
///   from another.
///
/// The override used to be delivered only for `Responses`. That was tied to
/// the Responses-only gate, not to any property of the override itself: a
/// model-level `base_url` exists precisely because a model's endpoint
/// differs from the provider default, which is true of the Anthropic and
/// Chat-Completions shapes too (MiniMax's Responses endpoint is `/v1` while
/// its Anthropic endpoint is `/anthropic/v1`).
pub fn resolve_protocol(
    provider: &acowork_core::protocol::ProviderListItem,
    model_id: &str,
) -> (acowork_core::protocol::ProtocolType, Option<String>) {
    let npm_default = provider.protocol_type.clone();
    let Some(model) = provider.models.iter().find(|m| m.id == model_id) else {
        // Model entry not found: fall back to provider level, never guess (D2).
        tracing::warn!(
            provider_id = %provider.id,
            model_id = %model_id,
            "resolve_protocol: model entry not found in provider list; inheriting provider-level protocol"
        );
        return (npm_default, None);
    };

    let effective = resolve_effective_protocol(
        model.protocol_type.as_ref(),
        model.protocol_probe.as_ref(),
        npm_default,
    );

    // The override travels with the selection that produced it (D14).
    let selection_took_effect = match model.protocol_type.as_ref() {
        Some(selection) => *selection == effective,
        // No explicit selection: the effective protocol is the provider-level
        // one, and the override was written for it.
        None => true,
    };
    let base_url = if selection_took_effect {
        model
            .base_url
            .as_deref()
            .filter(|u| !u.is_empty())
            .map(|u| u.to_string())
    } else {
        None
    };
    (effective, base_url)
}

// ── ADR-103 D11: the protocol projection consumed by the frontend ─────

/// Fill the four ADR-103 protocol fields on one model row (D11).
///
/// Single boundary between the Gateway's protocol decision and the UI:
/// `shape` comes from the offline catalog (filled during enrichment), the
/// selection / probe verdict come from `provider_list.json`, and
/// `protocol_active` is [`resolve_protocol`]'s D1 verdict — never re-derived
/// by the caller (D11 red line: the frontend MUST NOT compute protocol).
///
/// A model that is not configured on the provider keeps every protocol field
/// `None`: it has no selection and no verdict, so the UI shows only the
/// offline `shape` hint (D11 gray `R`).
pub fn project_model_protocol(
    model: &mut ModelInfo,
    provider: Option<&acowork_core::protocol::ProviderListItem>,
) {
    let Some(provider) = provider else {
        return;
    };
    let Some(entry) = provider.models.iter().find(|m| m.id == model.id) else {
        return;
    };
    model.protocol_selected = entry.protocol_type.as_ref().map(|p| p.to_string());
    model.protocol_probe = entry.protocol_probe.clone();
    // ADR-103 D14: the provider-level protocol, so the UI can tell whether a
    // per-model protocol dropdown is meaningful (a single-protocol provider
    // has nothing to choose between).
    model.provider_protocol = Some(provider.protocol_type.to_string());
    let (effective, _) = resolve_protocol(provider, &model.id);
    model.protocol_active = Some(effective.to_string());
}

/// Snapshot the input [`project_model_protocol`] needs, without holding the
/// Gateway lock across the handler's work.
///
/// Returns the provider entry; it is `None` when the provider is not
/// configured yet (e.g. browsing the catalog before the first save), in which
/// case no protocol field is projected.
async fn protocol_projection_inputs(
    state: &AppState,
    provider_id: &str,
) -> Option<acowork_core::protocol::ProviderListItem> {
    let gw = state.gateway_state.read().await;
    gw.resource_cache
        .provider_list
        .providers
        .iter()
        .find(|p| p.id == provider_id)
        .cloned()
}

/// Project the ADR-103 D11 protocol fields onto a whole model list.
pub(crate) async fn annotate_protocol_fields(
    state: &AppState,
    provider_id: &str,
    models: &mut [ModelInfo],
) {
    let entry = protocol_projection_inputs(state, provider_id).await;
    for model in models.iter_mut() {
        project_model_protocol(model, entry.as_ref());
    }
}

/// Look up protocol info for a provider+model combination using offline data.
///
/// Returns (protocol_type, api_override):
/// - protocol_type: derived from npm field (model-level > provider-level > default OpenAI)
/// - api_override: model-level api URL override if present
pub fn lookup_protocol_info(
    provider_id: &str,
    model_id: Option<&str>,
) -> (acowork_core::protocol::ProtocolType, Option<String>) {
    let data = offline_providers();
    lookup_protocol_info_from_data(&data, provider_id, model_id)
}

/// Internal helper: look up protocol info from a JSON data source.
///
/// Priority: local provider registry > model-level npm > provider-level npm > default OpenAI.
/// Model-level api override is returned when present in the model's provider block.
fn lookup_protocol_info_from_data(
    data: &serde_json::Value,
    provider_id: &str,
    model_id: Option<&str>,
) -> (acowork_core::protocol::ProtocolType, Option<String>) {
    use acowork_core::protocol::ProtocolType;

    let providers = match data.as_object() {
        Some(obj) => obj,
        None => {
            // Check local provider registry when no offline data available
            if is_local_provider(provider_id) {
                let proto = local_protocol_type(provider_id);
                let url = local_provider_default_url(provider_id).map(|s| s.to_string());
                return (proto, url);
            }
            return (ProtocolType::OpenAI, None);
        }
    };

    // Find the provider object
    let provider_obj = match providers.get(provider_id) {
        Some(p) => p,
        None => {
            // Check local provider registry when not found in offline data
            if is_local_provider(provider_id) {
                let proto = local_protocol_type(provider_id);
                let url = local_provider_default_url(provider_id).map(|s| s.to_string());
                return (proto, url);
            }
            return (ProtocolType::OpenAI, None);
        }
    };

    // Provider-level npm
    let provider_npm = provider_obj.get("npm").and_then(|v| v.as_str());

    // If model_id provided, check model-level override
    if let Some(mid) = model_id
        && let Some(models) = provider_obj.get("models").and_then(|m| m.as_object())
        && let Some(model_obj) = models.get(mid)
        && let Some(model_provider) = model_obj.get("provider").and_then(|p| p.as_object())
    {
        let model_npm = model_provider.get("npm").and_then(|v| v.as_str());
        let model_api = model_provider
            .get("api")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        // Model-level npm takes precedence
        if model_npm.is_some() {
            return (derive_protocol_type(model_npm), model_api);
        }

        // Model has provider block but no npm → use provider-level npm + model api
        if model_api.is_some() {
            return (derive_protocol_type(provider_npm), model_api);
        }
    }

    // Fall back to provider-level npm + provider-level api
    let provider_api = provider_obj
        .get("api")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    (derive_protocol_type(provider_npm), provider_api)
}

/// Convert a ModelInfo to ModelCapabilitiesInfo
fn model_to_capabilities(
    model: &ModelInfo,
) -> Option<acowork_core::protocol::ModelCapabilitiesInfo> {
    Some(acowork_core::protocol::ModelCapabilitiesInfo {
        context_window: model.context_window.unwrap_or(0),
        max_output_tokens: model.max_tokens.unwrap_or(0),
        max_input_tokens: model.max_input_tokens,
        supports_tool_calling: model.tool_call.unwrap_or(true),
        supports_reasoning: model.reasoning,
        supports_attachment: model.attachment,
        supports_temperature: model.temperature,
        cost: match (model.input_cost, model.output_cost) {
            (Some(inp), Some(out)) => Some(acowork_core::protocol::ModelCostInfo {
                input_per_million: Some(inp),
                output_per_million: Some(out),
            }),
            (Some(inp), None) => Some(acowork_core::protocol::ModelCostInfo {
                input_per_million: Some(inp),
                output_per_million: None,
            }),
            (None, Some(out)) => Some(acowork_core::protocol::ModelCostInfo {
                input_per_million: None,
                output_per_million: Some(out),
            }),
            (None, None) => None,
        },
        modalities: match (&model.input_modalities, &model.output_modalities) {
            (Some(inp), Some(out)) => Some(acowork_core::protocol::ModelModalities {
                input: inp.clone(),
                output: out.clone(),
            }),
            _ => None,
        },
        name: Some(model.name.clone()),
        family: model.family.clone(),
        knowledge_cutoff: model.knowledge.clone(),
        default_reasoning_effort: None,
        thinking_mode: None,
        reasoning_efforts: model.reasoning_efforts.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use acowork_core::protocol::{
        ModelCapabilitiesInfo, ProtocolType, ProviderListItem, ProviderModelEntry,
    };

    /// Capabilities built from JSON so the test does not have to spell out
    /// every optional field of `ModelCapabilitiesInfo`.
    fn caps(context_window: u64) -> ModelCapabilitiesInfo {
        serde_json::from_value(serde_json::json!({
            "context_window": context_window,
            "max_output_tokens": 4096,
        }))
        .unwrap()
    }

    fn provider(id: &str, custom: bool, models: &[&str]) -> ProviderListItem {
        ProviderListItem {
            id: id.to_string(),
            base_url: "http://localhost:1234/v1".to_string(),
            protocol_type: ProtocolType::OpenAI,
            models: models
                .iter()
                .map(|m| ProviderModelEntry {
                    id: m.to_string(),
                    capabilities: caps(1000),
                    max_output_tokens_limit: 4096,
                    protocol_type: None,
                    base_url: None,
                    protocol_probe: None,
                })
                .collect(),
            custom,
        }
    }

    /// A catalog refresh must reach remote providers, and only those.
    #[test]
    fn resync_capabilities_refreshes_remote_providers_only() {
        let mut providers = vec![
            // Stored entry for gpt-4o was captured when the catalog had 1000.
            provider("openai", false, &["gpt-4o", "not-in-catalog"]),
            // Local models run on the user's hardware; caps are calibrated in the UI.
            provider("lmstudio", false, &["llama3"]),
            // Custom endpoints are not in the catalog at all.
            provider("my-endpoint", true, &["gpt-4o"]),
        ];
        // Pretend the catalog knows every id — including the local model and
        // the custom endpoint. The skip rules must still win for those.
        let lookup = |pid: &str, mid: &str| match (pid, mid) {
            (_, "not-in-catalog") => None,
            _ => Some(caps(2000)),
        };

        assert_eq!(resync_capabilities_in_place(&mut providers, lookup), 1);
        assert_eq!(providers[0].models[0].capabilities.context_window, 2000);
        // Model unknown to the catalog keeps the value it was configured with.
        assert_eq!(providers[0].models[1].capabilities.context_window, 1000);
        assert_eq!(providers[1].models[0].capabilities.context_window, 1000);
        assert_eq!(providers[2].models[0].capabilities.context_window, 1000);

        // Already in sync → no persistence, no version bump, no MQTT push.
        assert_eq!(resync_capabilities_in_place(&mut providers, lookup), 0);
    }

    #[test]
    fn test_offline_providers_loads() {
        let data = offline_providers();
        assert!(data.is_object(), "offline_providers must be a JSON object");

        let obj = data.as_object().unwrap();
        // Verify all expected providers exist
        let expected = [
            "openai",
            "anthropic",
            "google",
            "deepseek",
            "minimax",
            "minimax-cn",
            "zhipuai",
            "moonshotai",
            "moonshotai-cn",
            "alibaba",
            "alibaba-cn",
            "groq",
            "mistral",
            "xai",
            "openrouter",
            "azure",
            "lmstudio",
        ];
        for pid in &expected {
            assert!(obj.contains_key(*pid), "Missing provider: {}", pid);
        }
    }

    #[test]
    fn test_offline_provider_has_required_fields() {
        let data = offline_providers();
        let openai = &data["openai"];
        assert!(openai.get("id").is_some(), "provider must have 'id'");
        assert!(openai.get("name").is_some(), "provider must have 'name'");
        assert!(
            openai.get("models").is_some(),
            "provider must have 'models'"
        );

        // Check a model has required fields
        let models = openai["models"].as_object().unwrap();
        let (_, first_model) = models.iter().next().unwrap();
        assert!(first_model.get("id").is_some(), "model must have 'id'");
        assert!(first_model.get("name").is_some(), "model must have 'name'");
        assert!(
            first_model.get("family").is_some(),
            "model must have 'family'"
        );
        assert!(
            first_model.get("reasoning").is_some(),
            "model must have 'reasoning'"
        );
        assert!(
            first_model.get("attachment").is_some(),
            "model must have 'attachment'"
        );
        assert!(
            first_model.get("tool_call").is_some(),
            "model must have 'tool_call'"
        );
        assert!(
            first_model.get("limit").is_some(),
            "model must have 'limit'"
        );
    }

    #[test]
    fn test_offline_provider_has_api_field_when_expected() {
        let data = offline_providers();
        // Providers that should have an api field in the source data
        let providers_with_api = [
            "deepseek",
            "minimax",
            "minimax-cn",
            "zhipuai",
            "moonshotai",
            "moonshotai-cn",
            "alibaba",
            "alibaba-cn",
            "openrouter",
            "lmstudio",
        ];
        for pid in &providers_with_api {
            let provider = &data[pid];
            assert!(
                provider.get("api").is_some(),
                "provider '{}' should have 'api' field",
                pid
            );
        }
    }

    #[test]
    fn test_provider_ids_to_query_simple() {
        assert_eq!(provider_ids_to_query("openai"), vec!["openai".to_string()]);
        assert_eq!(
            provider_ids_to_query("anthropic"),
            vec!["anthropic".to_string()]
        );
    }

    #[test]
    fn test_provider_ids_to_query_cn_variants() {
        assert_eq!(
            provider_ids_to_query("minimax"),
            vec!["minimax".to_string(), "minimax-cn".to_string()]
        );
        assert_eq!(
            provider_ids_to_query("alibaba"),
            vec!["alibaba".to_string(), "alibaba-cn".to_string()]
        );
    }

    #[test]
    fn test_provider_ids_to_query_zhipuai() {
        // zhipuai has both -cn and -coding-plan variants
        assert_eq!(
            provider_ids_to_query("zhipuai"),
            vec![
                "zhipuai".to_string(),
                "zhipuai-cn".to_string(),
                "zhipuai-coding-plan".to_string(),
            ]
        );
    }

    #[test]
    fn test_provider_ids_to_query_unknown() {
        // Unknown providers get no extra variants
        assert_eq!(
            provider_ids_to_query("some-new-provider"),
            vec!["some-new-provider".to_string()]
        );
    }

    #[test]
    fn test_extract_models() {
        let provider_data = serde_json::json!({
            "name": "Test Provider",
            "models": {
                "model-a": {
                    "name": "Model A",
                    "reasoning": true,
                    "tool_call": true,
                    "attachment": false,
                    "release_date": "2025-01-01"
                },
                "model-b": {
                    "name": "Model B",
                    "tool_call": true
                }
            }
        });

        let models = extract_models(&provider_data);
        assert_eq!(models.len(), 2);
        // reasoning model should come first
        assert_eq!(models[0].id, "model-a");
        assert!(models[0].reasoning.unwrap_or(false));
    }

    #[test]
    fn test_extract_models_offline_format() {
        // Backward-compat: extract_models handles sparse model data gracefully
        let provider_data = serde_json::json!({
            "name": "Test Offline",
            "models": {
                "model-x": {
                    "id": "model-x",
                    "name": "Model X",
                    "tool_call": true,
                    "limit": { "context": 128000, "output": 4096 }
                }
            }
        });

        let models = extract_models(&provider_data);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "model-x");
        assert_eq!(models[0].context_window, Some(128000));
        assert_eq!(models[0].max_tokens, Some(4096));
        assert!(models[0].tool_call.unwrap_or(false));
        // Fields not present should be None
        assert!(models[0].family.is_none());
        assert!(models[0].reasoning.is_none());
        assert!(models[0].attachment.is_none());
        assert!(models[0].release_date.is_none());
    }

    #[test]
    fn test_extract_models_with_new_fields() {
        // Verify extract_models reads family, reasoning, attachment from offline data
        let provider_data = serde_json::json!({
            "name": "Test Provider",
            "models": {
                "model-y": {
                    "id": "model-y",
                    "name": "Model Y",
                    "family": "test-family",
                    "reasoning": true,
                    "tool_call": true,
                    "attachment": false,
                    "limit": { "context": 64000, "output": 8192 }
                }
            }
        });

        let models = extract_models(&provider_data);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "model-y");
        assert_eq!(models[0].family, Some("test-family".to_string()));
        assert_eq!(models[0].reasoning, Some(true));
        assert_eq!(models[0].attachment, Some(false));
        assert_eq!(models[0].context_window, Some(64000));
        assert_eq!(models[0].max_tokens, Some(8192));
    }

    #[test]
    fn test_resolve_provider_from_offline() {
        let data = offline_providers();
        let result = resolve_provider(&data, "openai");
        assert!(result.is_some());
        let (name, models) = result.unwrap();
        assert!(!name.is_empty());
        assert!(!models.is_empty());
    }

    #[test]
    fn test_resolve_provider_cn_variant() {
        let data = offline_providers();
        // minimax should resolve both minimax and minimax-cn
        let result = resolve_provider(&data, "minimax");
        assert!(result.is_some());
        let (_, models) = result.unwrap();
        assert!(
            !models.is_empty(),
            "minimax should have models from both variants"
        );
    }

    #[test]
    fn test_resolve_provider_not_found() {
        let data = offline_providers();
        let result = resolve_provider(&data, "nonexistent-provider");
        assert!(result.is_none());
    }

    #[test]
    fn test_build_offline_file_candidates_data_dir_first() {
        let data_dir = std::path::Path::new("/tmp/fake-data-dir");
        let cands = build_offline_file_candidates(Some(data_dir));
        // The very first candidate must be the data_dir-joined file, so a
        // refreshed catalog always wins over the bundled baseline.
        assert!(
            cands.first().unwrap().starts_with(data_dir),
            "expected first candidate to live under data_dir, got {:?}",
            cands.first()
        );
        assert!(cands[0].ends_with("offline_providers.json"));
    }

    #[test]
    fn test_catalog_source_url_default_and_env_override() {
        // Default: hard-coded models.dev URL when env var unset.
        // SAFETY: tests in this module run on the same thread; we set a
        // process-scoped env var briefly and restore it to avoid leaking
        // state into other tests.
        let prev = std::env::var("ACOWORK_CATALOG_URL").ok();
        // SAFETY: see note above. Tests are single-threaded w.r.t. env access.
        unsafe {
            std::env::remove_var("ACOWORK_CATALOG_URL");
        }
        assert_eq!(catalog_source_url(), "https://models.dev/catalog.json");
        // Override: env var wins.
        // SAFETY: see note above.
        unsafe {
            std::env::set_var("ACOWORK_CATALOG_URL", "https://mirror.example/catalog.json");
        }
        assert_eq!(catalog_source_url(), "https://mirror.example/catalog.json");
        // Restore.
        match prev {
            Some(v) => unsafe {
                std::env::set_var("ACOWORK_CATALOG_URL", v);
            },
            None => unsafe {
                std::env::remove_var("ACOWORK_CATALOG_URL");
            },
        }
    }

    #[test]
    fn test_catalog_adapt_keeps_providers_object() {
        // Mirrors the adapt step `load_offline_providers_from_file` and
        // `refresh_catalog` both perform: drop the wrapper, keep `.providers`
        // as the new root object.
        let raw = serde_json::json!({
            "models": {"foo": {"id": "foo"}},
            "providers": {"acme": {"id": "acme", "models": {"x": {"id": "x"}}}}
        });
        let adapted = match raw.get("providers") {
            Some(serde_json::Value::Object(p)) => serde_json::Value::Object(p.clone()),
            _ => raw.clone(),
        };
        let obj = adapted.as_object().expect("object");
        assert!(obj.contains_key("acme"));
        assert!(!obj.contains_key("models"));
        // Now go through the consumer helper to prove end-to-end shape.
        // `extract_models` expects a single-provider object: drill into `acme`.
        let models = extract_models(&adapted["acme"]);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "x");
    }

    #[test]
    fn test_wants_sse_dispatch() {
        // No Accept header → JSON (default).
        let h = axum::http::HeaderMap::new();
        assert!(!wants_sse(&h));
        // Explicit JSON Accept → JSON.
        let mut h = axum::http::HeaderMap::new();
        h.insert(
            axum::http::header::ACCEPT,
            "application/json".parse().unwrap(),
        );
        assert!(!wants_sse(&h));
        // SSE Accept → SSE.
        let mut h = axum::http::HeaderMap::new();
        h.insert(
            axum::http::header::ACCEPT,
            "text/event-stream".parse().unwrap(),
        );
        assert!(wants_sse(&h));
        // Mixed Accept where SSE appears → SSE (browser-style "q=" ok too).
        let mut h = axum::http::HeaderMap::new();
        h.insert(
            axum::http::header::ACCEPT,
            "application/json, text/event-stream".parse().unwrap(),
        );
        assert!(wants_sse(&h));
    }
}

// ── ADR-103 S1: D1 gate decision-table tests ──────────────────────────

#[cfg(test)]
mod adr103_resolve_tests {
    use super::resolve_effective_protocol;
    use super::resolve_protocol;
    use acowork_core::protocol::{
        ModelCapabilitiesInfo, ProbeState, ProtocolProbe, ProtocolType, ProviderListItem,
        ProviderModelEntry,
    };

    fn probe(state: ProbeState) -> ProtocolProbe {
        ProtocolProbe {
            state,
            tier_passed: vec!["L1".into(), "L2".into(), "L3".into()],
            protocol: Some(ProtocolType::Responses),
            reason: None,
            observed_base_url: None,
            stripped_fields: Vec::new(),
            probed_at: None,
        }
    }

    /// A verdict about a specific protocol (ADR-103 D14).
    fn probe_for(protocol: ProtocolType, state: ProbeState) -> ProtocolProbe {
        ProtocolProbe {
            state,
            tier_passed: vec!["L1".into(), "L2".into(), "L3".into()],
            protocol: Some(protocol),
            reason: None,
            observed_base_url: None,
            stripped_fields: Vec::new(),
            probed_at: None,
        }
    }

    fn entry(
        choice: Option<ProtocolType>,
        pr: Option<ProtocolProbe>,
        base_url: Option<&str>,
    ) -> ProviderModelEntry {
        serde_json::from_value::<ProviderModelEntry>(serde_json::json!({
            "id": "gpt-5",
            "capabilities": { "context_window": 1000u64, "max_output_tokens": 100u64 },
            "max_output_tokens_limit": 4096u64,
            "protocol_type": choice,
            "protocol_probe": pr,
            "base_url": base_url,
        }))
        .unwrap()
    }

    fn cached(m: ProviderModelEntry, provider_proto: ProtocolType) -> ProviderListItem {
        ProviderListItem {
            id: "openai".into(),
            base_url: "https://api.openai.com/v1".into(),
            protocol_type: provider_proto,
            models: vec![m],
            custom: false,
        }
    }

    #[test]
    fn no_choice_always_npm_default() {
        for probe in [None, Some(probe(ProbeState::Verified))] {
            assert_eq!(
                resolve_effective_protocol(None, probe.as_ref(), ProtocolType::Anthropic),
                ProtocolType::Anthropic
            );
        }
    }

    #[test]
    fn responses_choice_gated_by_probe_state() {
        // verified / degraded pass the gate; everything else falls back.
        for (st, want) in [
            (ProbeState::Verified, ProtocolType::Responses),
            (ProbeState::Degraded, ProtocolType::Responses),
            (ProbeState::Failed, ProtocolType::OpenAI),
            (ProbeState::Stale, ProtocolType::OpenAI),
            (ProbeState::Unverified, ProtocolType::OpenAI),
            (ProbeState::Unknown, ProtocolType::OpenAI),
        ] {
            let got = resolve_effective_protocol(
                Some(&ProtocolType::Responses),
                Some(&probe(st.clone())),
                ProtocolType::OpenAI,
            );
            assert_eq!(got, want, "probe state {st:?}");
        }
        // Absent probe = unverified = off.
        assert_eq!(
            resolve_effective_protocol(Some(&ProtocolType::Responses), None, ProtocolType::OpenAI),
            ProtocolType::OpenAI
        );
    }

    #[test]
    fn unknown_choice_never_guesses() {
        assert_eq!(
            resolve_effective_protocol(
                Some(&ProtocolType::Unknown),
                Some(&probe(ProbeState::Verified)),
                ProtocolType::Google,
            ),
            ProtocolType::Google
        );
    }

    #[test]
    fn other_known_choices_take_effect_directly() {
        // ADR-103 D14: a selection that agrees with the provider-level
        // protocol is the status quo — no gate applies, whatever the probe
        // says.
        for p in [
            ProtocolType::Anthropic,
            ProtocolType::Google,
            ProtocolType::Ollama,
            ProtocolType::OpenAI,
        ] {
            assert_eq!(
                resolve_effective_protocol(Some(&p), None, p.clone()),
                p.clone(),
                "choice {p}"
            );
        }
    }

    #[test]
    fn protocols_without_a_probe_shape_are_never_gated() {
        // ADR-103 D14.3: `Google` / `Ollama` have no probe shape — they are
        // never planned, never verified, so running them through the override
        // gate would make them *permanently* rejected. The docs say they take
        // no part in the gate; the code must agree, even with no verdict on
        // the row.
        for p in [ProtocolType::Google, ProtocolType::Ollama] {
            assert_eq!(
                resolve_effective_protocol(Some(&p), None, ProtocolType::Anthropic),
                p.clone(),
                "unprobeable override {p} takes effect ungated"
            );
            // A stale/failed verdict about another protocol cannot unmake a
            // selection the gate never consulted.
            let verdict = probe_for(ProtocolType::Responses, ProbeState::Failed);
            assert_eq!(
                resolve_effective_protocol(Some(&p), Some(&verdict), ProtocolType::Anthropic),
                p.clone(),
                "unprobeable override {p} ignores unrelated verdicts"
            );
        }
    }

    #[test]
    fn a_selection_that_overrides_the_provider_protocol_needs_a_passing_probe() {
        // ADR-103 D14: the bug this closes. An Anthropic provider whose base
        // URL has no `/chat/completions` route must not be driven down the
        // Chat-Completions path on the strength of the selection alone — the
        // selection is a claim about an endpoint, and the probe is the check.
        let anthropic = ProtocolType::Anthropic;
        let openai = ProtocolType::OpenAI;

        // No verdict at all → fall back to the provider-level protocol.
        assert_eq!(
            resolve_effective_protocol(Some(&openai), None, anthropic.clone()),
            anthropic,
            "an unprobed selection must not take effect"
        );

        // A verdict about a *different* protocol must not enable it either:
        // the two probes hit different routes on the same host.
        let wrong_protocol = ProtocolProbe {
            state: ProbeState::Verified,
            tier_passed: vec!["L1".into(), "L2".into(), "L3".into()],
            protocol: Some(ProtocolType::Anthropic),
            reason: None,
            observed_base_url: None,
            stripped_fields: Vec::new(),
            probed_at: None,
        };
        assert_eq!(
            resolve_effective_protocol(Some(&openai), Some(&wrong_protocol), anthropic.clone()),
            anthropic,
            "a verdict about another protocol must not enable this selection"
        );

        // A verdict about the right protocol enables it.
        let right_protocol = ProtocolProbe {
            protocol: Some(ProtocolType::OpenAI),
            ..wrong_protocol.clone()
        };
        assert_eq!(
            resolve_effective_protocol(Some(&openai), Some(&right_protocol), anthropic),
            ProtocolType::OpenAI,
            "a matching, passing verdict enables the selection"
        );
    }

    #[test]
    fn resolve_protocol_model_entry_missing_inherits_provider_level() {
        let p = cached(entry(None, None, None), ProtocolType::Ollama);
        let (proto, base) = resolve_protocol(&p, "not-in-list");
        assert_eq!(proto, ProtocolType::Ollama);
        assert_eq!(base, None);
    }

    #[test]
    fn resolve_protocol_base_override_travels_with_the_selection_that_produced_it() {
        let url = "https://api.minimax.io/v1";
        // Effective Responses + non-empty override → Some.
        let p = cached(
            entry(
                Some(ProtocolType::Responses),
                Some(probe(ProbeState::Verified)),
                Some(url),
            ),
            ProtocolType::Anthropic,
        );
        let (proto, base) = resolve_protocol(&p, "gpt-5");
        assert_eq!(proto, ProtocolType::Responses);
        assert_eq!(base.as_deref(), Some(url));
        // A failed probe → the default protocol → override is NOT carried:
        // the URL belongs to the rejected selection.
        let failed = cached(
            entry(
                Some(ProtocolType::Responses),
                Some(probe(ProbeState::Failed)),
                Some(url),
            ),
            ProtocolType::Anthropic,
        );
        let (proto, base) = resolve_protocol(&failed, "gpt-5");
        assert_eq!(proto, ProtocolType::Anthropic);
        assert_eq!(base, None);
        // Empty-string override → None (inherit provider base).
        let p2 = cached(
            entry(
                Some(ProtocolType::Responses),
                Some(probe(ProbeState::Degraded)),
                Some(""),
            ),
            ProtocolType::OpenAI,
        );
        let (proto, base) = resolve_protocol(&p2, "gpt-5");
        assert_eq!(proto, ProtocolType::Responses);
        assert_eq!(base, None);
    }

    #[test]
    fn resolve_protocol_carries_the_override_for_a_non_responses_selection() {
        // ADR-103 D14: the override is a property of the *selection*, not of
        // the Responses shape. A Chat-Completions selection on an Anthropic
        // provider with its own base URL must deliver that URL — otherwise
        // the probe and the Runtime would hit different endpoints.
        let url = "https://api.minimax.cn/v1";
        let p = cached(
            entry(
                Some(ProtocolType::OpenAI),
                Some(probe_for(ProtocolType::OpenAI, ProbeState::Verified)),
                Some(url),
            ),
            ProtocolType::Anthropic,
        );
        let (proto, base) = resolve_protocol(&p, "gpt-5");
        assert_eq!(proto, ProtocolType::OpenAI);
        assert_eq!(base.as_deref(), Some(url));
    }

    #[test]
    fn resolve_protocol_status_quo_unchanged() {
        // S1 zero-traffic-change invariant: an entry with no model-level
        // fields resolves to exactly the provider-level protocol, with no
        // base_url override.
        let p = cached(entry(None, None, None), ProtocolType::Anthropic);
        let (proto, base) = resolve_protocol(&p, "gpt-5");
        assert_eq!(proto, ProtocolType::Anthropic);
        assert_eq!(base, None);
    }

    #[test]
    fn model_capabilities_info_field_shape() {
        // Guard: `caps()`-style JSON construction keeps compiling if the
        // struct grows required fields.
        let _: ModelCapabilitiesInfo = serde_json::from_value(serde_json::json!({
            "context_window": 1u64, "max_output_tokens": 1u64
        }))
        .unwrap();
    }
}

// ── ADR-103 S6: D11 protocol projection tests ─────────────────────────

#[cfg(test)]
mod adr103_projection_tests {
    use super::ModelInfo;
    use super::project_model_protocol;
    use acowork_core::protocol::{
        ProbeState, ProtocolProbe, ProtocolType, ProviderListItem, ProviderModelEntry,
    };

    fn probe(state: ProbeState, reason: Option<&str>) -> ProtocolProbe {
        ProtocolProbe {
            state,
            tier_passed: vec!["L1".into(), "L2".into(), "L3".into()],
            protocol: Some(ProtocolType::Responses),
            reason: reason.map(|r| r.to_string()),
            observed_base_url: None,
            stripped_fields: Vec::new(),
            probed_at: Some("2026-01-01T00:00:00Z".into()),
        }
    }

    fn entry(choice: Option<ProtocolType>, pr: Option<ProtocolProbe>) -> ProviderModelEntry {
        serde_json::from_value::<ProviderModelEntry>(serde_json::json!({
            "id": "gpt-5",
            "capabilities": { "context_window": 1000u64, "max_output_tokens": 100u64 },
            "max_output_tokens_limit": 4096u64,
            "protocol_type": choice,
            "protocol_probe": pr,
        }))
        .unwrap()
    }

    fn provider(m: ProviderModelEntry) -> ProviderListItem {
        ProviderListItem {
            id: "openai".into(),
            base_url: "https://api.openai.com/v1".into(),
            protocol_type: ProtocolType::OpenAI,
            models: vec![m],
            custom: false,
        }
    }

    fn model(id: &str) -> ModelInfo {
        ModelInfo {
            id: id.to_string(),
            name: id.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn verified_selection_projects_responses_as_active() {
        let p = provider(entry(
            Some(ProtocolType::Responses),
            Some(probe(ProbeState::Verified, None)),
        ));
        let mut m = model("gpt-5");
        project_model_protocol(&mut m, Some(&p));

        assert_eq!(m.protocol_selected.as_deref(), Some("responses"));
        assert_eq!(m.protocol_active.as_deref(), Some("responses"));
        assert_eq!(
            m.protocol_probe.as_ref().map(|p| &p.state),
            Some(&ProbeState::Verified)
        );
    }

    #[test]
    fn failed_probe_keeps_the_selection_but_activates_the_default() {
        // D11 yellow badge source: the UI must still be able to render "you
        // picked Responses, it is NOT enabled, here is why" — so the raw
        // selection and the failure reason must both survive the projection.
        let p = provider(entry(
            Some(ProtocolType::Responses),
            Some(probe(ProbeState::Failed, Some("endpoint unavailable"))),
        ));
        let mut m = model("gpt-5");
        project_model_protocol(&mut m, Some(&p));

        assert_eq!(m.protocol_selected.as_deref(), Some("responses"));
        assert_eq!(m.protocol_active.as_deref(), Some("openai"));
        let pr = m.protocol_probe.expect("probe verdict must reach the UI");
        assert_eq!(pr.state, ProbeState::Failed);
        assert_eq!(pr.reason.as_deref(), Some("endpoint unavailable"));
    }

    #[test]
    fn stale_verdict_activates_the_default() {
        let p = provider(entry(
            Some(ProtocolType::Responses),
            Some(probe(ProbeState::Stale, None)),
        ));
        let mut m = model("gpt-5");
        project_model_protocol(&mut m, Some(&p));

        assert_eq!(m.protocol_active.as_deref(), Some("openai"));
    }

    #[test]
    fn unconfigured_model_gets_no_protocol_projection() {
        // Browsing the catalog before the first save: no selection, no
        // verdict, no active protocol — the row keeps only its offline
        // `shape` hint.
        let p = provider(entry(Some(ProtocolType::Responses), None));
        let mut m = model("some-other-model");
        m.shape = Some("responses".into());
        project_model_protocol(&mut m, Some(&p));

        assert_eq!(m.shape.as_deref(), Some("responses"));
        assert!(m.protocol_selected.is_none());
        assert!(m.protocol_active.is_none());
        assert!(m.protocol_probe.is_none());
    }

    #[test]
    fn no_provider_entry_projects_nothing() {
        let mut m = model("gpt-5");
        project_model_protocol(&mut m, None);

        assert!(m.protocol_selected.is_none());
        assert!(m.protocol_active.is_none());
        assert!(m.protocol_probe.is_none());
    }

    #[test]
    fn untouched_rows_keep_the_pre_adr103_wire_shape() {
        // Zero-traffic-change invariant for the HTTP surface: a model with no
        // protocol data must serialize exactly as before (new fields absent,
        // not `null`).
        let m = model("gpt-5");
        let v = serde_json::to_value(&m).unwrap();
        for absent in [
            "shape",
            "protocol_selected",
            "protocol_active",
            "protocol_probe",
        ] {
            assert!(
                v.get(absent).is_none(),
                "field {absent} must be skipped when absent, got {v}"
            );
        }
    }
}

// ── ADR-103 D13: catalog resolution (same provider → vendor → third party) ──

#[cfg(test)]
mod catalog_resolution_tests {
    use super::{ModelInfo, enrich_model_from_catalog, lookup_model_capabilities_from_data};

    // ── Catalog resolution (ADR-103 D13) ─────────────────────────────────

    /// A catalog in the shipped shape: a flat map of providers, each with a
    /// `models` object. Entries are inserted in the given order, so a test can
    /// prove the result does not depend on it.
    fn cat_catalog(providers: &[(&str, serde_json::Value)]) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        for (pid, models) in providers {
            map.insert(
                pid.to_string(),
                serde_json::json!({ "id": pid, "models": models }),
            );
        }
        serde_json::Value::Object(map)
    }

    fn cat_entry(ctx: u64, levels: Option<&[&str]>, canonical: Option<&str>) -> serde_json::Value {
        let mut v = serde_json::json!({ "id": "m", "name": "M", "limit": { "context": ctx } });
        if let Some(levels) = levels {
            v["reasoning_options"] = serde_json::json!([
                { "type": "toggle" },
                { "type": "effort", "values": levels }
            ]);
        }
        if let Some(canonical) = canonical {
            v["canonical_model_id"] = serde_json::json!(canonical);
        }
        v
    }

    fn cat_unenriched(id: &str) -> ModelInfo {
        ModelInfo {
            id: id.to_string(),
            name: id.to_string(),
            ..Default::default()
        }
    }

    /// The reported bug: a custom provider whose model id happens to exist in
    /// the catalog must NOT inherit that catalog entry's effort levels — those
    /// describe somebody else's endpoint. Everything else is still inherited.
    #[test]
    fn custom_provider_gets_capabilities_but_no_reasoning_levels() {
        let cat = cat_catalog(&[(
            "minimax",
            serde_json::json!({ "MiniMax-M3.1-Flash": cat_entry(1_000_000, Some(&["low", "medium", "high", "xhigh", "max"]), Some("minimax/MiniMax-M3.1-Flash")) }),
        )]);
        let mut m = cat_unenriched("MiniMax-M3.1-Flash");
        enrich_model_from_catalog(&mut m, Some("custom-minimax"), &cat);
        assert_eq!(m.context_window, Some(1_000_000));
        assert_eq!(
            m.reasoning_efforts, None,
            "an unknown endpoint must fall back to the generic level set"
        );
    }

    /// When the configured provider *is* the catalog provider, its own
    /// declaration is the authority — whatever other providers claim.
    #[test]
    fn the_providers_own_declaration_wins() {
        let cat = cat_catalog(&[
            (
                "scx-ai",
                serde_json::json!({ "MiniMax-M2.7": cat_entry(100, Some(&["low", "high"]), Some("minimax/MiniMax-M2.7")) }),
            ),
            (
                "minimax",
                serde_json::json!({ "MiniMax-M2.7": cat_entry(200, Some(&["low", "medium", "high"]), Some("minimax/MiniMax-M2.7")) }),
            ),
        ]);
        let mut m = cat_unenriched("MiniMax-M2.7");
        enrich_model_from_catalog(&mut m, Some("minimax"), &cat);
        assert_eq!(m.context_window, Some(200));
        assert_eq!(
            m.reasoning_efforts,
            Some(vec!["low".into(), "medium".into(), "high".into()])
        );
    }

    /// No same-provider entry: the vendor named by `canonical_model_id` wins
    /// over whichever reseller the catalog happens to list first. The level set
    /// stays unset — a vendor's list is not evidence about a third-party
    /// endpoint.
    #[test]
    fn the_vendor_named_by_canonical_model_id_beats_file_order() {
        let cat = cat_catalog(&[
            (
                "vivgrid",
                serde_json::json!({ "glm-5.3": cat_entry(10, Some(&["low", "high", "max"]), Some("zhipuai/glm-5.3")) }),
            ),
            (
                "zhipuai",
                serde_json::json!({ "glm-5.3": cat_entry(200, Some(&["low", "medium", "high"]), Some("zhipuai/glm-5.3")) }),
            ),
        ]);
        let mut m = cat_unenriched("glm-5.3");
        enrich_model_from_catalog(&mut m, Some("requesty"), &cat);
        assert_eq!(m.context_window, Some(200), "the vendor's numbers win");
        assert_eq!(m.reasoning_efforts, None);
    }

    /// Nothing declares a canonical id: the pick is by provider id, so two
    /// identical catalogs written in different orders agree.
    #[test]
    fn the_last_resort_tier_is_ordered_by_provider_id() {
        let ab = cat_catalog(&[
            (
                "zeta",
                serde_json::json!({ "m1": cat_entry(10, None, None) }),
            ),
            (
                "alpha",
                serde_json::json!({ "m1": cat_entry(20, None, None) }),
            ),
        ]);
        let ba = cat_catalog(&[
            (
                "alpha",
                serde_json::json!({ "m1": cat_entry(20, None, None) }),
            ),
            (
                "zeta",
                serde_json::json!({ "m1": cat_entry(10, None, None) }),
            ),
        ]);
        for cat in [&ab, &ba] {
            let mut m = cat_unenriched("m1");
            enrich_model_from_catalog(&mut m, Some("unknown-endpoint"), cat);
            assert_eq!(m.context_window, Some(20), "always the `alpha` entry");
        }
    }

    /// The capability projection used by the Runtime hot-push follows the same
    /// rule: a body copied from another provider must not carry its levels.
    #[test]
    fn capabilities_lookup_drops_levels_it_did_not_witness() {
        let cat = cat_catalog(&[(
            "alibaba",
            serde_json::json!({ "qwen3.8-max": cat_entry(1_000_000, Some(&["low", "medium", "xhigh"]), Some("alibaba/qwen3.8-max")) }),
        )]);
        let own = lookup_model_capabilities_from_data(&cat, "alibaba", "qwen3.8-max").unwrap();
        assert_eq!(
            own.reasoning_efforts,
            Some(vec!["low".into(), "medium".into(), "xhigh".into()])
        );

        let proxied =
            lookup_model_capabilities_from_data(&cat, "custom-qwen", "qwen3.8-max").unwrap();
        assert_eq!(
            proxied.context_window, 1_000_000,
            "model facts still travel"
        );
        assert_eq!(proxied.reasoning_efforts, None);
    }

    /// Regression: a body that dies mid-stream used to fail the whole refresh
    /// with "read body: error decoding response body", and every retry started
    /// over. The refresh now retries, and the body arrives gzipped (that is
    /// what makes the retry cheap: 765 KB instead of 7.3 MB).
    #[tokio::test]
    async fn catalog_download_retries_a_broken_gzip_transfer() {
        use super::download_catalog;
        use axum::http::StatusCode;
        use axum::response::{IntoResponse, Response};
        use axum::routing::get;
        use std::sync::{Arc, Mutex};

        let payload: Vec<u8> = (0..64 * 1024).map(|i| (i % 251) as u8).collect();
        let gz = {
            use flate2::{Compression, write::GzEncoder};
            use std::io::Write;
            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
            enc.write_all(&payload).unwrap();
            enc.finish().unwrap()
        };
        let cut = gz.len() / 2;
        let attempts: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));

        let app = axum::Router::new().route(
            "/catalog.json",
            get({
                let gz = gz.clone();
                let attempts = attempts.clone();
                move |headers: axum::http::HeaderMap| {
                    let gz = gz.clone();
                    let attempts = attempts.clone();
                    async move {
                        let encoding = headers
                            .get(axum::http::header::ACCEPT_ENCODING)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        let first = attempts.lock().unwrap().is_empty();
                        attempts.lock().unwrap().push(encoding);
                        let gzip_header = [("content-encoding", "gzip")];
                        if !first {
                            return (StatusCode::OK, gzip_header, gz).into_response();
                        }
                        // First attempt: hand over half the compressed body,
                        // then kill the connection — the shape of the models.dev
                        // failure this guards against.
                        use futures_util::stream::StreamExt;
                        let head = futures_util::stream::once({
                            let head = gz[..cut].to_vec();
                            async move { Ok::<_, std::io::Error>(axum::body::Bytes::from(head)) }
                        });
                        let tail = futures_util::stream::once(async move {
                            // Let the head chunk reach the socket first.
                            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                            Err(std::io::Error::new(
                                std::io::ErrorKind::ConnectionReset,
                                "connection reset",
                            ))
                        });
                        let mut resp =
                            Response::new(axum::body::Body::from_stream(head.chain(tail)));
                        resp.headers_mut()
                            .insert("content-encoding", "gzip".parse().unwrap());
                        resp
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::builder()
            .read_timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        let bytes = download_catalog(
            &client,
            &format!("http://{addr}/catalog.json"),
            std::time::Duration::from_secs(20),
            None,
        )
        .await
        .expect("the retry finishes the download");

        assert_eq!(bytes, payload, "the gzip body must inflate to the catalog");
        let attempts = attempts.lock().unwrap();
        assert_eq!(attempts.len(), 2, "a broken first transfer is retried once");
        assert_eq!(
            attempts[0].as_deref(),
            Some("gzip"),
            "the catalog is asked for gzipped"
        );
    }
}

//! ADR-103 D12 — write-path tests: save-time probing, verdict persistence and
//! the explicit probe endpoint.
//!
//! These drive the real handlers against a fake Responses endpoint, so the S5
//! acceptance criteria are exercised end to end:
//!
//! - `verified` / `failed(EndpointUnavailable)` / `failed(L3 no function_call)`
//!   are distinguishable from one fake server;
//! - only changed rows are probed;
//! - a failed probe never fails the save;
//! - a cached verdict is reused unless `force` bypasses it.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use mockito::Matcher;
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::config::GatewayConfig;
use crate::http::auth::HttpAuth;
use crate::http::auth_middleware::AuthContext;
use crate::http::provider_api::{
    AddProviderRequest, ProbeProviderRequest, ProbeQuery, ProviderEntryResponse,
    UpdateProviderRequest, add_provider, list_providers, probe_provider, update_provider,
};
use axum::Extension;
use crate::http::routes::AppState;
use crate::service::probe::ProbeTier;
use acowork_core::protocol::{ProbeState, ProtocolType};

const PROVIDER: &str = "acme-gw";
const MODEL: &str = "acme-large";

fn temp_dir(tag: &str) -> PathBuf {
    let dir = crate::test_support::unique_temp_dir(format!(
        "acowork-probe-{}-{}-{}",
        tag,
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

/// Gateway state whose `config.data_dir` is a temp dir.
async fn state_with(dir: &std::path::Path) -> AppState {
    let mut gw = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
    // Provider writes store API keys, which needs an unlocked vault.
    gw.vault
        .unlock("probe-test-password")
        .expect("vault unlock");
    let state = AppState::new(Arc::new(RwLock::new(gw)), Arc::new(HttpAuth::new(false)));
    {
        let mut guard = state.gateway_state.write().await;
        let config = GatewayConfig {
            data_dir: dir.to_string_lossy().to_string(),
            vault_dir: dir.join("vault").to_string_lossy().to_string(),
            ..GatewayConfig::default()
        };
        guard.config = Some(config);
    }
    state
}

fn baseline_body() -> serde_json::Value {
    json!({
        "id": "resp_1",
        "object": "response",
        "status": "completed",
        "output": [{"type": "message", "role": "assistant",
                    "content": [{"type": "output_text", "text": "pong"}]}],
        "usage": {"input_tokens": 7, "output_tokens": 1},
    })
}

fn round_trip_body() -> serde_json::Value {
    json!({
        "id": "resp_2",
        "object": "response",
        "status": "completed",
        "output": [{"type": "function_call", "call_id": "call_probe",
                    "name": "acowork_probe_echo", "arguments": "{\"value\": 1}"}],
        "usage": {"input_tokens": 30, "output_tokens": 12},
    })
}

/// Mount a provider that passes L1/L2/L3.
fn mount_healthy(server: &mut mockito::ServerGuard) {
    server
        .mock("POST", "/responses")
        .match_body(Matcher::PartialJson(json!({"input": "ping"})))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(baseline_body().to_string())
        .create();
    server
        .mock("POST", "/responses")
        .match_body(Matcher::PartialJson(json!({"tool_choice": "auto"})))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(round_trip_body().to_string())
        .create();
    server
        .mock("POST", "/responses")
        .match_body(Matcher::Regex("function_call_output".to_string()))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(baseline_body().to_string())
        .create();
}

/// A provider that answers every request with a text-only message: L1/L2 pass,
/// L3 fails (no `function_call`).
fn mount_no_tool_call(server: &mut mockito::ServerGuard) {
    server
        .mock("POST", "/responses")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            json!({
                "object": "response",
                "status": "completed",
                "output": [{"type": "message", "role": "assistant", "content": []}],
                "usage": {"input_tokens": 7, "output_tokens": 1},
            })
            .to_string(),
        )
        .create();
}

fn add_body(base_url: &str, models: &[&str], responses_models: &[&str]) -> AddProviderRequest {
    serde_json::from_value(json!({
        "provider": PROVIDER,
        "key": "sk-test",
        "custom": true,
        "base_url": base_url,
        "models": models,
        "model_protocols": responses_models
            .iter()
            .map(|m| (m.to_string(), "responses".to_string()))
            .collect::<HashMap<_, _>>(),
    }))
    .expect("valid add request")
}

/// Read the persisted provider row back from `provider_list.json`.
fn persisted_provider(dir: &std::path::Path) -> acowork_core::protocol::ProviderListItem {
    let raw = std::fs::read_to_string(dir.join("provider_list.json")).expect("provider_list.json");
    let parsed: serde_json::Value = serde_json::from_str(&raw).expect("valid json");
    serde_json::from_value(
        parsed["providers"]
            .as_array()
            .expect("providers array")
            .iter()
            .find(|p| p["id"] == PROVIDER)
            .expect("provider row")
            .clone(),
    )
    .expect("provider row parses")
}

#[tokio::test]
async fn save_probes_changed_responses_rows_and_persists_the_verdict() {
    let dir = temp_dir("verified");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    mount_healthy(&mut server);

    let (status, Json(response)) = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("save succeeds");

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(response.probes.len(), 1, "the one changed row is probed");
    let report = &response.probes[0];
    assert_eq!(report.model, MODEL);
    assert_eq!(report.tier, ProbeTier::Deep, "first row pays for L3");
    assert!(report.outcome.success, "{:?}", report.outcome.error);
    assert_eq!(report.outcome.state(), ProbeState::Verified);
    assert!(!report.cached, "a first save cannot come from the cache");

    // Persisted: intent + verdict both on the model row.
    let row = persisted_provider(&dir);
    let model = row
        .models
        .iter()
        .find(|m| m.id == MODEL)
        .expect("model row");
    assert_eq!(model.protocol_type, Some(ProtocolType::Responses));
    let probe = model.protocol_probe.as_ref().expect("verdict persisted");
    assert_eq!(probe.state, ProbeState::Verified);
    assert_eq!(probe.tier_passed, vec!["L1", "L2", "L3"]);
    assert!(probe.probed_at.is_some());
}

#[tokio::test]
async fn failed_probe_does_not_block_the_save() {
    let dir = temp_dir("failed");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    // A Chat-Completions-only host: `/responses` is 404 unknown endpoint.
    server
        .mock("POST", "/responses")
        .with_status(404)
        .with_body(json!({"error": {"message": "Unknown endpoint: /responses"}}).to_string())
        .create();

    let (status, Json(response)) = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("a failed probe MUST NOT fail the save (D12.5)");

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(response.probes.len(), 1);
    let report = &response.probes[0];
    assert!(!report.outcome.success);
    assert_eq!(
        report.outcome.error.as_ref().unwrap().class,
        "EndpointUnavailable"
    );

    // The provider itself is committed, and the verdict records the failure, so
    // the D1 gate keeps `Responses` inert.
    let row = persisted_provider(&dir);
    let model = row
        .models
        .iter()
        .find(|m| m.id == MODEL)
        .expect("model row");
    let probe = model
        .protocol_probe
        .as_ref()
        .expect("failed verdict persisted");
    assert_eq!(probe.state, ProbeState::Failed);
    assert!(probe.reason.is_some());
    assert!(!probe.state.gates_responses());
}

#[tokio::test]
async fn l3_without_a_tool_call_is_failed_not_verified() {
    let dir = temp_dir("degraded");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    mount_no_tool_call(&mut server);

    let (_, Json(response)) = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("save succeeds");

    let report = &response.probes[0];
    assert!(!report.outcome.success);
    assert_eq!(report.outcome.tier_passed, vec!["L1", "L2"]);
    assert_eq!(report.outcome.state(), ProbeState::Failed);

    let row = persisted_provider(&dir);
    let probe = row.models[0].protocol_probe.as_ref().expect("verdict");
    assert_eq!(probe.state, ProbeState::Failed);
    // A provider that cannot complete a tool call must stay gated off (D10.2).
    assert!(!probe.state.gates_responses());
}

#[tokio::test]
async fn a_selected_responses_row_is_probed_on_save() {
    // ADR-103 §4.4 (revised): there is no global gate. The only rows that
    // get probed are the ones the user explicitly selected as `Responses`,
    // and the probe is what lets the D1 gate enable them.
    let dir = temp_dir("save-probe");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    mount_healthy(&mut server);

    let (status, Json(response)) = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("save succeeds");

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(response.probes.len(), 1, "the selected row is probed");
    assert_eq!(response.probes[0].outcome.state(), ProbeState::Verified);

    // The verdict is persisted, so the D1 gate can enable `Responses`.
    let row = persisted_provider(&dir);
    let model = row
        .models
        .iter()
        .find(|m| m.id == MODEL)
        .expect("model row");
    assert_eq!(model.protocol_type, Some(ProtocolType::Responses));
    let probe = model.protocol_probe.as_ref().expect("verdict");
    assert_eq!(probe.state, ProbeState::Verified);
    assert!(probe.state.gates_responses());
}

#[tokio::test]
async fn a_moved_probe_target_is_reprobed_and_the_old_verdict_dies() {
    let dir = temp_dir("gate-off-stale");
    let mut server1 = mockito::Server::new_async().await;
    mount_healthy(&mut server1);
    let state = state_with(&dir).await;

    let _ = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server1.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("first save");
    assert_eq!(
        persisted_provider(&dir).models[0]
            .protocol_probe
            .as_ref()
            .unwrap()
            .state,
        ProbeState::Verified
    );

    // The base URL moves: the old verdict describes a host that no longer
    // answers, so it must not survive as "trusted" (D12.4/D12.6). The new
    // endpoint is unreachable, so the re-probe fails and the row stays
    // gated off.
    let server2 = mockito::Server::new_async().await;
    let update: UpdateProviderRequest =
        serde_json::from_value(json!({ "base_url": server2.url() })).expect("valid update");
    let Json(response) = update_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Path(PROVIDER.to_string()),
        Json(update),
    )
    .await
    .expect("second save");

    assert!(
        !response.probes.is_empty(),
        "a moved probe target must be re-probed, not left stale"
    );
    assert_eq!(
        persisted_provider(&dir).models[0]
            .protocol_probe
            .as_ref()
            .unwrap()
            .state,
        ProbeState::Failed,
        "a verdict about the old host must not survive"
    );
}

#[tokio::test]
async fn a_no_op_save_does_not_reprobe_anything() {
    let dir = temp_dir("noop");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    mount_healthy(&mut server);

    let _ = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("first save");

    // From here on, any probe request would be a regression: the save below is
    // byte-identical in every input a verdict depends on (D12.2).
    server.reset();
    let no_probe = server.mock("POST", "/responses").expect(0).create();

    let update: UpdateProviderRequest = serde_json::from_value(json!({
        "models": [MODEL],
        "model_protocols": { MODEL: "responses" },
    }))
    .expect("valid update request");
    let Json(response) = update_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Path(PROVIDER.to_string()),
        Json(update),
    )
    .await
    .expect("second save");

    assert!(
        response.probes.is_empty(),
        "an unchanged Responses row must not be re-probed"
    );
    no_probe.assert();

    // The verdict survives the rebuild (carry-over) and is still trusted.
    let row = persisted_provider(&dir);
    let probe = row.models[0].protocol_probe.as_ref().expect("verdict kept");
    assert_eq!(probe.state, ProbeState::Verified);
}

#[tokio::test]
async fn model_list_change_reprobes_the_responses_rows() {
    let dir = temp_dir("model-list");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    mount_healthy(&mut server);

    let _ = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("first save");

    // Adding a sibling model is a model-list change, which D12.6 makes a
    // staleness trigger — so the Responses row is re-probed in this same save
    // rather than being left with a verdict about the old configuration.
    let update: UpdateProviderRequest = serde_json::from_value(json!({
        "models": [MODEL, "acme-small"],
        "model_protocols": { MODEL: "responses", "acme-small": "openai" },
    }))
    .expect("valid update request");
    let Json(response) = update_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Path(PROVIDER.to_string()),
        Json(update),
    )
    .await
    .expect("second save");

    assert_eq!(response.probes.len(), 1, "only the Responses row is probed");
    assert_eq!(response.probes[0].model, MODEL);
    assert_eq!(response.probes[0].outcome.state(), ProbeState::Verified);

    // The non-Responses sibling gets no verdict at all.
    let row = persisted_provider(&dir);
    let sibling = row
        .models
        .iter()
        .find(|m| m.id == "acme-small")
        .expect("sibling row");
    assert!(sibling.protocol_probe.is_none());
}

#[tokio::test]
async fn base_url_change_marks_existing_verdicts_stale() {
    let dir = temp_dir("stale");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    mount_healthy(&mut server);

    let _ = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("first save");

    // Change the base URL to a host that does not answer: the old verdict is
    // about the old URL, so it must stop being trusted (D12.4).
    let update: UpdateProviderRequest = serde_json::from_value(json!({
        "base_url": "http://127.0.0.1:1",
    }))
    .expect("valid update request");
    let Json(response) = update_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Path(PROVIDER.to_string()),
        Json(update),
    )
    .await
    .expect("second save");

    // The changed row is re-probed (and fails), so the persisted state is
    // `failed` — either way it no longer gates `Responses` on.
    assert_eq!(response.probes.len(), 1);
    assert!(!response.probes[0].outcome.success);

    let row = persisted_provider(&dir);
    let probe = row.models[0].protocol_probe.as_ref().expect("verdict");
    assert_eq!(probe.state, ProbeState::Failed);
}

#[tokio::test]
async fn explicit_probe_endpoint_reuses_the_cached_verdict_unless_forced() {
    let dir = temp_dir("force");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    // The explicit endpoint probes — and only once:
    // even a `standard` request is upgraded to deep, and the second request
    // below must be served from the 24 h cache.
    let baseline = server
        .mock("POST", "/responses")
        .match_body(Matcher::PartialJson(json!({"input": "ping"})))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(baseline_body().to_string())
        .expect(1)
        .create();
    server
        .mock("POST", "/responses")
        .match_body(Matcher::PartialJson(json!({"tool_choice": "auto"})))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(round_trip_body().to_string())
        .create();
    server
        .mock("POST", "/responses")
        .match_body(Matcher::Regex("function_call_output".to_string()))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(baseline_body().to_string())
        .create();

    // Seed the provider row (the save probes it too, but the cache is
    // keyed per (provider, model, protocol) and the explicit call below
    // must still be served from that cache).
    let _ = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("save");

    let request: ProbeProviderRequest =
        serde_json::from_value(json!({"model": MODEL, "tier": "standard"}))
            .expect("valid probe request");

    let Json(first) = probe_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Path(PROVIDER.to_string()),
        Query(ProbeQuery { force: None }),
        Json(request),
    )
    .await
    .expect("probe runs");
    assert_eq!(
        first.state,
        ProbeState::Verified,
        "an explicit probe always runs L3, so it can reach verified"
    );
    assert_eq!(first.tier, ProbeTier::Deep, "standard is upgraded to deep");

    // Second call: served from the 24 h cache, so the mock is still at 1 hit.
    let request: ProbeProviderRequest =
        serde_json::from_value(json!({"model": MODEL, "tier": "standard"}))
            .expect("valid probe request");
    let Json(second) = probe_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Path(PROVIDER.to_string()),
        Query(ProbeQuery { force: None }),
        Json(request),
    )
    .await
    .expect("cached probe runs");
    assert_eq!(second.state, ProbeState::Verified);
    baseline.assert();
}

#[tokio::test]
async fn explicit_probe_rejects_a_protocol_without_an_implementation() {
    let dir = temp_dir("protocol");
    let state = state_with(&dir).await;
    let server = mockito::Server::new_async().await;
    let _ = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("save");

    // ADR-103 D14: `responses`, `openai` and `anthropic` all have a probe
    // shape now. A protocol outside that set is still rejected with 400
    // rather than silently probing something else.
    let request: ProbeProviderRequest =
        serde_json::from_value(json!({"model": MODEL, "protocol": "ollama"}))
            .expect("valid probe request");
    let err = probe_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Path(PROVIDER.to_string()),
        Query(ProbeQuery { force: None }),
        Json(request),
    )
    .await
    .expect_err("ollama has no probe implementation");
    assert_eq!(err.code, 400);
    assert!(err.error.contains("ollama"), "{}", err.error);
}

#[tokio::test]
async fn explicit_probe_reports_unknown_models_as_not_found() {
    let dir = temp_dir("unknown-model");
    let state = state_with(&dir).await;
    let server = mockito::Server::new_async().await;
    let _ = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("save");

    let request: ProbeProviderRequest =
        serde_json::from_value(json!({"model": "not-configured"})).expect("valid request");
    let err = probe_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Path(PROVIDER.to_string()),
        Query(ProbeQuery { force: None }),
        Json(request),
    )
    .await
    .expect_err("unknown model must 404");
    assert_eq!(err.code, 404);
}

/// D11 "follow the data": clearing a model's protocol selection must restore
/// the inherited default AND drop the now-meaningless verdict, without probing.
#[tokio::test]
async fn clearing_the_selection_drops_the_verdict_without_probing() {
    let dir = temp_dir("clear-selection");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    mount_healthy(&mut server);

    let _ = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("first save");
    assert!(
        persisted_provider(&dir).models[0].protocol_probe.is_some(),
        "precondition: the first save left a verdict behind"
    );

    // From here the selection is withdrawn: nothing is selected, so nothing may
    // be probed.
    server.reset();
    let no_probe = server.mock("POST", "/responses").expect(0).create();

    let update: UpdateProviderRequest = serde_json::from_value(json!({
        "models": [MODEL],
        "model_protocols": { MODEL: null },
    }))
    .expect("a null selection must deserialize (clear request)");
    let Json(response) = update_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Path(PROVIDER.to_string()),
        Json(update),
    )
    .await
    .expect("clearing the selection saves");

    assert!(response.probes.is_empty(), "clearing probes nothing");
    no_probe.assert();

    let row = persisted_provider(&dir);
    let model = &row.models[0];
    assert_eq!(model.protocol_type, None, "selection withdrawn");
    assert_eq!(
        model.protocol_probe, None,
        "the verdict gated a selection that no longer exists — it must not linger"
    );
}

/// D11 data contract: `GET /api/models/{provider}` must carry all four protocol
/// fields, with `protocol_active` following the D1 verdict rather than the
/// selection.
#[tokio::test]
async fn model_list_projects_selection_verdict_and_active_protocol() {
    let dir = temp_dir("projection");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    mount_healthy(&mut server);

    let _ = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("save");

    let mut models = crate::http::models_api::resolve_provider_models(&state, PROVIDER)
        .await
        .expect("model list resolves")
        .models;
    crate::http::models_api::annotate_protocol_fields(&state, PROVIDER, &mut models).await;

    let row = models.iter().find(|m| m.id == MODEL).expect("model row");
    assert_eq!(row.protocol_selected.as_deref(), Some("responses"));
    assert_eq!(
        row.protocol_active.as_deref(),
        Some("responses"),
        "a verified verdict activates the selection"
    );
    assert_eq!(
        row.protocol_probe.as_ref().map(|p| p.state.clone()),
        Some(ProbeState::Verified)
    );
}

/// D10.4: probe usage must not reach ADR-027/066 budget accounting.
///
/// Structural assertion — the probe modules never touch a usage channel. If a
/// future change wires probe usage into the budget tracker, this test's grep
/// targets stop matching and the reviewer is forced to look.
#[test]
fn probe_modules_do_not_touch_usage_accounting() {
    for (name, source) in [
        (
            "service",
            include_str!("../../middleware/domain/probe/service.rs"),
        ),
        (
            "runner",
            include_str!("../../middleware/domain/probe/runner.rs"),
        ),
        (
            "store",
            include_str!("../../middleware/domain/probe/store.rs"),
        ),
        (
            "wire",
            include_str!("../../middleware/domain/probe/wire.rs"),
        ),
    ] {
        for forbidden in [
            "BudgetTracker",
            "budget_tracker",
            "record_usage",
            "UsageRecord",
            "add_usage",
        ] {
            assert!(
                !source.contains(forbidden),
                "probe module `{name}` must not reference `{forbidden}` (D10.4: probe \
                 usage is excluded from ADR-027/066 budget accounting)"
            );
        }
    }
}
// ── ADR-103 D14: the gate covers every protocol override ──────────────
//
// The regression this file exists for: an Anthropic provider
// (`base_url = .../anthropic/v1`) whose model row carried an explicit
// `openai` selection was resolved to the Chat-Completions protocol while
// keeping the Anthropic base URL. The Runtime then asked for
// `{base}/chat/completions`, the gateway answered `404 page not found`, and
// the error was reported to the user as "check model/tool config" — a
// parameter problem for what was really an endpoint problem.
//
// D14 closes it in two places: the gate rejects an override that no probe
// vouched for, and the probe can now speak the protocol that was selected.

/// A fake Anthropic endpoint: `/messages` answers, `/chat/completions` does
/// not exist (the real MiniMax shape).
fn mount_anthropic_only(server: &mut mockito::ServerGuard) {
    server
        .mock("POST", "/messages")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            json!({
                "id": "msg_1",
                "type": "message",
                "role": "assistant",
                "content": [{"type": "text", "text": "pong"}],
                "usage": {"input_tokens": 7, "output_tokens": 1},
            })
            .to_string(),
        )
        .create();
    server
        .mock("POST", "/chat/completions")
        .with_status(404)
        .with_header("content-type", "text/plain")
        .with_body("404 page not found")
        .create();
}

/// The provider row for the regression: an Anthropic provider whose model
/// row selects Chat Completions.
fn anthropic_provider_with_openai_override(base_url: &str) -> AddProviderRequest {
    serde_json::from_value(json!({
        "provider": PROVIDER,
        "key": "sk-test",
        "custom": true,
        "base_url": base_url,
        "models": [MODEL],
        // The provider-level protocol is Anthropic …
        "protocol": "anthropic",
        // … and the model row overrides it with Chat Completions.
        "model_protocols": { MODEL: "openai" },
    }))
    .expect("valid add request")
}

#[tokio::test]
async fn an_unprobed_protocol_override_does_not_take_effect() {
    // ADR-103 D14: the selection is a claim about an endpoint. With no
    // verdict for it, the effective protocol stays the provider-level one, so
    // the Runtime keeps using the route that exists.
    let dir = temp_dir("d14-unprobed");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    mount_anthropic_only(&mut server);

    let _ = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(anthropic_provider_with_openai_override(&server.url())),
    )
    .await
    .expect("save");

    let mut models = crate::http::models_api::resolve_provider_models(&state, PROVIDER)
        .await
        .expect("model list resolves")
        .models;
    crate::http::models_api::annotate_protocol_fields(&state, PROVIDER, &mut models).await;

    let row = models.iter().find(|m| m.id == MODEL).expect("model row");
    assert_eq!(
        row.protocol_selected.as_deref(),
        Some("openai"),
        "the intent is recorded as the user expressed it"
    );
    assert_eq!(
        row.protocol_active.as_deref(),
        Some("anthropic"),
        "ADR-103 D14: the override is rejected without a matching verdict, so the \
         provider-level protocol stays in effect — the Runtime keeps using the \
         route that exists"
    );
}

#[tokio::test]
async fn a_protocol_override_is_probed_with_its_own_wire_shape() {
    // ADR-103 D14: the probe must speak the *selected* protocol. A
    // Chat-Completions selection on an Anthropic provider is probed against
    // `/chat/completions` — the route the Runtime would hit if the selection
    // took effect — and the 404 it gets there is what gates the selection.
    let dir = temp_dir("d14-probed");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    mount_anthropic_only(&mut server);

    let _ = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(anthropic_provider_with_openai_override(&server.url())),
    )
    .await
    .expect("save");

    let row = persisted_provider(&dir);
    let probe = row.models[0].protocol_probe.as_ref().expect("a verdict");
    assert_eq!(
        probe.state,
        ProbeState::Failed,
        "the Chat-Completions route does not exist, so the selection cannot be enabled"
    );
    assert_eq!(
        probe.protocol,
        Some(ProtocolType::OpenAI),
        "the verdict records which protocol it is about"
    );
}

#[tokio::test]
async fn a_verdict_about_another_protocol_does_not_enable_the_selection() {
    // ADR-103 D14: a verdict is a statement about ONE route. The row holds a
    // `verified` verdict about Responses; switching its selection to
    // `Anthropic` — a claim about `/messages`, which nobody tested — must
    // NOT let the Responses verdict enable it. The effective protocol stays
    // the provider-level one, and the stale verdict stays on disk
    // untouched (nothing re-probed).
    let dir = temp_dir("d14-mismatch");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    mount_healthy(&mut server);

    // Save with a Responses selection → a real, passing Responses verdict.
    let _ = add_provider(
        State(state.clone()),
        None::<axum::Extension<crate::http::auth_middleware::AuthContext>>,
        Json(add_body(&server.url(), &[MODEL], &[MODEL])),
    )
    .await
    .expect("save");
    let row = persisted_provider(&dir);
    let saved = row.models[0]
        .protocol_probe
        .as_ref()
        .expect("responses verdict");
    assert_eq!(saved.state, ProbeState::Verified);
    assert_eq!(saved.protocol, Some(ProtocolType::Responses));

    // Replace ONLY the selection, in place — no save, so no new probe. This
    // is the stored shape of the incident: a verdict about protocol A with a
    // selection of protocol B.
    {
        let mut gw = state.gateway_state.write().await;
        let entry = gw
            .resource_cache
            .provider_list
            .providers
            .iter_mut()
            .find(|p| p.id == PROVIDER)
            .expect("provider row");
        entry
            .models
            .iter_mut()
            .find(|m| m.id == MODEL)
            .expect("model row")
            .protocol_type = Some(ProtocolType::Anthropic);
    }

    let mut models = crate::http::models_api::resolve_provider_models(&state, PROVIDER)
        .await
        .expect("model list resolves")
        .models;
    crate::http::models_api::annotate_protocol_fields(&state, PROVIDER, &mut models).await;
    let row = models.iter().find(|m| m.id == MODEL).expect("model row");
    assert_eq!(
        row.protocol_active.as_deref(),
        Some("openai"),
        "the Responses verdict cannot vouch for the `/messages` route, so the \
         Anthropic selection stays gated off and the provider-level protocol \
         remains in effect"
    );
}

// ── Per-user provider privacy ───────────────────────────────────────
//
// The row an account defines is its own; only an administrator's row is the
// deployment-wide (公共) one. Ids stay globally unique, so a collision is a
// rename prompt rather than a takeover.

fn as_user(uid: &str) -> Option<Extension<AuthContext>> {
    Some(Extension(AuthContext {
        user_id: uid.to_string(),
        role: acowork_core::account::Role::User,
        as_user: None,
    }))
}

fn as_admin(uid: &str) -> Option<Extension<AuthContext>> {
    Some(Extension(AuthContext {
        user_id: uid.to_string(),
        role: acowork_core::account::Role::Admin,
        as_user: None,
    }))
}

fn custom_add(provider: &str) -> AddProviderRequest {
    serde_json::from_value(json!({
        "provider": provider,
        "key": "sk-test",
        "custom": true,
        "base_url": "http://127.0.0.1:9/v1",
        "models": ["m1"],
    }))
    .expect("valid add request")
}

fn custom_add_shared(provider: &str) -> AddProviderRequest {
    serde_json::from_value(json!({
        "provider": provider,
        "key": "sk-test",
        "custom": true,
        "shared": true,
        "base_url": "http://127.0.0.1:9/v1",
        "models": ["m1"],
    }))
    .expect("valid add request")
}

async fn row_ids(state: &AppState, auth: Option<Extension<AuthContext>>) -> Vec<String> {
    list_providers(State(state.clone()), auth)
        .await
        .expect("list")
        .0
        .iter()
        .map(|e: &ProviderEntryResponse| e.provider.clone())
        .collect()
}

#[tokio::test]
async fn a_private_provider_is_visible_only_to_its_owner() {
    let dir = temp_dir("owner-private");
    let state = state_with(&dir).await;

    let _ = add_provider(State(state.clone()), as_user("u1"), Json(custom_add("u1-priv")))
        .await
        .expect("an account may define its own provider");

    let mine = row_ids(&state, as_user("u1")).await;
    let theirs = row_ids(&state, as_user("u2")).await;
    assert!(mine.iter().any(|p| p == "u1-priv"), "{mine:?}");
    assert!(
        !theirs.iter().any(|p| p == "u1-priv"),
        "another account must not see it: {theirs:?}"
    );

    let err = add_provider(State(state.clone()), as_user("u2"), Json(custom_add("u1-priv")))
        .await
        .err()
        .expect("a taken id is rejected, not overwritten");
    assert_eq!(err.code, 409);
    assert!(err.error.contains("already in use"), "{}", err.error);
}

#[tokio::test]
async fn a_public_row_is_readable_by_all_and_writable_only_by_admin() {
    let dir = temp_dir("owner-public");
    let state = state_with(&dir).await;

    // No identity = the machine/admin actor: the row lands in the shared space.
    let _ = add_provider(
        State(state.clone()),
        None::<axum::Extension<AuthContext>>,
        Json(custom_add("pub-row")),
    )
    .await
    .expect("an administrator defines a public row");

    let seen = row_ids(&state, as_user("u1")).await;
    assert!(seen.iter().any(|p| p == "pub-row"), "{seen:?}");

    let err = update_provider(
        State(state.clone()),
        as_user("u1"),
        Path("pub-row".to_string()),
        Json(
            serde_json::from_value(json!({ "base_url": "http://127.0.0.1:9/v1" }))
                .expect("valid update request"),
        ),
    )
    .await
    .err()
    .expect("a plain account may not rewrite a public row");
    assert_eq!(err.code, 403);
}

#[tokio::test]
async fn an_administrators_provider_is_private_unless_published() {
    let dir = temp_dir("owner-admin-default");
    let state = state_with(&dir).await;

    // Being an administrator is not a reason to publish: an unmarked row is
    // its creator's own, exactly like anybody else's.
    let _ = add_provider(State(state.clone()), as_admin("boss"), Json(custom_add("boss-priv")))
        .await
        .expect("an administrator may define a private provider");
    let seen = row_ids(&state, as_user("u1")).await;
    assert!(!seen.iter().any(|p| p == "boss-priv"), "{seen:?}");

    // Opting in is what puts it in the shared space.
    let _ = add_provider(
        State(state.clone()),
        as_admin("boss"),
        Json(custom_add_shared("boss-pub")),
    )
    .await
    .expect("an administrator may publish a provider");
    assert!(row_ids(&state, as_user("u1")).await.iter().any(|p| p == "boss-pub"));

    // Only an administrator may publish — a plain account asking for it is
    // refused outright rather than silently getting a private row.
    let err = add_provider(
        State(state.clone()),
        as_user("u1"),
        Json(custom_add_shared("u1-pub")),
    )
    .await
    .err()
    .expect("a plain account may not publish a provider");
    assert_eq!(err.code, 403);
}

#[tokio::test]
async fn a_private_providers_model_list_is_empty_for_everyone_else() {
    use axum::response::IntoResponse;

    let dir = temp_dir("owner-models");
    let state = state_with(&dir).await;
    let mut server = mockito::Server::new_async().await;
    // Exactly one discovery call reaches upstream — the owner's. A leak would
    // show up as a second call (and as a non-empty list for the stranger).
    let models_mock = server
        .mock("GET", "/models")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(json!({"data": [{"id": "m1"}]}).to_string())
        .expect(1)
        .create();

    let add: AddProviderRequest = serde_json::from_value(json!({
        "provider": "u1-models",
        "key": "sk-test",
        "custom": true,
        "base_url": server.url(),
        "models": ["m1"],
    }))
    .expect("valid add request");
    let _ = add_provider(State(state.clone()), as_user("u1"), Json(add))
        .await
        .expect("save");

    async fn models_for(
        state: &AppState,
        auth: Option<Extension<AuthContext>>,
    ) -> serde_json::Value {
        let resp = crate::http::models_api::get_provider_models(
            State(state.clone()),
            auth,
            Path("u1-models".to_string()),
        )
        .await
        .expect("model list answers");
        let bytes = axum::body::to_bytes(resp.into_response().into_body(), usize::MAX)
            .await
            .expect("body");
        serde_json::from_slice(&bytes).expect("json")
    }

    let stranger = models_for(&state, as_user("u2")).await;
    assert!(
        stranger["models"].as_array().is_some_and(|m| m.is_empty()),
        "a stranger must get the same empty answer as an unknown id: {stranger}"
    );

    let owner = models_for(&state, as_user("u1")).await;
    assert_eq!(
        owner["models"][0]["id"], "m1",
        "the owner still discovers its own models: {owner}"
    );
    models_mock.assert();
}

#[tokio::test]
async fn the_model_catalog_carries_the_owner_of_a_private_row() {
    use axum::response::IntoResponse;

    let dir = temp_dir("catalog-owner");
    let state = state_with(&dir).await;

    // `openai` is in the shipped catalog, so this row takes the catalog path
    // rather than the custom one — and it is an administrator's, unmarked, so
    // it is theirs alone.
    let add: AddProviderRequest = serde_json::from_value(json!({
        "provider": "openai",
        "key": "sk-test",
        "base_url": "http://127.0.0.1:9/v1",
        "models": ["m1"],
    }))
    .expect("valid add request");
    let _ = add_provider(State(state.clone()), as_admin("boss"), Json(add))
        .await
        .expect("save");

    async fn catalog_for(
        state: &AppState,
        auth: Option<Extension<AuthContext>>,
    ) -> serde_json::Value {
        let resp = crate::http::models_api::list_all_providers(State(state.clone()), auth)
            .await
            .expect("catalog answers");
        let bytes = axum::body::to_bytes(resp.into_response().into_body(), usize::MAX)
            .await
            .expect("body");
        serde_json::from_slice(&bytes).expect("json")
    }

    let stranger = catalog_for(&state, as_user("u1")).await;
    assert!(
        !stranger["providers"]
            .as_array()
            .expect("providers array")
            .iter()
            .any(|p| p["id"] == "openai"),
        "a private catalog row must be hidden from everyone else: {stranger}"
    );

    let owner = catalog_for(&state, as_admin("boss")).await;
    let row = owner["providers"]
        .as_array()
        .expect("providers array")
        .iter()
        .find(|p| p["id"] == "openai")
        .expect("the owner still sees the catalog entry");
    assert_eq!(
        row["owner_user_id"], "boss",
        "the catalog entry must carry the row's owner or Settings files it under 公共: {row}"
    );
}

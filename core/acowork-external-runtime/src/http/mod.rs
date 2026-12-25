//! ARP-min HTTP surface for external-runtime (design 40 §5 — minimal).

use crate::driver::DriverRegistry;
use crate::profile::ProfileCatalog;
use crate::session::{SessionSupervisor, TurnRequest};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub supervisor: Arc<SessionSupervisor>,
    pub track: &'static str,
}

#[derive(Serialize)]
struct HealthBody {
    ok: bool,
    track: &'static str,
    service: &'static str,
    version: &'static str,
    profiles: usize,
}

#[derive(Serialize)]
struct ProfileCapabilities {
    model_list: bool,
    reasoning: bool,
    cancel: bool,
    compaction: bool,
    turn_stream: bool,
    tool_calls: bool,
}

#[derive(Serialize)]
struct ProfileUi {
    profile: String,
    show_model_picker: bool,
    show_reasoning_picker: bool,
    show_login_card: bool,
}

#[derive(Serialize)]
struct ProfileRow {
    id: String,
    display_name: String,
    transport: String,
    engine_kind: String,
    ui_profile: String,
    track: &'static str,
    capabilities: ProfileCapabilities,
    ui: ProfileUi,
    login_hint_i18n: Option<String>,
}

#[derive(Deserialize)]
pub struct TurnBody {
    pub profile: String,
    pub message: String,
    #[serde(default = "default_workspace")]
    pub workspace: PathBuf,
}

fn default_workspace() -> PathBuf {
    PathBuf::from(".")
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/profiles", get(list_profiles))
        .route("/turn", post(run_turn))
        .with_state(state)
}

async fn health(State(state): State<AppState>) -> Json<HealthBody> {
    Json(HealthBody {
        ok: true,
        track: state.track,
        service: "acowork-external-runtime",
        version: env!("CARGO_PKG_VERSION"),
        profiles: state.supervisor.catalog().len(),
    })
}

async fn list_profiles(State(state): State<AppState>) -> Json<Vec<ProfileRow>> {
    let rows = state
        .supervisor
        .catalog()
        .iter()
        .map(|(id, p)| {
            let caps = &p.manifest.capabilities;
            let ui = &p.manifest.ui;
            ProfileRow {
                id: id.to_string(),
                display_name: p.manifest.display_name.clone(),
                transport: p.manifest.transport.to_string(),
                engine_kind: p.manifest.platform.engine_kind.clone(),
                ui_profile: ui.profile.clone(),
                track: state.track,
                capabilities: ProfileCapabilities {
                    model_list: caps.model_list,
                    reasoning: caps.reasoning,
                    cancel: caps.cancel,
                    compaction: caps.compaction,
                    turn_stream: caps.turn_stream,
                    tool_calls: caps.tool_calls,
                },
                ui: ProfileUi {
                    profile: ui.profile.clone(),
                    show_model_picker: ui.show_model_picker,
                    show_reasoning_picker: ui.show_reasoning_picker,
                    show_login_card: ui.show_login_card,
                },
                login_hint_i18n: p.manifest.account.login_hint_i18n.clone(),
            }
        })
        .collect();
    Json(rows)
}

async fn run_turn(
    State(state): State<AppState>,
    Json(body): Json<TurnBody>,
) -> impl IntoResponse {
    match state
        .supervisor
        .run_turn(TurnRequest {
            profile_id: body.profile,
            workspace: body.workspace,
            message: body.message,
            full_access: false,
            model: None,
        })
        .await
    {
        Ok(outcome) => (StatusCode::OK, Json(serde_json::json!({
            "profile_id": outcome.profile_id,
            "transport": outcome.transport,
            "events": outcome.events,
        })))
            .into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

pub async fn serve(
    addr: SocketAddr,
    catalog: ProfileCatalog,
    drivers: DriverRegistry,
    mqtt: Option<crate::mqtt::MqttBootstrapArgs>,
) -> anyhow::Result<()> {
    // Keep the MQTT client alive for the lifetime of HTTP serve.
    let _mqtt_client = if let Some(args) = mqtt {
        Some(crate::mqtt::start_arp_min_mqtt(args).await?)
    } else {
        None
    };

    let supervisor = Arc::new(SessionSupervisor::new(catalog, drivers));
    let app = router(AppState {
        supervisor,
        track: "external",
    });
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, "external-runtime ARP-min HTTP listening");
    axum::serve(listener, app).await?;
    Ok(())
}

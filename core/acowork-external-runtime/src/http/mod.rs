//! ARP-min + platform shell HTTP surface.

use crate::driver::{check_vendor_login, DriverRegistry, LoginState};
use crate::platform::{
    platform_router, SessionEventBus, SessionShell, SessionShellConfig,
};
use crate::profile::{Capabilities, ProfileCatalog};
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
    pub shell: Option<Arc<SessionShell>>,
}

#[derive(Serialize)]
struct HealthBody {
    ok: bool,
    track: &'static str,
    service: &'static str,
    version: &'static str,
    profiles: usize,
    /// In-flight vendor turns — Node/Gateway refuse runtime switch when true.
    #[serde(default)]
    busy: bool,
    #[serde(default)]
    turns_in_flight: usize,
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
    /// Full Profile capability map (design 40 — Desktop degrade table).
    capabilities: Capabilities,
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

fn arp_min_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/profiles", get(list_profiles))
        .route("/turn", post(run_turn))
        .with_state(state)
}

async fn health(State(state): State<AppState>) -> Json<HealthBody> {
    let turns_in_flight = state
        .shell
        .as_ref()
        .map(|s| s.turns_in_flight.load(std::sync::atomic::Ordering::SeqCst))
        .unwrap_or(0);
    Json(HealthBody {
        ok: true,
        track: state.track,
        service: "acowork-external-runtime",
        version: env!("CARGO_PKG_VERSION"),
        profiles: state.supervisor.catalog().len(),
        busy: turns_in_flight > 0,
        turns_in_flight,
    })
}

async fn list_profiles(State(state): State<AppState>) -> Json<Vec<ProfileRow>> {
    // design 40 §6: login card only when detect fails — probe each profile here
    // so Desktop can trust `ui.show_login_card` without a second round-trip.
    let mut rows = Vec::new();
    for (id, p) in state.supervisor.catalog().iter() {
        let caps = &p.manifest.capabilities;
        let ui = &p.manifest.ui;
        let login = check_vendor_login(p).await.unwrap_or(LoginState::DetectUnavailable);
        let needs_card = matches!(
            login,
            LoginState::NeedsLogin | LoginState::DetectUnavailable
        );
        let card_applicable = ui.show_login_card || ui.profile == "external_vendor_auth";
        rows.push(ProfileRow {
            id: id.to_string(),
            display_name: p.manifest.display_name.clone(),
            transport: p.manifest.transport.to_string(),
            engine_kind: p.manifest.platform.engine_kind.clone(),
            ui_profile: ui.profile.clone(),
            track: state.track,
            capabilities: caps.clone(),
            ui: ProfileUi {
                profile: ui.profile.clone(),
                show_model_picker: ui.show_model_picker,
                show_reasoning_picker: ui.show_reasoning_picker,
                show_login_card: card_applicable && needs_card,
            },
            login_hint_i18n: p.manifest.account.login_hint_i18n.clone(),
        });
    }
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
            workspace_access: "read-write".into(),
            model: None,
        })
        .await
    {
        Ok(outcome) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "profile_id": outcome.profile_id,
                "transport": outcome.transport,
                "events": outcome.events,
            })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

/// Arguments for `serve` when Node spawns the external binary.
pub struct ServeArgs {
    pub addr: SocketAddr,
    pub catalog: ProfileCatalog,
    pub drivers: DriverRegistry,
    pub mqtt: Option<crate::mqtt::MqttBootstrapArgs>,
    pub agent_id: String,
    pub instance_id: String,
    pub work_dir: PathBuf,
    pub package_dir: Option<PathBuf>,
    pub primary_profile: Option<String>,
}

pub async fn serve(args: ServeArgs) -> anyhow::Result<()> {
    let work_dir = if args.work_dir.as_os_str().is_empty() {
        std::env::current_dir()?
    } else {
        args.work_dir.clone()
    };
    std::fs::create_dir_all(&work_dir)?;

    let bus = args.mqtt.as_ref().map(|m| {
        Arc::new(SessionEventBus::new(
            m.identity.instance_id.clone(),
            m.identity.agent_id.clone(),
        ))
    });

    let supervisor = Arc::new(SessionSupervisor::new(args.catalog, args.drivers));
    let profile_id = args
        .primary_profile
        .or_else(|| supervisor.catalog().ids().next().map(str::to_string))
        .unwrap_or_else(|| "dsh".into());

    let shell = SessionShell::open(SessionShellConfig {
        agent_id: args.agent_id,
        instance_id: args.instance_id,
        work_dir: work_dir.clone(),
        package_dir: args.package_dir,
    })?;

    let arp = arp_min_router(AppState {
        supervisor: supervisor.clone(),
        track: "external",
        shell: Some(shell.clone()),
    });
    let platform = platform_router(
        shell,
        supervisor,
        bus.clone(),
        profile_id,
        work_dir,
    );

    let app = Router::new().merge(arp).merge(platform);
    // Bind BEFORE MQTT status so Desktop's waitForAgentReady (`sessions_ready`)
    // does not return while the port is still closed.
    let listener = tokio::net::TcpListener::bind(args.addr).await?;
    tracing::info!(%args.addr, "external-runtime HTTP listening (ARP-min + platform shell)");

    let _mqtt_client = if let Some(mqtt_args) = args.mqtt {
        Some(
            crate::mqtt::start_arp_min_mqtt(mqtt_args, bus)
                .await?,
        )
    } else {
        None
    };

    axum::serve(listener, app).await?;
    Ok(())
}

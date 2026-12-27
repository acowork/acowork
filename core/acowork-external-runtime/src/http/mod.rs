//! ARP-min + platform shell HTTP surface.

mod avatar_config;

use crate::driver::{check_vendor_login, DriverRegistry, LoginState};
use crate::platform::{
    platform_router, SessionEventBus, SessionShell, SessionShellConfig,
};
use crate::profile::{Capabilities, ProfileCatalog};
use crate::session::{SessionSupervisor, TurnRequest};
use crate::vendor_cli::{self, InstallReport, LoginGuide};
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
    /// Bound Engine Profile for this serve process (`--profile` / package default).
    pub primary_profile: Option<String>,
    pub instance_id: String,
    pub work_dir: PathBuf,
    pub package_dir: Option<PathBuf>,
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
    /// True when CLI is missing / below minimum, or found but not on User PATH.
    show_install_card: bool,
}

#[derive(Serialize)]
struct ProfileRow {
    id: String,
    display_name: String,
    transport: String,
    engine_kind: String,
    ui_profile: String,
    track: &'static str,
    /// Wave 3 ship gate: `verified` | `beta` | `catalog`.
    ship: String,
    /// Full Profile capability map (design 40 — Desktop degrade table).
    capabilities: Capabilities,
    ui: ProfileUi,
    login_hint_i18n: Option<String>,
    /// Live `driver.detect` + PATH / installability (design 40 install UX).
    install: InstallReport,
    /// How Desktop should help finish vendor login (local launch vs remote guide).
    login: LoginGuide,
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
        .route("/vendor-cli/ensure", post(vendor_cli_ensure))
        .route("/vendor-cli/repair-path", post(vendor_cli_repair_path))
        .route("/vendor-cli/login", post(vendor_cli_login))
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

fn bound_profile_ids(state: &AppState) -> Vec<String> {
    // Instance is bound to one Engine Profile (`primary_profile` / serve
    // `--profile`). Expose only that row to Desktop — listing the whole
    // platform catalog made UI pick `rows[0]` (e.g. antigravity), show the
    // wrong login card / model picker, and probe every vendor CLI (multi-second
    // `/profiles`). Catalog remains in-process for RuntimeBinding cold-switch.
    let catalog = state.supervisor.catalog();
    match state
        .primary_profile
        .as_deref()
        .filter(|s| !s.is_empty())
        .filter(|id| catalog.get(id).is_some())
    {
        Some(id) => vec![id.to_string()],
        None => {
            let mut all: Vec<String> = catalog.ids().map(str::to_string).collect();
            all.sort();
            all
        }
    }
}

async fn list_profiles(State(state): State<AppState>) -> Json<Vec<ProfileRow>> {
    let catalog = state.supervisor.catalog();
    let ids = bound_profile_ids(&state);

    let mut rows = Vec::new();
    for id in ids {
        let Some(p) = catalog.get(&id) else {
            continue;
        };
        let caps = &p.manifest.capabilities;
        let ui = &p.manifest.ui;
        let install = vendor_cli::probe(p, state.supervisor.drivers())
            .await
            .unwrap_or_else(|e| InstallReport {
                state: "missing".into(),
                resolved_path: None,
                path_on_user_path: false,
                can_repair_path: false,
                can_install: vendor_cli::can_install(&id),
                detail: Some(e.to_string()),
                install_root: None,
            });
        let login_guide = vendor_cli::login_guide(p);
        let install_blocking = matches!(install.state.as_str(), "missing" | "below_minimum");
        let show_install_card = install_blocking || install.can_repair_path;
        // design 40 §6: login card only when detect fails — and never when
        // install is the real blocker (Missing used to fold into NeedsLogin).
        let mut login_state = if install_blocking {
            LoginState::DetectUnavailable
        } else {
            check_vendor_login(p)
                .await
                .unwrap_or(LoginState::DetectUnavailable)
        };
        // Env-key engines (e.g. Gemini): empty login_detect has no file probe —
        // treat missing env as NeedsLogin so the capsule can clear after set.
        if matches!(login_state, LoginState::DetectUnavailable) {
            if let Some(var) = vendor_cli::login_env_required(&id) {
                login_state = if std::env::var(var).is_ok() {
                    LoginState::LoggedIn
                } else {
                    LoginState::NeedsLogin
                };
            }
        }
        // DetectUnavailable = no probe / CLI missing for detect — install card
        // covers missing CLI; do not sticky a login capsule that can never clear.
        let needs_card = matches!(login_state, LoginState::NeedsLogin);
        let card_applicable = ui.show_login_card || ui.profile == "external_vendor_auth";
        let ship = match p.manifest.platform.ship {
            crate::profile::ShipStatus::Verified => "verified",
            crate::profile::ShipStatus::Beta => "beta",
            crate::profile::ShipStatus::Catalog => "catalog",
        };
        rows.push(ProfileRow {
            id: id.clone(),
            display_name: p.manifest.display_name.clone(),
            transport: p.manifest.transport.to_string(),
            engine_kind: p.manifest.platform.engine_kind.clone(),
            ui_profile: ui.profile.clone(),
            track: state.track,
            ship: ship.into(),
            capabilities: caps.clone(),
            ui: ProfileUi {
                profile: ui.profile.clone(),
                show_model_picker: ui.show_model_picker,
                show_reasoning_picker: ui.show_reasoning_picker,
                show_login_card: !install_blocking && card_applicable && needs_card,
                show_install_card,
            },
            login_hint_i18n: p.manifest.account.login_hint_i18n.clone(),
            install,
            login: login_guide,
        });
    }
    Json(rows)
}

fn primary_profile_or_err(
    state: &AppState,
) -> std::result::Result<&crate::profile::EngineProfile, (StatusCode, Json<serde_json::Value>)> {
    let ids = bound_profile_ids(state);
    let id = ids.first().ok_or_else(|| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "no bound Engine Profile" })),
        )
    })?;
    state.supervisor.catalog().get(id).ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("profile `{id}` not found") })),
        )
    })
}

async fn vendor_cli_ensure(State(state): State<AppState>) -> impl IntoResponse {
    let profile = match primary_profile_or_err(&state) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match vendor_cli::ensure(profile, state.supervisor.drivers()).await {
        Ok(report) => (StatusCode::OK, Json(report)).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

async fn vendor_cli_repair_path(State(state): State<AppState>) -> impl IntoResponse {
    let profile = match primary_profile_or_err(&state) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    match vendor_cli::repair_path(profile, state.supervisor.drivers()).await {
        Ok(report) => (StatusCode::OK, Json(report)).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct VendorCliLoginBody {
    /// When true, spawn an interactive login console on this Runtime host.
    /// Default false — guide-only (safe for remote / headless callers).
    #[serde(default)]
    launch: bool,
}

async fn vendor_cli_login(
    State(state): State<AppState>,
    body: Option<Json<VendorCliLoginBody>>,
) -> impl IntoResponse {
    let profile = match primary_profile_or_err(&state) {
        Ok(p) => p,
        Err(resp) => return resp.into_response(),
    };
    let launch = body.map(|b| b.0.launch).unwrap_or(false);
    match vendor_cli::launch_login(profile, state.supervisor.drivers(), launch).await {
        Ok(report) => (StatusCode::OK, Json(report)).into_response(),
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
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
    // Prefer explicit `--profile`; else deterministic catalog.primary — never
    // HashMap::ids().next() (that is what bound DSH bots to antigravity).
    let profile_id = args
        .primary_profile
        .clone()
        .or_else(|| {
            supervisor
                .catalog()
                .primary(None)
                .map(|p| p.manifest.id.clone())
        })
        .unwrap_or_else(|| "dsh".into());

    let shell = SessionShell::open(SessionShellConfig {
        agent_id: args.agent_id,
        instance_id: args.instance_id.clone(),
        work_dir: work_dir.clone(),
        package_dir: args.package_dir.clone(),
    })?;

    let state = AppState {
        supervisor: supervisor.clone(),
        track: "external",
        shell: Some(shell.clone()),
        primary_profile: Some(profile_id.clone()),
        instance_id: args.instance_id,
        work_dir: work_dir.clone(),
        package_dir: args.package_dir,
    };
    let arp = arp_min_router(state.clone());
    let avatar = avatar_config::avatar_config_routes(state);
    let platform = platform_router(
        shell,
        supervisor,
        bus.clone(),
        profile_id,
        work_dir,
    );

    let app = Router::new().merge(arp).merge(avatar).merge(platform);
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

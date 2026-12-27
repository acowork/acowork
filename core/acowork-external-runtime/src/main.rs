//! acowork-external-runtime CLI (design 40).

use std::net::SocketAddr;
use std::path::PathBuf;

use acowork_external_runtime::driver::serve_fake_acp::run_serve_fake_acp;
use acowork_external_runtime::driver::serve_fake_claude::run_serve_fake_claude;
use acowork_external_runtime::driver::serve_fake_codex::run_serve_fake_codex;
use acowork_external_runtime::driver::serve_fake_pi::run_serve_fake_pi;
use acowork_external_runtime::{
    bundled_engines_dir, check_vendor_login, load_engines_dir, merge_catalogs, DriverRegistry,
    InstallState, LoginState, SessionSupervisor, TurnRequest,
};
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "acowork-external-runtime",
    about = "ACowork external agent glue runtime (design 40)"
)]
struct Cli {
    /// Built-in / primary engines directory (defaults to crate-bundled `engines/`).
    #[arg(long, global = true)]
    engines_dir: Option<PathBuf>,

    /// Optional overlay directory (user profiles win on id collision).
    #[arg(long, global = true)]
    overlay_engines_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
#[allow(clippy::large_enum_variant)] // clap flag bags; Serve mirrors Node spawn args
enum Commands {
    /// List loaded Engine Profiles.
    ListProfiles,
    /// Validate that every profile in the engines dir parses and passes schema checks.
    Validate,
    /// List frozen transport kinds registered in this binary.
    ListTransports,
    /// Probe install + version gate + vendor login for one or all profiles.
    Detect {
        /// Profile id (default: every loaded profile).
        #[arg(long)]
        profile: Option<String>,
    },
    /// Run one turn (fake ACP or real stdio ACP when the command is installed).
    RunTurn {
        #[arg(long)]
        profile: String,
        #[arg(long, default_value = "hello")]
        message: String,
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        /// If set, cancel the turn after N milliseconds (cancel validation card).
        #[arg(long)]
        cancel_ms: Option<u64>,
        #[arg(long, default_value_t = false)]
        full_access: bool,
    },
    /// Serve ARP-min HTTP (health / profiles / turn).
    Serve {
        #[arg(long, default_value = "127.0.0.1:18090")]
        listen: SocketAddr,
        /// Agent instance id (accepted for Node spawn compatibility; unused in v0 HTTP).
        #[arg(long)]
        agent_instance_id: Option<String>,
        #[arg(long)]
        agent_id: Option<String>,
        /// Primary Engine Profile id for ARP-min meta (optional).
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        package_path: Option<PathBuf>,
        #[arg(long)]
        work_dir: Option<PathBuf>,
        #[arg(long)]
        http_port: Option<u16>,
        #[arg(long)]
        gateway_host: Option<String>,
        #[arg(long)]
        node_id: Option<String>,
        #[arg(long)]
        mqtt_port: Option<u16>,
        #[arg(long)]
        log_level: Option<String>,
        #[arg(long)]
        manifest_path: Option<PathBuf>,
        #[arg(long)]
        http_advertise_endpoint: Option<String>,
        #[arg(long)]
        mqtt_username: Option<String>,
        #[arg(long)]
        mqtt_password: Option<String>,
        #[arg(long)]
        node_token: Option<String>,
        #[arg(long)]
        gateway_http_base: Option<String>,
        #[arg(long)]
        log_file_size_mb: Option<u64>,
        #[arg(long)]
        log_file_count: Option<u64>,
        #[arg(long)]
        dev_mode: bool,
        #[arg(long)]
        debug_port: Option<u16>,
    },
    /// Stdio fake ACP server (for driver integration tests).
    ServeFakeAcp,
    /// Stdio fake Codex app-server (for driver integration tests).
    ServeFakeCodex,
    /// Stdio fake Pi RPC server (for driver integration tests).
    ServeFakePi,
    /// Stdio fake Claude stream-json server (for driver integration tests).
    ServeFakeClaude,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();

    match cli.command {
        Commands::ServeFakeAcp => run_serve_fake_acp().await?,
        Commands::ServeFakeCodex => run_serve_fake_codex().await?,
        Commands::ServeFakePi => run_serve_fake_pi().await?,
        Commands::ServeFakeClaude => run_serve_fake_claude().await?,
        other => {
            // Base catalog is always the platform / explicit `--engines-dir`.
            // Package `engines/` is an *overlay* (design 40 RuntimeBinding:
            // package engines are defaults / overrides, not a replacement for
            // the platform catalog — otherwise binding to codex/claude/pi on a
            // bot that only ships engines/dsh would ProfileNotFound).
            let engines_dir = cli
                .engines_dir
                .clone()
                .unwrap_or_else(bundled_engines_dir);

            let mut catalog = load_engines_dir(&engines_dir)
                .with_context(|| format!("load engines from {}", engines_dir.display()))?;
            if cli.engines_dir.is_none()
                && let Commands::Serve {
                    package_path: Some(p),
                    ..
                } = &other
            {
                let pkg_engines = p.join("engines");
                if pkg_engines.is_dir() {
                    let over = load_engines_dir(&pkg_engines).with_context(|| {
                        format!("load package engines from {}", pkg_engines.display())
                    })?;
                    catalog = merge_catalogs(catalog, over);
                }
            }
            if let Some(overlay) = &cli.overlay_engines_dir {
                let over = load_engines_dir(overlay)
                    .with_context(|| format!("load overlay engines from {}", overlay.display()))?;
                catalog = merge_catalogs(catalog, over);
            }

            match other {
                Commands::ListProfiles => {
                    for (id, profile) in catalog.iter() {
                        println!(
                            "{id}\t{}\t{}\t{}",
                            profile.manifest.display_name,
                            profile.manifest.transport,
                            profile.manifest.platform.engine_kind
                        );
                    }
                }
                Commands::Validate => {
                    if catalog.is_empty() {
                        bail!("no profiles loaded from {}", engines_dir.display());
                    }
                    println!(
                        "ok: {} profile(s) from {}",
                        catalog.len(),
                        engines_dir.display()
                    );
                    for id in catalog.ids() {
                        println!("  - {id}");
                    }
                }
                Commands::ListTransports => {
                    let reg = DriverRegistry::v0();
                    for kind in reg.registered_kinds() {
                        println!("{}", kind.as_str());
                    }
                }
                Commands::Detect { profile } => {
                    let reg = DriverRegistry::v0();
                    let ids: Vec<String> = if let Some(id) = profile {
                        if catalog.get(&id).is_none() {
                            bail!("unknown profile `{id}`");
                        }
                        vec![id]
                    } else {
                        catalog.ids().map(str::to_string).collect()
                    };
                    println!("profile\tinstall\tlogin\tdetail");
                    for id in ids {
                        let p = catalog.get(&id).expect("checked");
                        let driver = reg.get(p.manifest.transport).with_context(|| {
                            format!("no driver for {}", p.manifest.transport)
                        })?;
                        let install = driver.detect(p).await?;
                        let login = check_vendor_login(p).await?;
                        let (install_s, detail) = match &install {
                            InstallState::Found => ("found", String::new()),
                            InstallState::Missing => ("missing", String::new()),
                            InstallState::BelowMinimum { installed, minimum } => (
                                "below_minimum",
                                format!("installed={installed}; minimum={minimum}"),
                            ),
                        };
                        let login_s = match login {
                            LoginState::NotRequired => "n/a",
                            LoginState::LoggedIn => "ok",
                            LoginState::NeedsLogin => "needs_login",
                            LoginState::DetectUnavailable => "detect_unavailable",
                        };
                        println!("{id}\t{install_s}\t{login_s}\t{detail}");
                    }
                }
                Commands::RunTurn {
                    profile,
                    message,
                    workspace,
                    cancel_ms,
                    full_access,
                } => {
                    let workspace = if workspace.as_os_str() == "." {
                        std::env::current_dir().context("resolve cwd for --workspace")?
                    } else {
                        workspace
                    };
                    let workspace = std::fs::canonicalize(&workspace).unwrap_or(workspace);
                    let supervisor = SessionSupervisor::new(catalog, DriverRegistry::v0());
                    let req = TurnRequest {
                        profile_id: profile,
                        workspace,
                        message,
                        full_access,
                        workspace_access: "read-write".into(),
                        model: None,
                    };
                    let outcome = if let Some(ms) = cancel_ms {
                        supervisor
                            .run_turn_cancel_after(req, std::time::Duration::from_millis(ms))
                            .await?
                    } else {
                        supervisor.run_turn(req).await?
                    };
                    println!(
                        "profile={} transport={} events={}",
                        outcome.profile_id,
                        outcome.transport,
                        outcome.events.len()
                    );
                    for ev in &outcome.events {
                        println!("{}", serde_json::to_string(ev)?);
                    }
                }
                Commands::Serve {
                    listen,
                    http_port,
                    agent_instance_id,
                    agent_id,
                    profile,
                    package_path,
                    work_dir,
                    gateway_host,
                    node_id,
                    mqtt_port,
                    mqtt_username,
                    mqtt_password,
                    http_advertise_endpoint,
                    ..
                } => {
                    let addr = if let Some(port) = http_port {
                        SocketAddr::from(([127, 0, 0, 1], port))
                    } else {
                        listen
                    };
                    let instance_id = agent_instance_id
                        .clone()
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                    let agent_id_s = agent_id
                        .clone()
                        .unwrap_or_else(|| "external.unknown".into());
                    let http_endpoint = if let Some(base) = http_advertise_endpoint.as_deref() {
                        format!("{}/agents/{}", base.trim_end_matches('/'), instance_id)
                    } else {
                        format!("http://{addr}")
                    };
                    // Resolve bound profile: CLI `--profile` → package engines/
                    // sole id → catalog.primary. Never leave this None when the
                    // platform catalog is merged in (would bind antigravity etc.).
                    let resolved_profile = profile.clone().or_else(|| {
                        package_path.as_ref().and_then(|pkg| {
                            let ids = acowork_core::package_engine_profile_ids(pkg);
                            ids.first().cloned()
                        })
                    });
                    let primary = catalog.primary(resolved_profile.as_deref());
                    let mqtt = mqtt_port.map(|port| {
                        let (engine_kind, ui_profile, caps_json) = match primary {
                            Some(p) => (
                                p.manifest.platform.engine_kind.clone(),
                                p.manifest.ui.profile.clone(),
                                p.manifest.capabilities.to_meta_json(),
                            ),
                            None => (String::new(), String::new(), "{}".into()),
                        };
                        acowork_external_runtime::mqtt::MqttBootstrapArgs {
                            gateway_host: gateway_host
                                .unwrap_or_else(|| "127.0.0.1".into()),
                            mqtt_port: port,
                            mqtt_username,
                            mqtt_password,
                            identity: acowork_external_runtime::mqtt::ArpMinIdentity {
                                agent_id: agent_id_s.clone(),
                                instance_id: instance_id.clone(),
                                node_id: node_id.unwrap_or_default(),
                                version: env!("CARGO_PKG_VERSION").into(),
                                http_endpoint,
                                track: "external".into(),
                                engine_kind,
                                ui_profile,
                                capabilities_json: caps_json,
                            },
                        }
                    });
                    let work_dir = work_dir.unwrap_or_else(|| {
                        package_path
                            .as_ref()
                            .map(|p| p.join("workspace"))
                            .unwrap_or_else(|| PathBuf::from("."))
                    });
                    acowork_external_runtime::http::serve(
                        acowork_external_runtime::http::ServeArgs {
                            addr,
                            catalog,
                            drivers: DriverRegistry::v0(),
                            mqtt,
                            agent_id: agent_id_s,
                            instance_id,
                            work_dir,
                            package_dir: package_path,
                            primary_profile: resolved_profile,
                        },
                    )
                    .await?;
                }
                Commands::ServeFakeAcp
                | Commands::ServeFakeCodex
                | Commands::ServeFakePi
                | Commands::ServeFakeClaude => unreachable!(),
            }
        }
    }

    Ok(())
}

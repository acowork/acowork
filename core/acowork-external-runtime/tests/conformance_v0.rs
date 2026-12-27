//! v0 exit criteria (design 40 §7.1):
//! - Schema loads Orca-covering transports
//! - Fake ACP turn produces projected platform events
//! - Second ACP profile loads by config only (no rebuild)

use acowork_external_runtime::{
    bundled_engines_dir, check_vendor_login, load_engines_dir, DriverRegistry, InstallState,
    LoginState, ModelDiscovery, PlatformEvent, SessionLaneTable, SessionSupervisor, ShipStatus,
    TransportKind, TurnRequest, FAKE_ACP_COMMAND, PROFILE_SCHEMA_VERSION,
};
use std::collections::HashSet;
use std::sync::Arc;

#[test]
fn bundled_profiles_cover_all_transport_kinds() {
    let catalog = load_engines_dir(&bundled_engines_dir()).expect("load bundled engines");
    assert!(catalog.len() >= 4, "expected multiple bundled profiles");

    let kinds: HashSet<_> = catalog
        .iter()
        .map(|(_, p)| p.manifest.transport)
        .collect();
    assert!(kinds.contains(&TransportKind::Acp));
    assert!(kinds.contains(&TransportKind::CodexAppServer));
    assert!(kinds.contains(&TransportKind::ClaudeStreamJson));
    assert!(kinds.contains(&TransportKind::PiRpc));

    for (id, profile) in catalog.iter() {
        assert_eq!(profile.manifest.schema_version, PROFILE_SCHEMA_VERSION);
        assert_eq!(profile.manifest.id, id);
        assert!(
            !profile.manifest.platform.engine_kind.is_empty(),
            "{id} missing engine_kind"
        );
    }
}

#[test]
fn driver_registry_registers_four_kinds() {
    let reg = DriverRegistry::v0();
    let kinds = reg.registered_kinds();
    assert_eq!(kinds.len(), 4);
}

#[test]
fn ship_gate_verified_and_beta_are_honest() {
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    let mut verified = 0usize;
    let mut beta = 0usize;
    for (id, profile) in catalog.iter() {
        let ship = profile.manifest.platform.ship;
        match ship {
            ShipStatus::Verified => {
                verified += 1;
                assert!(
                    !profile.manifest.ui.show_model_picker,
                    "{id}: verified engines must keep show_model_picker=false until set works"
                );
            }
            ShipStatus::Beta => {
                beta += 1;
                assert!(
                    !profile.manifest.ui.show_model_picker,
                    "{id}: beta engines must not advertise Host model set"
                );
                assert!(
                    profile
                        .manifest
                        .account
                        .login_hint_i18n
                        .as_deref()
                        .is_some_and(|k| k.starts_with("external.")),
                    "{id}: beta vendor_login needs login_hint_i18n"
                );
            }
            ShipStatus::Catalog => {
                assert!(
                    !profile.manifest.ui.show_model_picker,
                    "{id}: catalog must not show model picker (Wave 3 honesty)"
                );
            }
        }
    }
    assert!(
        verified >= 5,
        "expected dsh/codex/claude/opencode/opencode2 verified, got {verified}"
    );
    assert!(
        beta >= 3,
        "expected remaining P1 beta set (cursor/gemini/grok/…), got {beta}"
    );
    for id in ["dsh", "codex", "claude", "opencode", "opencode2"] {
        assert_eq!(
            catalog.get(id).unwrap().manifest.platform.ship,
            ShipStatus::Verified,
            "{id}"
        );
    }
    for id in ["cursor", "gemini", "grok"] {
        assert_eq!(
            catalog.get(id).unwrap().manifest.platform.ship,
            ShipStatus::Beta,
            "{id}"
        );
    }
    assert_eq!(
        catalog.get("pi").unwrap().manifest.platform.ship,
        ShipStatus::Catalog,
        "pi stays catalog (not production)"
    );
}

#[test]
fn discovery_kinds_match_implemented_paths() {
    // W2.1 wires Session (+ current_model fallback). Initialize / Command are
    // not consumed by drivers yet — Profiles must not claim model_list for them.
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    for (id, profile) in catalog.iter() {
        match profile.manifest.model.discovery {
            ModelDiscovery::Session | ModelDiscovery::None => {}
            ModelDiscovery::Initialize | ModelDiscovery::Command => {
                assert!(
                    !profile.manifest.capabilities.model_list,
                    "{id}: discovery={:?} is not wired — set model_list=false or switch to session/none",
                    profile.manifest.model.discovery
                );
                assert!(
                    !profile.manifest.ui.show_model_picker,
                    "{id}: unimplemented discovery must not show model picker"
                );
            }
        }
        if matches!(profile.manifest.model.discovery, ModelDiscovery::None) {
            assert!(
                !profile.manifest.capabilities.model_list,
                "{id}: discovery=none requires model_list=false"
            );
        }
    }
}

#[test]
fn p1_beta_profiles_are_acp_config_only() {
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    // opencode / opencode2 promoted to verified (W3.3); remaining P1 stay beta.
    for id in ["cursor", "gemini", "grok"] {
        let profile = catalog.get(id).unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(profile.manifest.transport, TransportKind::Acp, "{id}");
        assert_eq!(profile.manifest.platform.ship, ShipStatus::Beta, "{id}");
        assert_ne!(profile.manifest.launch.command, FAKE_ACP_COMMAND, "{id}");
    }
    for id in ["opencode", "opencode2"] {
        let profile = catalog.get(id).expect(id);
        assert_eq!(profile.manifest.transport, TransportKind::Acp);
        assert_eq!(profile.manifest.platform.ship, ShipStatus::Verified);
    }
}

#[tokio::test]
async fn p1_beta_profiles_detect_path() {
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    let reg = DriverRegistry::v0();
    for id in ["opencode", "opencode2", "cursor", "gemini", "grok"] {
        let profile = catalog.get(id).unwrap_or_else(|| panic!("missing {id}"));
        let driver = reg.get(profile.manifest.transport).expect("driver");
        let install = driver.detect(profile).await.expect("detect");
        assert!(
            matches!(
                install,
                InstallState::Found
                    | InstallState::Missing
                    | InstallState::BelowMinimum { .. }
            ),
            "{id}: unexpected install {install:?}"
        );
        let _ = check_vendor_login(profile).await.expect("login probe");
    }
}

#[test]
fn hermes_and_dsh_are_acp_config_only() {
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    let hermes = catalog.get("hermes").expect("hermes profile");
    let dsh = catalog.get("dsh").expect("dsh profile");
    assert_eq!(hermes.manifest.transport, TransportKind::Acp);
    assert_eq!(dsh.manifest.transport, TransportKind::Acp);
    assert_ne!(hermes.manifest.launch.command, FAKE_ACP_COMMAND);
    assert_ne!(dsh.manifest.launch.command, FAKE_ACP_COMMAND);
}

/// v1 validation entry: detect + login probe run without panicking.
/// Missing CLIs report `Missing` / `NeedsLogin` — that is success for the path.
#[tokio::test]
async fn hermes_and_dsh_detect_path() {
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    let reg = DriverRegistry::v0();
    for id in ["hermes", "dsh"] {
        let profile = catalog.get(id).unwrap_or_else(|| panic!("missing {id}"));
        let driver = reg.get(profile.manifest.transport).expect("acp driver");
        let install = driver.detect(profile).await.expect("detect");
        assert!(
            matches!(
                install,
                InstallState::Found
                    | InstallState::Missing
                    | InstallState::BelowMinimum { .. }
            ),
            "{id}: unexpected install state {install:?}"
        );
        let login = check_vendor_login(profile).await.expect("login");
        assert!(
            matches!(
                login,
                LoginState::NeedsLogin
                    | LoginState::LoggedIn
                    | LoginState::DetectUnavailable
                    | LoginState::NotRequired
            ),
            "{id}: unexpected login {login:?}"
        );
        // Config-only proof: vendor_login profiles expose a login hint key.
        assert!(
            profile
                .manifest
                .account
                .login_hint_i18n
                .as_deref()
                .is_some_and(|k| k.starts_with("external.")),
            "{id}: missing login_hint_i18n"
        );
    }
}

#[tokio::test]
async fn fake_acp_turn_emits_projected_events() {
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    let fake = catalog.get("fake_acp").expect("fake_acp");
    assert_eq!(fake.manifest.launch.command, FAKE_ACP_COMMAND);

    let supervisor = SessionSupervisor::new(catalog, DriverRegistry::v0());
    let outcome = supervisor
        .run_turn(TurnRequest {
            profile_id: "fake_acp".into(),
            workspace: std::env::temp_dir(),
            message: "ping".into(),
            full_access: false,
            workspace_access: "read-write".into(),
            model: None,
        })
        .await
        .expect("fake turn");

    assert_eq!(outcome.transport, "acp");
    assert!(
        outcome
            .events
            .iter()
            .any(|e| matches!(e, PlatformEvent::TextDelta { text } if text.contains("ping"))),
        "missing text delta: {:?}",
        outcome.events
    );
    assert!(
        outcome
            .events
            .iter()
            .any(|e| matches!(e, PlatformEvent::ToolCallBegin { .. })),
        "missing tool begin"
    );
    assert!(
        outcome
            .events
            .iter()
            .any(|e| matches!(e, PlatformEvent::ToolCallEnd { .. })),
        "missing tool end"
    );
    assert!(
        outcome
            .events
            .iter()
            .any(|e| matches!(e, PlatformEvent::Usage { .. })),
        "missing usage"
    );
    assert!(
        matches!(outcome.events.last(), Some(PlatformEvent::TurnEnd)),
        "last event should be TurnEnd: {:?}",
        outcome.events
    );
}

#[tokio::test]
async fn codex_missing_binary_fails_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let engines = tmp.path().join("engines").join("codex_missing");
    std::fs::create_dir_all(&engines).unwrap();
    std::fs::write(
        engines.join("manifest.toml"),
        r#"
schema_version = 1
id = "codex_missing"
display_name = "Codex Missing"
transport = "codex_app_server"

[launch]
command = "__acowork_no_such_codex__"

[capabilities]
turn_stream = true

[ui]
profile = "external_standard"

[platform]
engine_kind = "external.codex.missing"
"#,
    )
    .unwrap();

    let catalog = load_engines_dir(tmp.path().join("engines").as_path()).unwrap();
    let supervisor = SessionSupervisor::new(catalog, DriverRegistry::v0());
    let err = supervisor
        .run_turn(TurnRequest {
            profile_id: "codex_missing".into(),
            workspace: tmp.path().to_path_buf(),
            message: "hi".into(),
            full_access: false,
            workspace_access: "read-write".into(),
            model: None,
        })
        .await
        .expect_err("missing codex binary must not silently succeed");
    let msg = err.to_string();
    assert!(
        msg.contains("not found") || msg.contains("DriverNotReady") || msg.contains("spawn"),
        "unexpected error: {msg}"
    );
}

#[tokio::test]
async fn fake_acp_lane_reuses_vendor_session_across_turns() {
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    let supervisor = Arc::new(SessionSupervisor::new(catalog, DriverRegistry::v0()));
    let tmp = tempfile::tempdir().unwrap();
    let lanes = SessionLaneTable::new(supervisor, tmp.path().join("conversations"));
    let host_sid = "host-sess-1";
    let workspace = tmp.path().to_path_buf();

    let first = lanes
        .run_turn_streaming(
            host_sid,
            TurnRequest {
                profile_id: "fake_acp".into(),
                workspace: workspace.clone(),
                message: "alpha".into(),
                full_access: false,
                workspace_access: "read-write".into(),
                model: None,
            },
            |_ev| async {},
        )
        .await
        .expect("turn 1");
    let text1 = first
        .events
        .iter()
        .find_map(|e| match e {
            PlatformEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .expect("text1");
    assert!(text1.contains("turn:1"), "{text1}");
    let sid1 = text1
        .split("|sid:")
        .nth(1)
        .expect("sid in text1")
        .to_string();

    let second = lanes
        .run_turn_streaming(
            host_sid,
            TurnRequest {
                profile_id: "fake_acp".into(),
                workspace,
                message: "beta".into(),
                full_access: false,
                workspace_access: "read-write".into(),
                model: None,
            },
            |_ev| async {},
        )
        .await
        .expect("turn 2");
    let text2 = second
        .events
        .iter()
        .find_map(|e| match e {
            PlatformEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .expect("text2");
    assert!(text2.contains("turn:2"), "lane must not respawn: {text2}");
    assert!(
        text2.contains(&format!("sid:{sid1}")),
        "provider session id must be stable across turns: {text2}"
    );

    // Provider handle persisted for resume after process drop.
    let handle_path = tmp
        .path()
        .join("conversations")
        .join(format!("{host_sid}.provider.json"));
    let handle = std::fs::read_to_string(&handle_path).expect("provider handle file");
    assert!(
        handle.contains(&sid1),
        "sidecar must record provider_session_id: {handle}"
    );
}

#[tokio::test]
async fn fake_acp_resume_fallback_emits_session_notice() {
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    let supervisor = Arc::new(SessionSupervisor::new(catalog, DriverRegistry::v0()));
    let tmp = tempfile::tempdir().unwrap();
    let conv = tmp.path().join("conversations");
    std::fs::create_dir_all(&conv).unwrap();
    let host_sid = "host-resume-miss";
    // Poisoned prior handle → FakeAcp `fail-*` resume hook.
    std::fs::write(
        conv.join(format!("{host_sid}.provider.json")),
        r#"{"provider_session_id":"fail-dead","profile_id":"fake_acp","transport":"acp"}"#,
    )
    .unwrap();

    let lanes = SessionLaneTable::new(supervisor, conv);
    let outcome = lanes
        .run_turn_streaming(
            host_sid,
            TurnRequest {
                profile_id: "fake_acp".into(),
                workspace: tmp.path().to_path_buf(),
                message: "hello".into(),
                full_access: false,
                workspace_access: "read-write".into(),
                model: None,
            },
            |_ev| async {},
        )
        .await
        .expect("turn after failed resume");

    assert!(
        outcome.events.iter().any(|e| matches!(
            e,
            PlatformEvent::SessionNotice { code, .. } if code == "resume_fallback"
        )),
        "expected resume_fallback notice: {:?}",
        outcome.events
    );
}

#[tokio::test]
async fn fake_acp_compact_prompt_emits_session_notice() {
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    let supervisor = Arc::new(SessionSupervisor::new(catalog, DriverRegistry::v0()));
    let tmp = tempfile::tempdir().unwrap();
    let lanes = SessionLaneTable::new(supervisor, tmp.path().join("conversations"));
    let outcome = lanes
        .run_turn_streaming(
            "host-compact",
            TurnRequest {
                profile_id: "fake_acp".into(),
                workspace: tmp.path().to_path_buf(),
                message: "please compact context".into(),
                full_access: false,
                workspace_access: "read-write".into(),
                model: None,
            },
            |_ev| async {},
        )
        .await
        .expect("compact turn");
    assert!(
        outcome.events.iter().any(|e| matches!(
            e,
            PlatformEvent::SessionNotice { code, .. } if code == "vendor_compact"
        )),
        "expected vendor_compact notice: {:?}",
        outcome.events
    );
}

#[tokio::test]
async fn fake_acp_mcp_servers_injected_from_config() {
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    let supervisor = Arc::new(SessionSupervisor::new(catalog, DriverRegistry::v0()));
    let tmp = tempfile::tempdir().unwrap();
    let cfg = tmp.path().join("config");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(
        cfg.join("mcp_servers.json"),
        r#"[{"name":"echo","command":"echo","args":["hi"]}]"#,
    )
    .unwrap();
    let lanes = SessionLaneTable::new(supervisor, tmp.path().join("conversations"));
    let outcome = lanes
        .run_turn_streaming(
            "host-mcp",
            TurnRequest {
                profile_id: "fake_acp".into(),
                workspace: tmp.path().to_path_buf(),
                message: "ping".into(),
                full_access: false,
                workspace_access: "read-write".into(),
                model: None,
            },
            |_ev| async {},
        )
        .await
        .expect("mcp turn");
    let joined: String = outcome
        .events
        .iter()
        .filter_map(|e| match e {
            PlatformEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("");
    assert!(
        joined.contains("|mcp:1"),
        "expected mcp server count echo in turn text: {joined}"
    );
}

#[tokio::test]
async fn fake_acp_lane_reports_available_models() {
    let catalog = load_engines_dir(&bundled_engines_dir()).unwrap();
    let supervisor = Arc::new(SessionSupervisor::new(catalog, DriverRegistry::v0()));
    let tmp = tempfile::tempdir().unwrap();
    let lanes = SessionLaneTable::new(supervisor, tmp.path().join("conversations"));
    let _ = lanes
        .run_turn_streaming(
            "host-models",
            TurnRequest {
                profile_id: "fake_acp".into(),
                workspace: tmp.path().to_path_buf(),
                message: "hi".into(),
                full_access: false,
                workspace_access: "read-write".into(),
                model: None,
            },
            |_ev| async {},
        )
        .await
        .expect("open lane");
    let models = lanes.available_models("host-models").await;
    assert!(
        models.iter().any(|m| m == "fake-model"),
        "expected session-sourced models: {models:?}"
    );
}

#[test]
fn overlay_profile_wins_without_rebuild() {
    let base = load_engines_dir(&bundled_engines_dir()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let overlay_root = tmp.path().join("engines").join("fake_acp");
    std::fs::create_dir_all(&overlay_root).unwrap();
    std::fs::write(
        overlay_root.join("manifest.toml"),
        r#"
schema_version = 1
id = "fake_acp"
display_name = "Fake ACP Overlay"
transport = "acp"

[launch]
command = "__acowork_fake_acp__"

[capabilities]
turn_stream = true

[ui]
profile = "external_standard"

[platform]
engine_kind = "external.fake_acp.overlay"
"#,
    )
    .unwrap();

    let overlay = load_engines_dir(tmp.path().join("engines").as_path()).unwrap();
    let merged = acowork_external_runtime::merge_catalogs(base, overlay);
    let fake = merged.get("fake_acp").unwrap();
    assert_eq!(fake.manifest.display_name, "Fake ACP Overlay");
    assert_eq!(
        fake.manifest.platform.engine_kind,
        "external.fake_acp.overlay"
    );
}

//! v0 exit criteria (design 40 §7.1):
//! - Schema loads Orca-covering transports
//! - Fake ACP turn produces projected platform events
//! - Second ACP profile loads by config only (no rebuild)

use acowork_external_runtime::{
    bundled_engines_dir, check_vendor_login, load_engines_dir, DriverRegistry, InstallState,
    LoginState, PlatformEvent, SessionSupervisor, TransportKind, TurnRequest, FAKE_ACP_COMMAND,
    PROFILE_SCHEMA_VERSION,
};
use std::collections::HashSet;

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

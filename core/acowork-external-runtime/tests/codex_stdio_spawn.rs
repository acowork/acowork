//! Real Codex app-server stdio spawn against `serve-fake-codex`.

use acowork_external_runtime::{
    load_engines_dir, DriverRegistry, PlatformEvent, SessionLaneTable, SessionSupervisor,
    TurnRequest,
};
use std::path::PathBuf;
use std::sync::Arc;

fn write_fake_codex_profile(root: &std::path::Path, bin: &str) {
    let engines = root.join("engines").join("stdio_fake_codex");
    std::fs::create_dir_all(&engines).unwrap();
    std::fs::write(
        engines.join("manifest.toml"),
        format!(
            r#"
schema_version = 1
id = "stdio_fake_codex"
display_name = "Stdio Fake Codex"
transport = "codex_app_server"

[launch]
command = "{bin}"
args = ["serve-fake-codex"]

[capabilities]
turn_stream = true
tool_calls = true
cancel = true
session_resume = true

[ui]
profile = "external_standard"

[platform]
engine_kind = "external.stdio_fake_codex"
"#
        ),
    )
    .unwrap();
}

#[tokio::test]
async fn fake_codex_model_list_surfaces_available_models() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = env!("CARGO_BIN_EXE_acowork-external-runtime");
    write_fake_codex_profile(tmp.path(), &PathBuf::from(bin).display().to_string().replace('\\', "/"));
    let catalog = load_engines_dir(&tmp.path().join("engines")).unwrap();
    let supervisor = Arc::new(SessionSupervisor::new(catalog, DriverRegistry::v0()));
    let lanes = SessionLaneTable::new(supervisor, tmp.path().join("conversations"));
    let _ = lanes
        .run_turn_streaming(
            "codex-models",
            TurnRequest {
                profile_id: "stdio_fake_codex".into(),
                workspace: tmp.path().to_path_buf(),
                message: "hi".into(),
                full_access: false,
                workspace_access: "read-write".into(),
                model: None,
            },
            |_ev| async {},
        )
        .await
        .expect("open codex lane");
    let models = lanes.available_models("codex-models").await;
    assert!(
        models.iter().any(|m| m == "codex-fake"),
        "expected model/list ids: {models:?}"
    );
}

#[tokio::test]
async fn spawn_fake_codex_stdio_server_and_run_turn() {
    let bin = env!("CARGO_BIN_EXE_acowork-external-runtime");
    let tmp = tempfile::tempdir().unwrap();
    write_fake_codex_profile(tmp.path(), &PathBuf::from(bin).display().to_string().replace('\\', "/"));

    let catalog = load_engines_dir(tmp.path().join("engines").as_path()).unwrap();
    let supervisor = SessionSupervisor::new(catalog, DriverRegistry::v0());
    let outcome = supervisor
        .run_turn(TurnRequest {
            profile_id: "stdio_fake_codex".into(),
            workspace: tmp.path().to_path_buf(),
            message: "ping".into(),
            full_access: false,
            workspace_access: "read-write".into(),
            model: None,
        })
        .await
        .expect("stdio Codex turn");

    assert!(
        outcome.events.iter().any(|e| matches!(
            e,
            PlatformEvent::TextDelta { text } if text.contains("codex-echo:ping")
        )),
        "events: {:?}",
        outcome.events
    );
    assert!(matches!(
        outcome.events.last(),
        Some(PlatformEvent::TurnEnd)
    ));
    assert_eq!(
        outcome.vendor_model.as_deref(),
        Some("codex-fake"),
        "thread/start model must surface for Status read-only"
    );
}

#[tokio::test]
async fn fake_codex_tool_call_projects() {
    let bin = env!("CARGO_BIN_EXE_acowork-external-runtime");
    let tmp = tempfile::tempdir().unwrap();
    write_fake_codex_profile(tmp.path(), &PathBuf::from(bin).display().to_string().replace('\\', "/"));
    let catalog = load_engines_dir(tmp.path().join("engines").as_path()).unwrap();
    let supervisor = SessionSupervisor::new(catalog, DriverRegistry::v0());
    let outcome = supervisor
        .run_turn(TurnRequest {
            profile_id: "stdio_fake_codex".into(),
            workspace: tmp.path().to_path_buf(),
            message: "please run a tool".into(),
            full_access: false,
            workspace_access: "read-write".into(),
            model: None,
        })
        .await
        .expect("tool turn");
    assert!(
        outcome
            .events
            .iter()
            .any(|e| matches!(e, PlatformEvent::ToolCallBegin { .. })),
        "events: {:?}",
        outcome.events
    );
}

#[tokio::test]
async fn fake_codex_cancel_after_bounds_stream() {
    let bin = env!("CARGO_BIN_EXE_acowork-external-runtime");
    let tmp = tempfile::tempdir().unwrap();
    write_fake_codex_profile(tmp.path(), &PathBuf::from(bin).display().to_string().replace('\\', "/"));
    let catalog = load_engines_dir(tmp.path().join("engines").as_path()).unwrap();
    let supervisor = SessionSupervisor::new(catalog, DriverRegistry::v0());
    let outcome = supervisor
        .run_turn_cancel_after(
            TurnRequest {
                profile_id: "stdio_fake_codex".into(),
                workspace: tmp.path().to_path_buf(),
                message: "ping".into(),
                full_access: false,
                workspace_access: "read-write".into(),
                model: None,
            },
            std::time::Duration::from_millis(1),
        )
        .await
        .expect("cancel turn");
    assert!(
        outcome.events.len() < 100,
        "cancel should bound events: {}",
        outcome.events.len()
    );
}

#[tokio::test]
async fn fake_codex_detect_reports_found() {
    let bin = env!("CARGO_BIN_EXE_acowork-external-runtime");
    let tmp = tempfile::tempdir().unwrap();
    write_fake_codex_profile(tmp.path(), &PathBuf::from(bin).display().to_string().replace('\\', "/"));
    let catalog = load_engines_dir(tmp.path().join("engines").as_path()).unwrap();
    let profile = catalog.get("stdio_fake_codex").unwrap();
    let driver = DriverRegistry::v0()
        .get(profile.manifest.transport)
        .unwrap();
    let state = driver.detect(profile).await.expect("detect");
    assert!(matches!(
        state,
        acowork_external_runtime::InstallState::Found
    ));
}

#[tokio::test]
async fn fake_codex_lane_reuses_thread_across_turns() {
    let bin = env!("CARGO_BIN_EXE_acowork-external-runtime");
    let tmp = tempfile::tempdir().unwrap();
    write_fake_codex_profile(tmp.path(), &PathBuf::from(bin).display().to_string().replace('\\', "/"));

    let catalog = load_engines_dir(tmp.path().join("engines").as_path()).unwrap();
    let supervisor = Arc::new(SessionSupervisor::new(catalog, DriverRegistry::v0()));
    let lanes = SessionLaneTable::new(supervisor, tmp.path().join("conversations"));
    let host_sid = "codex-host-1";

    let first = lanes
        .run_turn_streaming(
            host_sid,
            TurnRequest {
                profile_id: "stdio_fake_codex".into(),
                workspace: tmp.path().to_path_buf(),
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
                profile_id: "stdio_fake_codex".into(),
                workspace: tmp.path().to_path_buf(),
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
        "thread id must be stable: {text2}"
    );

    let handle = std::fs::read_to_string(
        tmp.path()
            .join("conversations")
            .join(format!("{host_sid}.provider.json")),
    )
    .expect("provider handle");
    assert!(handle.contains(&sid1), "sidecar missing thread id: {handle}");
}

#[tokio::test]
async fn fake_codex_resume_fallback_emits_session_notice() {
    let bin = env!("CARGO_BIN_EXE_acowork-external-runtime");
    let tmp = tempfile::tempdir().unwrap();
    write_fake_codex_profile(tmp.path(), &PathBuf::from(bin).display().to_string().replace('\\', "/"));
    let conv = tmp.path().join("conversations");
    std::fs::create_dir_all(&conv).unwrap();
    let host_sid = "codex-resume-miss";
    std::fs::write(
        conv.join(format!("{host_sid}.provider.json")),
        r#"{"provider_session_id":"fail-dead","profile_id":"stdio_fake_codex","transport":"codex_app_server"}"#,
    )
    .unwrap();

    let catalog = load_engines_dir(tmp.path().join("engines").as_path()).unwrap();
    let supervisor = Arc::new(SessionSupervisor::new(catalog, DriverRegistry::v0()));
    let lanes = SessionLaneTable::new(supervisor, conv);
    let outcome = lanes
        .run_turn_streaming(
            host_sid,
            TurnRequest {
                profile_id: "stdio_fake_codex".into(),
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

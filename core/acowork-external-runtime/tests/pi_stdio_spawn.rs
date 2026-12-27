//! Real Pi RPC stdio spawn against `serve-fake-pi`.

use acowork_external_runtime::{
    load_engines_dir, DriverRegistry, PlatformEvent, SessionSupervisor, TurnRequest,
};
use std::path::PathBuf;

#[tokio::test]
async fn spawn_fake_pi_stdio_server_and_run_turn() {
    let bin = env!("CARGO_BIN_EXE_acowork-external-runtime");
    let tmp = tempfile::tempdir().unwrap();
    let engines = tmp.path().join("engines").join("stdio_fake_pi");
    std::fs::create_dir_all(&engines).unwrap();
    std::fs::write(
        engines.join("manifest.toml"),
        format!(
            r#"
schema_version = 1
id = "stdio_fake_pi"
display_name = "Stdio Fake Pi"
transport = "pi_rpc"

[launch]
command = "{}"
args = ["serve-fake-pi"]

[capabilities]
turn_stream = true
tool_calls = true
cancel = true

[ui]
profile = "external_standard"

[platform]
engine_kind = "external.stdio_fake_pi"
"#,
            PathBuf::from(bin).display().to_string().replace('\\', "/")
        ),
    )
    .unwrap();

    let catalog = load_engines_dir(tmp.path().join("engines").as_path()).unwrap();
    let supervisor = SessionSupervisor::new(catalog, DriverRegistry::v0());
    let outcome = supervisor
        .run_turn(TurnRequest {
            profile_id: "stdio_fake_pi".into(),
            workspace: tmp.path().to_path_buf(),
            message: "ping".into(),
            full_access: true,
            workspace_access: "read-write".into(),
            model: None,
        })
        .await
        .expect("stdio Pi turn");

    assert!(
        outcome.events.iter().any(|e| matches!(
            e,
            PlatformEvent::TextDelta { text } if text.contains("pi-echo:ping")
        )),
        "events: {:?}",
        outcome.events
    );
    assert!(outcome
        .events
        .iter()
        .any(|e| matches!(e, PlatformEvent::ToolCallBegin { .. })));
    assert!(matches!(
        outcome.events.last(),
        Some(PlatformEvent::TurnEnd)
    ));
}

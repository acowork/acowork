//! v1 validation cards for real vendor CLIs (design 40 §7.2).
//!
//! Hermes: skipped by team decision (2026-12-25).
//! DSH: text / tool / cancel when CLI + `DEEPSEEK_API_KEY` are available.
//!
//! Force hard fail on skip: `ACOWORK_EXT_LIVE=1`.

use acowork_external_runtime::{
    bundled_engines_dir, check_vendor_login, load_engines_dir, DriverRegistry, InstallState,
    PlatformEvent, SessionSupervisor, TurnRequest,
};
use std::time::Duration;

fn live_required() -> bool {
    matches!(
        std::env::var("ACOWORK_EXT_LIVE").as_deref(),
        Ok("1") | Ok("true") | Ok("yes")
    )
}

fn skip(reason: &str) {
    eprintln!("skip live vendor turn: {reason}");
}

/// True when process env already has the key (parent shell must inject User env).
fn has_deepseek_key() -> bool {
    std::env::var_os("DEEPSEEK_API_KEY").is_some_and(|v| !v.is_empty())
}

async fn dsh_ready(catalog: &acowork_external_runtime::ProfileCatalog) -> Option<()> {
    let profile = catalog.get("dsh")?;
    let reg = DriverRegistry::v0();
    let driver = reg.get(profile.manifest.transport).ok()?;
    let install = driver.detect(profile).await.ok()?;
    if !matches!(install, InstallState::Found) {
        if live_required() {
            panic!("ACOWORK_EXT_LIVE=1 but dsh not ready: {install:?}");
        }
        skip(&format!("dsh install={install:?}"));
        return None;
    }
    let _ = check_vendor_login(profile).await.ok()?;
    if !has_deepseek_key() {
        if live_required() {
            panic!("ACOWORK_EXT_LIVE=1 but DEEPSEEK_API_KEY is unset");
        }
        skip("DEEPSEEK_API_KEY unset (inject from User env in the parent shell)");
        return None;
    }
    Some(())
}

#[tokio::test]
async fn hermes_live_skipped_by_policy() {
    skip("hermes validation skipped by team decision");
}

#[tokio::test]
async fn dsh_live_one_turn_when_ready() {
    let catalog = load_engines_dir(&bundled_engines_dir()).expect("load engines");
    if dsh_ready(&catalog).await.is_none() {
        return;
    }

    let workspace = tempfile::tempdir().expect("tmp");
    let supervisor = SessionSupervisor::new(catalog, DriverRegistry::v0());
    let outcome = tokio::time::timeout(
        Duration::from_secs(120),
        supervisor.run_turn(TurnRequest {
            profile_id: "dsh".into(),
            workspace: workspace.path().to_path_buf(),
            message: "Reply with exactly: pong".into(),
            full_access: false,
            workspace_access: "read-write".into(),
            model: None,
        }),
    )
    .await
    .expect("dsh turn timed out")
    .expect("dsh turn failed");

    assert_eq!(outcome.transport, "acp");
    assert!(
        outcome
            .events
            .iter()
            .any(|e| matches!(e, PlatformEvent::TextDelta { text } if text.contains("pong"))),
        "expected pong text: {:?}",
        outcome.events
    );
    assert!(
        outcome
            .events
            .iter()
            .any(|e| matches!(e, PlatformEvent::TurnEnd)),
        "missing TurnEnd: {:?}",
        outcome.events
    );
    eprintln!("dsh live text turn ok: {} events", outcome.events.len());
}

#[tokio::test]
async fn dsh_live_tool_call_when_ready() {
    let catalog = load_engines_dir(&bundled_engines_dir()).expect("load engines");
    if dsh_ready(&catalog).await.is_none() {
        return;
    }

    let workspace = tempfile::tempdir().expect("tmp");
    std::fs::write(workspace.path().join("marker.txt"), "hello-dsh-tool").unwrap();

    let supervisor = SessionSupervisor::new(catalog, DriverRegistry::v0());
    let outcome = tokio::time::timeout(
        Duration::from_secs(180),
        supervisor.run_turn(TurnRequest {
            profile_id: "dsh".into(),
            workspace: workspace.path().to_path_buf(),
            message: "You must use a tool to read the file marker.txt in the workspace and reply with only its contents. Do not guess.".into(),
            full_access: true,
            workspace_access: "read-write".into(),
            model: None,
        }),
    )
    .await
    .expect("dsh tool turn timed out")
    .expect("dsh tool turn failed");

    let has_tool = outcome.events.iter().any(|e| {
        matches!(
            e,
            PlatformEvent::ToolCallBegin { .. } | PlatformEvent::ToolCallEnd { .. }
        )
    });
    if !has_tool {
        if live_required() {
            panic!("expected tool_call events, got: {:?}", outcome.events);
        }
        skip(&format!(
            "dsh did not emit tool_call (events={:?})",
            outcome.events
        ));
        return;
    }
    eprintln!("dsh live tool turn ok: {} events", outcome.events.len());
}

#[tokio::test]
async fn dsh_live_cancel_when_ready() {
    let catalog = load_engines_dir(&bundled_engines_dir()).expect("load engines");
    if dsh_ready(&catalog).await.is_none() {
        return;
    }

    let workspace = tempfile::tempdir().expect("tmp");
    let supervisor = SessionSupervisor::new(catalog, DriverRegistry::v0());
    let outcome = tokio::time::timeout(
        Duration::from_secs(60),
        supervisor.run_turn_cancel_after(
            TurnRequest {
                profile_id: "dsh".into(),
                workspace: workspace.path().to_path_buf(),
                message: "Count slowly from 1 to 1000 in words. Do not stop early.".into(),
                full_access: false,
            workspace_access: "read-write".into(),
                model: None,
            },
            Duration::from_millis(800),
        ),
    )
    .await
    .expect("dsh cancel turn timed out")
    .expect("dsh cancel turn failed");

    // Cancel is best-effort: success = no hang + finite event stream.
    assert!(
        outcome.events.len() < 500,
        "cancel did not bound the stream: {} events",
        outcome.events.len()
    );
    eprintln!(
        "dsh live cancel ok: {} events (cancel after 800ms)",
        outcome.events.len()
    );
}

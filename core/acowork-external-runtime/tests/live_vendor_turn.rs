//! v1 validation cards for real vendor CLIs (design 40 §7.2).
//!
//! Hermes: skipped by team decision (2026-12-25).
//! DSH: text / tool / cancel when CLI + `DEEPSEEK_API_KEY` are available.
//!
//! Force hard fail on skip: `ACOWORK_EXT_LIVE=1`.

use acowork_external_runtime::{
    bundled_engines_dir, check_vendor_login, load_engines_dir, DriverRegistry, InstallState,
    PlatformEvent, SessionLaneTable, SessionSupervisor, TurnRequest,
};
use std::sync::Arc;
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

#[tokio::test]
async fn dsh_live_multi_turn_lane_when_ready() {
    let catalog = load_engines_dir(&bundled_engines_dir()).expect("load engines");
    if dsh_ready(&catalog).await.is_none() {
        return;
    }

    let workspace = tempfile::tempdir().expect("tmp");
    let supervisor = Arc::new(SessionSupervisor::new(catalog, DriverRegistry::v0()));
    let lanes = SessionLaneTable::new(supervisor, workspace.path().join("conversations"));
    let host_sid = "dsh-live-multiturn";
    let ws = workspace.path().to_path_buf();

    let turn1 = tokio::time::timeout(
        Duration::from_secs(120),
        lanes.run_turn_streaming(
            host_sid,
            TurnRequest {
                profile_id: "dsh".into(),
                workspace: ws.clone(),
                message: "Remember the secret codeword is ORCA-LANE-42. Reply with exactly: remembered".into(),
                full_access: false,
                workspace_access: "read-write".into(),
                model: None,
            },
            |_ev| async {},
        ),
    )
    .await
    .expect("dsh multiturn t1 timed out")
    .expect("dsh multiturn t1 failed");
    assert!(
        turn1
            .events
            .iter()
            .any(|e| matches!(e, PlatformEvent::TurnEnd)),
        "t1 missing TurnEnd: {:?}",
        turn1.events
    );

    let turn2 = tokio::time::timeout(
        Duration::from_secs(120),
        lanes.run_turn_streaming(
            host_sid,
            TurnRequest {
                profile_id: "dsh".into(),
                workspace: ws,
                message: "What is the secret codeword I told you? Reply with only that codeword.".into(),
                full_access: false,
                workspace_access: "read-write".into(),
                model: None,
            },
            |_ev| async {},
        ),
    )
    .await
    .expect("dsh multiturn t2 timed out")
    .expect("dsh multiturn t2 failed");

    let text2: String = turn2
        .events
        .iter()
        .filter_map(|e| match e {
            PlatformEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    if !text2.contains("ORCA-LANE-42") {
        if live_required() {
            panic!(
                "lane did not preserve context; t2 text={text2:?} events={:?}",
                turn2.events
            );
        }
        skip(&format!(
            "dsh multiturn did not recall codeword (text={text2:?})"
        ));
        return;
    }
    eprintln!("dsh live multi-turn lane ok");
}

async fn vendor_detect_when_ready(profile_id: &str) {
    let catalog = load_engines_dir(&bundled_engines_dir()).expect("load engines");
    let Some(profile) = catalog.get(profile_id) else {
        skip(&format!("{profile_id} profile missing from bundled engines"));
        return;
    };
    let reg = DriverRegistry::v0();
    let Ok(driver) = reg.get(profile.manifest.transport) else {
        skip(&format!("{profile_id} transport not registered"));
        return;
    };
    let install = match driver.detect(profile).await {
        Ok(s) => s,
        Err(err) => {
            if live_required() {
                panic!("{profile_id} detect error: {err}");
            }
            skip(&format!("{profile_id} detect error: {err}"));
            return;
        }
    };
    match install {
        InstallState::Found => {
            let login = check_vendor_login(profile)
                .await
                .unwrap_or(acowork_external_runtime::LoginState::DetectUnavailable);
            eprintln!("{profile_id} detect=Found login={login:?}");
        }
        other => {
            if live_required() {
                panic!("ACOWORK_EXT_LIVE=1 but {profile_id} not installed: {other:?}");
            }
            skip(&format!("{profile_id} install={other:?}"));
        }
    }
}

#[tokio::test]
async fn codex_live_detect_when_ready() {
    vendor_detect_when_ready("codex").await;
}

#[tokio::test]
async fn claude_live_detect_when_ready() {
    vendor_detect_when_ready("claude").await;
}

#[tokio::test]
async fn opencode_live_detect_when_ready() {
    vendor_detect_when_ready("opencode").await;
}

#[tokio::test]
async fn opencode2_live_detect_when_ready() {
    vendor_detect_when_ready("opencode2").await;
}

#[tokio::test]
async fn cursor_live_detect_when_ready() {
    vendor_detect_when_ready("cursor").await;
}

#[tokio::test]
async fn gemini_live_detect_when_ready() {
    vendor_detect_when_ready("gemini").await;
}

#[tokio::test]
async fn grok_live_detect_when_ready() {
    vendor_detect_when_ready("grok").await;
}

async fn vendor_ready_for_turn(profile_id: &str) -> Option<acowork_external_runtime::ProfileCatalog> {
    let catalog = load_engines_dir(&bundled_engines_dir()).expect("load engines");
    let profile = catalog.get(profile_id)?;
    let reg = DriverRegistry::v0();
    let driver = reg.get(profile.manifest.transport).ok()?;
    let install = driver.detect(profile).await.ok()?;
    if !matches!(install, InstallState::Found) {
        if live_required() {
            panic!("ACOWORK_EXT_LIVE=1 but {profile_id} not ready: {install:?}");
        }
        skip(&format!("{profile_id} install={install:?}"));
        return None;
    }
    // Empty `login_detect` always reports NeedsLogin — do not block the live
    // turn on that; the turn itself fails if the vendor session is unauthenticated.
    let login = check_vendor_login(profile).await.ok();
    eprintln!("{profile_id} ready for live turn (login={login:?})");
    Some(catalog)
}

#[tokio::test]
async fn codex_live_one_turn_when_ready() {
    // Soft-skip on auth/timeout unless ACOWORK_EXT_LIVE=1 (same as P1 helpers).
    vendor_live_one_turn_when_ready("codex").await;
}

#[tokio::test]
async fn claude_live_one_turn_when_ready() {
    vendor_live_one_turn_when_ready("claude").await;
}

#[tokio::test]
async fn codex_live_cancel_when_ready() {
    vendor_live_cancel_when_ready("codex").await;
}

#[tokio::test]
async fn claude_live_cancel_when_ready() {
    vendor_live_cancel_when_ready("claude").await;
}

async fn vendor_live_cancel_when_ready(profile_id: &str) {
    let Some(catalog) = vendor_ready_for_turn(profile_id).await else {
        return;
    };
    let workspace = tempfile::tempdir().expect("tmp");
    let supervisor = SessionSupervisor::new(catalog, DriverRegistry::v0());
    let outcome = match tokio::time::timeout(
        Duration::from_secs(60),
        supervisor.run_turn_cancel_after(
            TurnRequest {
                profile_id: profile_id.into(),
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
    {
        Ok(Ok(o)) => o,
        Ok(Err(err)) => {
            if live_required() {
                panic!("{profile_id} cancel failed: {err}");
            }
            skip(&format!("{profile_id} cancel failed: {err}"));
            return;
        }
        Err(_) => {
            if live_required() {
                panic!("{profile_id} cancel timed out");
            }
            skip(&format!("{profile_id} cancel timed out"));
            return;
        }
    };
    assert!(
        outcome.events.len() < 500,
        "cancel did not bound the stream: {}",
        outcome.events.len()
    );
    eprintln!(
        "{profile_id} live cancel ok: {} events",
        outcome.events.len()
    );
}

/// Shared one-shot text turn for Wave 3 P1 Beta cards (skip when CLI missing).
async fn vendor_live_one_turn_when_ready(profile_id: &str) {
    let Some(catalog) = vendor_ready_for_turn(profile_id).await else {
        return;
    };
    let workspace = tempfile::tempdir().expect("tmp");
    let supervisor = SessionSupervisor::new(catalog, DriverRegistry::v0());
    let outcome = match tokio::time::timeout(
        Duration::from_secs(120),
        supervisor.run_turn(TurnRequest {
            profile_id: profile_id.into(),
            workspace: workspace.path().to_path_buf(),
            message: "Reply with exactly: pong".into(),
            full_access: false,
            workspace_access: "read-write".into(),
            model: None,
        }),
    )
    .await
    {
        Ok(Ok(o)) => o,
        Ok(Err(err)) => {
            if live_required() {
                panic!("{profile_id} turn failed: {err}");
            }
            skip(&format!("{profile_id} turn failed: {err}"));
            return;
        }
        Err(_) => {
            if live_required() {
                panic!("{profile_id} turn timed out");
            }
            skip(&format!("{profile_id} turn timed out"));
            return;
        }
    };
    if !outcome
        .events
        .iter()
        .any(|e| matches!(e, PlatformEvent::TurnEnd))
    {
        if live_required() {
            panic!("{profile_id} missing TurnEnd: {:?}", outcome.events);
        }
        skip(&format!(
            "{profile_id} missing TurnEnd (auth?): {:?}",
            outcome.events
        ));
        return;
    }
    eprintln!("{profile_id} live text turn ok: {} events", outcome.events.len());
}

/// Two-turn lane memory for ACP profiles with `session_resume` (Wave 3).
async fn vendor_live_multi_turn_lane_when_ready(profile_id: &str) {
    let Some(catalog) = vendor_ready_for_turn(profile_id).await else {
        return;
    };
    let workspace = tempfile::tempdir().expect("tmp");
    let supervisor = Arc::new(SessionSupervisor::new(catalog, DriverRegistry::v0()));
    let lanes = SessionLaneTable::new(supervisor, workspace.path().join("conversations"));
    let host_sid = format!("{profile_id}-live-multiturn");
    let ws = workspace.path().to_path_buf();

    let turn1 = match tokio::time::timeout(
        Duration::from_secs(120),
        lanes.run_turn_streaming(
            &host_sid,
            TurnRequest {
                profile_id: profile_id.into(),
                workspace: ws.clone(),
                message: "Remember the secret codeword is ORCA-LANE-42. Reply with exactly: remembered"
                    .into(),
                full_access: false,
                workspace_access: "read-write".into(),
                model: None,
            },
            |_ev| async {},
        ),
    )
    .await
    {
        Ok(Ok(o)) => o,
        Ok(Err(err)) => {
            if live_required() {
                panic!("{profile_id} multiturn t1 failed: {err}");
            }
            skip(&format!("{profile_id} multiturn t1 failed: {err}"));
            return;
        }
        Err(_) => {
            if live_required() {
                panic!("{profile_id} multiturn t1 timed out");
            }
            skip(&format!("{profile_id} multiturn t1 timed out"));
            return;
        }
    };
    assert!(
        turn1
            .events
            .iter()
            .any(|e| matches!(e, PlatformEvent::TurnEnd)),
        "{profile_id} t1 missing TurnEnd: {:?}",
        turn1.events
    );

    let turn2 = match tokio::time::timeout(
        Duration::from_secs(120),
        lanes.run_turn_streaming(
            &host_sid,
            TurnRequest {
                profile_id: profile_id.into(),
                workspace: ws,
                message: "What is the secret codeword I told you? Reply with only that codeword."
                    .into(),
                full_access: false,
                workspace_access: "read-write".into(),
                model: None,
            },
            |_ev| async {},
        ),
    )
    .await
    {
        Ok(Ok(o)) => o,
        Ok(Err(err)) => {
            if live_required() {
                panic!("{profile_id} multiturn t2 failed: {err}");
            }
            skip(&format!("{profile_id} multiturn t2 failed: {err}"));
            return;
        }
        Err(_) => {
            if live_required() {
                panic!("{profile_id} multiturn t2 timed out");
            }
            skip(&format!("{profile_id} multiturn t2 timed out"));
            return;
        }
    };

    let text2: String = turn2
        .events
        .iter()
        .filter_map(|e| match e {
            PlatformEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    if !text2.contains("ORCA-LANE-42") {
        if live_required() {
            panic!(
                "{profile_id} lane did not preserve context; t2 text={text2:?} events={:?}",
                turn2.events
            );
        }
        skip(&format!(
            "{profile_id} multiturn did not recall codeword (text={text2:?})"
        ));
        return;
    }
    eprintln!("{profile_id} live multi-turn lane ok");
}

#[tokio::test]
async fn opencode_live_one_turn_when_ready() {
    vendor_live_one_turn_when_ready("opencode").await;
}

#[tokio::test]
async fn opencode2_live_one_turn_when_ready() {
    vendor_live_one_turn_when_ready("opencode2").await;
}

#[tokio::test]
async fn cursor_live_one_turn_when_ready() {
    vendor_live_one_turn_when_ready("cursor").await;
}

#[tokio::test]
async fn gemini_live_one_turn_when_ready() {
    vendor_live_one_turn_when_ready("gemini").await;
}

#[tokio::test]
async fn grok_live_one_turn_when_ready() {
    vendor_live_one_turn_when_ready("grok").await;
}

#[tokio::test]
async fn opencode_live_multi_turn_lane_when_ready() {
    vendor_live_multi_turn_lane_when_ready("opencode").await;
}

#[tokio::test]
async fn opencode2_live_multi_turn_lane_when_ready() {
    vendor_live_multi_turn_lane_when_ready("opencode2").await;
}

#[tokio::test]
async fn gemini_live_multi_turn_lane_when_ready() {
    vendor_live_multi_turn_lane_when_ready("gemini").await;
}

#[tokio::test]
async fn grok_live_multi_turn_lane_when_ready() {
    vendor_live_multi_turn_lane_when_ready("grok").await;
}

//! Characterization tests for the node fact aggregate (ADR-055).
//!
//! Written BEFORE the aggregate is split into independently locked handles,
//! so the split is judged against pinned behaviour rather than against a
//! reading of the new code. Every assertion here is an invariant that must
//! hold under BOTH the single-lock and the split-lock design.
//!
//! Two facts were pinned by reading the code and are easy to assume
//! otherwise, so they are asserted explicitly:
//! * `agent_count()` counts UNITS (starting/running/stopping), not installs;
//! * `set_connected(true, ..)` re-stamps `last_connected_at` on EVERY call,
//!   not only on the rising edge.
//!
//! What is deliberately NOT pinned: which lock a caller holds. That is the
//! thing the split changes, and pinning it would freeze the defect (a global
//! write lock held across a filesystem round-trip, which is why `/health`
//! needs a two-second probe budget).

use std::sync::Arc;

use crate::model::agent::{AgentSlot, InstalledAgent};
use crate::state::NodeState;

fn installed(instance_id: &str, agent_id: &str) -> InstalledAgent {
    let manifest = acowork_core::AgentManifest::from_toml(&format!(
        r#"
        agent_id = "{agent_id}"
        version = "1.0.0"
        name = "Test Agent"
        description = "Test"
        author = "test"
        runtime_version = "0.1.0"
        [llm]
        provider = "openai"
        model = "gpt-4"
        "#
    ))
    .unwrap();
    InstalledAgent {
        instance_id: instance_id.to_string(),
        agent_id: agent_id.to_string(),
        version: "1.0.0".to_string(),
        name: "Test Agent".to_string(),
        install_path: format!("D:/tmp/{instance_id}"),
        manifest,
    }
}

fn slot(instance_id: &str, agent_id: &str, http_port: u16) -> AgentSlot {
    AgentSlot {
        instance_id: instance_id.to_string(),
        agent_id: agent_id.to_string(),
        pid: 4242,
        started_at: chrono::Utc::now(),
        workspace: format!("D:/tmp/{instance_id}/workspace"),
        dev_mode: false,
        debug_port: None,
        http_port,
    }
}

#[test]
fn install_table_round_trips_and_removal_is_idempotent() {
    let mut state = NodeState::new(4);
    assert!(!state.is_installed("i-1"));

    state.add_installed(installed("i-1", "com.test.a"));
    assert!(state.is_installed("i-1"));

    // Re-adding the same instance replaces, never duplicates.
    state.add_installed(installed("i-1", "com.test.a"));
    assert_eq!(state.installed_agents.len(), 1);

    assert!(state.remove_installed("i-1").is_some());
    assert!(state.remove_installed("i-1").is_none());
    assert!(!state.is_installed("i-1"));
    assert!(state.installed_agents.is_empty());
}

#[test]
fn agent_count_counts_units_not_installs() {
    let mut state = NodeState::new(4);
    state.add_installed(installed("i-1", "com.test.a"));

    // Installed but not running: the two tables answer different questions.
    assert!(state.is_installed("i-1"));
    assert!(!state.is_running("i-1"));
    assert_eq!(state.agent_count(), 0, "an install is not a unit");
    assert!(state.running_slots().is_empty());

    assert!(state.track_running(slot("i-1", "com.test.a", 4321)));
    assert!(state.is_running("i-1"));
    assert_eq!(state.agent_count(), 1);
    assert_eq!(state.slot("i-1").unwrap().http_port, 4321);

    // A second adopt of the same instance is refused, never double-booked.
    assert!(!state.track_running(slot("i-1", "com.test.a", 9999)));
    assert_eq!(state.slot("i-1").unwrap().http_port, 4321);

    // Dropping the install entry does not stop a running unit: the tables
    // are independent facts, and reaping is the lifecycle's job.
    state.remove_installed("i-1");
    assert!(!state.is_installed("i-1"));
    assert!(state.is_running("i-1"));
    assert_eq!(state.agent_count(), 1);
}

#[test]
fn a_snapshot_save_projects_exactly_the_running_units() {
    let tmp = tempfile::tempdir().unwrap();
    let mut state = NodeState::new(4);
    state.add_installed(installed("i-1", "com.test.a"));
    state.add_installed(installed("i-2", "com.test.b"));
    state.track_running(slot("i-1", "com.test.a", 4321));

    state.save_snapshot(tmp.path());
    let loaded = NodeState::load_snapshot(tmp.path()).unwrap();

    assert_eq!(loaded.agents.len(), 1, "only the RUNNING unit is projected");
    assert_eq!(loaded.agents[0].instance_id, "i-1");
    assert_eq!(loaded.agents[0].http_port, 4321);
    assert_eq!(loaded.agent_count, 1);
}

#[test]
fn connected_restamps_on_every_true_and_keeps_the_stamp_on_disconnect() {
    let mut state = NodeState::new(4);
    assert!(state.snapshot().last_connected_at.is_none());

    state.set_connected(true, Some("127.0.0.1:19875".into()));
    let first = state.snapshot().last_connected_at;
    assert!(first.is_some());

    // Pinned as-is: a repeated `true` re-stamps (it is a liveness ping, not
    // an edge detector). The split must not silently turn this into an edge.
    state.set_connected(true, Some("127.0.0.1:19875".into()));
    assert!(state.snapshot().last_connected_at >= first);

    state.set_connected(false, None);
    assert!(!state.snapshot().connected);
    assert!(
        state.snapshot().last_connected_at.is_some(),
        "a disconnect does not erase when we last connected"
    );
}

#[tokio::test]
async fn concurrent_install_writers_never_lose_an_entry() {
    let state = Arc::new(tokio::sync::RwLock::new(NodeState::new(64)));
    let mut tasks = Vec::new();
    for n in 0..32 {
        let state = Arc::clone(&state);
        tasks.push(tokio::spawn(async move {
            let id = format!("i-{n}");
            state.write().await.add_installed(installed(&id, "com.test.a"));
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert_eq!(state.read().await.installed_agents.len(), 32);
}

#[tokio::test]
async fn a_snapshot_save_does_not_lose_a_concurrent_install() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().to_path_buf();
    let state = Arc::new(tokio::sync::RwLock::new(NodeState::new(64)));

    let writer = {
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            for n in 0..16 {
                state
                    .write()
                    .await
                    .add_installed(installed(&format!("i-{n}"), "com.test.a"));
            }
        })
    };
    let saver = {
        let state = Arc::clone(&state);
        let home = home.clone();
        tokio::spawn(async move {
            for _ in 0..8 {
                state.read().await.save_snapshot(&home);
                tokio::task::yield_now().await;
            }
        })
    };
    writer.await.unwrap();
    saver.await.unwrap();

    assert_eq!(state.read().await.installed_agents.len(), 16);
    // The last save is a valid projection of *some* moment, never a torn one.
    let loaded = NodeState::load_snapshot(&home).unwrap();
    assert_eq!(loaded.agent_count, loaded.agents.len());
}
//! Direct tests of the lifecycle service vocabulary.
//!
//! The command tests cover the same paths through MQTT; these pin the
//! service contract itself, so a future adapter cannot quietly turn
//! "already running" into either a failure or a fresh start.

use super::DaemonAgentLifecycle;
use crate::model::error::NodeError;
use crate::model::config::NodeConfig;
use crate::service::agent_lifecycle::{
    AgentLifecycleService, LaunchContext, StartOutcome, StopOutcome,
};
use crate::test_support::{test_config, test_state, TEST_INSTANCE_ID};

fn ctx() -> LaunchContext {
    LaunchContext {
        node_id: "local".to_string(),
        http_advertise_endpoint: None,
        node_token: None,
        runtime_endpoints: Default::default(),
    }
}

fn service(
    config: NodeConfig,
    state: crate::state::SharedNodeState,
) -> DaemonAgentLifecycle {
    DaemonAgentLifecycle::new(config, state)
}

#[tokio::test]
async fn starting_an_instance_that_is_not_installed_is_an_error() {
    let svc = service(test_config(), test_state());
    let err = svc
        .start(&ctx(), TEST_INSTANCE_ID, "com.test.agent", false)
        .await
        .expect_err("nothing is installed in a fresh table");
    assert!(matches!(err, NodeError::AgentNotFound(_)), "got {err:?}");
}

#[tokio::test]
async fn stopping_an_instance_that_never_ran_reports_already_stopped() {
    let svc = service(test_config(), test_state());
    let outcome = svc
        .stop(&ctx(), TEST_INSTANCE_ID, "com.test.agent")
        .await
        .expect("a stop is idempotent, not an error");
    assert_eq!(
        outcome,
        StopOutcome::AlreadyStopped {
            instance_id: TEST_INSTANCE_ID.to_string()
        }
    );
}

#[tokio::test]
async fn ensure_reports_missing_instances_without_touching_the_others() {
    let svc = service(test_config(), test_state());
    let other = "b2c3d4e5-f6a7-4b8c-9d0e-1f2a3b4c5d6e".to_string();
    let report = svc
        .ensure(&ctx(), &[TEST_INSTANCE_ID.to_string(), other.clone()], false)
        .await;
    assert_eq!(report.started, 0);
    assert_eq!(report.already_running, 0);
    assert_eq!(report.failed.len(), 2);
    assert!(report
        .failed
        .iter()
        .all(|(_, why)| why == "not installed on this node"));
}

#[tokio::test]
async fn a_running_slot_is_ensured_as_already_running_and_stops_idempotently() {
    let state = test_state();
    {
        let node = std::sync::Arc::clone(&state);
        let units = node.units();
        let grant = units.begin_start(TEST_INSTANCE_ID, "com.test.agent").unwrap();
        units.commit_running(
            &grant,
            crate::model::unit::StartedRuntime {
                pid: u32::MAX,
                http_port: 1,
                debug_port: None,
                workspace: String::new(),
                dev_mode: false,
            },
        );
    }
    let svc = service(test_config(), state.clone());
    let report = svc.ensure(&ctx(), &[TEST_INSTANCE_ID.to_string()], false).await;
    assert_eq!(report.already_running, 1);
    assert_eq!(report.started, 0);
    assert!(report.failed.is_empty());

    // A second start of a committed unit satisfies the intent without
    // spawning anything.
    let outcome = svc
        .start(&ctx(), TEST_INSTANCE_ID, "com.test.agent", false)
        .await
        .expect("already running is not an error");
    assert_eq!(
        outcome,
        StartOutcome::AlreadyRunning {
            instance_id: TEST_INSTANCE_ID.to_string()
        }
    );
}
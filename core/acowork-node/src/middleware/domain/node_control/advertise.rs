//! The node's live advertise host (ADR-055 §6.3.3).

use crate::model::config::NodeConfig;
use crate::state::NodeState;

/// §6.3.3 self-healing: compute and store the node's *current* public
/// host. With `advertise_host_auto` the LAN IP is re-detected on every
/// (re)connect and every heartbeat (a cheap interface enumeration), so
/// a laptop that switches Wi-Fi hotspots converges on the new address
/// within one heartbeat — no node restart, no Runtime restart. Detection
/// failure falls back to the configured `advertise_host` (127.0.0.1),
/// which keeps the control plane loopback-functional. With a fixed
/// `advertise_host` (remote deployments) the configured value is used
/// verbatim and this is a pure no-op.
pub(crate) fn refresh_live_advertise_host<S: std::ops::Deref<Target = NodeState>>(
    state: S,
    config: &NodeConfig,
) -> String {
    let host = if config.advertise_host_auto {
        acowork_core::addr::detect_non_loopback_ipv4()
            .filter(|h| h != "127.0.0.1")
            .unwrap_or_else(|| config.advertise_host.clone())
    } else {
        config.advertise_host.clone()
    };
    let host = if host.is_empty() {
        config.advertise_host.clone()
    } else {
        host
    };
    *state
        .live_advertise_host
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = host.clone();
    host
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{test_config, test_state};

    #[tokio::test]
    async fn live_host_fixed_config_is_verbatim() {
        let state = test_state();
        let config = NodeConfig {
            advertise_host: "10.0.0.5".to_string(),
            advertise_host_auto: false,
            ..test_config()
        };
        let host = refresh_live_advertise_host(state.read().await, &config);
        assert_eq!(host, "10.0.0.5");
        // The live slot mirrors the configured host.
        assert_eq!(
            *state
                .read()
                .await
                .live_advertise_host
                .lock()
                .unwrap(),
            "10.0.0.5"
        );
    }

    #[tokio::test]
    async fn live_host_auto_is_consistent_and_nonempty() {
        let state = test_state();
        let config = NodeConfig {
            advertise_host: "127.0.0.1".to_string(),
            advertise_host_auto: true,
            ..test_config()
        };
        let host = refresh_live_advertise_host(state.read().await, &config);
        // Either a real LAN IP was detected, or detection failed and we
        // fell back to the placeholder — but never empty, and the shared
        // slot always matches what the caller uses for NodeInfo.
        assert!(!host.is_empty());
        assert_eq!(
            *state
                .read()
                .await
                .live_advertise_host
                .lock()
                .unwrap(),
            host
        );
    }

}


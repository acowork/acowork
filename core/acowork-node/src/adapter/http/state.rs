//! The HTTP layer's shared state (ADR-055 §6.4).
//!
//! Transport-side aggregate: the handles a route needs, assembled once at
//! boot. It lives at the edge, not in the data model — the model layer
//! must not know that an HTTP listener exists.

use std::sync::Arc;

use tokio::sync::{RwLock, mpsc};

use crate::model::identity::NodeIdentity;
use crate::model::lsp_relay::LspRelayRestartRequest;
use crate::state::SharedNodeState;

/// The node HTTP layer's handle on the LSP relay sidecar (ADR-091 §5.5/§5.6).
///
/// Carries the bind host + port so the admin routes probe the SAME address
/// the supervisor spawned and health-checks (the ADR-089 §2.2 class of bug is
/// exactly this pair diverging), and the restart sender so a registry write
/// can reach the supervisor without the handler knowing anything about
/// process lifecycle.
#[derive(Clone)]
pub struct LspRelayControl {
    /// Address the relay binds and is reached at — [`crate::middleware::domain::sidecar::lsp_relay::relay_bind_host`].
    pub bind_host: String,
    /// Port the relay listens on (`--lsp-relay-port`).
    pub port: u16,
    /// Config-restart requests for the supervisor.
    pub restart: mpsc::UnboundedSender<LspRelayRestartRequest>,
}

impl LspRelayControl {
    /// A handle whose restart requests are accepted and dropped. Tests only —
    /// in the daemon the receiver is owned by the relay supervisor.
    ///
    /// The sender is handed a task that keeps the channel open (so a write
    /// route still reports `willRestart: true`) instead of a dropped receiver
    /// that would turn every restart request into a spurious failure.
    #[cfg(test)]
    pub(crate) fn detached(bind_host: &str, port: u16) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        Self {
            bind_host: bind_host.to_string(),
            port,
            restart: tx,
        }
    }
}

/// ADR-136: the running Node's Gateway link, as the HTTP layer sees it.
///
/// `PATCH /node/gateway` swaps the link's upstream and redials the Node's own
/// MQTT client — the same Gateway at another address is one Gateway, so its
/// identity bucket and every Runtime it hosts stay up.
#[derive(Clone)]
pub struct GatewayLinkControl {
    /// Stable local bridges + swappable upstream.
    pub link: crate::adapter::node_tunnel::GatewayLinkHandle,
    /// The Node's MQTT client, force-reconnected through the new upstream.
    pub mqtt: crate::middleware::common::mqtt_client::NodeMqttClient,
}

/// HTTP router state shared by the node's reverse-proxy and fs_browse
/// routers (merged onto one listener, ADR-055 §6.4).
///
/// Phase 5a: carries the live [`NodeIdentity`] so the proxy can
/// validate inbound `X-ACowork-Node-Token` headers against the
/// Gateway-issued `node_token` (§6.8).
#[derive(Clone)]
pub struct NodeHttpState {
    /// Runtime process table + local install table.
    pub node: SharedNodeState,
    /// Live identity — `node_token` is read on every proxied request,
    /// `node_name` is written by the rename route (ADR-075 D4).
    pub identity: Arc<RwLock<NodeIdentity>>,
    /// Node config — the rename route persists `identity.json` under
    /// `config.home` and rebuilds the `NodeInfo` snapshot with it.
    pub config: crate::model::config::NodeConfig,
    /// LSP server registry — the single writer of
    /// `{home}/lsp_servers.json` (ADR-091 D11).
    pub lsp: crate::middleware::domain::lsp_registry::SharedLspRegistry,
    /// The relay this node hosts: address for probe/relay calls + the restart
    /// channel (ADR-091 §5.5/§5.6).
    pub lsp_relay: LspRelayControl,
    /// ADR-130: the interactive shell session table. Shared with the control
    /// plane (node shutdown calls `shutdown_all()` on it) and with the HTTP
    /// routes; `ShellRegistry::disabled()` in tests so a helper never depends
    /// on the build machine having a shell.
    pub shell: crate::shell::SharedShellRegistry,
    /// ADR-136: the live Gateway link, `None` in tests and in any host that
    /// runs the router without a daemon link (the route then answers 503).
    pub gateway_link: Option<GatewayLinkControl>,
}

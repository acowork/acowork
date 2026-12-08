use acowork_core::mqtt_proto::NodeUninstall;
use acowork_core::node::node_agent_installed_topic;

use crate::middleware::common::mqtt_dispatcher as dispatcher;

use acowork_core::mqtt_proto::NodeEvent;

use super::reply::Reply;
use crate::model::config::NodeConfig;
use crate::state::SharedNodeState;

pub(super) async fn handle(
    reply: &Reply,
    state: &SharedNodeState,
    config: &NodeConfig,
    cmd: &NodeUninstall,
) -> NodeEvent {
    let install_dir = config.packages_dir();
    // Scope the write lock to the synchronous mutation: the
    // retained-inventory clear publishes via the MQTT dispatcher
    // and must not run under the lock (a blocked publish would
    // stall every state reader — same class as the 261a8f77
    // reaper regression).
    let result = {
        let node = std::sync::Arc::clone(state);
        crate::middleware::domain::package::uninstall::uninstall_package(
            &cmd.instance_id,
            &cmd.agent_id,
            &install_dir,
            &node,
        )
    };
    match result {
        Ok(()) => {
            // Clear the retained inventory entry (ADR-055 §6.5) so
            // the Gateway drops the agent from installed_agents.
            // ADR-073: instance id is mandatory and UUID-validated
            // at the command gate — no agent_id fallback.
            let key = cmd.instance_id.clone();
            let installed_topic = node_agent_installed_topic(&reply.node_id, &key);
            let _ = dispatcher::clear_installed_info(installed_topic).await;
            reply.msg("ok", format!("uninstalled '{}'", key))
        }
        Err(e) => reply.msg("error", format!("uninstall '{}' failed: {}", cmd.agent_id, e)),
    }
}

use acowork_core::mqtt_proto::NodeClone;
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
    cmd: &NodeClone,
) -> NodeEvent {
    // Node-local clone (ADR-055 §6.6 L2-5): source and new agent
    // live on the same node, so the package directory is copied
    // directly (cross-machine memory export/import is a separate
    // §6.18 concern).
    let mode = match cmd.mode.as_str() {
        "full" => crate::middleware::domain::package::clone::CloneMode::Full,
        _ => crate::middleware::domain::package::clone::CloneMode::Skeleton,
    };
    let install_dir = config.packages_dir();
    // Scoped write lock: the retained-inventory publish below
    // must run without the state guard (261a8f77 class).
    let result = {
        let node = std::sync::Arc::clone(state);
        crate::middleware::domain::package::clone::clone_agent(
            &cmd.instance_id,
            &cmd.agent_id,
            &cmd.new_agent_id,
            &cmd.new_name,
            mode,
            &install_dir,
            &node,
        )
    };
    match result {
        Ok(info) => {
            // Publish retained inventory so the Gateway aggregates
            // the new agent into installed_agents (and registers
            // cron via the install-completed is_new hook).
            if let Some(entry) = crate::middleware::domain::package::build_installed_info(&info) {
                let installed_topic =
                    node_agent_installed_topic(&reply.node_id, &info.instance_id);
                let _ = dispatcher::publish_installed_info(installed_topic, entry).await;
            }
            let json = serde_json::json!({ "install_path": info.install_path }).to_string();
            reply.json(
                "ok",
                format!(
                    "cloned '{}' -> '{}' (instance {})",
                    cmd.agent_id, cmd.new_agent_id, info.instance_id
                ),
                json,
            )
        }
        Err(e) => reply.msg("error", format!("clone '{}' failed: {}", cmd.agent_id, e)),
    }
}

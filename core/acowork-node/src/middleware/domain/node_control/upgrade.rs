use acowork_core::mqtt_proto::NodeUpgrade;
use acowork_core::node::node_agent_installed_topic;

use crate::middleware::common::package_download::download_package;
use crate::middleware::common::mqtt_dispatcher as dispatcher;

use acowork_core::mqtt_proto::NodeEvent;

use super::reply::Reply;
use crate::model::config::NodeConfig;
use crate::state::SharedNodeState;

pub(super) async fn handle(
    reply: &Reply,
    state: &SharedNodeState,
    config: &NodeConfig,
    cmd: &NodeUpgrade,
    node_token: Option<&str>,
) -> NodeEvent {
    // ADR-055 §3.2/§6.6: upgrade from a Gateway-hosted download
    // URL or a node-local spooled path, then converge on
    // `upgrade_package`.
    let install_dir = config.packages_dir();
    let mut spooled: Option<std::path::PathBuf> = None;
    let source_path: std::path::PathBuf = if cmd.local_path.is_empty() {
        if cmd.package_url.is_empty() {
            return reply.msg(
                "error",
                format!(
                    "upgrade '{}': neither package_url nor local_path provided",
                    cmd.agent_id
                ),
            );
        }
        let tmp = std::env::temp_dir().join(format!(
            "acowork-node-upgrade-{}-{}.bot",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        match download_package(
            Some(config.gateway_http_base().as_str()),
            &cmd.package_url,
            &tmp,
            node_token,
        )
        .await
        {
            Ok(()) => {
                spooled = Some(tmp.clone());
                tmp
            }
            Err(e) => {
                return reply.msg(
                    "error",
                    format!("upgrade '{}' download failed: {}", cmd.agent_id, e),
                );
            }
        }
    } else {
        std::path::PathBuf::from(&cmd.local_path)
    };

    // Scoped write lock; the upgraded entry is snapshotted under
    // the guard and the retained-inventory re-publish runs
    // outside it (261a8f77 lock-discipline class).
    let (result, upgraded_info) = {
        let node = std::sync::Arc::clone(state);
        let result = crate::middleware::domain::package::upgrade::upgrade_package(
            &cmd.instance_id,
            &cmd.agent_id,
            &source_path,
            &install_dir,
            &node,
            cmd.dev_mode,
        );
        if let Some(tmp) = spooled {
            let _ = std::fs::remove_file(&tmp);
        }
        // ADR-073: instance id is mandatory and UUID-validated at
        // the command gate — no agent_id fallback for the key.
        let key = cmd.instance_id.clone();
        let upgraded_info = node.installed_get(&key);
        (result, upgraded_info)
    };

    match result {
        Ok(()) => {
            // Republish retained inventory with the new version so
            // the Gateway refreshes its installed_agents entry.
            if let Some(info) = upgraded_info
                && let Some(entry) = crate::middleware::domain::package::build_installed_info(&info)
            {
                let installed_topic =
                    node_agent_installed_topic(&reply.node_id, &info.instance_id);
                let _ = dispatcher::publish_installed_info(installed_topic, entry).await;
            }
            reply.msg("ok", format!("upgraded '{}'", cmd.agent_id))
        }
        Err(e) => reply.msg("error", format!("upgrade '{}' failed: {}", cmd.agent_id, e)),
    }
}

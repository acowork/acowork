use acowork_core::mqtt_proto::{NodePublishBuild, NodePublishPrepare};

use acowork_core::mqtt_proto::NodeEvent;

use super::reply::Reply;
use crate::model::config::NodeConfig;
use crate::state::SharedNodeState;

pub(super) async fn prepare(
    reply: &Reply,
    state: &SharedNodeState,
    cmd: &NodePublishPrepare,
) -> NodeEvent {
    let node = std::sync::Arc::clone(state);
    match crate::middleware::domain::package::publish::prepare_publish(
        &cmd.instance_id,
        cmd.clean,
        &node,
    ) {
        Ok(result) => {
            let json = serde_json::to_string(&result).unwrap_or_else(|e| {
                format!(r#"{{"error":"{}"}}"#, e)
            });
            reply.json(
                "ok",
                format!("publish prepare '{}' complete", cmd.instance_id),
                json,
            )
        }
        Err(e) => {
            reply.msg(
                "error",
                format!("publish prepare '{}' failed: {}", cmd.instance_id, e),
            )
        }
    }
}

pub(super) async fn build(
    reply: &Reply,
    state: &SharedNodeState,
    config: &NodeConfig,
    cmd: &NodePublishBuild,
) -> NodeEvent {
    let output_dir = if cmd.output_dir.is_empty() {
        config.packages_dir()
    } else {
        std::path::PathBuf::from(&cmd.output_dir)
    };
    let key_dir = if cmd.key_dir.is_empty() {
        None
    } else {
        Some(std::path::Path::new(&cmd.key_dir))
    };
    let node = std::sync::Arc::clone(state);
    match crate::middleware::domain::package::publish::build_package(
        &cmd.instance_id,
        &cmd.agent_id,
        &output_dir,
        cmd.sign,
        key_dir,
        &node,
    ) {
        Ok(result) => {
            let json = serde_json::to_string(&result).unwrap_or_default();
            reply.json("ok", format!("built '{}'", result.output_path), json)
        }
        Err(e) => {
            reply.msg("error", format!("publish build '{}' failed: {}", cmd.instance_id, e))
        }
    }
}

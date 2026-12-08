use acowork_core::mqtt_proto::NodeSkillsImport;

use acowork_core::mqtt_proto::NodeEvent;

use super::reply::Reply;
use crate::state::SharedNodeState;

pub(super) async fn handle(
    reply: &Reply,
    state: &SharedNodeState,
    cmd: &NodeSkillsImport,
) -> NodeEvent {
    // ADR-073: instance id is mandatory and UUID-validated at the
    // command gate — the agent id is display/package identity only.
    let key = cmd.instance_id.clone();
    let skills_dir = {
        let node = std::sync::Arc::clone(state);
        match node.installed_get(&key) {
            Some(info) => crate::middleware::domain::package::skills::agent_skills_dir(&info.install_path),
            None => {
                return reply.msg(
                    "error",
                    format!("skills_import '{}': agent not installed", key),
                );
            }
        }
    };
    match crate::middleware::domain::package::skills::install_skill_package(
        std::path::Path::new(&cmd.zip_path),
        &skills_dir,
    ) {
        Ok(name) => reply.msg("ok", format!("skill '{}' imported", name)),
        Err(e) => {
            reply.msg("error", format!("skills_import '{}' failed: {}", key, e))
        }
    }
}

//! `self_update` — replace this node's core binaries with a published release
//! bundle (RELEASING.md §4).
//!
//! The Gateway triggers this when an operator upgrades a node from the panel.
//! The node verifies the bundle's signature against the release key before
//! anything is unpacked, and keeps running the old image: the restart that
//! makes the new build live belongs to whoever owns this process (the service
//! unit, or the operator).

use acowork_core::mqtt_proto::{NodeEvent, NodeSelfUpdate};

use super::reply::Reply;

pub(super) async fn handle(reply: &Reply, cmd: &NodeSelfUpdate) -> NodeEvent {
    match crate::middleware::domain::self_update::apply_core_update(
        &cmd.version,
        (!cmd.base_url.is_empty()).then_some(cmd.base_url.as_str()),
    )
    .await
    {
        Ok(outcome) => reply.json(
            "ok",
            format!(
                "core {} installed ({} files); restart the node to run it",
                outcome.version,
                outcome.replaced.len()
            ),
            serde_json::json!({
                "version": outcome.version,
                "replaced": outcome.replaced,
            })
            .to_string(),
        ),
        Err(message) => reply.msg("error", message),
    }
}

use acowork_core::mqtt_proto::NodeInstall;
use acowork_core::AgentInstanceId;

use crate::middleware::domain::install_exec;

use acowork_core::mqtt_proto::NodeEvent;

use super::reply::Reply;
use crate::state::SharedNodeState;

pub(super) async fn handle(
    reply: &Reply,
    state: &SharedNodeState,
    cmd: &NodeInstall,
) -> NodeEvent {
    // ADR-073 install atomicity: this handler only validates the
    // request shape and hands it to the node's single install
    // slot (Android `PackageManagerService` model). The gate's
    // worker performs the install — serialized across every
    // caller — and publishes the retained inventory entry.
    //
    // Source resolution: a Gateway-hosted download URL
    // (ADR-055 §3.2, asynchronous) or a node-local spooled path
    // (Phase 2b single-machine). Both converge on the shared
    // `install_package` path inside the executor.
    if cmd.local_path.is_empty() && cmd.package_url.is_empty() {
        return reply.msg(
            "error",
            format!(
                "install '{}': neither package_url nor local_path provided",
                cmd.agent_id
            ),
        );
    }
    // ADR-073: the instance identity is Gateway-issued and used
    // verbatim (on-disk directory + Runtime flag), so a
    // malformed one must be refused before it can reach the
    // queue — never after.
    let instance_id = match AgentInstanceId::from_string(cmd.instance_id.clone()) {
        Ok(id) => id,
        Err(e) => {
            return reply.msg(
                "error",
                format!("install '{}': invalid instance_id: {}", cmd.agent_id, e),
            );
        }
    };
    let Some(gate) = state.read().await.install_gate() else {
        return reply.msg(
            "error",
            "install gate not started (node not connected yet)".to_string(),
        );
    };

    let source = if cmd.local_path.is_empty() {
        acowork_core::install::InstallSource::registry(&cmd.package_url)
    } else {
        acowork_core::install::InstallSource::local_file(&cmd.local_path)
    };
    // ADR-059 §6: the gateway-side operation id travels as the
    // command's `request_id`, so the queued job is correlated
    // with the operation the caller is tracking.
    let operation_id = acowork_core::operation::OperationId::from(reply.request_id.clone());
    let mut request = if cmd.ensure {
        acowork_core::install::InstallRequest::ensure(
            operation_id,
            cmd.agent_id.clone(),
            instance_id,
            source,
        )
    } else {
        acowork_core::install::InstallRequest::install(
            operation_id,
            cmd.agent_id.clone(),
            instance_id,
            source,
        )
    }
    .with_dev_mode(cmd.dev_mode);

    // Declarative requests resolve the existence precondition
    // before queueing: an instance already on this node needs no
    // queue slot at all (the gate re-checks after dequeue for
    // the instances that appear while queued).
    if cmd.ensure {
        let state = state.read().await;
        if let Some(existing) = install_exec::existing_instance_of(&state, &cmd.agent_id) {
            request = request.with_already_installed(existing);
        }
    }

    // Reply status contract (mqtt::dispatch on the Gateway):
    // `in_progress` = the job is queued on the node's single
    // install slot, `ok`/`error` = terminal. A queued install
    // must NOT answer `ok` — that would complete the caller's
    // operation before anything was installed. The terminal
    // event follows from [`install_exec::NodeInstallOutcomeSink`]
    // once the gate has processed the job.
    match gate.admit(request).await {
        acowork_core::install::AdmitOutcome::Accepted { ticket, .. } => reply.msg(
            "in_progress",
            format!(
                "install queued for '{}' (instance {})",
                ticket.agent_id, ticket.instance_id
            ),
        ),
        acowork_core::install::AdmitOutcome::Coalesced { ticket, .. } => reply.msg(
            "in_progress",
            format!(
                "install already in progress for '{}' (instance {})",
                ticket.agent_id, ticket.instance_id
            ),
        ),
        acowork_core::install::AdmitOutcome::AlreadySatisfied { instance_id } => reply.msg(
            "ok",
            format!(
                "install '{}' already satisfied by instance {}",
                cmd.agent_id, instance_id
            ),
        ),
    }
}

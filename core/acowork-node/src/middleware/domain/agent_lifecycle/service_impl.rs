//! The node's agent-lifecycle implementation (ADR-055 §6.20).
//!
//! Holds the node configuration and the shared state handle; builds a
//! command-scoped [`ProcessManager`] per call because the launch facts
//! (node id, live advertise endpoint, credential) can change between two
//! commands — a laptop that switched networks must not hand a Runtime
//! the endpoint from boot.
//!
//! Persistence belongs here, not in the caller: a mutation that changed
//! the process table is snapshotted before the answer leaves.

use async_trait::async_trait;

use super::manager::ProcessManager;
use crate::middleware::common::process_ops::check_health;
use crate::model::config::NodeConfig;
use crate::model::error::NodeError;
use crate::service::agent_lifecycle::{
    AgentLifecycleService, EnsureReport, LaunchContext, StartOutcome, StopOutcome,
};
use crate::state::SharedNodeState;

pub struct DaemonAgentLifecycle {
    config: NodeConfig,
    state: SharedNodeState,
}

impl DaemonAgentLifecycle {
    pub fn new(config: NodeConfig, state: SharedNodeState) -> Self {
        Self { config, state }
    }

    fn manager(&self, ctx: &LaunchContext) -> ProcessManager {
        let endpoints = &ctx.runtime_endpoints;
        ProcessManager::new(
            self.config.log_file_size_mb,
            self.config.log_file_count,
            // ADR-134: the tunnel bridge endpoints override the Gateway
            // address for spawned Runtimes only — node configuration keeps
            // the real Gateway endpoint (identity bucket, control plane).
            endpoints
                .mqtt_port
                .or(Some(self.config.gateway_mqtt_port)),
            endpoints
                .mqtt_host
                .clone()
                .unwrap_or_else(|| self.config.gateway_host.clone()),
            ctx.node_id.clone(),
            ctx.http_advertise_endpoint.clone(),
            ctx.node_token.clone(),
            endpoints.gateway_http_base.clone(),
        )
    }

}

#[async_trait]
impl AgentLifecycleService for DaemonAgentLifecycle {
    async fn start(
        &self,
        ctx: &LaunchContext,
        instance_id: &str,
        agent_id: &str,
        dev_mode: bool,
    ) -> Result<StartOutcome, NodeError> {
        let mgr = self.manager(ctx);
        match mgr
            .start_agent(instance_id, agent_id, &self.state, dev_mode, true)
            .await
        {
            Ok(generation) => {
                self.state.save_snapshot(&self.config.home);
                Ok(StartOutcome::Started { generation })
            }
            Err(NodeError::AgentAlreadyRunning(id)) => Ok(StartOutcome::AlreadyRunning {
                instance_id: id,
            }),
            Err(NodeError::AgentStartInFlight(id)) => Ok(StartOutcome::StartInFlight {
                instance_id: id,
            }),
            Err(e) => Err(e),
        }
    }

    async fn stop(
        &self,
        ctx: &LaunchContext,
        instance_id: &str,
        agent_id: &str,
    ) -> Result<StopOutcome, NodeError> {
        let mgr = self.manager(ctx);
        match mgr.stop_agent(instance_id, agent_id, &self.state).await {
            Ok(()) => {
                self.state.save_snapshot(&self.config.home);
                Ok(StopOutcome::Stopped)
            }
            Err(NodeError::AgentNotRunning(id)) => Ok(StopOutcome::AlreadyStopped {
                instance_id: id,
            }),
            Err(NodeError::AgentStopInFlight(id)) => Ok(StopOutcome::StopInFlight {
                instance_id: id,
            }),
            Err(e) => Err(e),
        }
    }

    async fn ensure(
        &self,
        ctx: &LaunchContext,
        instance_ids: &[String],
        dev_mode: bool,
    ) -> EnsureReport {
        let mgr = self.manager(ctx);
        let mut report = EnsureReport::default();
        for instance_id in instance_ids {
            // Cheap pre-check against the authoritative table; the real
            // gate is the single-flight start below, so a racing
            // per-instance `start` still cannot double-spawn.
            if self.state.is_running(instance_id) {
                report.already_running += 1;
                continue;
            }
            let agent_id = match self
                .state.installed_get(instance_id)
                .map(|info| info.agent_id.clone())
            {
                Some(agent_id) => agent_id,
                None => {
                    report
                        .failed
                        .push((instance_id.clone(), "not installed on this node".to_string()));
                    continue;
                }
            };
            match mgr
                .start_agent(instance_id, &agent_id, &self.state, dev_mode, true)
                .await
            {
                Ok(_generation) => report.started += 1,
                Err(NodeError::AgentAlreadyRunning(_)) | Err(NodeError::AgentStartInFlight(_)) => {
                    report.already_running += 1
                }
                Err(e) => report.failed.push((instance_id.clone(), e.to_string())),
            }
        }
        if report.started > 0 {
            self.state.save_snapshot(&self.config.home);
        }
        tracing::info!(
            requested = instance_ids.len(),
            started = report.started,
            already_running = report.already_running,
            failed = report.failed.len(),
            "ensure_agents applied against the node unit table"
        );
        report
    }

    async fn readopt_orphans(&self, ctx: &LaunchContext) -> Vec<String> {
        self.manager(ctx).readopt_orphans(&self.state).await
    }

    async fn health_check_all(&self) -> Vec<(String, bool)> {
        // ADR-073: the table is keyed by instance id, not package id.
        let slots: Vec<_> = self
            .state.running_slots()
            .into_iter()
            .map(|s| (s.instance_id.clone(), s.pid))
            .collect();
        let mut results = Vec::new();
        for (instance_id, pid) in slots {
            results.push((instance_id, check_health(pid).await));
        }
        results
    }
}
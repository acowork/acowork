//! 工作流 MCP 服务面（design 36 §6）。
//!
//! ## 为什么是**独立服务面**，不是更多 `pm_*` 工具
//!
//! 工作流工具链有 20+ 个工具，做的是**另一件事**：搭建（节点模板库、图、边、
//! 排期）与运行（开跑、看轮次、中止）。把它塞进 `pm_*` 面会有两个后果：
//!
//! 1. **权限面失控**：一个被派去执行 Run 任务的 agent，会连带拿到改画布的
//!    工具；`agent_mcp_tools.json` 按 (server, tool) 逐行授权（ADR-069 D2），
//!    同面之下"只给执行权"需要逐行勾选 30+ 行才成立。
//! 2. **协议面漂移**：两个面各写一份 JSON-RPC / 错误映射 / 分页，就会长成
//!    两套行为（一边带 `[permission]` 前缀、一边不带）。
//!
//! 所以：**协议中间件共用**（[`crate::mcp::McpFace`] + `endpoint_for`），
//! **manifest 与派发各自独立**。进程边界不变——工作流的 Run 会把实例节点
//! 物化成 PM 的 `Task` 行，claim / submit / review / 派发扫描器都在
//! `acowork-pm` 内（design 36 D1/D4），另起进程等于把同一份数据拆成两处。
//!
//! ## 工具清单
//!
//! | 前缀 | 工具 | 对应 REST（`/api/pm/*`） |
//! |------|------|--------------------------|
//! | 模板库 | `workflow_list_templates` / `get` / `create` / `update` / `delete` | `/node-templates` |
//! | 实体 | `workflow_list` / `get` / `create` / `update` / `delete` | `/workflows` |
//! | 成员 | `workflow_add_member` / `workflow_remove_member` | `/workflows/:wid/members` |
//! | 画布 | `workflow_get_definition` / `set_definition` | `/workflows/:wid/definition` |
//! | 画布 | `workflow_add_node` / `update_node` / `delete_node` | （REST 只有整图 PUT） |
//! | 画布 | `workflow_add_edge` / `delete_edge` | （同上） |
//! | 运行 | `workflow_run` / `list_runs` / `get_run` / `cancel_run` | `/workflows/:wid/run[s]` |
//!
//! 增量画布工具（`add_node` 等）没有对应的 REST 端点，因为它们是**给 AI 用
//! 的手势**：人拖一个节点就产生一次整图 PUT，AI 若只能整图替换，改一个字段
//! 就得先读回整张图再原样回写——任何一次并行调用都会互相覆盖。

pub mod manifest;
pub mod tools;

#[cfg(test)]
mod e2e_tests;

use std::sync::Arc;

use axum::Router;
use axum::routing::post;

use crate::mcp::{AgentDirectory, McpState};
use crate::store::contract::PmStore;

/// PM 进程内的 MCP 内部路径（Gateway 公开为 `/api/pm/workflow-mcp`）。
///
/// 内部路径不带 `/api` 前缀，与 `/mcp` 一致（由 `pm_proxy` 剥离前缀转发）。
pub const WORKFLOW_MCP_PATH: &str = crate::mcp::McpFace::Workflow.path();

/// 构建工作流 MCP 服务面（`Router<()>`）。
pub fn router(
    store: Arc<dyn PmStore>,
    agent_dir: Arc<dyn AgentDirectory>,
    gateway: Option<(String, Option<String>)>,
) -> Router {
    Router::new()
        .route(
            WORKFLOW_MCP_PATH,
            post(crate::mcp::workflow_jsonrpc_endpoint),
        )
        .with_state(McpState {
            store,
            agent_dir,
            gateway,
        })
}

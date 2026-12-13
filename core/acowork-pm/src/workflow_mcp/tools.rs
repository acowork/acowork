//! `workflow_*` 工具实现（工作流 MCP 服务面）。
//!
//! 与 `pm_*`（[`crate::mcp::tools`]）的关系：**协议中间件共用，业务面独立**。
//! 共用的是 `parse_args`（拒绝未知字段 → 报错里列出合法字段名）、
//! `require_actor`（写工具必须带 `X-MCP-Actor`）、`resolve_instance_me`
//! （`"me"` 哨兵 → 调用方自己的 instance id）与分页 helper；不共用的是一行
//! 业务代码——两个面各自回答不同的问题。
//!
//! ## 权限模型（人类三道门槛 + 成员默认可写画布）
//!
//! | 工具组 | 闸门 | 依据 |
//! |--------|------|------|
//! | 列表 / 详情（`list*` / `get*`） | 匿名允许 | 与 `pm_*` 只读工具一致 |
//! | 节点模板库 写 | 需身份；改/删限 `created_by` | 共享蓝图 |
//! | 画布 / `set_definition` / 非启动类 `update` | 需身份 **且** 工作流**成员** | 对齐 PM G1-c：MCP 不形同虚设 |
//! | 创建（已撤）/ 启动 / 取消 / 删 / 成员 / status·schedule | 需身份 **且** `Workflow::can_govern` | 人类门槛 |
//!
//! `can_govern` 在 MCP 侧一律传 `is_admin = false`：MCP 调用方是 agent，没有
//! 管理角色这一说（角色在 Gateway 账号体系里，ADR-084）。管理员若要改别人的
//! 工作流，走 Desktop。

use serde::Deserialize;
use serde_json::{Value, json};

use acowork_core::mcp_page::{page_limit, paginate};

use crate::error::{PmError, Result};
use crate::mcp::tools::{
    batch_lookup_agent_meta, lookup_agent_meta, parse_args, require_actor, resolve_instance_me,
};
use crate::mcp::{AgentInfo, McpState};
use crate::store::contract::PmStore;
use crate::types::{
    CreateNodeTemplate, CreateWorkflow, DefinitionEdit, MemberKind, NodeApproval, NodePatch,
    NodeTemplate, NodeTemplateId, Priority, TaskType, UpdateNodeTemplate, UpdateWorkflow, Workflow,
    WorkflowDefinition, WorkflowEdge, WorkflowId, WorkflowPeriod, WorkflowRunId, WorkflowSchedule,
    WorkflowStatus, deserialize_clearable,
};

/// 工具分发入口（由 `POST /workflow-mcp` 的 `tools/call` 调用）。
pub async fn dispatch(
    state: &McpState,
    actor: Option<&str>,
    name: &str,
    args: Value,
) -> Result<Value> {
    match name {
        // ── 节点模板库（只读）──────────────────────────────────────────
        "workflow_list_templates" => workflow_list_templates(state, args).await,
        "workflow_get_template" => workflow_get_template(state, args).await,

        // ── 节点模板库（写：库级共享，建开放，改/删限 created_by）──────
        "workflow_create_template" => {
            let a = require_actor(actor)?;
            workflow_create_template(state, a, args).await
        }
        "workflow_update_template" => {
            let a = require_actor(actor)?;
            workflow_update_template(state, a, args).await
        }
        "workflow_delete_template" => {
            let a = require_actor(actor)?;
            workflow_delete_template(state, a, args).await
        }

        // ── 工作流实体（只读）──────────────────────────────────────────
        "workflow_list" => workflow_list(state, args).await,
        "workflow_get" => workflow_get(state, args).await,

        // ── 工作流实体（写：治理闸 = owner）────────────────────────────
        "workflow_create" => {
            let a = require_actor(actor)?;
            workflow_create(state, a, args).await
        }
        "workflow_update" => {
            let a = require_actor(actor)?;
            workflow_update(state, a, args).await
        }
        "workflow_delete" => {
            let a = require_actor(actor)?;
            workflow_delete(state, a, args).await
        }
        "workflow_add_member" => {
            let a = require_actor(actor)?;
            workflow_add_member(state, a, args).await
        }
        "workflow_remove_member" => {
            let a = require_actor(actor)?;
            workflow_remove_member(state, a, args).await
        }

        // ── 画布（只读 + 写）───────────────────────────────────────────
        "workflow_get_definition" => workflow_get_definition(state, args).await,
        "workflow_set_definition" => {
            let a = require_actor(actor)?;
            workflow_set_definition(state, a, args).await
        }
        "workflow_add_node" => {
            let a = require_actor(actor)?;
            workflow_add_node(state, a, args).await
        }
        "workflow_update_node" => {
            let a = require_actor(actor)?;
            workflow_update_node(state, a, args).await
        }
        "workflow_delete_node" => {
            let a = require_actor(actor)?;
            workflow_delete_node(state, a, args).await
        }
        "workflow_add_edge" => {
            let a = require_actor(actor)?;
            workflow_add_edge(state, a, args).await
        }
        "workflow_delete_edge" => {
            let a = require_actor(actor)?;
            workflow_delete_edge(state, a, args).await
        }

        // ── 运行（只读 + 写）───────────────────────────────────────────
        "workflow_list_runs" => workflow_list_runs(state, args).await,
        "workflow_get_run" => workflow_get_run(state, args).await,
        "workflow_run" => {
            let a = require_actor(actor)?;
            workflow_run(state, a, args).await
        }
        "workflow_cancel_run" => {
            let a = require_actor(actor)?;
            workflow_cancel_run(state, a, args).await
        }

        other => Err(PmError::BadRequest(format!("unknown tool: {other}"))),
    }
}

// ── 参数结构（manifest 对账的锚点：见 `WF_MANIFEST_FIELDS`）─────────────

/// `workflow_list_templates` arguments.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ListTemplatesArgs {
    /// Case-insensitive substring over `title` / `description`.
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: usize,
}

#[cfg(test)]
impl ListTemplatesArgs {
    const FIELDS: &'static [&'static str] = &["query", "limit", "offset"];
}

/// `workflow_get_template` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetTemplateArgs {
    template_id: NodeTemplateId,
}

#[cfg(test)]
impl GetTemplateArgs {
    const FIELDS: &'static [&'static str] = &["template_id"];
}

/// `workflow_create_template` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateTemplateArgs {
    title: String,
    #[serde(default)]
    description: String,
    #[serde(rename = "type", default)]
    task_type: TaskType,
    #[serde(default)]
    priority: Priority,
    /// `"me"` resolves to the caller's own instance id.
    #[serde(default)]
    default_assignee: Option<String>,
    #[serde(default)]
    approval: NodeApproval,
    /// Due date offset in seconds from the run's materialisation instant.
    #[serde(default)]
    due_offset_sec: Option<i64>,
}

#[cfg(test)]
impl CreateTemplateArgs {
    const FIELDS: &'static [&'static str] = &[
        "title",
        "description",
        "type",
        "priority",
        "default_assignee",
        "approval",
        "due_offset_sec",
    ];
}

/// `workflow_update_template` arguments.
///
/// Clearable fields（`default_assignee` / `due_offset_sec`）三态：缺省 = 不动，
/// `null` = 清空，值 = 覆写。与 `pm_update_task` 的 `assignee` 同一约定。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateTemplateArgs {
    template_id: NodeTemplateId,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(rename = "type", default)]
    task_type: Option<TaskType>,
    #[serde(default)]
    priority: Option<Priority>,
    #[serde(default, deserialize_with = "deserialize_clearable")]
    default_assignee: Option<Option<String>>,
    #[serde(default)]
    approval: Option<NodeApproval>,
    #[serde(default, deserialize_with = "deserialize_clearable")]
    due_offset_sec: Option<Option<i64>>,
}

#[cfg(test)]
impl UpdateTemplateArgs {
    const FIELDS: &'static [&'static str] = &[
        "template_id",
        "title",
        "description",
        "type",
        "priority",
        "default_assignee",
        "approval",
        "due_offset_sec",
    ];
}

/// `workflow_delete_template` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteTemplateArgs {
    template_id: NodeTemplateId,
}

#[cfg(test)]
impl DeleteTemplateArgs {
    const FIELDS: &'static [&'static str] = &["template_id"];
}

/// `workflow_list` arguments.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct ListWorkflowsArgs {
    #[serde(default)]
    include_archived: bool,
    /// Narrow to one lifecycle status.
    #[serde(default)]
    status: Option<WorkflowStatus>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: usize,
}

#[cfg(test)]
impl ListWorkflowsArgs {
    const FIELDS: &'static [&'static str] = &["include_archived", "status", "limit", "offset"];
}

/// `workflow_get` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetWorkflowArgs {
    workflow_id: WorkflowId,
}

#[cfg(test)]
impl GetWorkflowArgs {
    const FIELDS: &'static [&'static str] = &["workflow_id"];
}

/// `workflow_create` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateWorkflowArgs {
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    schedule: Option<ScheduleInput>,
}

#[cfg(test)]
impl CreateWorkflowArgs {
    const FIELDS: &'static [&'static str] = &["title", "description", "schedule"];
}

/// `workflow_update` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateWorkflowArgs {
    workflow_id: WorkflowId,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    status: Option<WorkflowStatus>,
    /// Omit = leave; `null` = clear schedule (manual-only); object = set.
    #[serde(default, deserialize_with = "deserialize_clearable")]
    schedule: Option<Option<ScheduleInput>>,
}

#[cfg(test)]
impl UpdateWorkflowArgs {
    const FIELDS: &'static [&'static str] =
        &["workflow_id", "title", "description", "status", "schedule"];
}

/// `workflow_delete` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteWorkflowArgs {
    workflow_id: WorkflowId,
    /// Without it the store refuses while runs or tasks still exist — deleting
    /// history is a decision, not a side effect.
    #[serde(default)]
    cascade: bool,
}

#[cfg(test)]
impl DeleteWorkflowArgs {
    const FIELDS: &'static [&'static str] = &["workflow_id", "cascade"];
}

/// `workflow_add_member` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddMemberArgs {
    workflow_id: WorkflowId,
    /// Agent instance id, or `"me"` for the caller itself.
    instance_id: String,
    #[serde(default)]
    kind: MemberKind,
}

#[cfg(test)]
impl AddMemberArgs {
    const FIELDS: &'static [&'static str] = &["workflow_id", "instance_id", "kind"];
}

/// `workflow_remove_member` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveMemberArgs {
    workflow_id: WorkflowId,
    instance_id: String,
}

#[cfg(test)]
impl RemoveMemberArgs {
    const FIELDS: &'static [&'static str] = &["workflow_id", "instance_id"];
}

/// Schedule input: `start_at` + `period`. `next_run_at` is absent on purpose —
/// the scanner owns it (`WorkflowSchedule::ensure_next_run_at` seeds it), so an
/// MCP caller cannot back-date a workflow into a double run.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScheduleInput {
    start_at: chrono::DateTime<chrono::Utc>,
    period: WorkflowPeriod,
}

fn schedule_from_input(s: ScheduleInput) -> WorkflowSchedule {
    let mut schedule = WorkflowSchedule {
        start_at: s.start_at,
        period: s.period,
        next_run_at: None,
    };
    schedule.ensure_next_run_at();
    schedule
}

fn resolve_schedule_create(input: Option<ScheduleInput>) -> Option<WorkflowSchedule> {
    input.map(schedule_from_input)
}

/// Tri-state for `workflow_update`: omit / clear / set.
fn resolve_schedule_update(
    input: Option<Option<ScheduleInput>>,
) -> Option<Option<WorkflowSchedule>> {
    match input {
        None => None,
        Some(None) => Some(None),
        Some(Some(s)) => Some(Some(schedule_from_input(s))),
    }
}

/// `workflow_get_definition` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetDefinitionArgs {
    workflow_id: WorkflowId,
}

#[cfg(test)]
impl GetDefinitionArgs {
    const FIELDS: &'static [&'static str] = &["workflow_id"];
}

/// One node of a whole-graph `workflow_set_definition`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeInput {
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    template_id: Option<NodeTemplateId>,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(rename = "type", default)]
    task_type: TaskType,
    #[serde(default)]
    priority: Priority,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    approval: NodeApproval,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
}

impl NodeInput {
    fn to_node(&self, actor: &str) -> Result<crate::types::WorkflowInstanceNode> {
        let assignee = match self.assignee.as_deref() {
            None => None,
            Some(raw) => Some(resolve_instance_me(
                raw,
                Some(actor),
                "workflow_set_definition",
            )?),
        };
        Ok(crate::types::WorkflowInstanceNode {
            id: self.node_id.clone().unwrap_or_else(mint_node_id),
            template_id: self.template_id.clone(),
            x: self.x,
            y: self.y,
            title: self.title.clone(),
            description: self.description.clone(),
            task_type: self.task_type,
            priority: self.priority,
            assignee,
            approval: self.approval,
        })
    }
}

/// One edge of a whole-graph `workflow_set_definition`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EdgeInput {
    #[serde(default)]
    edge_id: Option<String>,
    from_node_id: String,
    to_node_id: String,
}

impl EdgeInput {
    fn to_edge(&self) -> WorkflowEdge {
        WorkflowEdge {
            id: self.edge_id.clone().unwrap_or_else(mint_edge_id),
            from: self.from_node_id.clone(),
            to: self.to_node_id.clone(),
        }
    }
}

/// `workflow_set_definition` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetDefinitionArgs {
    workflow_id: WorkflowId,
    #[serde(default)]
    nodes: Vec<NodeInput>,
    #[serde(default)]
    edges: Vec<EdgeInput>,
}

#[cfg(test)]
impl SetDefinitionArgs {
    const FIELDS: &'static [&'static str] = &["workflow_id", "nodes", "edges"];
}

/// `workflow_add_node` arguments.
///
/// Every body field is optional because a `template_id` supplies them; without
/// a template `title` becomes required (checked in [`AddNodeArgs::into_node`]).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddNodeArgs {
    workflow_id: WorkflowId,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    template_id: Option<NodeTemplateId>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(rename = "type", default)]
    task_type: Option<TaskType>,
    #[serde(default)]
    priority: Option<Priority>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    approval: Option<NodeApproval>,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
}

impl AddNodeArgs {
    /// Build the instance node: template copy first (design 36 D3), then the
    /// caller's explicit fields on top — what was asked beats what was copied.
    fn into_node(
        self,
        actor: &str,
        template: Option<&NodeTemplate>,
    ) -> Result<crate::types::WorkflowInstanceNode> {
        let id = self.node_id.clone().unwrap_or_else(mint_node_id);
        let (x, y) = (self.x.unwrap_or(0.0), self.y.unwrap_or(0.0));
        let mut node = match template {
            Some(t) => crate::store::rules::instance_node_from_template(t, id, x, y),
            None => {
                let Some(title) = self.title.clone() else {
                    return Err(PmError::BadRequest(
                        "workflow_add_node needs `title`, or a `template_id` to copy it from"
                            .into(),
                    ));
                };
                if title.trim().is_empty() {
                    return Err(PmError::BadRequest("title must not be empty".into()));
                }
                crate::types::WorkflowInstanceNode {
                    id,
                    template_id: None,
                    x,
                    y,
                    title,
                    description: String::new(),
                    task_type: TaskType::default(),
                    priority: Priority::default(),
                    assignee: None,
                    approval: NodeApproval::default(),
                }
            }
        };
        if let Some(title) = self.title {
            if title.trim().is_empty() {
                return Err(PmError::BadRequest("title must not be empty".into()));
            }
            node.title = title;
        }
        if let Some(description) = self.description {
            node.description = description;
        }
        if let Some(t) = self.task_type {
            node.task_type = t;
        }
        if let Some(p) = self.priority {
            node.priority = p;
        }
        if let Some(approval) = self.approval {
            node.approval = approval;
        }
        if let Some(raw) = self.assignee {
            node.assignee = Some(resolve_instance_me(&raw, Some(actor), "workflow_add_node")?);
        }
        Ok(node)
    }
}

#[cfg(test)]
impl AddNodeArgs {
    const FIELDS: &'static [&'static str] = &[
        "workflow_id",
        "node_id",
        "template_id",
        "title",
        "description",
        "type",
        "priority",
        "assignee",
        "approval",
        "x",
        "y",
    ];
}

/// `workflow_update_node` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateNodeArgs {
    workflow_id: WorkflowId,
    node_id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(rename = "type", default)]
    task_type: Option<TaskType>,
    #[serde(default)]
    priority: Option<Priority>,
    #[serde(default, deserialize_with = "deserialize_clearable")]
    assignee: Option<Option<String>>,
    #[serde(default)]
    approval: Option<NodeApproval>,
    #[serde(default, deserialize_with = "deserialize_clearable")]
    template_id: Option<Option<NodeTemplateId>>,
    #[serde(default)]
    x: Option<f64>,
    #[serde(default)]
    y: Option<f64>,
}

#[cfg(test)]
impl UpdateNodeArgs {
    const FIELDS: &'static [&'static str] = &[
        "workflow_id",
        "node_id",
        "title",
        "description",
        "type",
        "priority",
        "assignee",
        "approval",
        "template_id",
        "x",
        "y",
    ];
}

/// `workflow_delete_node` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeIdArgs {
    workflow_id: WorkflowId,
    node_id: String,
}

#[cfg(test)]
impl NodeIdArgs {
    const FIELDS: &'static [&'static str] = &["workflow_id", "node_id"];
}

/// `workflow_add_edge` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddEdgeArgs {
    workflow_id: WorkflowId,
    from_node_id: String,
    to_node_id: String,
    #[serde(default)]
    edge_id: Option<String>,
}

#[cfg(test)]
impl AddEdgeArgs {
    const FIELDS: &'static [&'static str] =
        &["workflow_id", "from_node_id", "to_node_id", "edge_id"];
}

/// `workflow_delete_edge` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EdgeIdArgs {
    workflow_id: WorkflowId,
    edge_id: String,
}

#[cfg(test)]
impl EdgeIdArgs {
    const FIELDS: &'static [&'static str] = &["workflow_id", "edge_id"];
}

/// `workflow_run` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkflowIdArgs {
    workflow_id: WorkflowId,
}

#[cfg(test)]
impl WorkflowIdArgs {
    const FIELDS: &'static [&'static str] = &["workflow_id"];
}

/// `workflow_list_runs` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListRunsArgs {
    workflow_id: WorkflowId,
    #[serde(default)]
    status: Option<crate::types::WorkflowRunStatus>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: usize,
}

#[cfg(test)]
impl ListRunsArgs {
    const FIELDS: &'static [&'static str] = &["workflow_id", "status", "limit", "offset"];
}

/// `workflow_get_run` / `workflow_cancel_run` arguments.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetRunArgs {
    workflow_id: WorkflowId,
    run_id: WorkflowRunId,
}

#[cfg(test)]
impl GetRunArgs {
    const FIELDS: &'static [&'static str] = &["workflow_id", "run_id"];
}

/// 工具 → 实现接受的**线字段名**。唯一用途：与 manifest 做集合相等断言
/// （理由见 `crate::mcp::manifest` 头部 —— 一个 LLM 在 schema 里看不到的
/// 字段，就是一个不存在的功能）。
#[cfg(test)]
pub(crate) const WF_MANIFEST_FIELDS: &[(&str, &[&str])] = &[
    // 节点模板库
    ("workflow_list_templates", ListTemplatesArgs::FIELDS),
    ("workflow_get_template", GetTemplateArgs::FIELDS),
    ("workflow_create_template", CreateTemplateArgs::FIELDS),
    ("workflow_update_template", UpdateTemplateArgs::FIELDS),
    ("workflow_delete_template", DeleteTemplateArgs::FIELDS),
    // 工作流实体
    ("workflow_list", ListWorkflowsArgs::FIELDS),
    ("workflow_get", GetWorkflowArgs::FIELDS),
    ("workflow_update", UpdateWorkflowArgs::FIELDS),
    ("workflow_delete", DeleteWorkflowArgs::FIELDS),
    ("workflow_add_member", AddMemberArgs::FIELDS),
    ("workflow_remove_member", RemoveMemberArgs::FIELDS),
    // 画布
    ("workflow_get_definition", GetDefinitionArgs::FIELDS),
    ("workflow_set_definition", SetDefinitionArgs::FIELDS),
    ("workflow_add_node", AddNodeArgs::FIELDS),
    ("workflow_update_node", UpdateNodeArgs::FIELDS),
    ("workflow_delete_node", NodeIdArgs::FIELDS),
    ("workflow_add_edge", AddEdgeArgs::FIELDS),
    ("workflow_delete_edge", EdgeIdArgs::FIELDS),
    // 运行
    ("workflow_run", WorkflowIdArgs::FIELDS),
    ("workflow_list_runs", ListRunsArgs::FIELDS),
    ("workflow_get_run", GetRunArgs::FIELDS),
    ("workflow_cancel_run", GetRunArgs::FIELDS),
];

/// 从本面**收回**的工具：handler 保留，注册撤掉。工作流的 owner 必须是人类
/// 账号（每次 run 的入口节点都要人类批准开工），所以只有人类建工作流。
/// 恢复 = 把这一行移回 [`WF_MANIFEST_FIELDS`] 并把工具条目加回 manifest；
/// 下面的测试钉住"收回"这个事实，谁偷偷注册回来就会红。
#[cfg(test)]
pub(crate) const WF_WITHDRAWN_TOOLS: &[(&str, &[&str])] =
    &[("workflow_create", CreateWorkflowArgs::FIELDS)];

// ── 投影 ──────────────────────────────────────────────────────────────────

/// 节点模板 → LLM 需要的字段。
fn node_template_to_value(t: &NodeTemplate, created_by_meta: Option<&AgentInfo>) -> Value {
    json!({
        "id": t.id,
        "title": t.title,
        "description": t.description,
        "type": t.task_type,
        "priority": t.priority,
        "default_assignee": t.default_assignee,
        "approval": t.approval,
        "due_offset_sec": t.due_offset_sec,
        "created_by": t.created_by,
        "created_by_name": created_by_meta.map(|m| &m.name),
        "created_at": t.created_at,
        "updated_at": t.updated_at,
    })
}

/// How many workflows currently point an instance node at this template.
///
/// Deleting a template does not damage the graphs (instance nodes keep their
/// copied fields, only `template_id` is cleared — design 36 §2.1), so this is
/// a blast radius the caller should see *before* the call, not a blocker.
async fn template_reference_count(store: &dyn PmStore, id: &NodeTemplateId) -> Result<usize> {
    let workflows = store.list_workflows().await?;
    Ok(workflows
        .into_iter()
        .flat_map(|w| w.definition.nodes)
        .filter(|n| n.template_id.as_ref() == Some(id))
        .count())
}

/// Assignee on a template/node: `"me"` → the caller's own instance id.
fn resolve_optional_assignee(
    assignee: Option<String>,
    actor: &str,
    tool: &str,
) -> Result<Option<String>> {
    match assignee {
        None => Ok(None),
        Some(raw) => resolve_instance_me(&raw, Some(actor), tool).map(Some),
    }
}

// ── 节点模板库（design 36 §2.1 / §5.2）──────────────────────────────────

/// `workflow_list_templates` — 跨工作流共享的节点库。
///
/// 分页 + 只回摘要：节点库是"整库"，一页 20 条，`notice` 会给出续读偏移。
async fn workflow_list_templates(state: &McpState, args: Value) -> Result<Value> {
    let a: ListTemplatesArgs = parse_args("workflow_list_templates", args)?;
    let all = state.store.list_node_templates().await?;
    let filtered: Vec<NodeTemplate> = match a.query.as_deref() {
        None => all,
        Some(q) => {
            let q = q.to_lowercase();
            all.into_iter()
                .filter(|t| {
                    t.title.to_lowercase().contains(&q) || t.description.to_lowercase().contains(&q)
                })
                .collect()
        }
    };
    let total = filtered.len();
    let limit = page_limit(a.limit);
    let page: Vec<NodeTemplate> = filtered.into_iter().skip(a.offset).take(limit).collect();
    let ids: Vec<String> = page
        .iter()
        .filter(|t| t.created_by != crate::mcp::tools::HUMAN_CREATOR)
        .map(|t| t.created_by.clone())
        .collect();
    let meta = batch_lookup_agent_meta(state.agent_dir.as_ref(), ids).await;
    let out: Vec<Value> = page
        .into_iter()
        .map(|t| node_template_to_value(&t, meta.get(&t.created_by)))
        .collect();
    Ok(paginate(
        json!({}),
        "templates",
        out,
        Some(total),
        a.offset,
        limit,
    ))
}

/// `workflow_get_template` — 单个模板 + 当前被多少张画布引用。
async fn workflow_get_template(state: &McpState, args: Value) -> Result<Value> {
    let a: GetTemplateArgs = parse_args("workflow_get_template", args)?;
    let t = state
        .store
        .get_node_template(&a.template_id)
        .await?
        .ok_or_else(|| PmError::NodeTemplateNotFound(a.template_id.to_string()))?;
    let meta = lookup_agent_meta(state.agent_dir.as_ref(), Some(&t.created_by)).await;
    let mut v = node_template_to_value(&t, meta.as_ref());
    v["referenced_by_node_count"] =
        json!(template_reference_count(state.store.as_ref(), &t.id).await?);
    Ok(v)
}

/// `workflow_create_template` — 新建节点蓝图（拖进画布时深拷贝成实例节点）。
async fn workflow_create_template(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: CreateTemplateArgs = parse_args("workflow_create_template", args)?;
    if a.title.trim().is_empty() {
        return Err(PmError::BadRequest("title must not be empty".into()));
    }
    if let Some(off) = a.due_offset_sec
        && off < 0
    {
        return Err(PmError::BadRequest(
            "due_offset_sec is measured from the run instant and cannot be negative".into(),
        ));
    }
    let input = CreateNodeTemplate {
        title: a.title,
        description: a.description,
        task_type: a.task_type,
        priority: a.priority,
        default_assignee: resolve_optional_assignee(
            a.default_assignee,
            actor,
            "workflow_create_template",
        )?,
        approval: a.approval,
        due_offset_sec: a.due_offset_sec,
    };
    let t = state.store.create_node_template(input, actor).await?;
    let meta = lookup_agent_meta(state.agent_dir.as_ref(), Some(&t.created_by)).await;
    Ok(node_template_to_value(&t, meta.as_ref()))
}

/// `workflow_update_template` — 改一个模板的字段（字段级，不整对象覆盖）。
async fn workflow_update_template(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: UpdateTemplateArgs = parse_args("workflow_update_template", args)?;
    load_owned_template(state, &a.template_id, actor, "update the template").await?;
    let default_assignee = match a.default_assignee {
        None => None,
        // Explicit `null` clears the field; the store's `TwoState` shape
        // expects `Some(None)` for that.
        Some(None) => Some(None),
        Some(Some(raw)) => Some(Some(resolve_instance_me(
            &raw,
            Some(actor),
            "workflow_update_template",
        )?)),
    };
    if a.title.is_none()
        && a.description.is_none()
        && a.task_type.is_none()
        && a.priority.is_none()
        && default_assignee.is_none()
        && a.approval.is_none()
        && a.due_offset_sec.is_none()
    {
        return Err(PmError::BadRequest(
            "workflow_update_template needs at least one field to change".into(),
        ));
    }
    let t = state
        .store
        .update_node_template(
            &a.template_id,
            UpdateNodeTemplate {
                title: a.title,
                description: a.description,
                task_type: a.task_type,
                priority: a.priority,
                default_assignee,
                approval: a.approval,
                due_offset_sec: a.due_offset_sec,
            },
        )
        .await?;
    let meta = lookup_agent_meta(state.agent_dir.as_ref(), Some(&t.created_by)).await;
    Ok(node_template_to_value(&t, meta.as_ref()))
}

/// `workflow_delete_template` — 删模板。
///
/// 画布不受损：实例节点保留自己拷贝的字段，只有 `template_id` 被清空
/// （store 内同一事务扫描各工作流）。返回值告诉调用方有多少个节点被解链，
/// 让"删了一个库条目"这件事的影响面可见，而不是静默改图。
async fn workflow_delete_template(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: DeleteTemplateArgs = parse_args("workflow_delete_template", args)?;
    load_owned_template(state, &a.template_id, actor, "delete the template").await?;
    let referenced = template_reference_count(state.store.as_ref(), &a.template_id).await?;
    state.store.delete_node_template(&a.template_id).await?;
    Ok(json!({
        "ok": true,
        "template_id": a.template_id,
        "detached_node_count": referenced,
        "deleted_by": actor,
    }))
}

/// Shared with the entity/canvas tools below.
pub(crate) fn workflow_summary(w: &Workflow, created_by_meta: Option<&AgentInfo>) -> Value {
    json!({
        "id": w.id,
        "title": w.title,
        "description": w.description,
        "status": w.status,
        "schedule": w.schedule,
        // Same derivation as projects: id-stable Doc path (`Workflows/<id>`).
        "doc_path": acowork_core::doc_layout::workflow_doc_dir(w.id.as_str()),
        "owner_id": w.owner_id,
        "created_by": w.created_by,
        "created_by_name": created_by_meta.map(|m| &m.name),
        "member_count": w.members.len(),
        "node_count": w.definition.nodes.len(),
        "edge_count": w.definition.edges.len(),
        "created_at": w.created_at,
        "updated_at": w.updated_at,
    })
}

// ── 工作流实体（design 36 §2.2 / §5.1）──────────────────────────────────

/// 人类/owner 治理闸：创建（已撤）、启动、取消、删、成员、status/schedule。
///
/// MCP 侧 `is_admin` 恒 false。REST Desktop 仍用 `require_governance`。
async fn load_governed(
    state: &McpState,
    workflow_id: &WorkflowId,
    actor: &str,
    action: &str,
) -> Result<Workflow> {
    let w = state
        .store
        .get_workflow(workflow_id)
        .await?
        .ok_or_else(|| PmError::WorkflowNotFound(workflow_id.to_string()))?;
    if !w.can_govern(actor, false) {
        return Err(PmError::Forbidden(format!(
            "only the workflow owner can {action}; workflow {workflow_id} is owned by `{}`, not by caller `{actor}`. \
             Starting, cancelling, deleting, inviting members, and changing status/schedule stay with the owner/Desktop — \
             canvas edits are open to workflow members instead",
            w.owner()
        )));
    }
    Ok(w)
}

/// 成员写闸：画布与非启动类元信息。人类建流并邀请 agent 后，成员必须能改图，
/// 否则 MCP 工具有名无权（对齐 PM G1-c）。
async fn load_member(
    state: &McpState,
    workflow_id: &WorkflowId,
    actor: &str,
    action: &str,
) -> Result<Workflow> {
    let w = state
        .store
        .get_workflow(workflow_id)
        .await?
        .ok_or_else(|| PmError::WorkflowNotFound(workflow_id.to_string()))?;
    if w.can_govern(actor, false) || w.has_member(actor) {
        return Ok(w);
    }
    Err(PmError::Forbidden(format!(
        "only a member of workflow {workflow_id} can {action}; caller `{actor}` is not on the roster. \
         Ask the workflow owner to invite you with workflow_add_member (Desktop / owner MCP)"
    )))
}

/// 模板治理闸：只有**创建者**能改/删一个共享模板。
///
/// `NodeTemplate` 是全平台共享的蓝图，不是私人对象：任何 Agent 都能建一个
/// 给自己的图用，但改别人的模板等于替别人的图改夹具——画布上的节点是拷贝
/// （design 36 D3），下一次拖入才会带上改动，所以受害者甚至不是立刻可见。
/// 所以闸门是 `created_by == actor`，不是"有 actor 就行"。
///
/// MCP 侧没有 admin 豁免（`is_admin` 恒 false，design 32 §9.3）：人类的模板由
/// 人类在 Desktop 改，Agent 想改就自己复制一份再改。
async fn load_owned_template(
    state: &McpState,
    template_id: &NodeTemplateId,
    actor: &str,
    action: &str,
) -> Result<NodeTemplate> {
    let t = state
        .store
        .get_node_template(template_id)
        .await?
        .ok_or_else(|| PmError::NodeTemplateNotFound(template_id.to_string()))?;
    if t.created_by != actor {
        return Err(PmError::Forbidden(format!(
            "only the template's creator can {action}; template {template_id} was created by `{}`, not by caller `{actor}`. Templates are shared blueprints and cannot be edited by another agent: copy it with workflow_create_template and edit your own copy instead",
            t.created_by
        )));
    }
    Ok(t)
}

/// 成员闸的 **AI 版文案**。
///
/// store 也拒同样的输入（两个面共享那条规则），但它的文案是通用事实
/// （"is not a member of workflow X"）—— 数据层不该知道 MCP 工具名，否则 REST
/// 面的人类会收到一个自己用不上的指令。这里补上「先调哪个工具」，把 store 的
/// 事实翻译成 Agent 能直接执行的一步。
fn ensure_assignee_is_member(
    workflow: &Workflow,
    node_id: &str,
    assignee: Option<&str>,
) -> Result<()> {
    let Some(assignee) = assignee else {
        return Ok(());
    };
    if workflow.has_member(assignee) {
        return Ok(());
    }
    Err(PmError::Forbidden(format!(
        "assignee `{assignee}` on node {node_id} is not a member of workflow {};          call workflow_add_member first, or leave the node unassigned",
        workflow.id
    )))
}

/// Workflow counts for one workflow: (total, submitted) over every run.
///
/// Delegates to the store's scalar query rather than filtering
/// `workflow_counts()`: the latter materialises every task row in the database,
/// and this runs on every `workflow_get` — the call an agent polls.
async fn workflow_task_counts(state: &McpState, id: &WorkflowId) -> Result<(usize, usize)> {
    state.store.workflow_task_counts(id).await
}

/// `workflow_list` — 工作流列表（摘要 + 分页）。
async fn workflow_list(state: &McpState, args: Value) -> Result<Value> {
    use crate::types::WorkflowStatus;

    let a: ListWorkflowsArgs = parse_args("workflow_list", args)?;
    let all = state.store.list_workflows().await?;
    let visible: Vec<Workflow> = all
        .into_iter()
        .filter(|w| a.include_archived || w.status != WorkflowStatus::Archived)
        .filter(|w| a.status.is_none_or(|s| w.status == s))
        .collect();
    let total = visible.len();
    let limit = page_limit(a.limit);
    let page: Vec<Workflow> = visible.into_iter().skip(a.offset).take(limit).collect();
    let ids: Vec<String> = page
        .iter()
        .filter(|w| w.created_by != crate::mcp::tools::HUMAN_CREATOR)
        .map(|w| w.created_by.clone())
        .collect();
    let meta = batch_lookup_agent_meta(state.agent_dir.as_ref(), ids).await;
    let out: Vec<Value> = page
        .iter()
        .map(|w| workflow_summary(w, meta.get(&w.created_by)))
        .collect();
    Ok(paginate(
        json!({}),
        "workflows",
        out,
        Some(total),
        a.offset,
        limit,
    ))
}

/// `workflow_get` — 元数据 + 成员 + 任务统计 + 当前轮次。
///
/// 画布**不在**这里：`workflow_get_definition` 单独读，因为一张图可能很大，
/// 而"这个工作流现在是什么状态"是每次调用都要问的问题。
async fn workflow_get(state: &McpState, args: Value) -> Result<Value> {
    let a: GetWorkflowArgs = parse_args("workflow_get", args)?;
    let w = state
        .store
        .get_workflow(&a.workflow_id)
        .await?
        .ok_or_else(|| PmError::WorkflowNotFound(a.workflow_id.to_string()))?;

    let mut ids: Vec<String> = vec![w.created_by.clone()];
    ids.extend(
        w.members
            .iter()
            .filter(|m| m.kind == MemberKind::Agent)
            .map(|m| m.instance_id.clone()),
    );
    let meta = batch_lookup_agent_meta(state.agent_dir.as_ref(), ids).await;

    let mut v = workflow_summary(&w, meta.get(&w.created_by));
    let members: Vec<Value> = w
        .members
        .iter()
        .map(|m| {
            let info = (m.kind == MemberKind::Agent)
                .then(|| meta.get(&m.instance_id))
                .flatten();
            json!({
                "instance_id": m.instance_id,
                "kind": m.kind,
                "name": info.map(|i| &i.name),
                "role": info.and_then(|i| i.role.as_ref()),
                "added_at": m.added_at,
            })
        })
        .collect();
    v["members"] = Value::Array(members);

    let (total, submitted) = workflow_task_counts(state, &w.id).await?;
    v["task_counts"] = json!({ "total": total, "submitted": submitted });

    let runs = state
        .store
        .list_workflow_runs(&w.id)
        .await
        .unwrap_or_default();
    let current = runs
        .iter()
        .find(|r| r.status == crate::types::WorkflowRunStatus::Running)
        .or_else(|| runs.first());
    v["current_run"] = match current {
        Some(r) => run_to_value(state, r).await,
        None => Value::Null,
    };
    Ok(v)
}

/// `workflow_create` — 新建工作流（创建者即 owner 兼成员）。
///
/// 创建者成为 owner 是**有意的**：agent 建出来的工作流必须由它自己治理，
/// 否则它连刚建的画布都改不了。要把所有权交给别人走 Desktop 的转让
/// （store 要求目标必须是已在成员里的人类账号，agent 无从得知 user_id）。
async fn workflow_create(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: CreateWorkflowArgs = parse_args("workflow_create", args)?;
    if a.title.trim().is_empty() {
        return Err(PmError::BadRequest("title must not be empty".into()));
    }
    let input = CreateWorkflow {
        title: a.title,
        description: a.description,
        metadata: Default::default(),
        schedule: resolve_schedule_create(a.schedule),
    };
    let w = state
        .store
        .create_workflow_as(input, actor, MemberKind::Agent)
        .await?;
    // Same group-chat provisioning as the REST create: the workflow id is the
    // group key, so an MCP-created workflow must not be the one container
    // without a chat (ADR-106).
    crate::group_chat::sync(&state.gateway, crate::group_chat::GroupChatSpec::for_workflow(&w));
    crate::workflow_docs::sync_for(&state.gateway, &w);
    let meta = lookup_agent_meta(state.agent_dir.as_ref(), Some(&w.created_by)).await;
    Ok(workflow_summary(&w, meta.as_ref()))
}

/// `workflow_update` — 改元数据 / 状态 / 排期。
///
/// 画布**不在这里**（`definition` 不暴露）：改图走 `workflow_set_definition`
/// 与增量节点/边工具，两条路径各有各的校验，不给"顺手改一行 definition"
/// 留后门。
///
/// **分层**：title / description → 成员可写；status / schedule → owner（贴近
/// 「启动」门槛：激活与排期会让扫描器自动开跑）。
async fn workflow_update(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: UpdateWorkflowArgs = parse_args("workflow_update", args)?;
    if a.title.is_none() && a.description.is_none() && a.status.is_none() && a.schedule.is_none() {
        return Err(PmError::BadRequest(
            "workflow_update needs at least one of title / description / status / schedule".into(),
        ));
    }
    let start_adjacent = a.status.is_some() || a.schedule.is_some();
    let before = if start_adjacent {
        load_governed(
            state,
            &a.workflow_id,
            actor,
            "change workflow status or schedule",
        )
        .await?
    } else {
        load_member(state, &a.workflow_id, actor, "update workflow metadata").await?
    };
    let schedule = resolve_schedule_update(a.schedule);
    let w = state
        .store
        .update_workflow(
            &a.workflow_id,
            UpdateWorkflow {
                title: a.title,
                description: a.description,
                status: a.status,
                metadata: None,
                schedule,
                definition: None,
                doc_path: None,
            },
        )
        .await?;
    if w.title != before.title {
        crate::group_chat::sync(&state.gateway, crate::group_chat::GroupChatSpec::for_workflow(&w));
        crate::workflow_docs::sync_for(&state.gateway, &w);
    }
    let meta = lookup_agent_meta(state.agent_dir.as_ref(), Some(&w.created_by)).await;
    Ok(workflow_summary(&w, meta.as_ref()))
}

/// `workflow_delete` — 删工作流（默认拒绝：还有轮次/任务时必须显式 cascade）。
async fn workflow_delete(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: DeleteWorkflowArgs = parse_args("workflow_delete", args)?;
    load_governed(state, &a.workflow_id, actor, "delete the workflow").await?;
    state
        .store
        .delete_workflow(&a.workflow_id, a.cascade)
        .await?;
    crate::group_chat::mark_deleted(&state.gateway, a.workflow_id.as_str());
    Ok(json!({ "ok": true, "workflow_id": a.workflow_id, "cascade": a.cascade }))
}

/// `workflow_add_member` — 邀请成员。
///
/// 成员名单不只是社交：写画布时任何**非成员**都会被拒绝当节点 assignee
/// （[`crate::store::rules`] 的成员校验），所以"把 agent 加进来"是给它
/// 派节点的前置条件。
async fn workflow_add_member(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: AddMemberArgs = parse_args("workflow_add_member", args)?;
    let instance_id = resolve_instance_me(&a.instance_id, Some(actor), "workflow_add_member")?;
    let current = load_governed(state, &a.workflow_id, actor, "add a member").await?;

    if a.kind == MemberKind::Agent && !state.agent_dir.agent_exists(&instance_id).await {
        return Err(PmError::BadRequest(format!(
            "agent instance `{instance_id}` is not in the agent directory; call pm_list_agents for a valid instance_id, or pass instance_id=\"me\""
        )));
    }

    let (updated, already_member) = match state
        .store
        .add_workflow_member(&a.workflow_id, &instance_id, a.kind)
        .await
    {
        Ok(w) => (w, false),
        // Idempotent: a retry after a lost response is not a failure, but the
        // distinction stays observable instead of being hidden.
        Err(PmError::MemberAlreadyExists(_)) => (current, true),
        Err(e) => return Err(e),
    };
    crate::group_chat::sync(
        &state.gateway,
        crate::group_chat::GroupChatSpec::for_workflow(&updated),
    );
    crate::workflow_docs::sync_for(&state.gateway, &updated);

    let info = if a.kind == MemberKind::Agent {
        state.agent_dir.agent_info(&instance_id).await
    } else {
        None
    };
    Ok(json!({
        "ok": true,
        "workflow_id": updated.id,
        "already_member": already_member,
        "member": {
            "instance_id": instance_id,
            "kind": a.kind,
            "name": info.as_ref().map(|i| i.name.clone()),
            "role": info.as_ref().and_then(|i| i.role.clone()),
        },
        "member_count": updated.members.len(),
    }))
}

/// `workflow_remove_member` — 移除成员。
///
/// 节点上仍指向该 instance 的 assignee **不会被静默清空**：它是画布上的一处
/// 配置，删掉等于替调用方做了决定。返回值列出这些节点，让调用方自己决定先
/// 改派工还是先移除（下一次写画布就会因"非成员"被拒）。
async fn workflow_remove_member(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: RemoveMemberArgs = parse_args("workflow_remove_member", args)?;
    let current = load_governed(state, &a.workflow_id, actor, "remove a member").await?;
    let assigned: Vec<String> = current
        .definition
        .nodes
        .iter()
        .filter(|n| n.assignee.as_deref() == Some(a.instance_id.as_str()))
        .map(|n| n.id.clone())
        .collect();
    let updated = state
        .store
        .remove_workflow_member(&a.workflow_id, &a.instance_id)
        .await?;
    crate::group_chat::sync(
        &state.gateway,
        crate::group_chat::GroupChatSpec::for_workflow(&updated),
    );
    crate::workflow_docs::sync_for(&state.gateway, &updated);
    Ok(json!({
        "ok": true,
        "workflow_id": updated.id,
        "member_count": updated.members.len(),
        "assigned_nodes": assigned,
    }))
}

// ── 画布（design 36 §5.3 / §7.3）────────────────────────────────────────

/// `workflow_get_definition` — 整图（实例节点 + 边）。
async fn workflow_get_definition(state: &McpState, args: Value) -> Result<Value> {
    let a: GetDefinitionArgs = parse_args("workflow_get_definition", args)?;
    let w = state
        .store
        .get_workflow(&a.workflow_id)
        .await?
        .ok_or_else(|| PmError::WorkflowNotFound(a.workflow_id.to_string()))?;
    Ok(definition_to_value(&w))
}

/// `workflow_set_definition` — 整图替换（REST `PUT /definition` 的语义等价）。
///
/// 用于"一次写入设计好的整张图"；改一处用增量工具更稳——整图替换要求把
/// 每个节点/边的字段完整回写，任何遗漏都是静默丢字段。
async fn workflow_set_definition(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: SetDefinitionArgs = parse_args("workflow_set_definition", args)?;
    let governed =
        load_member(state, &a.workflow_id, actor, "edit the workflow canvas").await?;

    let mut nodes = Vec::with_capacity(a.nodes.len());
    for n in &a.nodes {
        let node = n.to_node(actor)?;
        ensure_assignee_is_member(&governed, &node.id, node.assignee.as_deref())?;
        nodes.push(node);
    }
    let edges = a.edges.iter().map(|e| e.to_edge()).collect();
    let w = state
        .store
        .replace_workflow_definition(&a.workflow_id, WorkflowDefinition { nodes, edges })
        .await?;
    Ok(definition_to_value(&w))
}

/// `workflow_add_node` — 加一个实例节点（"把模板拖进画布"的手势）。
///
/// `template_id` 给了就先深拷贝模板（design 36 D3：模板本身不变），显式字段
/// 再覆盖它；没给 `template_id` 时 `title` 必填。返回新节点 id，连线用它。
async fn workflow_add_node(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: AddNodeArgs = parse_args("workflow_add_node", args)?;
    let governed =
        load_member(state, &a.workflow_id, actor, "edit the workflow canvas").await?;

    let template = match a.template_id.as_ref() {
        Some(tid) => Some(
            state
                .store
                .get_node_template(tid)
                .await?
                .ok_or_else(|| PmError::NodeTemplateNotFound(tid.to_string()))?,
        ),
        None => None,
    };
    let workflow_id = a.workflow_id.clone();
    let node = a.into_node(actor, template.as_ref())?;
    ensure_assignee_is_member(&governed, &node.id, node.assignee.as_deref())?;
    let node_id = node.id.clone();
    let w = state
        .store
        .apply_workflow_definition_edit(&workflow_id, DefinitionEdit::AddNode(node.clone()))
        .await?;
    // Echo what was persisted, not the request copy: the store may normalise a
    // field (a `template_id` that vanished between the check and the write is
    // nulled), and an echo that disagrees with the store hides exactly that.
    let stored = w.definition.nodes.iter().find(|n| n.id == node_id);
    Ok(json!({
        "ok": true,
        "workflow_id": w.id,
        "node_id": node_id,
        "node": stored.map(node_to_value),
        "node_count": w.definition.nodes.len(),
        "edge_count": w.definition.edges.len(),
    }))
}

/// `workflow_update_node` — 改一个节点（字段级，不动其它节点）。
async fn workflow_update_node(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: UpdateNodeArgs = parse_args("workflow_update_node", args)?;
    let governed =
        load_member(state, &a.workflow_id, actor, "edit the workflow canvas").await?;

    let assignee = match a.assignee {
        None => None,
        Some(None) => Some(None),
        Some(Some(raw)) => Some(Some(resolve_instance_me(
            &raw,
            Some(actor),
            "workflow_update_node",
        )?)),
    };
    // Only an explicit assignment is checked: `Some(None)` clears the field and
    // `None` leaves it alone, so neither can introduce a non-member.
    if let Some(Some(assignee)) = assignee.as_ref() {
        ensure_assignee_is_member(&governed, &a.node_id, Some(assignee))?;
    }
    // An explicitly named template must exist, exactly as in `workflow_add_node`.
    // The store *self-heals* a dangling `template_id` by nulling it (design 36
    // §5.3) — right for data written before a template was deleted, wrong as a
    // silent answer to a caller: "I set template X" and "X was cleared because
    // it never existed" must not look the same in the response.
    if let Some(Some(tid)) = a.template_id.as_ref()
        && state.store.get_node_template(tid).await?.is_none()
    {
        return Err(PmError::NodeTemplateNotFound(tid.to_string()));
    }
    let patch = NodePatch {
        title: a.title,
        description: a.description,
        task_type: a.task_type,
        priority: a.priority,
        assignee,
        approval: a.approval,
        template_id: a.template_id,
        x: a.x,
        y: a.y,
    };
    let w = state
        .store
        .apply_workflow_definition_edit(
            &a.workflow_id,
            DefinitionEdit::UpdateNode {
                node_id: a.node_id.clone(),
                patch,
            },
        )
        .await?;
    let node = w
        .definition
        .nodes
        .iter()
        .find(|n| n.id == a.node_id)
        .map(node_to_value);
    Ok(json!({
        "ok": true,
        "workflow_id": w.id,
        "node": node,
        "updated_at": w.updated_at,
    }))
}

/// `workflow_delete_node` — 删节点（连带删掉挂在它身上的边）。
async fn workflow_delete_node(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: NodeIdArgs = parse_args("workflow_delete_node", args)?;
    load_member(state, &a.workflow_id, actor, "edit the workflow canvas").await?;
    let w = state
        .store
        .apply_workflow_definition_edit(
            &a.workflow_id,
            DefinitionEdit::DeleteNode {
                node_id: a.node_id.clone(),
            },
        )
        .await?;
    Ok(json!({
        "ok": true,
        "workflow_id": w.id,
        "node_id": a.node_id,
        "node_count": w.definition.nodes.len(),
        "edge_count": w.definition.edges.len(),
    }))
}

/// `workflow_add_edge` — 连一条边（`from` 完成后解锁 `to`）。
///
/// 成环直接拒绝（`validate_workflow_definition` 的 Kahn 检查）；错误码是
/// `dependency_cycle`，调用方据此改连法，而不是原样重试。
async fn workflow_add_edge(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: AddEdgeArgs = parse_args("workflow_add_edge", args)?;
    load_member(state, &a.workflow_id, actor, "edit the workflow canvas").await?;
    let edge = WorkflowEdge {
        id: a.edge_id.clone().unwrap_or_else(mint_edge_id),
        from: a.from_node_id.clone(),
        to: a.to_node_id.clone(),
    };
    let w = state
        .store
        .apply_workflow_definition_edit(&a.workflow_id, DefinitionEdit::AddEdge(edge.clone()))
        .await?;
    Ok(json!({
        "ok": true,
        "workflow_id": w.id,
        "edge": edge,
        "edge_count": w.definition.edges.len(),
    }))
}

/// `workflow_delete_edge` — 删一条边。
async fn workflow_delete_edge(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: EdgeIdArgs = parse_args("workflow_delete_edge", args)?;
    load_member(state, &a.workflow_id, actor, "edit the workflow canvas").await?;
    let w = state
        .store
        .apply_workflow_definition_edit(
            &a.workflow_id,
            DefinitionEdit::DeleteEdge {
                edge_id: a.edge_id.clone(),
            },
        )
        .await?;
    Ok(json!({
        "ok": true,
        "workflow_id": w.id,
        "edge_id": a.edge_id,
        "edge_count": w.definition.edges.len(),
    }))
}

// ── 运行（design 36 §2.4 / §5.4）────────────────────────────────────────

/// `workflow_run` — 手动开一轮（忽略排期，仍受"无 running"约束）。
///
/// 要求 `status = active`；`draft` / `paused` 先
/// `workflow_update status="active"`。
async fn workflow_run(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: WorkflowIdArgs = parse_args("workflow_run", args)?;
    load_governed(state, &a.workflow_id, actor, "start a workflow run").await?;
    let run = state
        .store
        .spawn_workflow_run(&a.workflow_id, chrono::Utc::now())
        .await?;
    let mut v = run_to_value(state, &run).await;
    v["ok"] = json!(true);
    Ok(v)
}

/// `workflow_list_runs` — 轮次历史（新→旧，分页）。
async fn workflow_list_runs(state: &McpState, args: Value) -> Result<Value> {
    let a: ListRunsArgs = parse_args("workflow_list_runs", args)?;
    let mut runs = state.store.list_workflow_runs(&a.workflow_id).await?;
    if let Some(status) = a.status {
        runs.retain(|r| r.status == status);
    }
    let total = runs.len();
    let limit = page_limit(a.limit);
    let page: Vec<crate::types::WorkflowRun> =
        runs.into_iter().skip(a.offset).take(limit).collect();
    let mut out = Vec::with_capacity(page.len());
    for r in &page {
        out.push(run_to_value(state, r).await);
    }
    Ok(paginate(
        json!({}),
        "runs",
        out,
        Some(total),
        a.offset,
        limit,
    ))
}

/// `workflow_get_run` — 一轮的实时状态：节点→任务映射 + 每个任务的状态。
///
/// 调试入口：拿到 `task_id` 之后用 `pm_get_task` / `pm_list_activity` 看正文
/// 与提交历史——本面不重复任务详情工具，否则任务就有两处真值。
async fn workflow_get_run(state: &McpState, args: Value) -> Result<Value> {
    let a: GetRunArgs = parse_args("workflow_get_run", args)?;
    let detail = state
        .store
        .get_workflow_run(&a.workflow_id, &a.run_id)
        .await?
        .ok_or_else(|| PmError::WorkflowRunNotFound(a.run_id.to_string()))?;
    let mut v = run_to_value(state, &detail.run).await;
    let tasks: Vec<Value> = detail
        .tasks
        .iter()
        .map(|t| {
            json!({
                "node_id": t.node_id,
                "task_id": t.task_id,
                "title": t.title,
                "status": t.status,
                "assignee": t.assignee,
                "start_at": t.start_at,
            })
        })
        .collect();
    v["tasks"] = Value::Array(tasks);
    v["node_task_map"] = json!(detail.run.node_task_map);
    Ok(v)
}

/// `workflow_cancel_run` — 中止一轮：未终态任务 → `cancelled`。
async fn workflow_cancel_run(state: &McpState, actor: &str, args: Value) -> Result<Value> {
    let a: GetRunArgs = parse_args("workflow_cancel_run", args)?;
    load_governed(state, &a.workflow_id, actor, "cancel a workflow run").await?;
    let run = state
        .store
        .cancel_workflow_run(&a.workflow_id, &a.run_id)
        .await?;
    let mut v = run_to_value(state, &run).await;
    v["ok"] = json!(true);
    Ok(v)
}

// ── 输出投影 ─────────────────────────────────────────────────────────────

/// 一轮 → 摘要。`tasks_settled / task_count` 由活的 `node_task_map` 与任务
/// 状态算出：调用方不必再逐个任务查一遍才知道"跑完了没有"。
async fn run_to_value(state: &McpState, run: &crate::types::WorkflowRun) -> Value {
    let mut settled = 0usize;
    for task_id in run.node_task_map.values() {
        if let Ok(Some(t)) = state.store.get_task(task_id).await
            && matches!(
                t.status,
                crate::types::TaskStatus::Done | crate::types::TaskStatus::Cancelled
            )
        {
            settled += 1;
        }
    }
    json!({
        "id": run.id,
        "workflow_id": run.workflow_id,
        "status": run.status,
        "scheduled_for": run.scheduled_for,
        "started_at": run.started_at,
        "finished_at": run.finished_at,
        "skip_reason": run.skip_reason,
        "node_count": run.definition_snapshot.nodes.len(),
        "task_count": run.node_task_map.len(),
        "tasks_settled": settled,
        "created_at": run.created_at,
    })
}

fn definition_to_value(w: &Workflow) -> Value {
    let nodes: Vec<Value> = w.definition.nodes.iter().map(node_to_value).collect();
    json!({
        "workflow_id": w.id,
        "updated_at": w.updated_at,
        "node_count": nodes.len(),
        "edge_count": w.definition.edges.len(),
        "nodes": nodes,
        "edges": w.definition.edges,
    })
}

fn node_to_value(n: &crate::types::WorkflowInstanceNode) -> Value {
    json!({
        "id": n.id,
        "template_id": n.template_id,
        "title": n.title,
        "description": n.description,
        "type": n.task_type,
        "priority": n.priority,
        "assignee": n.assignee,
        "approval": n.approval,
        "x": n.x,
        "y": n.y,
    })
}

/// `n-` + 8 hex / `e-` + 8 hex。
///
/// 画布 id 在写路径上有格式校验（前缀 + `[a-zA-Z0-9-]` + 3–64 字符），所以
/// 服务端铸的 id 必然合法；调用方也可以自带 id（`node_id` / `edge_id`），
/// 在需要稳定标识（多轮增量调用互相对照）时用。
fn mint_node_id() -> String {
    let hex = uuid::Uuid::new_v4().simple().to_string();
    format!("n-{}", &hex[..8])
}

fn mint_edge_id() -> String {
    let hex = uuid::Uuid::new_v4().simple().to_string();
    format!("e-{}", &hex[..8])
}

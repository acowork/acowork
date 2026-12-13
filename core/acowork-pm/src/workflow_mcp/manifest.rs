//! 工作流 MCP 工具 manifest（`POST /workflow-mcp` 的 `tools/list` 响应）。
//!
//! ## 工具清单（22）
//!
//! | 组 | 工具 | 语义等价 REST（`/api/pm/*`） |
//! |----|------|-------------------------------|
//! | 模板库 | `workflow_list_templates` / `get_template` / `create_template` / `update_template` / `delete_template` | `/node-templates` |
//! | 实体 | `workflow_list` / `get` / `update` / `delete`（**无 `create`**：容器由人类创建） | `/workflows` |
//! | 成员 | `workflow_add_member` / `workflow_remove_member` | `/workflows/:wid/members` |
//! | 画布 | `workflow_get_definition` / `set_definition` | `/workflows/:wid/definition` |
//! | 画布 | `workflow_add_node` / `update_node` / `delete_node` / `add_edge` / `delete_edge` | 无（增量手势，服务端原子应用） |
//! | 运行 | `workflow_run` / `list_runs` / `get_run` / `cancel_run` | `/workflows/:wid/run`, `/runs` |
//!
//! ## 与 `pm_*` 的边界（design 36 §6）
//!
//! 本面的工具**只**碰工作流对象（模板 / 图 / 边 / 排期 / 轮次）。任务本身
//! （claim / submit / review / 正文 / 活动流）仍属 `pm` 面：Run 物化出来的
//! `Task` 是同一份数据，两处真值就会有两套状态机。`workflow_get_run` 返回的是
//! `task_id`，明细用 `pm_get_task` / `pm_list_activity` 读。
//!
//! ## Schema 与实现必须对账
//!
//! 同 `mcp/manifest.rs`：`WF_MANIFEST_FIELDS`（实现侧的线字段名表）与本文件
//! 的 `properties` 做**集合相等**断言。加字段就要同时改三处：`Args`、
//! `FIELDS`、本文件；漏一处测试就红。

/// 工作流 MCP 工具 manifest（编译时常量）。
pub const WORKFLOW_TOOL_MANIFEST: &str = r#"{
  "schema_version": "2025-06-18",
  "version": "0.1.0",
  "tools": [
    {
      "name": "workflow_list_templates",
      "description": "List node templates (blueprints — editing one never touches existing graphs). Paged ≤ 20.",
      "inputSchema": {
        "type": "object",
        "properties": {
          "query": { "type": "string", "description": "Case-insensitive substring over title / description." },
          "offset": { "type": "integer", "minimum": 0, "default": 0 },
          "limit": { "type": "integer", "minimum": 1, "maximum": 20, "default": 10 }
        }
      }
    },
    {
      "name": "workflow_get_template",
      "description": "One template + `referenced_by_node_count` — deleting detaches those nodes (they keep their fields), it does not break graphs.",
      "inputSchema": {
        "type": "object",
        "required": ["template_id"],
        "properties": {
          "template_id": { "type": "string", "pattern": "^tpl-[a-zA-Z0-9-]{1,62}$" }
        }
      }
    },
    {
      "name": "workflow_create_template",
      "description": "Create a template. `approval: human` makes materialised nodes wait for review before downstream edges release; `due_offset_sec` is an offset from the run instant, not a date.",
      "inputSchema": {
        "type": "object",
        "required": ["title"],
        "properties": {
          "title": { "type": "string", "minLength": 1, "maxLength": 200 },
          "description": { "type": "string", "maxLength": 5000 },
          "type": { "type": "string", "enum": ["task", "bug", "feature", "chore", "checkpoint", "milestone"], "default": "task" },
          "priority": { "type": "string", "enum": ["low", "normal", "high", "urgent"], "default": "normal" },
          "default_assignee": { "type": "string", "description": "instance UUID; must be a workflow member (workflow_add_member)." },
          "approval": { "type": "string", "enum": ["auto", "human"], "default": "auto" },
          "due_offset_sec": { "type": "integer", "minimum": 0, "description": "Seconds after the run instant. Negative offsets are refused." }
        }
      }
    },
    {
      "name": "workflow_update_template",
      "description": "Edit one template (creator only; affects future nodes, not existing copies). Fails when no field is given.",
      "inputSchema": {
        "type": "object",
        "required": ["template_id"],
        "properties": {
          "template_id": { "type": "string", "pattern": "^tpl-[a-zA-Z0-9-]{1,62}$" },
          "title": { "type": "string", "minLength": 1 },
          "description": { "type": "string" },
          "type": { "type": "string", "enum": ["task", "bug", "feature", "chore", "checkpoint", "milestone"] },
          "priority": { "type": "string", "enum": ["low", "normal", "high", "urgent"] },
          "default_assignee": { "type": ["string", "null"], "description": "instance_id, \"me\", or null to clear." },
          "approval": { "type": "string", "enum": ["auto", "human"] },
          "due_offset_sec": { "type": ["integer", "null"] }
        }
      }
    },
    {
      "name": "workflow_delete_template",
      "description": "Delete a template (creator only). Referencing nodes keep their fields and lose the link; reports `detached_node_count`. Not undoable — use workflow_update_template to change it.",
      "inputSchema": {
        "type": "object",
        "required": ["template_id"],
        "properties": {
          "template_id": { "type": "string", "pattern": "^tpl-[a-zA-Z0-9-]{1,62}$" }
        }
      }
    },
    {
      "name": "workflow_list",
      "description": "List workflows: id, title, status, schedule, doc_path, counts. Must be `active` to run. Paged ≤ 20.",
      "inputSchema": {
        "type": "object",
        "properties": {
          "include_archived": { "type": "boolean", "default": false },
          "status": { "type": "string", "enum": ["draft", "active", "paused", "archived"], "description": "Narrow to one lifecycle status." },
          "offset": { "type": "integer", "minimum": 0, "default": 0 },
          "limit": { "type": "integer", "minimum": 1, "maximum": 20, "default": 10 }
        }
      }
    },
    {
      "name": "workflow_get",
      "description": "Workflow metadata + members[] (the assignable set for nodes) + task_counts + current_run. Canvas NOT included — workflow_get_definition.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" }
        }
      }
    },
    {
      "name": "workflow_update",
      "description": "Change title/description/status/schedule. Status is the run switch (`active` allows runs); the canvas is not settable here. Members edit title/description; status/schedule are owner-only.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "title": { "type": "string", "minLength": 1 },
          "description": { "type": "string" },
          "status": { "type": "string", "enum": ["draft", "active", "paused", "archived"] },
          "schedule": {
            "description": "Omit = unchanged; null clears the period scanner; an object sets a schedule.",
            "anyOf": [
              { "type": "null" },
              {
                "type": "object",
                "required": ["start_at", "period"],
                "properties": {
                  "start_at": { "type": "string", "format": "date-time" },
                  "period": { "type": "string", "enum": ["once", "hourly", "daily", "weekly"] }
                }
              }
            ]
          }
        }
      }
    },
    {
      "name": "workflow_delete",
      "description": "Delete a workflow (owner). Refused while runs/tasks exist unless cascade=true — cascade erases execution history.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "cascade": { "type": "boolean", "default": false, "description": "Also delete the workflow's runs and materialised tasks." }
        }
      }
    },
    {
      "name": "workflow_add_member",
      "description": "Invite an agent/user — membership is the canvas permission boundary, invite before assigning. `\"me\"` works; idempotent. Owner only.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id", "instance_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "instance_id": { "type": "string", "description": "agent_instance_id (UUID v4) or \"me\"." },
          "kind": { "type": "string", "enum": ["agent", "user"], "default": "agent" }
        }
      }
    },
    {
      "name": "workflow_remove_member",
      "description": "Remove a member (owner). Nodes still assigned to it are listed in `assigned_nodes` — reassign before the next canvas write.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id", "instance_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "instance_id": { "type": "string" }
        }
      }
    },
    {
      "name": "workflow_get_definition",
      "description": "Read the whole canvas: nodes[] (id, template_id, title, assignee, approval, x, y) + edges[]. Call it before editing — you need the real node ids.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" }
        }
      }
    },
    {
      "name": "workflow_set_definition",
      "description": "Replace the ENTIRE canvas in one call — everything omitted is gone; prefer the incremental node/edge tools for single changes. Validated atomically: cycles, dangling edges and non-member assignees reject the whole call.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id", "nodes"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "nodes": {
            "type": "array",
            "items": {
              "type": "object",
              "required": ["title"],
              "properties": {
                "node_id": { "type": "string", "pattern": "^n-[a-zA-Z0-9-]{1,62}$" },
                "template_id": { "type": "string", "pattern": "^tpl-[a-zA-Z0-9-]{1,62}$" },
                "title": { "type": "string", "minLength": 1 },
                "description": { "type": "string" },
                "type": { "type": "string", "enum": ["task", "bug", "feature", "chore", "checkpoint", "milestone"], "default": "task" },
                "priority": { "type": "string", "enum": ["low", "normal", "high", "urgent"], "default": "normal" },
                "assignee": { "type": "string", "description": "agent_instance_id or \"me\"; must be a workflow member." },
                "approval": { "type": "string", "enum": ["auto", "human"], "default": "auto" },
                "x": { "type": "number", "default": 0 },
                "y": { "type": "number", "default": 0 }
              }
            }
          },
          "edges": {
            "type": "array",
            "items": {
              "type": "object",
              "required": ["from_node_id", "to_node_id"],
              "properties": {
                "edge_id": { "type": "string", "pattern": "^e-[a-zA-Z0-9-]{1,62}$" },
                "from_node_id": { "type": "string" },
                "to_node_id": { "type": "string" }
              }
            }
          }
        }
      }
    },
    {
      "name": "workflow_add_node",
      "description": "Add one node: from `template_id` (an independent copy) or from `title`; explicit fields override the template's. `assignee` must be a member. Returns the new `node_id`.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "node_id": { "type": "string", "pattern": "^n-[a-zA-Z0-9-]{1,62}$", "description": "Optional caller-minted id; omit to have one generated." },
          "template_id": { "type": "string", "pattern": "^tpl-[a-zA-Z0-9-]{1,62}$", "description": "Copy these fields from the shared library. Requires no title." },
          "title": { "type": "string", "minLength": 1, "description": "Required when template_id is absent." },
          "description": { "type": "string" },
          "type": { "type": "string", "enum": ["task", "bug", "feature", "chore", "checkpoint", "milestone"] },
          "priority": { "type": "string", "enum": ["low", "normal", "high", "urgent"] },
          "assignee": { "type": "string", "description": "agent_instance_id or \"me\". Must be a workflow member (workflow_add_member)." },
          "approval": { "type": "string", "enum": ["auto", "human"] },
          "x": { "type": "number" },
          "y": { "type": "number" }
        }
      }
    },
    {
      "name": "workflow_update_node",
      "description": "Change one node's fields (null clears, omit leaves alone). Fails on an unknown node id — read ids with workflow_get_definition.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id", "node_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "node_id": { "type": "string", "pattern": "^n-[a-zA-Z0-9-]{1,62}$" },
          "title": { "type": "string", "minLength": 1 },
          "description": { "type": "string" },
          "type": { "type": "string", "enum": ["task", "bug", "feature", "chore", "checkpoint", "milestone"] },
          "priority": { "type": "string", "enum": ["low", "normal", "high", "urgent"] },
          "assignee": { "type": ["string", "null"], "description": "instance_id, \"me\", or null to unassign." },
          "approval": { "type": "string", "enum": ["auto", "human"] },
          "template_id": { "type": ["string", "null"], "description": "Re-link or unlink the template." },
          "x": { "type": "number" },
          "y": { "type": "number" }
        }
      }
    },
    {
      "name": "workflow_delete_node",
      "description": "Delete one node with every incident edge. Existing runs are unaffected (they snapshot the canvas at start).",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id", "node_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "node_id": { "type": "string", "pattern": "^n-[a-zA-Z0-9-]{1,62}$" }
        }
      }
    },
    {
      "name": "workflow_add_edge",
      "description": "Connect nodes: `to` dispatches only after `from` releases it (submission for auto, approval for human). All inbound edges must release; cycles reject.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id", "from_node_id", "to_node_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "from_node_id": { "type": "string", "pattern": "^n-[a-zA-Z0-9-]{1,62}$" },
          "to_node_id": { "type": "string", "pattern": "^n-[a-zA-Z0-9-]{1,62}$" },
          "edge_id": { "type": "string", "pattern": "^e-[a-zA-Z0-9-]{1,62}$", "description": "Optional caller-minted id; omit to have one generated." }
        }
      }
    },
    {
      "name": "workflow_delete_edge",
      "description": "Delete ONE connection. The downstream node stops waiting on that upstream; if it ends up with no inbound edges at all it becomes an entry node and will start immediately on the next run.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id", "edge_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "edge_id": { "type": "string", "pattern": "^e-[a-zA-Z0-9-]{1,62}$" }
        }
      }
    },
    {
      "name": "workflow_run",
      "description": "Start a run NOW, ignoring the schedule — owner/Desktop only (human start gate). Requires `active` and no running run. Runs snapshot the canvas.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" }
        }
      }
    },
    {
      "name": "workflow_list_runs",
      "description": "Run history, newest first. `skipped` = a period tick found a run in flight — read skip_reason.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "status": { "type": "string", "enum": ["running", "succeeded", "failed", "cancelled", "skipped"] },
          "offset": { "type": "integer", "minimum": 0, "default": 0 },
          "limit": { "type": "integer", "minimum": 1, "maximum": 20, "default": 10 }
        }
      }
    },
    {
      "name": "workflow_get_run",
      "description": "One run's live state: envelope + tasks[] (node→task map). Task details: pm_get_task / pm_list_activity.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id", "run_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "run_id": { "type": "string", "pattern": "^wr-[a-zA-Z0-9-]{1,62}$" }
        }
      }
    },
    {
      "name": "workflow_cancel_run",
      "description": "Abort a run: non-terminal tasks become `cancelled`, history stays readable. Owner/Desktop only.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id", "run_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "run_id": { "type": "string", "pattern": "^wr-[a-zA-Z0-9-]{1,62}$" }
        }
      }
    }
  ]
}"#;

/// 解析 manifest 的工具数组（`tools/list` 响应的 `tools` 字段）。
pub fn manifest_tools() -> Vec<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_str(WORKFLOW_TOOL_MANIFEST)
        .expect("WORKFLOW_TOOL_MANIFEST must be valid JSON");
    v["tools"].as_array().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::Value;

    fn parsed() -> Value {
        serde_json::from_str(super::WORKFLOW_TOOL_MANIFEST).unwrap()
    }

    fn tools() -> Vec<Value> {
        parsed()["tools"].as_array().unwrap().clone()
    }

    fn props_of(tool: &str) -> BTreeSet<String> {
        tools()
            .iter()
            .find(|t| t["name"] == tool)
            .unwrap_or_else(|| panic!("manifest has no tool {tool}"))["inputSchema"]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    }

    /// 每个声明了 `limit` 的工具都必须是分页形状（同 `pm` 面的结构闸）。
    #[test]
    fn every_limited_tool_is_paginated_and_capped() {
        for tool in tools() {
            let name = tool["name"].as_str().unwrap();
            let props = tool["inputSchema"]["properties"].as_object().unwrap();
            let Some(limit) = props.get("limit") else {
                continue;
            };
            assert!(
                props.contains_key("offset"),
                "`{name}` takes a limit but cannot resume: declare `offset`"
            );
            assert_eq!(
                limit["maximum"].as_u64(),
                Some(acowork_core::mcp_page::MAX_PAGE as u64),
                "`{name}` must cap a page at MAX_PAGE in its schema"
            );
            assert_eq!(
                limit["default"].as_u64(),
                Some(acowork_core::mcp_page::DEFAULT_PAGE as u64),
                "`{name}` manifest default must stay in sync with DEFAULT_PAGE"
            );
        }
    }

    /// manifest 的 `properties` 必须与实现接受的线字段名**集合相等**。
    #[test]
    fn manifest_properties_equal_impl_fields() {
        for (tool, fields) in crate::workflow_mcp::tools::WF_MANIFEST_FIELDS {
            let declared = props_of(tool);
            let implemented: BTreeSet<String> = fields.iter().map(|f| (*f).to_string()).collect();
            assert_eq!(
                declared, implemented,
                "`{tool}`: manifest schema and implementation disagree"
            );
        }
    }

    /// 反方向：manifest 里每个工具都要在对账表里（漏登记 = schema 无护栏）。
    #[test]
    fn manifest_fields_cover_every_tool() {
        let covered: BTreeSet<&str> = crate::workflow_mcp::tools::WF_MANIFEST_FIELDS
            .iter()
            .map(|(name, _)| *name)
            .collect();
        let all = tools();
        let names: BTreeSet<&str> = all.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            covered, names,
            "WORKFLOW manifest and WF_MANIFEST_FIELDS must list the same tools"
        );
    }

    /// `type` / `priority` / `approval` 的取值集合必须与 Rust 枚举的线值一致
    /// —— 一个 schema 承诺、解析器拒绝的取值，是同一类缺陷的另一个方向。
    #[test]
    fn enum_values_match_wire_names() {
        use crate::types::{NodeApproval, Priority, TaskType};
        let wire = |v: Value| v.as_str().unwrap().to_string();

        let mut impl_types = BTreeSet::new();
        for t in [
            TaskType::Task,
            TaskType::Bug,
            TaskType::Feature,
            TaskType::Chore,
            TaskType::Checkpoint,
            TaskType::Milestone,
        ] {
            impl_types.insert(wire(serde_json::to_value(t).unwrap()));
        }
        let mut impl_priorities = BTreeSet::new();
        for p in [
            Priority::Low,
            Priority::Normal,
            Priority::High,
            Priority::Urgent,
        ] {
            impl_priorities.insert(wire(serde_json::to_value(p).unwrap()));
        }
        let mut impl_approvals = BTreeSet::new();
        for a in [NodeApproval::Auto, NodeApproval::Human] {
            impl_approvals.insert(wire(serde_json::to_value(a).unwrap()));
        }

        let enum_of = |tool: &str, field: &str| -> BTreeSet<String> {
            tools().iter().find(|t| t["name"] == tool).unwrap()["inputSchema"]["properties"][field]
                ["enum"]
                .as_array()
                .unwrap_or_else(|| panic!("{tool}.{field} has no enum"))
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };

        assert_eq!(enum_of("workflow_create_template", "type"), impl_types);
        assert_eq!(
            enum_of("workflow_create_template", "priority"),
            impl_priorities
        );
        assert_eq!(
            enum_of("workflow_create_template", "approval"),
            impl_approvals
        );
        // The node schemas must not drift from the template schemas.
        assert_eq!(enum_of("workflow_add_node", "type"), impl_types);
        assert_eq!(enum_of("workflow_add_node", "priority"), impl_priorities);
        assert_eq!(enum_of("workflow_add_node", "approval"), impl_approvals);
    }

    /// A workflow is created by a human (its owner is the approver of every
    /// run's entry node), so `workflow_create` must stay off this face.
    /// Restoring it = move the row out of `WF_WITHDRAWN_TOOLS` back into
    /// `WF_MANIFEST_FIELDS` and re-add the manifest entry.
    #[test]
    fn withdrawn_tools_are_not_advertised() {
        let served = super::manifest_tools();
        for (name, _) in crate::workflow_mcp::tools::WF_WITHDRAWN_TOOLS {
            assert!(
                !served.iter().any(|t| t["name"] == *name),
                "{name} is withdrawn from this face (containers are human-created)                  but is served again"
            );
        }
    }

    /// A bot's declared workflow tools must be a **subset** of what this face
    /// actually serves. A typo in `bots/*/manifest.toml` is invisible
    /// otherwise: the Tools panel shows the row, the agent calls it, and the
    /// face answers `method_not_found` — a failure the agent reads as "this
    /// platform has no such tool", not "the manifest has a typo".
    ///
    /// Subset, not equality: trimming a bot's grant is a legitimate policy
    /// decision (least privilege), naming a tool that does not exist is not.
    #[test]
    fn every_bot_declared_workflow_tool_exists_on_this_face() {
        let manifest_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../bots/project-manager-bot/manifest.toml");
        let raw = std::fs::read_to_string(&manifest_path).unwrap_or_else(|e| {
            panic!(
                "cannot read {}: {e} — this test guards the bot declaration                  against the served manifest, and it is only meaningful                  inside the repository",
                manifest_path.display()
            )
        });
        let parsed: toml::Value = toml::from_str(&raw).expect("bot manifest parses");
        let declared: Vec<String> = parsed["mcp_servers"]
            .as_array()
            .expect("[[mcp_servers]] is an array")
            .iter()
            .filter(|s| s.get("hosted").and_then(|h| h.as_str()) == Some("workflow"))
            .flat_map(|s| {
                s.get("tools")
                    .and_then(|t| t.as_array())
                    .cloned()
                    .unwrap_or_default()
            })
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();

        assert!(
            !declared.is_empty(),
            "the project-manager bot must declare the workflow surface — without              it no shipped bot can build a workflow through MCP"
        );
        let served: std::collections::BTreeSet<String> = super::manifest_tools()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        let unknown: Vec<&String> = declared.iter().filter(|d| !served.contains(*d)).collect();
        assert!(
            unknown.is_empty(),
            "bot declares workflow tools this face does not serve: {unknown:?}"
        );
    }
}

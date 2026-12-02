//! 工作流 MCP 工具 manifest（`POST /workflow-mcp` 的 `tools/list` 响应）。
//!
//! ## 工具清单（23）
//!
//! | 组 | 工具 | 语义等价 REST（`/api/pm/*`） |
//! |----|------|-------------------------------|
//! | 模板库 | `workflow_list_templates` / `get_template` / `create_template` / `update_template` / `delete_template` | `/node-templates` |
//! | 实体 | `workflow_list` / `get` / `create` / `update` / `delete` | `/workflows` |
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
      "description": "List the shared node-template library, one page at a time. Templates are the blueprints you drag onto a canvas: a template is NOT a node, and editing it does not touch any existing graph. Rows: id, title, description, type, priority, default_assignee, approval, due_offset_sec, created_by(+name), timestamps. Envelope: {total, offset, limit, returned, has_more, truncated?, notice?, templates[]} — a page is at most 20 rows (10 by default); `notice` names the offset to resume from.",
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
      "description": "Read one node template plus `referenced_by_node_count` — how many canvas nodes currently point at it. That number is the blast radius of `workflow_delete_template`: deleting detaches those nodes from the template (they keep their copied fields), it does not break the graphs.",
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
      "description": "Create a node template in the shared library. `type` is the task type the materialised task will get, `approval: human` makes the node wait for a human review after submission (the edge downstream only releases on approval), `approval: auto` releases on submission. `due_offset_sec` is an offset from the run instant, not a date. Returns the stored template.",
      "inputSchema": {
        "type": "object",
        "required": ["title"],
        "properties": {
          "title": { "type": "string", "minLength": 1, "maxLength": 200 },
          "description": { "type": "string", "maxLength": 5000 },
          "type": { "type": "string", "enum": ["task", "bug", "feature", "chore", "checkpoint", "milestone"], "default": "task" },
          "priority": { "type": "string", "enum": ["low", "normal", "high", "urgent"], "default": "normal" },
          "default_assignee": { "type": "string", "description": "agent_instance_id to seed nodes with, or \"me\" for yourself. A workflow still rejects a node assignee that is not one of its members, so invite the agent with workflow_add_member before/after." },
          "approval": { "type": "string", "enum": ["auto", "human"], "default": "auto" },
          "due_offset_sec": { "type": "integer", "minimum": 0, "description": "Seconds after the run instant. Negative offsets are refused." }
        }
      }
    },
    {
      "name": "workflow_update_template",
      "description": "Change fields of one template (field-level, the rest stays). Only the template's creator may edit it — a template is a shared blueprint, so to change someone else's, copy it with workflow_create_template and edit your own copy. Only affects nodes created from it afterwards — existing instance nodes are copies (design 36 D3) and are not rewritten. `default_assignee: null` clears it; omitting the field leaves it alone. Fails when no field is given.",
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
      "description": "Delete a template from the library. Only the template's creator may delete it. Canvas nodes that referenced it keep their copied fields and lose only the `template_id` link, so no graph breaks — the response reports `detached_node_count`. Cannot be undone: to change a template without breaking the link use workflow_update_template.",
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
      "description": "List workflows (peers of projects), one page at a time. Rows: id, title, status, schedule, doc_path, owner_id, member_count, node_count, edge_count, created_by(+name), timestamps. Envelope: {total, offset, limit, returned, has_more, truncated?, notice?, workflows[]}. Archived workflows are hidden unless include_archived. A workflow must be `active` before workflow_run will start it.",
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
      "description": "Workflow metadata plus `members[]` (the assignable set for canvas nodes), `task_counts` {total, submitted} across every run, and `current_run` (the running run, else the newest; null when none). The canvas is NOT included — read it with workflow_get_definition, which may be large. Use this to answer \"what state is this workflow in\" before building on it.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" }
        }
      }
    },
    {
      "name": "workflow_create",
      "description": "Create a workflow. You become its owner and first member, so you can immediately edit the canvas and run it (building someone else's workflow is not possible — the owner gate rejects it). `doc_path` is returned: the document-library directory reserved for its deliverables. Optionally set a schedule ({start_at, period} with period = once|hourly|daily|weekly). The workflow starts as `draft`: build the canvas, then `workflow_update status=\"active\"` before workflow_run.",
      "inputSchema": {
        "type": "object",
        "required": ["title"],
        "properties": {
          "title": { "type": "string", "minLength": 1, "maxLength": 200 },
          "description": { "type": "string", "maxLength": 5000 },
          "schedule": {
            "type": "object",
            "description": "Optional period. `next_run_at` is service-managed and cannot be set.",
            "required": ["start_at", "period"],
            "properties": {
              "start_at": { "type": "string", "format": "date-time", "description": "RFC3339 instant of the first run." },
              "period": { "type": "string", "enum": ["once", "hourly", "daily", "weekly"] }
            }
          }
        }
      }
    },
    {
      "name": "workflow_update",
      "description": "Change workflow metadata: title, description, status, schedule. Status is the run switch — `active` allows runs, `draft`/`paused` do not, `archived` hides it from lists. The canvas is deliberately NOT settable here: use workflow_set_definition or the incremental node/edge tools so every graph write goes through the same validation. Owner only.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id"],
        "properties": {
          "workflow_id": { "type": "string", "pattern": "^w-[a-zA-Z0-9-]{1,62}$" },
          "title": { "type": "string", "minLength": 1 },
          "description": { "type": "string" },
          "status": { "type": "string", "enum": ["draft", "active", "paused", "archived"] },
          "schedule": {
            "type": "object",
            "required": ["start_at", "period"],
            "properties": {
              "start_at": { "type": "string", "format": "date-time" },
              "period": { "type": "string", "enum": ["once", "hourly", "daily", "weekly"] }
            }
          }
        }
      }
    },
    {
      "name": "workflow_delete",
      "description": "Delete a workflow. Refused with `conflict` while runs or tasks still exist; pass cascade=true to delete them too — that erases execution history, so it is an explicit decision, not a default. Owner only.",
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
      "description": "Invite an agent (or user) into the workflow. Membership is the permission boundary for the canvas: a node assignee that is not a member is rejected, so invite before you assign. `instance_id: \"me\"` adds yourself (you cannot read your own instance id). Idempotent — `already_member: true` instead of an error. Requires the instance to exist in the agent directory (pm_list_agents lists them). Owner only.",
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
      "description": "Remove a member. Node assignees pointing at that instance are NOT silently cleared — the response lists them in `assigned_nodes` so you decide whether to reassign first; the next canvas write will refuse a non-member assignee. Owner only.",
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
      "description": "Read the whole canvas: `nodes[]` (id, template_id, title, description, type, priority, assignee, approval, x, y) and `edges[]` (id, from, to). This is the graph that a run materialises into tasks: every node becomes one task, every edge becomes a dependency (auto approval releases on submission, human approval only on approval). Call it before editing so you have the real node ids.",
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
      "description": "Replace the ENTIRE canvas in one call (use it to paste a graph you designed wholesale). Everything you omit is gone — for single changes prefer workflow_add_node / update_node / add_edge, which never touch the rest of the graph. The server validates the result: a cycle, an edge endpoint outside the graph, or a node assignee that is not a workflow member rejects the whole call and nothing is written. Omitted `node_id`/`edge_id` are minted server-side.",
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
      "description": "Add ONE canvas node. Give `template_id` to copy a library template (the copy is independent — later template edits do not reach it), or give `title` to build the node from scratch; explicit fields override whatever came from the template. `assignee` must already be a workflow member or the call is rejected. Returns the new `node_id` — use it for edges. The edit is applied atomically, so parallel add_node calls cannot lose each other.",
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
      "description": "Change fields of ONE canvas node; the other nodes and the edges are untouched. `assignee: null` clears the assignment, `template_id: null` unlinks the template (the node keeps its fields), omitting a field leaves it alone. Fails when nothing is given, and when the node id does not exist (read ids with workflow_get_definition).",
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
      "description": "Delete ONE canvas node together with every edge incident to it (a dangling edge would not be a valid graph). Returns the remaining node/edge counts. Deleting a node from a workflow that already ran does not touch that run's tasks — runs snapshot the definition at start.",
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
      "description": "Connect two nodes: `to` only becomes dispatchable after `from` releases it (on submission for an auto node, on a human approval for a `human` node). Fan-out is one `from` with several edges; merging means a node with several inbound edges, which unlocks only when ALL of them release. A cycle is rejected with `dependency_cycle` — the whole call fails and nothing is written.",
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
      "description": "Start one run NOW, ignoring the schedule. The workflow must be `active` (workflow_update status=\"active\") and must not already have a running run — both are refused with a clear error, not queued. Entry nodes (no inbound edge) become dispatchable immediately and wake their assignees through the dispatch scanner; downstream nodes are scheduled as upstream edges release. Runs snapshot the canvas, so later edits do not affect this run. Returns the run envelope; follow it with workflow_get_run.",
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
      "description": "Run history, newest first, one page at a time. Each row: id, status (running|succeeded|failed|cancelled|skipped), scheduled_for, started_at, finished_at, skip_reason, node_count, task_count, tasks_settled. Envelope: {total, offset, limit, returned, has_more, truncated?, notice?, runs[]}. `skipped` means a period tick found a run still in flight and did not start another — read skip_reason.",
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
      "description": "Live state of one run: the envelope plus `tasks[]` (node_id, task_id, title, status, assignee, start_at) and `node_task_map`. This is the debug view — which node is stuck, which task is waiting for review. Task DETAILS are not duplicated here: take a `task_id` to pm_get_task / pm_list_activity (they read the same rows).",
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
      "description": "Abort a run: every task of this run that is not yet terminal becomes `cancelled`, and the run is marked cancelled. Cancelling is closure, not deletion — the history and the tasks stay readable. Owner only.",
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

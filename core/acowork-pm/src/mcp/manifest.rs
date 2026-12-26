//! MCP 工具 manifest（JSON 格式，对应 `/mcp/tools/list` 响应）。
//!
//! ## 工具清单
//!
//! | 工具 | 用途 | 对应 REST（公开路径 `/api/pm/*`） |
//! |------|------|-----------|
//! | `pm_list_projects` | 列出项目 | `GET /api/pm/projects` |
//! | `pm_get_project` | 项目详情 | `GET /api/pm/projects/:pid` |
//! | `pm_list_workflows` | 列出工作流 | `GET /api/pm/workflows` |
//! | `pm_get_workflow` | 工作流详情 | `GET /api/pm/workflows/:wid` |
//! | `pm_list_tasks` | 列出任务 | `GET /api/pm/projects/:pid/tasks` |
//! | `pm_get_task` | 任务详情 | `GET /api/pm/tasks/:tid` |
//! | `pm_create_task` | 创建任务 | `POST /api/pm/projects/:pid/tasks` |
//! | `pm_update_task` | 更新任务 | `PATCH /api/pm/tasks/:tid` |
//! | `pm_claim_task` | 认领任务 | `POST /api/pm/tasks/:tid/claim` |
//! | `pm_submit_task` | 提交结果 | `POST /api/pm/tasks/:tid/submit` |
//! | `pm_list_agents` | list installed agent instances | Gateway `GET /api/agents` |
//! | `pm_add_project_member` | invite a member (= makes it assignable) | `POST /api/pm/projects/:pid/members` |
//! | `pm_add_activity` | append a reply to a task | `POST /api/pm/tasks/:tid/activity` |
//! | `pm_list_activity` | task activity stream | `GET /api/pm/tasks/:tid/activity` |
//!
//! ## 与 REST 的差异
//!
//! - **自动注入 actor**：从 MCP 客户端 ID（`X-MCP-Actor` header）注入 `created_by` / `assignee`
//! - **精简响应**：仅返回 LLM 需要的字段（无 metadata、空 description 字段省略）
//! - **批量友好**：所有列表接口一行最多 20 条（`acowork_core::mcp_page::MAX_PAGE`，
//!   不可上调），响应统一带 `total/offset/limit/returned/has_more`，被截断时
//!   额外带 `truncated` + `notice` —— 静默截断会被 LLM 读成"就这么多"
//! - **列表只回摘要**：正文（任务 description / 提交 result / 活动 text）只走
//!   单条读取工具，列表里出现大字段就是上下文炸弹
//!
//! ## Schema and implementation must be reconciled (the cause of defect D2)
//!
//! `pm_update_task` long accepted `type` / `depends_on` in its implementation
//! while the manifest did not declare them — a field the LLM cannot see in the
//! schema is a feature that does not exist, and the old test only spot-checked
//! 6 fields, so it passed silently. The [`tools::manifest_fields`] table now
//! asserts **set equality** between "field names the implementation accepts"
//! and the manifest properties. Add a row when adding a tool.

/// MCP 工具 manifest（编译时常量，便于 LLM 直接 prompt-include）。
///
/// JSON Schema 子集严格遵循 MCP 规范（[tools/list](https://modelcontextprotocol.io/docs/concepts/tools#tool-definition)）。
pub const PM_TOOL_MANIFEST: &str = r#"{
  "schema_version": "2025-06-18",
  "version": "0.2.0",
  "tools": [
    {
      "name": "pm_list_projects",
      "description": "List projects. Rows: id, title, status, task counts, doc_path (the project's doc-library directory). Paged ≤ 20 (default 10); `notice` gives the resume offset.",
      "inputSchema": {
        "type": "object",
        "properties": {
          "include_archived": {
            "type": "boolean",
            "description": "Include archived/completed projects (default: false)",
            "default": false
          },
          "offset": { "type": "integer", "minimum": 0, "default": 0 },
          "limit": { "type": "integer", "minimum": 1, "maximum": 20, "default": 10 }
        }
      }
    },
    {
      "name": "pm_get_project",
      "description": "Project details + member roster. `members[].instance_id` is the only valid `assignee` value — check here before assigning; invite missing agents with pm_add_project_member (owner only). `doc_path` is where deliverables go; never re-derive it from the title.",
      "inputSchema": {
        "type": "object",
        "required": ["project_id"],
        "properties": {
          "project_id": {
            "type": "string",
            "pattern": "^p-[a-zA-Z0-9-]{1,62}$"
          }
        }
      }
    },
    {
      "name": "pm_list_workflows",
      "description": "List workflows (peer of projects): id, title, status, schedule, doc_path. Read-only here — the workflow_* tools own the canvas.",
      "inputSchema": {
        "type": "object",
        "properties": {
          "include_archived": {
            "type": "boolean",
            "description": "Include archived workflows (default: false)",
            "default": false
          },
          "offset": { "type": "integer", "minimum": 0, "default": 0 },
          "limit": { "type": "integer", "minimum": 1, "maximum": 20, "default": 10 }
        }
      }
    },
    {
      "name": "pm_get_workflow",
      "description": "Workflow details: members, schedule, doc_path, current_run summary. A task carrying `workflow_id` reads its deliverable doc_path HERE, not from pm_get_project.",
      "inputSchema": {
        "type": "object",
        "required": ["workflow_id"],
        "properties": {
          "workflow_id": {
            "type": "string",
            "pattern": "^w-[a-zA-Z0-9-]{1,62}$"
          }
        }
      }
    },
    {
      "name": "pm_list_tasks",
      "description": "Task query, summaries only (full body: pm_get_task). Scope by project_id or workflow_id; with neither, at least one narrowing filter is required. `assignee` accepts \"me\". `review_status=pending` means approval-to-start backlog on a `pending` card, review backlog on a `submitted` one — combine with `status`. Filtering, sorting and grouping happen server-side: `q` is free text over title/id/description/assignee, the `statuses`/`priorities`/`task_types`/`assignees` lists are comma-separated multi-selects, `order_by`+`order` sort, `group_by` keeps a group's rows contiguous. Paged ≤ 20; `notice` gives the resume offset.",
      "inputSchema": {
        "type": "object",
        "properties": {
          "project_id": { "type": "string", "pattern": "^p-[a-zA-Z0-9-]{1,62}$" },
          "workflow_id": {
            "type": "string",
            "pattern": "^w-[a-zA-Z0-9-]{1,62}$",
            "description": "Tasks of one workflow (any run)."
          },
          "status": {
            "type": "string",
            "enum": ["pending", "in_progress", "submitted", "done", "rejected", "cancelled"]
          },
          "assignee": { "type": "string", "description": "human literal, agent instance UUID, or \"me\"." },
          "only_blocked": { "type": "boolean", "default": false },
          "review_status": {
            "type": "string",
            "enum": ["not_required", "pending", "approved", "rejected"],
            "description": "Approval gate state; \"pending\" = waiting on a human"
          },
          "type": {
            "type": "string",
            "enum": ["task", "bug", "feature", "chore", "checkpoint", "milestone"],
            "description": "Task kind filter."
          },
          "query": { "type": "string", "description": "Case-insensitive substring over the task title" },
          "parent_task_id": {
            "type": "string",
            "pattern": "^t-[a-zA-Z0-9-]{1,62}$",
            "description": "Direct children of this task; use only_roots for the roots."
          },
          "only_roots": { "type": "boolean", "default": false },
          "order_by": { "type": "string", "enum": ["created_at", "updated_at", "due_at", "priority"] },
          "q": {
            "type": "string",
            "description": "Free-text substring over title, id, description and assignee."
          },
          "statuses": { "type": "string", "description": "Comma-separated multi-select, e.g. \"pending,in_progress\"." },
          "priorities": { "type": "string", "description": "Comma-separated: low, normal, high, urgent." },
          "task_types": { "type": "string", "description": "Comma-separated: task, bug, feature, chore, checkpoint, milestone." },
          "assignees": { "type": "string", "description": "Comma-separated assignee ids; \"unassigned\" matches tasks with none." },
          "order": { "type": "string", "enum": ["asc", "desc"], "description": "Sort direction; omit to keep the key’s default." },
          "group_by": {
            "type": "string",
            "description": "Group key (same names as order_by); rows of one group stay contiguous, so a page never splits one."
          },
          "updated_since": {
            "type": "string",
            "format": "date-time",
            "description": "RFC3339: only tasks updated at/after this instant (reparent and comments do NOT bump updated_at)."
          },
          "offset": { "type": "integer", "minimum": 0, "default": 0 },
          "limit": { "type": "integer", "minimum": 1, "maximum": 20, "default": 10 }
        }
      }
    },
    {
      "name": "pm_get_task",
      "description": "Full record of one task: description, last submission, attachments, depends_on, blocked state, and the EFFECTIVE `reviewer` (read it, do not recompute).",
      "inputSchema": {
        "type": "object",
        "required": ["task_id"],
        "properties": {
          "task_id": { "type": "string", "pattern": "^t-[a-zA-Z0-9-]{1,62}$" }
        }
      }
    },
    {
      "name": "pm_create_task",
      "description": "Create a task (parent_task_id = child; depends_on = blocking edges, kind `blocks` only). Agent-created cards wait for human approval-to-start before dispatch/claim; human-created skip that queue.",
      "inputSchema": {
        "type": "object",
        "required": ["project_id", "title"],
        "properties": {
          "project_id": { "type": "string", "pattern": "^p-[a-zA-Z0-9-]{1,62}$" },
          "title": { "type": "string", "minLength": 1, "maxLength": 200 },
          "description": {
            "type": "string",
            "maxLength": 4000,
            "description": "The brief the assignee reads verbatim: what to do / how it is accepted / what must not be touched, ~10 lines; put detail in a document and cite its path."
          },
          "type": {
            "type": "string",
            "enum": ["task", "bug", "feature", "chore", "checkpoint", "milestone"],
            "default": "task"
          },
          "priority": { "type": "string", "enum": ["low", "normal", "high", "urgent"], "default": "normal" },
          "parent_task_id": { "type": "string", "pattern": "^t-[a-zA-Z0-9-]{1,62}$" },
          "assignee": {
            "type": "string",
            "description": "agent instance UUID (from pm_get_project / pm_list_agents) or \"me\" — NEVER a package id; must already be a project member."
          },
          "reviewer_id": {
            "type": "string",
            "description": "Human USER id who accepts the result; omit = container owner (almost always right)."
          },
          "due_at": {
            "type": "string",
            "format": "date-time",
            "description": "RFC3339 due timestamp."
          },
          "start_at": {
            "type": "string",
            "format": "date-time",
            "description": "RFC3339; the dispatch scanner wakes the assignee then (after approval). Omit = as soon as actionable."
          },
          "depends_on": {
            "type": "array",
            "description": "Blocking: the task is neither dispatched nor claimable until every edge releases.",
            "items": {
              "type": "object",
              "required": ["task_id"],
              "properties": {
                "task_id": { "type": "string", "pattern": "^t-[a-zA-Z0-9-]{1,62}$" },
                "kind": {
                  "type": "string",
                  "enum": ["blocks"],
                  "default": "blocks",
                  "description": "Only `blocks` (the default)."
                },
                "unblocks_on": {
                  "type": "string",
                  "enum": ["submitted", "approved"],
                  "default": "submitted",
                  "description": "`submitted` (default): upstream submission releases you. `approved`: wait for the human — required for checkpoint/bug upstreams."
                }
              }
            }
          }
        }
      }
    },
    {
      "name": "pm_update_task",
      "description": "Update task fields (only those provided). The assignee, creator and project owner may edit; others get `forbidden`. Human-only transitions MCP must not drive: →done, →rejected, done→in_progress. `invalid_state_transition` names the legal target — read it, don't retry.",
      "inputSchema": {
        "type": "object",
        "required": ["task_id"],
        "properties": {
          "task_id": { "type": "string", "pattern": "^t-[a-zA-Z0-9-]{1,62}$" },
          "title": { "type": "string", "minLength": 1, "maxLength": 200 },
          "description": {
            "type": "string",
            "maxLength": 4000,
            "description": "Editing REPLACES the acceptance criteria — log progress with pm_add_activity instead."
          },
          "type": {
            "type": "string",
            "enum": ["task", "bug", "feature", "chore", "checkpoint", "milestone"],
            "description": "checkpoint/bug only marks a human decision point on the board; every submission waits for acceptance anyway."
          },
          "status": {
            "type": "string",
            "enum": ["pending", "in_progress", "submitted", "done", "rejected", "cancelled"]
          },
          "priority": { "type": "string", "enum": ["low", "normal", "high", "urgent"] },
          "assignee": {
            "type": ["string", "null"],
            "description": "instance UUID or null to unassign; must be a project member. NOT the package id."
          },
          "reviewer_id": {
            "type": ["string", "null"],
            "description": "Human USER id or null = container-owner default."
          },
          "due_at": {
            "type": ["string", "null"],
            "format": "date-time",
            "description": "RFC3339 due timestamp, e.g. 2026-09-05T00:00:00Z. Null clears it."
          },
          "start_at": {
            "type": ["string", "null"],
            "format": "date-time",
            "description": "RFC3339 start timestamp. The PM dispatch scanner sends the wake-up intent to the assignee agent when start_at is reached (after human approval). Null clears it (未排期 = the task is never dispatched until someone schedules it)."
          },
          "depends_on": {
            "type": "array",
            "description": "Replace the blocking set; edges must resolve and must not close a cycle.",
            "items": {
              "type": "object",
              "required": ["task_id"],
              "properties": {
                "task_id": { "type": "string", "pattern": "^t-[a-zA-Z0-9-]{1,62}$" },
                "kind": {
                  "type": "string",
                  "enum": ["blocks"],
                  "default": "blocks",
                  "description": "Only `blocks` (the default)."
                },
                "unblocks_on": {
                  "type": "string",
                  "enum": ["submitted", "approved"],
                  "default": "submitted",
                  "description": "`submitted` (default): upstream submission releases you. `approved`: wait for the human — required for checkpoint/bug upstreams."
                }
              }
            }
          },
          "parent_task_id": {
            "type": ["string", "null"],
            "description": "task id re-parents, null promotes to root, omit leaves the position. Cycles rejected."
          }
        }
      }
    },
    {
      "name": "pm_claim_task",
      "description": "Claim a task (pending → in_progress). Normal flow: claim → work → pm_submit_task. Only the assignee may claim an assigned task; any project member may claim an unassigned one (it becomes yours). 409 `dependency_not_satisfied` / `review_not_approved` = prerequisites unmet — report, don't retry.",
      "inputSchema": {
        "type": "object",
        "required": ["task_id"],
        "properties": {
          "task_id": { "type": "string", "pattern": "^t-[a-zA-Z0-9-]{1,62}$" }
        }
      }
    },
    {
      "name": "pm_submit_task",
      "description": "Submit results (in_progress → submitted). Only a human accepts to `done` or rejects — nothing in MCP can approve.",
      "inputSchema": {
        "type": "object",
        "required": ["task_id", "text"],
        "properties": {
          "task_id": { "type": "string", "pattern": "^t-[a-zA-Z0-9-]{1,62}$" },
          "text": { "type": "string", "minLength": 1, "maxLength": 20000 },
          "attachment_ids": {
            "type": "array",
            "items": { "type": "string" },
            "description": "No agent upload path — omit; put what the reviewer needs in `text`."
          },
          "doc_refs": {
            "type": "array",
            "items": { "type": "string", "maxLength": 512 },
            "maxItems": 50,
            "description": "Delivered doc-library artifacts (doc ids or paths). Validated at submit; an unresolved ref fails the submission (`doc_refs_unresolved`), task stays in_progress."
          }
        }
      }
    },
    {
      "name": "pm_list_agents",
      "description": "Find instance UUIDs valid as `assignee`. With project_id: that project's assignable members; without: every installed agent (the invitable set). `online` is informational — offline agents are started on dispatch. 503 `directory_unavailable` = retry shortly, not an empty roster. Paged ≤ 20.",
      "inputSchema": {
        "type": "object",
        "properties": {
          "project_id": {
            "type": "string",
            "pattern": "^p-[a-zA-Z0-9-]{1,62}$",
            "description": "Project members (assignable). Omit = whole local directory (invitable)."
          },
          "query": {
            "type": "string",
            "description": "Substring over instance name / package_name / role / agent_id."
          },
          "offset": { "type": "integer", "minimum": 0, "default": 0 },
          "limit": { "type": "integer", "minimum": 1, "maximum": 20, "default": 10 }
        }
      }
    },
    {
      "name": "pm_add_project_member",
      "description": "Invite an agent/user into a project — this is what makes it assignable. Owner only; idempotent (`already_member: true`).",
      "inputSchema": {
        "type": "object",
        "required": ["project_id", "instance_id"],
        "properties": {
          "project_id": { "type": "string", "pattern": "^p-[a-zA-Z0-9-]{1,62}$" },
          "instance_id": {
            "type": "string",
            "description": "Agent instance UUID v4 (from pm_list_agents), or a user id when kind=user. NOT the package id."
          },
          "kind": {
            "type": "string",
            "enum": ["agent", "user"],
            "default": "agent",
            "description": "agent = must exist in the agent directory; user = a human account id, not looked up."
          }
        }
      }
    },
    {
      "name": "pm_add_activity",
      "description": "Append a note to a task's activity stream (blockers, reasons, doc links) — instead of editing `description`, which rewrites the acceptance criteria.",
      "inputSchema": {
        "type": "object",
        "required": ["task_id", "text"],
        "properties": {
          "task_id": { "type": "string", "pattern": "^t-[a-zA-Z0-9-]{1,62}$" },
          "text": {
            "type": "string",
            "minLength": 1,
            "maxLength": 2000,
            "description": "A few lines; anything longer belongs in the doc library with a link."
          }
        }
      }
    },
    {
      "name": "pm_list_activity",
      "description": "Task history (submissions/reviews/comments); pm_get_task carries only the LAST submission. Paging skips from the NEWEST; entry text cut at 500 chars.",
      "inputSchema": {
        "type": "object",
        "required": ["task_id"],
        "properties": {
          "task_id": { "type": "string", "pattern": "^t-[a-zA-Z0-9-]{1,62}$" },
          "offset": { "type": "integer", "minimum": 0, "default": 0 },
          "limit": { "type": "integer", "minimum": 1, "maximum": 20, "default": 10 }
        }
      }
    },
    {
      "name": "pm_update_project",
      "description": "Rename / re-describe / archive / complete a project (owner only). `completed` ends agent task contexts under it; `archived` = read-only. At least one field required.",
      "inputSchema": {
        "type": "object",
        "required": ["project_id"],
        "properties": {
          "project_id": { "type": "string", "pattern": "^p-[a-zA-Z0-9-]{1,62}$" },
          "title": { "type": "string", "description": "New title." },
          "description": { "type": "string", "description": "New description (replaces the old one)." },
          "status": {
            "type": "string",
            "enum": ["active", "archived", "completed"],
            "description": "active = in progress; archived = read-only, no new tasks; completed = done, ends the agents' task contexts."
          }
        }
      }
    }
  ]
}"#;

/// 解析 manifest 中的工具数组（`tools/list` 响应的 `tools` 字段）。
///
/// 每次调用解析一次（manifest 是编译时常量，解析成本可忽略）。
/// 与 `PM_TOOL_MANIFEST` 保持单一事实来源。
pub fn manifest_tools() -> Vec<serde_json::Value> {
    let v: serde_json::Value =
        serde_json::from_str(PM_TOOL_MANIFEST).expect("PM_TOOL_MANIFEST must be valid JSON");
    v["tools"].as_array().cloned().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    /// 结构闸（§9.3 的护栏）：**任何声明了 `limit` 的工具，都必须是分页形状**
    /// —— 同时声明 `offset`，且 `limit.maximum` 不超过 `MAX_PAGE`。
    ///
    /// 为什么是闸而不是注释：新加一个列表工具时，"记得写 offset、记得封顶"
    /// 靠人记必然漂移（本 bug 就是这么来的：`pm_list_tasks` 曾经能返回 100 行
    /// 全量记录）。这条断言把契约钉在 manifest 上，漏了就直接红。
    #[test]
    fn every_limited_tool_is_paginated_and_capped() {
        let v: serde_json::Value = serde_json::from_str(super::PM_TOOL_MANIFEST).unwrap();
        for tool in v["tools"].as_array().unwrap() {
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
                "`{name}` must cap a page at MAX_PAGE ({}) in its schema",
                acowork_core::mcp_page::MAX_PAGE
            );
            assert_eq!(
                limit["default"].as_u64(),
                Some(acowork_core::mcp_page::DEFAULT_PAGE as u64),
                "`{name}` manifest default must stay in sync with DEFAULT_PAGE"
            );
        }
    }

    /// Plan §7 G7: the `type` enum must be **one set across the three
    /// surfaces** (create / update / list-filter) and equal to what the
    /// implementation can actually deserialize — `TaskType`'s serde wire
    /// values. The pre-G7 state: create declared `epic` (which is not a
    /// `TaskType` variant: the call died in `parse_args`) and omitted
    /// `chore`/`milestone` (which work); list/update carried the real six.
    /// A schema that promises a value the parser refuses is the D2 defect
    /// in the other direction — declared-but-unacceptable.
    #[test]
    fn type_enum_is_one_set_across_create_update_list() {
        use crate::types::TaskType;
        let wire = |t: TaskType| -> String {
            serde_json::to_value(t).unwrap().as_str().unwrap().to_string()
        };
        let impl_values: BTreeSet<String> = [
            TaskType::Task,
            TaskType::Bug,
            TaskType::Feature,
            TaskType::Chore,
            TaskType::Checkpoint,
            TaskType::Milestone,
        ]
        .into_iter()
        .map(wire)
        .collect();

        let v: serde_json::Value = serde_json::from_str(super::PM_TOOL_MANIFEST).unwrap();
        let type_enum_of = |tool: &str| -> BTreeSet<String> {
            let t = v["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"].as_str() == Some(tool))
                .unwrap_or_else(|| panic!("tool {tool} missing from the manifest"));
            let e = t["inputSchema"]["properties"]["type"]["enum"]
                .as_array()
                .unwrap_or_else(|| panic!("{tool} declares no type enum"));
            e.iter()
                .map(|s| s.as_str().unwrap().to_string())
                .collect()
        };

        for tool in ["pm_create_task", "pm_update_task", "pm_list_tasks"] {
            let declared = type_enum_of(tool);
            assert_eq!(
                declared, impl_values,
                "{tool} type enum drifted from TaskType wire values"
            );
        }
        // The removed phantom: `epic` must not come back without a variant.
        for tool in ["pm_create_task", "pm_update_task", "pm_list_tasks"] {
            assert!(
                !type_enum_of(tool).contains("epic"),
                "{tool} declares `epic`, which TaskType cannot deserialize"
            );
        }
    }

    #[test]
    fn manifest_is_valid_json() {
        let v: serde_json::Value = serde_json::from_str(super::PM_TOOL_MANIFEST).unwrap();
        let tools = v["tools"].as_array().unwrap();
        // 15, not 16: `pm_create_project` was withdrawn from this face — only a
        // human creates a container (owner must be human). The handler stays in
        // `tools.rs`; re-adding it here is the whole restore.
        assert_eq!(tools.len(), 15);
        for t in tools {
            assert!(t["name"].is_string());
            assert!(t["inputSchema"].is_object());
        }
    }

    /// The advertised caps and the enforced caps are the same number.
    ///
    /// A schema limit nobody enforces is a permission slip, not a limit: the
    /// old `maxLength: 20000` told the PM "20k is fine" while nothing checked
    /// it, and the resulting walls of text were shipped verbatim as the
    /// assignee's wake-up message. Both sides now point at the same const.
    #[test]
    fn manifest_text_caps_match_the_enforced_limits() {
        use crate::store::rules::{BRIEF_MAX_CHARS, NOTE_MAX_CHARS};

        let v: serde_json::Value = serde_json::from_str(super::PM_TOOL_MANIFEST).unwrap();
        let tool = |name: &str| {
            v["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == name)
                .unwrap_or_else(|| panic!("tool {name} missing"))
                .clone()
        };

        for name in ["pm_create_task", "pm_update_task"] {
            assert_eq!(
                tool(name)["inputSchema"]["properties"]["description"]["maxLength"],
                BRIEF_MAX_CHARS,
                "{name}.description"
            );
        }
        assert_eq!(
            tool("pm_add_activity")["inputSchema"]["properties"]["text"]["maxLength"],
            NOTE_MAX_CHARS,
            "pm_add_activity.text"
        );
    }

    /// Regression lock for defect D2: **the field set the manifest declares
    /// must equal the field set the implementation accepts**.
    ///
    /// Both directions are asserted because both are real defects:
    /// - in the implementation, missing from the manifest → invisible to the
    ///   LLM, so the feature effectively does not exist (that is exactly how
    ///   `pm_update_task`'s `type` / `depends_on` drifted; the old spot-check
    ///   test let it through);
    /// - in the manifest, missing from the implementation → the caller sends
    ///   what the schema promises and the server drops it silently, which is
    ///   harder to diagnose than an error.
    ///
    /// See [`crate::mcp::tools::MANIFEST_FIELDS`]; a tool absent from the table
    /// is a tool left unguarded.
    #[test]
    fn manifest_properties_equal_impl_fields() {
        let parsed: serde_json::Value = serde_json::from_str(super::PM_TOOL_MANIFEST).unwrap();
        let tools = parsed["tools"].as_array().unwrap();

        for (name, fields) in crate::mcp::tools::MANIFEST_FIELDS {
            let tool = tools
                .iter()
                .find(|t| t["name"].as_str() == Some(name))
                .unwrap_or_else(|| panic!("`{name}` is implemented but missing from the manifest"));
            let declared: BTreeSet<&str> = tool["inputSchema"]["properties"]
                .as_object()
                .unwrap()
                .keys()
                .map(|k| k.as_str())
                .collect();
            let implemented: BTreeSet<&str> = fields.iter().copied().collect();
            assert_eq!(
                declared, implemented,
                "`{name}`: manifest and implementation disagree (only-in-manifest: {:?}, only-in-impl: {:?})",
                declared
                    .difference(&implemented)
                    .copied()
                    .collect::<Vec<_>>(),
                implemented
                    .difference(&declared)
                    .copied()
                    .collect::<Vec<_>>(),
            );
        }
    }

    /// **Every** tool served by `tools/list` must be on the reconciliation
    /// table. Without this assertion the table is opt-in, and opt-in is how two
    /// tools kept unguarded schemas for months: `pm_update_task` accepted
    /// `type` / `depends_on` invisibly, and `pm_submit_task` accepted
    /// `attachment_ids` invisibly (design 32 §7 D2). Adding a tool without a
    /// row now fails here instead of drifting quietly.
    #[test]
    fn manifest_fields_cover_every_tool() {
        let parsed: serde_json::Value = serde_json::from_str(super::PM_TOOL_MANIFEST).unwrap();
        let tools = parsed["tools"].as_array().unwrap();
        let covered: BTreeSet<&str> = crate::mcp::tools::MANIFEST_FIELDS
            .iter()
            .map(|(name, _)| *name)
            .collect();
        let unguarded: Vec<&str> = tools
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .filter(|name| !covered.contains(name))
            .collect();
        assert!(
            unguarded.is_empty(),
            "tools missing from MANIFEST_FIELDS (their schema is unreconciled): {unguarded:?}"
        );
        assert_eq!(
            covered.len(),
            tools.len(),
            "MANIFEST_FIELDS has {} rows for {} tools",
            covered.len(),
            tools.len()
        );
    }

    /// The table itself must not name a tool that does not exist (a typo would
    /// make the guard fail silently).
    #[test]
    fn manifest_fields_table_names_real_tools() {
        let parsed: serde_json::Value = serde_json::from_str(super::PM_TOOL_MANIFEST).unwrap();
        let names: Vec<&str> = parsed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        for (name, _) in crate::mcp::tools::MANIFEST_FIELDS {
            assert!(names.contains(name), "unknown tool in MANIFEST_FIELDS: {name}");
        }
    }

    /// A human creates containers, so `pm_create_project` must not come back
    /// without the decision behind it. Restoring it = move the row out of
    /// `WITHDRAWN_TOOLS` back into `MANIFEST_FIELDS` and re-add the manifest
    /// entry; that edit also deletes this test's subject, which is the point.
    #[test]
    fn withdrawn_tools_are_not_advertised() {
        let parsed: serde_json::Value = serde_json::from_str(super::PM_TOOL_MANIFEST).unwrap();
        for (name, _) in crate::mcp::tools::WITHDRAWN_TOOLS {
            assert!(
                !parsed["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|t| t["name"] == *name),
                "{name} is withdrawn from this face (containers are human-created)             but is advertised in the manifest again"
            );
        }
    }

    #[test]
    fn manifest_tools_matches_raw_manifest() {
        let parsed: serde_json::Value = serde_json::from_str(super::PM_TOOL_MANIFEST).unwrap();
        let raw = parsed["tools"].as_array().unwrap();
        assert_eq!(super::manifest_tools().len(), raw.len());
    }

    #[test]
    fn update_and_create_advertise_the_same_schedule_fields() {
        // The code accepts start_at / due_at on update; if the schema does
        // not advertise them, the model can never discover them (review
        // #4). Both tools must speak the same vocabulary.
        let parsed: serde_json::Value = serde_json::from_str(super::PM_TOOL_MANIFEST).unwrap();
        let props = |tool: &str| {
            parsed["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == tool)
                .unwrap()["inputSchema"]["properties"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<std::collections::BTreeSet<String>>()
        };
        let create = props("pm_create_task");
        let update = props("pm_update_task");
        // The schedule pair is the point of this test; the shared body
        // fields guard against a rename drifting one tool only.
        // (`status` is update-only by design: a fresh task starts pending.)
        for field in ["start_at", "due_at", "title", "description", "priority", "assignee"] {
            assert!(create.contains(field), "pm_create_task missing {field}");
            assert!(update.contains(field), "pm_update_task missing {field}");
        }
        assert!(!create.contains("status"));
        assert!(update.contains("status"));
    }
}

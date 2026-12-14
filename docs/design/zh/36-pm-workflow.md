# acowork-pm 工作流软件设计

> 版本：v0.1（草案）| 日期：2026-11-29
>
> 关联产品：[`docs/prd/zh/prd-pm-workflow.md`](../../prd/zh/prd-pm-workflow.md)
> 关联原型：[`docs/prototypes/pm-workflow.html`](../../prototypes/pm-workflow.html)
> 关联设计：[`21-pm-project-management.md`](./21-pm-project-management.md)、[`22-pm-desktop-ui.md`](./22-pm-desktop-ui.md)、[`32-pm-doc-mcp-tool-surface-for-agents.md`](./32-pm-doc-mcp-tool-surface-for-agents.md)
> 关联 ADR：[`ADR-064`](../../adr/zh/ADR-064-pm-standalone-process.md)、[`ADR-117`](../../adr/zh/ADR-117-pm-storage-read-path-and-sqlite-triggers.md)、[`ADR-102`](../../adr/zh/ADR-102-turnorigin-vocabulary-and-pm-dispatch-chain.md)、[`ADR-125`](../../adr/zh/ADR-125-unattended-task-chain-dependency-gate.md)
> 实现落点：[`core/acowork-pm`](../../../core/acowork-pm/) + [`apps/acowork-desktop`](../../../apps/acowork-desktop/)（`NavView` 仍为 `projects`）
>
> **一句话**：工作流是 PM 里与项目平级的容器；**节点模板**是跨工作流共享的节点库；工作流里只放**实例节点**（图上的真实节点 + 边 + 周期）。**开跑**才把实例节点物化成现有 `Task` 行，边落成 `depends_on`（审批模式映射 ADR-125 的 `unblocks_on`），派发继续走现有扫描器。

---

## 1. 目标与已决结论

### 1.1 目标

1. 在 `acowork-pm` 内实现工作流，**不**新开进程、不新开端口。
2. 定义可编辑、可周期化；每一轮 Run 有独立任务实例，可追溯。
3. 运行任务与项目任务共用状态机、claim / submit / review、附件、活动流、派发扫描器。
4. Desktop 在「项目」导航下用分段切换；主区是画布，不是看板。节点编辑复用 `TaskEditDialog`。

### 1.2 已决结论（产品评审固化）

| # | 决策 | 结论 |
|---|------|------|
| D1 | 进程边界 | **仍在 `acowork-pm`**。Gateway 反代 `/api/pm/*` 不变；多一组 REST 路径。 |
| D2 | 与项目关系 | **平级容器**，不是项目子对象。任务要么属于项目，要么属于某次工作流 Run，互斥。 |
| D3 | 三层对象（产品必有） | **① 节点模板**（跨工作流共享节点库）→ **② 实例节点**（工作流创建后图上的真实节点 + 边 + 坐标）→ **③ 运行任务**（某次 Run 物化出的 `Task` 行）。①② 不是 `tasks` 行；③ 才是。`workflow_runs` 只是轮次信封，**不**充当模板，也**不**充当实例节点。 |
| D3b | 节点库作用域 | **全局共享**（PM 库级），不挂在某个工作流下。任一工作流编辑态左侧库都读同一份；拖入某工作流时才生成该工作流自己的实例节点。 |
| D4 | 为何实例节点不是 Task | `tasks.project_id` 今日 NOT NULL + 派发扫描读全表。把未开跑的图画进 `tasks` 会迫使扫描器加过滤，且 SQLite 改 NOT NULL 要重建表。实例节点放 `workflows.props.definition`，开跑再 insert `Task`，扫描器零改过滤语义。 |
| D5 | 边如何变成闸门 | 开跑时把 DAG 边写成下游任务的 `depends_on`。自动审批 → `unblocks_on: submitted`；人类审批 → `unblocks_on: approved`。checkpoint / bug 上游仍受 ADR-125 D7 约束。 |
| D6 | 一对多 / 多对一 | 扇出 = 一个上游被多条 `depends_on` 引用。汇合 = 下游多条 `depends_on`，**全部满足才解锁（AND）**。OR / 条件分支本版不做。 |
| D7 | 周期与重叠 | 工作流级 `start_at` + `period`。上一轮未终态则 **跳过本 tick** 并记 `skip` 事件。不并行 Run。 |
| D8 | 开跑快照 | Run 按开跑时刻的定义深拷贝。之后改画布 **不影响** 进行中的 Run。 |
| D9 | 审批 | 节点配置 `approval: auto \| human`，不新增任务状态。人类审批走现有 `POST /tasks/:id/review`。 |
| D10 | UI 复用 | 图标 = `ProjectIconPicker`；成员 = `MemberManagerSection`；节点表单 = `TaskEditDialog`。定义层无 task id → 隐藏「文件上传 / 提交记录」（与新建任务相同）。 |
| D11 | MCP | 工作流侧给**完整工具链**，挂在独立的 `workflow` 服务面（§6）：模板库 / 实体 / 成员 / 画布 / 运行 共 23 个工具。`pm` 面不变。Bot 跑 Run 任务仍走 `pm_claim_task` / `pm_submit_task`。 |
| D12 | 群聊 / 文档目录 | 工作流创建时同步建群聊（与项目相同），派发仍走 ADR-102。文档库 `doc_path` 为 `Workflows/<wid>`（与磁盘附件根 `workflows/{wid}/runs/...` 分立），brief 沿用现有「没有就说 no doc_path」。 |

### 1.3 非目标（与产品一致）

BPMN、子工作流、跨工作流连边、自定义 JS 节点、OR 汇合、定义层与 Run 双向同步、Bot 编排画布。

---

## 2. 对象模型

三层产品对象 + 一轮执行信封：

| 对象 | 作用域 | 存哪 | 用户感知 |
|------|--------|------|----------|
| **NodeTemplate** | **跨工作流共享** | 独立表 `node_templates` | 左侧「节点库」 |
| **InstanceNode**（+ Edge） | **属于某一个工作流** | `workflows.props.definition` | 画布上的真实节点与连线 |
| **Task** | 属于某次 Run | `tasks` 表 | 某一轮真正可 claim/submit 的任务 |
| WorkflowRun | 某一轮 | `workflow_runs` | 历史轮次列表里的一行（信封，不是节点） |

```mermaid
flowchart TB
  Tpl[NodeTemplate 共享节点库]
  subgraph wf [某一个 Workflow]
    Node[InstanceNode 实例节点]
    Edge[GraphEdge]
    Node -->|from to| Edge
  end
  subgraph run [某一轮 WorkflowRun]
    TaskA[Task]
    TaskB[Task]
    TaskA -->|depends_on| TaskB
  end
  Tpl -->|拖入：拷贝字段生成| Node
  wf -->|到点 spawn| run
  Node -.->|按实例节点物化| TaskA
  Edge -.->|落成 depends_on| TaskB
```

### 2.1 NodeTemplate（共享节点库）

与具体工作流**无关**的业务步骤蓝图。所有工作流编辑态读同一份库。

| 字段 | 说明 |
|------|------|
| `id` | `tpl-{uuid8}` |
| `title` / `description` | 业务名与派发简报（description ≤ 4000） |
| `type` / `priority` | 与任务同枚举 |
| `default_assignee` | **可空**。模板跨工作流，不能强制某个工作流成员；拖入时若空则用户在实例上补指派 |
| `approval` | `auto` \| `human` |
| `due_offset_sec` | 相对 Run 启动的截止偏移；本版可空 |
| `created_by` / `created_at` / `updated_at` | |

不变量：

1. 删模板：所有引用它的实例节点**保留已拷贝字段**，`template_id` 置空；删除前 UI 警告「被 N 个工作流引用」。
2. 改模板：**不**级联改写已有实例节点（本版不做「同步回实例」）；新拖入才吃新默认值。
3. 治理：**建**模板对 Agent 开放（搭图必须有夹具），**改/删**限模板创建者（`created_by`，§6.2）；人类的模板由人类在 Desktop 改，Agent 想改就复制一份。

### 2.2 Workflow

与 `Project` 同构的治理面：`title` / `description` / `created_by` / `owner_id` / `members` / `metadata`（含图标）+ `can_govern` / `has_member` 同一套规则。

| 字段 | 说明 |
|------|------|
| `id` | `w-{uuid8}` |
| `status` | `draft` / `active` / `paused` / `archived`。仅 `active` 开新 Run |
| `schedule.start_at` | 第一轮（或下一轮计算锚点） |
| `schedule.period` | `once` / `hourly` / `daily` / `weekly` |
| `schedule.next_run_at` | 扫描器投影，写入 props，避免每 tick 重算 |
| `definition` | **只含实例节点 + 边**，见 §2.3；**不含**模板列表 |
| `doc_path` | 文档库路径 `Workflows/<wid>`（由 id 派生，改名不搬家）；磁盘附件仍在 `workflows/{wid}/runs/...` |

ID 前缀 `w-` 与 `p-` / `t-` / `tpl-` 并列，走现有 `define_id!`。

### 2.3 实例节点：`WorkflowDefinition`

工作流创建后，图上的**真实节点**就在这里。拖库条目 = 插入一条实例节点（深拷贝模板字段 + 坐标）；连线只连实例节点。

```jsonc
{
  // 注意：没有 templates 字段；模板在独立表
  "nodes": [
    {
      "id": "n-{uuid8}",
      "template_id": "tpl-…",        // 溯源；模板已删则置空，字段仍留在实例上
      "x": 80, "y": 140,             // 画布坐标，纯 UI
      "title": "采集昨日指标",
      "description": "...",
      "type": "chore",
      "priority": "normal",
      "assignee": "<instance_id>",    // 必须 ∈ 本工作流 members
      "approval": "auto"
    }
  ],
  "edges": [
    { "id": "e-{uuid8}", "from": "n-…", "to": "n-…" }
  ]
}
```

不变量：

1. `edges` 无环（写路径 BFS 检测，与 `validate_dependency_graph` 同思路）。
2. `from` / `to` 必须指向**本工作流**的实例节点。
3. 指派必须 ∈ 工作流 `members`（与项目 `ensure_assignee_is_member` 同构）。
4. 本版实例节点扁平：**没有** `parent_id`。
5. 改实例字段默认**不**回写共享模板（本版可不做「同步回模板」）。

### 2.4 WorkflowRun（轮次信封，不是节点）

| 字段 | 说明 |
|------|------|
| `id` | `wr-{uuid8}` |
| `workflow_id` | 所属工作流 |
| `status` | `running` / `succeeded` / `failed` / `cancelled` / `skipped` |
| `scheduled_for` | 本 tick 的墙上时间 |
| `started_at` / `finished_at` | |
| `definition_snapshot` | 开跑时该工作流 `definition`（实例节点 + 边）全文；审计 + 历史轮画布用。**不**内嵌整份共享节点库 |
| `node_task_map` | `{ "n-…": "t-…" }` 实例节点 → 本轮 Task |

终态：`succeeded` = 本轮全部任务 ∈ `{done, cancelled}`；`failed` = 存在 `rejected` 且人类选择中止，或入口任务不可达；`cancelled` = 人类中止本轮。扫描器用「非 `running`」判断上轮是否结束。

### 2.5 运行 Task（对现有 `Task` 的加法）

```rust
pub struct Task {
    pub id: TaskId,
    pub project_id: Option<ProjectId>,       // 项目任务：Some；工作流 Run：None
    pub workflow_id: Option<WorkflowId>,     // 对称
    pub run_id: Option<WorkflowRunId>,
    pub definition_node_id: Option<String>,  // "n-…"，溯源到实例节点
    // …其余字段不变（status / depends_on / unblocks_on / 派发代次…）
}
```

互斥：`(project_id, workflow_id+run_id)` 恰有一组为 Some。旧数据只有 `project_id`。

开跑物化：

1. 为每个**实例节点** `insert` 一条 `Task`：`status=pending`，`start_at=now`（入口）或 `None`（有上游的先不排期——见 D13）。
2. 每条边：下游 `depends_on` 增加 `{ task_id: 上游tid, kind: blocks, unblocks_on }`。
3. `unblocks_on`：上游实例 `approval=human` → `approved`；否则 `submitted`。上游 `type ∈ {checkpoint, bug}` 强制 `approved`（ADR-125 D7）。
4. 无入边的节点：`start_at = now`，可被现有扫描器选中。
5. 有入边的节点：`start_at = None`（未排期，扫描器不碰）。上游解锁后由 **工作流推进器** 写 `start_at=now` 并 `clear_dispatch_generation`（见 §4）。

> **D13**：不把「依赖未满足」的任务提前设 `start_at`。否则扫描器每 tick 选中再因 `dispatch_blocked` 跳过，和今日项目任务「排了期但被依赖拦住」的噪音相同。工作流推进器在边满足的那一刻才排期，扫描器只看见「到点且未阻塞」的候选。

---

## 3. 存储（ADR-117 延续）

### 3.1 Schema v2

`SCHEMA_VERSION`：1 → **2**。打开 v1 库执行一次迁移后 stamp `user_version=2`。高于 2 仍拒绝。

新表（`props` 存序列化原文 + 投影列，与 `projects` 同构）：

```sql
-- 共享节点库（跨工作流）
CREATE TABLE node_templates (
    id         TEXT PRIMARY KEY,
    title      TEXT NOT NULL,          -- 投影，便于列表/搜索
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    props      JSON NOT NULL            -- 全文：description/type/priority/…
);

CREATE TABLE workflows (
    id         TEXT PRIMARY KEY,
    status     TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    props      JSON NOT NULL            -- 含 definition.nodes/edges；不含 templates
);

CREATE TABLE workflow_runs (
    id          TEXT PRIMARY KEY,
    workflow_id TEXT NOT NULL REFERENCES workflows(id) ON DELETE CASCADE,
    status      TEXT NOT NULL,
    scheduled_for TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    props       JSON NOT NULL
);
CREATE INDEX idx_wf_runs_wf ON workflow_runs(workflow_id, scheduled_for);
```

`tasks` 重建（SQLite 不能把 `project_id` 改为可空）：

```sql
-- 新列：project_id 可空；workflow_id / run_id / definition_node_id 可空
-- CHECK (
--   (project_id IS NOT NULL AND workflow_id IS NULL AND run_id IS NULL) OR
--   (project_id IS NULL AND workflow_id IS NOT NULL AND run_id IS NOT NULL)
-- )
CREATE INDEX idx_tasks_workflow_run ON tasks(workflow_id, run_id);
```

存量行：`workflow_id` / `run_id` / `definition_node_id` 全 NULL，`project_id` 照旧。附件目录：项目任务仍在 `projects/{pid}/…`；工作流 Run 任务在 `workflows/{wid}/runs/{rid}/tasks/{tid}/`。

图标：`POST /workflows/{wid}/icon` 与项目图标同一套 handler（抽 `icon.rs` 的 pid 为 container id）。

### 3.2 迁移

`schema.rs` 增加 `migrate_v1_to_v2(conn)`：事务内建新表、重建 `tasks`、拷贝行、切名。失败回滚，不 stamp 版本。无存量工作流，不必数据回填。

---

## 4. 运行时：调度 + 推进 + 派发

三条环，都在 PM 进程内，**不**新唤醒机制（ADR-102 D5）。

```mermaid
sequenceDiagram
  participant Sch as 周期扫描器
  participant Store as pm.sqlite
  participant Adv as 边推进器
  participant Dis as 既有派发扫描器
  participant Gw as Gateway intent

  Sch->>Store: active 且 next_run_at 到 且无 running Run
  alt 上轮仍 running
    Sch->>Store: insert run status=skipped
  else
    Sch->>Store: insert run + clone tasks + depends_on
    Sch->>Store: 入口节点 start_at=now
  end
  Adv->>Store: 上游已满足 且下游 start_at IS NULL
  Adv->>Store: 下游 start_at=now, clear_dispatch_generation
  Dis->>Store: pending + assigned + start_at 到 + 依赖满足
  Dis->>Gw: TurnOrigin::PmTask
```

### 4.1 周期扫描器

与 `dispatch.rs` 并列一个 interval（可共用同一 tokio 任务里的第二个查询）。候选：`status=active` 且 `next_run_at <= now`。

- 存在 `running` Run → 插入 `skipped` Run（带原因），把 `next_run_at` 推到下一周期。
- 否则 spawn（§2.4），`next_run_at += period`；`once` 则把工作流翻成 `paused`（保留定义，不再开跑）。
- `draft` / `paused` / `archived` 不调度。

`period` 推算用工作流时区 = UTC（与现有 `start_at` 一致）；Desktop 展示本地时间。

「每个工作流至多一个 `running` Run」**是库层不变量，不是应用层检查**：schema v3 的
部分唯一索引 `idx_wf_runs_single_running`（`workflow_runs(workflow_id) WHERE status = 'running'`）
让重复的开跑在插入时被数据库拒绝，`insert_workflow_run` 把该冲突映射成同一个 `Conflict`。
原因：`spawn_workflow_run` 的「查是否有 running」与「插入」不在同一事务里，两个并发调用
（UI 双击、UI 与 MCP 同时开跑）都能读到「没有 running」——实测 40 次并发双开有 38 次成功。
扫描器的 `skipped` 分支保留，那是**业务语义**（本轮跳过并记录原因），与互斥是两件事。

### 4.2 边推进器

每 tick（可与周期扫描同频）：对本进程内 `running` 的 Run，找 `start_at IS NULL` 且 `dependency_satisfied` 全部为真的任务，写成 `start_at=now`。这是「上游提交/验收之后下游才进入派发候选」的唯一写点。

驳回级联：沿用 ADR-125 D9/D10（`rejected` + `basis_invalid` + 重 submit 再入 `pending`）。推进器看到上游重新满足会再次排期。

Run 收口：每次任务进入终态后检查 `node_task_map` 是否全部终态 → 更新 `workflow_runs.status`。

### 4.3 派发扫描器

逻辑不改：仍是 `pending` + 已指派 + `start_at` 已到 + `dependency_satisfied`。工作流任务因 D13 不会在阻塞时带着 `start_at` 出现。

`build_assignment_brief`：`pm_get_project` 对无 `project_id` 的任务改为 `pm_get_workflow` 取 `doc_path`（本版 brief 文案加一句：有 `workflow_id` 时读 workflow）。实现时按 `task.workflow_id` 分支，避免 LLM 对工作流任务去调 `pm_get_project` 404。

---

## 5. HTTP API

公开前缀仍是 `/api/pm`（PM router 内部不带该前缀）。治理闸门 = `Workflow::can_govern`，与项目相同（localhost `human` / owner / admin）。

### 5.1 工作流实体

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/workflows` | **调用者可见**的列表（可见性 = 成员身份，`Workflow::is_visible_to`，与 `GET /projects` 同一条谓词：`human` 本地身份与 admin 见全部） |
| GET | `/workflows/counts` | 与 `/projects/counts` 对称（运行中 / 待审） |
| POST | `/workflows` | 创建（图标草稿后传，同项目） |
| GET/PATCH/DELETE | `/workflows/{wid}` | 元数据；PATCH 含 status / schedule |
| POST | `/workflows/{wid}/members` | 邀请 |
| DELETE | `/workflows/{wid}/members/{id}` | 移除 |
| POST | `/workflows/{wid}/transfer-owner` | 转让 |
| POST | `/workflows/{wid}/icon` | 上传图标 |
| GET | `/workflows/{wid}/icon-assets` | |
| GET | `/workflows/{wid}/icon-file` | |

### 5.2 共享节点库

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/node-templates` | 全库列表（可 `?q=` 搜标题） |
| POST | `/node-templates` | 新建；body = 任务基本信息字段 + `approval` |
| GET/PATCH/DELETE | `/node-templates/{tid}` | 删前可返回 `referenced_by_workflow_count`；DELETE 将各工作流实例上的 `template_id` 置空 |

### 5.3 工作流定义（仅实例节点 + 边）

整图读写，避免节点/边两次 PUT 撕图：

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/workflows/{wid}/definition` | `nodes` + `edges`（无 templates） |
| PUT | `/workflows/{wid}/definition` | 全量替换；服务端校验环、成员、边端点；`template_id` 若非空须指向仍存在的模板（或允许悬空并自动清空——实现取后者，与删模板策略一致） |
| POST | `/workflows/{wid}/run` | 手动开一轮（忽略 `next_run_at`，仍受「无 running」约束） |
| POST | `/workflows/{wid}/runs/{rid}/cancel` | 中止：本轮未终态任务 → `cancelled` |

Desktop 画布防抖 PUT definition；冲突用 `updated_at` 乐观锁，409 后拉最新。

节点库「新建/编辑」走 **全局** `/node-templates`；字段形状对齐 `UpdateTask` + `approval`，好让 `TaskEditDialog` 同一套 form。拖入画布只写本工作流 `definition.nodes`。

### 5.4 Run 与任务

| 方法 | 路径 | 说明 |
|------|------|------|
| GET | `/workflows/{wid}/runs` | 历史 |
| GET | `/workflows/{wid}/runs/{rid}` | 含 `node_task_map` + 各任务摘要（运行态染色） |
| GET | `/tasks/{tid}` 等 | **现有任务 API 全部可用**。Run 任务没有 `project_id`。 |

`GET /tasks?assignee=` 已是跨项目列表，扩展为同时返回工作流任务（来源字段 `container: { kind: workflow, id, run_id }`），Desktop「我的待办」能显示「来自工作流 xxx」。

`POST /tasks/{tid}/review` 不改：人类审批节点 submit 后 `review_status=pending`，通过才 `done`，边 `unblocks_on=approved` 才放开。

---

## 6. MCP：独立的 workflow 服务面

**修正 §1.2 的「MCP 只读」结论。** 产品要求是「人能在界面上把工作流搭起来并跑起来，Agent 就要能做完同一件事」——否则每次搭图都要人类当执行手，工作流就退化成了 UI 功能。所以工作流侧给**完整工具链**。

### 6.1 为什么是独立服务面，不是更多 `pm_*` 工具

同一个进程（Run 物化出的 `Task` 归 PM，见 D1/D4），**两个 MCP 服务面**：

| 面 | 端点（PM 内部） | 公开路径（经 Gateway） | `serverInfo.name` | 内容 |
|----|-----------------|------------------------|-------------------|------|
| `pm` | `/mcp` | `/api/pm/mcp` | `acowork-pm` | 项目 / 任务 / 成员 / 参与（design 32） |
| `workflow` | `/workflow-mcp` | `/api/pm/workflow-mcp` | `acowork-workflow` | 模板库 / 图 / 边 / 排期 / 轮次（本节） |

理由不是洁癖，是权限面：`agent_mcp_tools.json` 按 **(server, tool)** 逐行授权（ADR-069 D2）。混在一个面里，"给执行者开 5 个运行工具、不给 20 个改图工具"要靠逐行勾选才成立；分成两个面，一句授权就成立，而且被派去执行 Run 任务的 Agent 拿不到改画布的工具。协议侧不复制：JSON-RPC 解析、`X-MCP-Actor` 提取、错误映射、分页共用 `McpFace` + `endpoint_for`，各面只持有自己的 manifest 与 dispatch（复制协议层迟早长成两套行为）。

路径前缀留在 `/api/pm/*` 下，因为数据在 PM 进程里；换进程意味着跨服务改同一份数据。**面独立 ≠ 进程独立**。

### 6.2 工具清单（23）

命名一律 `workflow_*`，与 `pm_*` 不重名（同一个 Agent 可以同时持有两个面而不歧义）。分页信封与 `pm_*` 同构：`{total, offset, limit, returned, has_more, truncated?, notice?, <items>[]}`。

| 组 | 工具 | 语义等价 REST（`/api/pm/*`） |
|----|------|------------------------------|
| 模板库 | `workflow_list_templates` / `get_template` / `create_template` / `update_template` / `delete_template` | `/node-templates` |
| 实体 | `workflow_list` / `get` / `create` / `update` / `delete` | `/workflows` |
| 成员 | `workflow_add_member` / `workflow_remove_member` | `/workflows/{wid}/members` |
| 画布 | `workflow_get_definition` / `set_definition` | `/workflows/{wid}/definition` |
| 画布 | `workflow_add_node` / `update_node` / `delete_node` / `add_edge` / `delete_edge` | 无（见 6.3） |
| 运行 | `workflow_run` / `list_runs` / `get_run` / `cancel_run` | `/workflows/{wid}/run[s]` |

人类门槛（创建 / 启动 / 取消 / 成员 / 删 / status·schedule）复用 `Workflow::can_govern`（localhost `human` / owner / admin），MCP 侧 `is_admin` 恒 `false`。画布写与 title/description 改为**工作流成员**即可（`has_member`），否则人类建流后 agent 有工具无权。模板库另有一条闸：**建**开放，**改/删**限 `created_by == caller`。`workflow_get_run` 返回 `node_task_map` 里的 `task_id`，任务的明细仍走 `pm_get_task` / `pm_list_activity`——任务状态机只有一套。

### 6.3 增量画布工具：给 AI 的手势，不是 REST 的影子

REST 只有整图 `PUT definition`，因为人在画布上拖一下就产生一次全量写。AI 不是这样工作的：`workflow_update_node` 若要求「先读回整图、改一个字段、整图写回」，任何一次并行调用都会互相覆盖，而调用方看不出自己丢了更新。

所以 `add_node` / `update_node` / `delete_node` / `add_edge` / `delete_edge` 是**服务端原子操作**：`PmStore::apply_workflow_definition_edit(wid, DefinitionEdit)` 在一次 `with_conn_mut` 锁内完成 load → mutate → validate → save。校验与整图写入共用同一份规则（`store::rules::apply_definition_edit`：节点 id 唯一、边端点存在、Kahn 检环），所以两种入口的非法图都会被同样的理由拒绝。

### 6.4 刻意不提供

| 不提供 | 原因 |
|--------|------|
| 图标上传（`POST /workflows/{wid}/icon`） | 二进制上传不是 MCP 的 payload 形状；图标是展示属性，人类在 Desktop 补 |
| `transfer-owner` | 需要人类 `user_id`，Agent 无法持有用户身份，给了就是伪造入口 |
| `pm_review_task` 这类审批动作 | 审批闸门是准入控制（ADR-125 D6），Agent 不能给自己放行 |
| `workflow_delete_run` / 改历史 | 运行记录是审计证据，只追加；中止走 `workflow_cancel_run`（终态不可逆） |

### 6.5 反代身份策略（与 `pm` 面同一条）

Gateway 不依赖 `acowork-pm`（进程边界只有 HTTP），因此靠**路径命名约定**区分 MCP 面与 REST：首段是 `mcp` 或以 `-mcp` 结尾 ⇒ MCP 面（校验并透传 `X-MCP-Actor`，剥离客户端自报的 `X-Actor`）；否则 REST（覆盖 `X-Actor` 为可信身份）。

约定两侧各有一个测试守着：PM 侧断言 `McpFace::ALL` 的每个 `path()` 满足后缀约定，Gateway 侧 `is_mcp_face_path` 有分类用例 + `workflow-mcp` 的可信/不可信透传用例。写错这一处不会报错——请求照样进对的 handler，只是身份变匿名，写工具全 403，反代这一跳看上去一切正常。

静态一致性：`WORKFLOW_TOOL_MANIFEST` 与实现侧 `WF_MANIFEST_FIELDS` 做**集合相等**断言（漏字段测试即红）；`bots/*/manifest.toml` 声明的 `workflow_*` 工具必须是本面工具集的**子集**（写错名字的后果是 `method_not_found`，Agent 会读成"平台没这个工具"）。

---

## 7. Desktop

### 7.1 信息架构

不改 `NavView`。`ProjectsView` 左侧分段 `项目 | 工作流`：

- 项目：现有 `ProjectSidebar` + `ProjectBoard`
- 工作流：`WorkflowSidebar`（`SidebarEntityRow` + 图标 + 状态徽章）+ `WorkflowView`

`layoutStore.navViewRequest` 增加打开指定工作流；全局搜索命中工作流时切分段。

### 7.2 工作流主区

| 块 | 实现 |
|----|------|
| 顶栏 | 图标（点开设置）、标题、周期摘要、`编辑 \| 运行`、**历史 ▾**（仅运行态）、齿轮 |
| 设置轨 | 复用 `PmSettingsPanel` 结构：信息（`ProjectIconPicker`）、成员（`MemberManagerSection` 泛化为 container）、运行日程、删除 |
| 创建弹窗 | 复用 `ProjectCreateDialog` 结构（draft 图标 + 成员勾选 + 群主） |
| 编辑态 | **共享**节点库（`GET /node-templates`）+ 本工作流画布（实例节点）；平移缩放、桩点贝塞尔、一对多 |
| 运行态 | 同一套坐标读所选 Run 的 `definition_snapshot`；节点色映射该轮任务 status |
| 历史轮次 | 运行态顶栏「历史 ▾」，数据 `GET /workflows/{wid}/runs`（新在上）。默认 `running`，否则最近终态。选中后 `GET …/runs/{rid}` 画布只读。`skipped` 行只展示原因，不渲染任务图。编辑态不渲染该按钮 |
| 节点表单 | **同一个** `TaskEditDialog` |

`TaskEditDialog` 增加可选 `source: project-task | workflow-template | workflow-node | workflow-run-task`：

- `workflow-template`：保存打全局 `/node-templates`；关联任务 Tab 提示「模板无上下游，放入某工作流后再连线」。
- `workflow-node`：保存打本工作流 `definition.nodes`；关联任务 Tab 只读上下游。
- `workflow-run-task`：与项目任务相同，`hasRow=true`。

禁止为工作流再写一套任务字段表单。

### 7.3 画布

独立组件（建议 `views/pm/workflow/WorkflowCanvas.tsx`），不引入新 UI 库。节点卡片：标题、指派头像、审批徽章、类型色条。连线只在编辑态可改；运行态只读。

---

## 8. 权限与安全

人类三道门槛（MCP 不放开）：**创建**（`workflow_create` 已撤，Desktop REST）、**启动**（`workflow_run` + `status`/`schedule`）、**结束验收**（任务 `submitted→done` 仍走人类 review，MCP 不暴露 review）。另：加/删成员、取消 run、删工作流仍 `can_govern`。

- 治理（创建 / 启动 / 取消 / 成员 / 删 / status·schedule）：`can_govern`（MCP `is_admin=false`）。
- **成员可写画布**：`workflow_add_node` / `update_node` / `delete_node` / `add_edge` / `delete_edge` / `set_definition`，以及 `workflow_update` 的 title/description——人类建流并邀请后，agent 必须能改图，否则 MCP 形同虚设（对齐 PM G1-c）。
- 普通成员另：看运行态；作为 assignee 被派发（`pm_claim` / `pm_submit`）；人类成员可 review。
- 非成员：REST 404；MCP 读开放、写拒。
- Bot 不能 review（MCP 仍不暴露 review）。
- 周期与手动开跑是治理动作，防止 Bot 把自己刷爆（配额沿用 ADR-125 D11 的按日创建上限，计入 Run 物化出的任务数）。

---

## 9. 测试要点

| 层 | 钉死什么 |
|----|----------|
| schema | v1 库能迁到 v2；旧 `Task` JSON 缺 `workflow_id` 仍可读 |
| node_templates | 跨工作流可见；删模板后实例 `template_id` 清空且字段保留 |
| definition PUT | 环、悬挂边、非成员指派 → 400；body **无** templates 字段 |
| spawn | 节点数 = 实例节点数；边数 = `depends_on` 条数；approval 映射 `unblocks_on` |
| 推进 | 上游未 submit 时下游 `start_at` 仍 None；submit 后下一 tick 下游被排期 |
| 人审 | `unblocks_on=approved` 的边在 review 前不推进 |
| 周期 | running 存在时插入 skipped，不克隆任务 |
| 扫描器 | 定义层不出现在派发候选（定义根本不是 Task） |
| MCP | `pm_list_tasks` 能列出 Run 任务；claim/submit 不感知容器；成员可改画布但不能 `workflow_run` / 加成员 / 改 status |
| Desktop | 不在此文档写组件测试清单；实现期复用 `TaskEditDialog` 现有测试 + canvas 纯函数测环/命中 |

E2E 编译仍走 `CARGO_TARGET_DIR=target-e2e`。

---

## 10. 里程碑

| 阶段 | 内容 |
|------|------|
| M1 | Schema v2 + `Workflow` 类型 + REST 实体 CRUD + 图标/成员（无画布） |
| M2 | 共享 `node_templates` CRUD + definition PUT/GET（仅实例节点）+ Desktop 分段 + 画布编辑 + `TaskEditDialog` 接模板/实例节点 |
| M3 | spawn Run + 推进器 + 审批映射 + 运行态画布 + 复用 claim/submit/review |
| M4 | 周期扫描 + skip 策略 + Run 历史 + 独立 `workflow` MCP 面（§6，模板/画布/运行全链）+ `doc_path` / 群聊 |

---

## 11. 对既有文档的修正点（落地时同 commit）

| 文档 | 改什么 |
|------|--------|
| 设计 21 | 任务「必有 project_id」改为互斥容器；派发候选增加工作流任务 |
| 设计 22 | IA 增加工作流分段与画布，不新导航图标 |
| 设计 32 | `pm` 面保留 `pm_list_workflows` / `pm_get_workflow` 只读两枚；写操作在独立 `workflow` 面（§6），不进 `pm` 表。`pm_list_tasks` 可选 `workflow_id` |
| ADR-117 | 附录：schema v2 加法（workflows / runs / tasks 可空 project_id） |
| ADR-102 | brief 在无 project 时改读 workflow |
| ADR-125 | 工作流边的 `unblocks_on` 由节点 `approval` 生成，不另发明闸门 |

本文件不取代 ADR；容器互斥与「定义不是 Task」若评审要求独立编号，从 §1.2 D2–D4 抽出即可。

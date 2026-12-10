# PM 人类审批闸门收敛方案（project / workflow 一体）

状态：设计，未实施
起因：`1bf593c42` 恢复创建审批闸门后暴露的三个缺口。会话内已删除该提交附带的
一次性回填迁移（`migrate_restore_creation_review`，四处），本次不再引入任何
一次性迁移。

## 0. 不变式（本次要钉死的三句话）

1. **容器 owner 恒为 human**：project / workflow 的 `owner()` 永远指向一个
   `kind = User` 的成员；agent 不能成为 owner，也不能创建容器。
2. **起点恒需人类批准一次**：任何会驱动 bot 开工的起点——项目里 agent 建的
   任务、工作流每次 run 的入口节点——落库即 `review_status = pending`，人类
   批准后才进入派发/claim。
3. **bot 只是执行者**：agent 可以建任务（在已有人类容器内）、可以提交产
   出，但不能批准、不能建容器、不能转移所有权。

三条都在**服务端**成立，不依赖前端藏按钮。

## 1. 现状：缺口在哪

| # | 缺口 | 位置 |
|---|------|------|
| A | 审批端点不校验"你就是审批人"，任何已登录者均可批任意卡 | [api/tasks.rs](../../../core/acowork-pm/src/api/tasks.rs) `review` handler；[business.rs](../../../core/acowork-pm/src/store/sqlite/business.rs) `review_task` |
| B | agent 可建 project / workflow，于是容器 owner 是 agent，审批人是个 bot（永远不匹配任何 `userId`，"待我审批"永不命中） | [mcp/tools.rs](../../../core/acowork-pm/src/mcp/tools.rs) `pm_create_project`；[workflow_mcp/tools.rs](../../../core/acowork-pm/src/workflow_mcp/tools.rs) `workflow_create` |
| C | 工作流 run 的节点任务硬写 `NotRequired`，创建闸门对工作流路径完全不生效 | [business.rs](../../../core/acowork-pm/src/store/sqlite/business.rs) `spawn_run`（`review_status: ReviewStatus::NotRequired`） |

已正确、不要动的部分：`store/rules.rs::ensure_creation_approved` 谓词；两条
进入 `in_progress` 的写路径；`REST 创建恒传 MemberKind::User`；
`transfer_owner` 已要求新 owner 是 human member。

## 2. 方案 A —— 审批人校验（缺口 A）

分层：**中间件** `reviewer` 模块，store / api 共用。

- `core/acowork-pm/src/reviewer.rs` 新增
  ```rust
  pub(crate) async fn ensure_actor_can_review(
      store: &dyn PmStore, task: &Task, actor: &str,
  ) -> Result<()>;
  ```
  复用现成的 `effective_for()` 派生生效审批人（`reviewer_id ?? 容器 owner`），
  `trim` 后与 `actor` 比较：
  - 相等 → `Ok`
  - 不等 → `PmError::ReviewerMismatch { task_id, reviewer, actor }`，
    `error_code = "not_reviewer"`，HTTP 403
  - 生效审批人 `None`（容器无人可批，见方案 B 的存量处理）→
    `PmError::NoReviewerAvailable { container_id }`，`error_code = "no_reviewer"`，
    HTTP 409，文案引导"转让 owner"
- 业务层：[business.rs](../../../core/acowork-pm/src/store/sqlite/business.rs)
  `review_task` 一进来、`load_task` 之后立刻调用（**在任何状态变更之前**）。
  这一处即可覆盖所有面：今天只有 REST 可达，将来 MCP 若暴露 review 工具自动
  受同一道闸。
- 不引入 admin 旁路。admin 的治理动作是"先把 owner 转给正确的人"（已有
  `POST /projects/:pid/transfer-owner`，`require_governance` 已认
  `x-actor-admin`），而不是替人点批准——审批留痕必须落在该批的人身上。

代价：生效审批人 = owner，所以 owner 本人不能批自己**没有**创建的卡？可以，
`reviewer == actor` 成立即放行；要拦的是"别人替你批"。

## 3. 方案 B —— owner 必须是 human（缺口 B）

### 3.1 写入侧

- 数据模型：**不加字段**。`ProjectMember.kind` / `WorkflowMember.kind` 已是
  权威事实。
- 规则层（中间件）：`store/rules.rs` 加纯函数
  ```rust
  pub fn ensure_human_owner(kind: MemberKind) -> Result<()>;
  ```
  `Agent` → `PmError::OwnerMustBeHuman`（`error_code = "owner_must_be_human"`，
  HTTP 400，文案指向"请由人类账号创建，或把 agent 加为成员"）。
- 业务层两处调用：
  - `create_project_as`（business.rs）
  - `create_workflow_as`（business.rs）
  即 MCP 的 `pm_create_project` / `workflow_create` 从"能建但是 owner 错"变成
  **明确拒绝**。agent 的正确姿势：在人类已建的项目里建任务、作为成员被指派。
- `transfer_owner` / `transfer_workflow_owner` 已有"新 owner 必须是 human
  member"的校验，不动，只补一条测试钉住。

### 3.1.1 MCP 的建容器工具：下线，而不是"指定 owner"

事实：`pm_create_project` 的 schema 只有 `title` / `description`，**没有
owner 参数**，owner 恒等于 actor（agent instance）；`workflow_create` 的
描述直接写着 "You become its owner and first member"。而 MCP 路径的
Gateway 会主动丢掉 `x-actor` / `x-actor-admin`，只保留 `x-mcp-actor`（且必须
是已安装 agent）—— **MCP 面拿不到人类身份**，agent 也无法冒充。所以"agent
建项目时指定 owner"今天不存在，也不是加个参数就能补的。

决策：**从 MCP manifest 下线 `pm_create_project` 与 `workflow_create`**。
容器只能由 REST（人类）创建，`created_by_kind` 恒为 `User`，owner 身份问题
从根上消失。agent 的能力边界收敛为：在人类建好的容器里建任务
（`pm_create_task`，落 `Pending` 等人类批）、认领、提交、读写活动。

下线要动的四处：两个 `mcp/manifest.rs` 的工具条目、`mcp/tools.rs` /
`workflow_mcp/tools.rs` 的 handler 与路由注册、`tools::manifest_fields`
里对应的行（该表断言 schema 与实现字段集相等，留着会立即失败）、以及
依赖它们的 e2e 测试。

**为什么不是"给 MCP 加 owner 参数"**：`Workflow::can_govern` /
`Project::can_govern` 是 `actor == owner() || admin`。owner 一旦变成人类，
agent 建完 workflow 就立刻失去编辑画布、改 schedule、起跑 run 的权限——
"bot 建容器"这个能力会当场死掉，除非同时把治理模型从 owner-only 改成
"owner + 受委托成员"，那是权限模型层面的重构（新字段 + 授权闸 + 前端），
而不是一个参数。同时 MCP 面没有会话人类身份，`owner` 参数只能是 agent
任意填写的人类 id，等于允许一个 bot 把项目塞给任意人。两条加起来，收益
（bot 能建容器）远小于成本，砍掉。

### 3.2 存量容器（owner 已是 agent）

不做回填迁移（上一轮删掉的那类代码不再引入）。改为**读路径暴露 + 人工一次
性治理**：

- `reviewer::effective_for`：取容器时同时读 owner 的成员 `kind`；owner 不是
  `User` → 返回 `None`（今天的语义只有"容器不存在"才返回 `None`，这里扩展为
  "容器无人可批"），并 `tracing::warn!` 一次（容器 id + owner）。
- 前端已按"`reviewer` 为空 = 没人可批，卡片不归任何人"处理
  （[pm-approvals.ts](../../../apps/acowork-desktop/src/lib/pm-approvals.ts)），
  只需在这些卡的详情里显示"该项目无人可批，请 admin 转让 owner"。
- 治理入口现成：admin 走 `transfer-owner` 转给一个 human 成员即可，之后
  `effective_for` 自动恢复（`owner_id ?? created_by`，无需触碰历史任务）。

收益：不需要迁移、不需要 marker、没有第二份真相；坏数据在 UI 上自陈，而不是
被一次性代码悄悄改写。

## 4. 方案 C —— 工作流起点必须人类批准（缺口 C）

- 数据模型：**不加字段**，复用 `Task.review_status`。
- 业务层
  [business.rs](../../../core/acowork-pm/src/store/sqlite/business.rs) `spawn_run`
  材料化节点时，`is_entry` 已经算好（`!inbound.contains(node.id)`）：
  ```rust
  review_status: if is_entry { ReviewStatus::Pending } else { ReviewStatus::NotRequired },
  ```
  即**每次 run 的入口节点卡**在人类批准前不派发；下游节点保持 `NotRequired`
  ——它们由一次已批准的 run 派生，属 ADR-125 §10.3 不变量 1（只挡首次开工），
  不二次入闸，否则每次级联都要人点，链又停摆。
- 派发：`dispatch_due_ids` 已过滤 `review_status = pending`，无需改。
- 批准：`review_task` 的 `pending` 分支就是创建审批（只翻 `review_status`，
  `status` 留 `pending` 等扫描器），已有"重复批准重新武装 dispatch generation"
  的逻辑，无需改。
- 驳回：入口卡驳回 → 该卡 `rejected`，`propagate_rejection`（ADR-125 D9）
  已把依赖它释放的下游标 `basis_invalid` 并 cascade。**本期不新增 run 状态
  机**：run 保持 `running` 直到其节点全部终结，run 详情页如实展示 rejected
  入口卡。若日后要"驳回即撤销整次 run"，那是 run 生命周期的一个独立决策，
  不塞进本次。
- 明确的取舍：定时触发的 run **每次**都会在入口停等人类批准。这正是"起点
  必须人类审批"的字面含义。若产品要"批准一次、后续定时 run 免批"，那需要
  容器级豁免字段（如 `Workflow.auto_start_approved_at`）+ 一条新的撤销入口，
  属于另一个决定，本期不做，只在此记录。

## 5. 实施顺序（有依赖）

1. **B**（owner 必须 human + `effective_for` 降级）—— 先修，否则 A 落地后
   存量 agent-owner 容器会变成"谁也批不了"的死锁。
2. **A**（审批人校验）。
3. **C**（工作流入口闸门）。
4. 文档：ADR-125 zh + en 补一节"起点审批与 owner 身份"，三句话不变式写进
   D 系列。

## 6. 红线（`dev/ci.sh`，加在现有 creation-gate 红线旁）

现有：`ensure_creation_approved` 必须单点定义、两条 in_progress 写路径都调用
（`run_all_redlines` 内）。

新增三条，一条一 grep：

- 审批人校验不许被删：`review_task` 内必须出现 `ensure_actor_can_review(`。
- MCP 不许再出现建容器工具：manifest 里 grep 不到 `pm_create_project` /
  `workflow_create`（bot 不建容器）。
- owner 身份闸不许被删：`create_project_as` 与 `create_workflow_as` 内必须出现
  `ensure_human_owner(`。
- 工作流起点不许回退：`spawn_run` 的 `review_status` 赋值必须引用 `is_entry`
  （禁止再出现无条件的 `review_status: ReviewStatus::NotRequired`）。

## 7. 测试（无框架，每条都能真失败）

1. `review_task`：非审批人调用 → `not_reviewer`；生效审批人调用 → 成功；
   容器无人可批 → `no_reviewer`。
2. `create_project_as` / `create_workflow_as` 以 `MemberKind::Agent` →
   `owner_must_be_human`；`User` → 成功。
2b. MCP manifest 里不再存在 `pm_create_project` / `workflow_create`（下线断言）。
3. `transfer_owner` 到 agent 成员 → 拒绝；到 human 成员 → `owner()` 变更且
   任务的派生审批人随之改变。
4. `spawn_run`：入口卡 `pending + review_status=pending` 且不在
   `dispatch_due_ids` 内；批准后下一跳出现在候选集；非入口卡
   `review_status=not_required`。
5. 存量形状：owner 是 agent 的容器 → `effective_for` 返回 `None`。

## 8. 明确不做

- 不加 `created_by_kind` 之类的新字段（本轮删掉的迁移就是"猜身份"的代价，
  创建路径已经显式传 kind，不再从 actor 字符串推断）。
- 不做一次性回填 / meta marker。
- 不动 `from_actor`（它只服务于测试与配额统计的默认值，量产决策路径不读它；
  配额那处把人类卡算进 agent 额度的误判单独开一条小修）。
- 不新增 run 状态机。

## 9. 实施进度（2026-12-10）

已完成（只撤注册，不删代码）：

- `core/acowork-pm/src/mcp/manifest.rs`：`pm_create_project` 工具条目与头部表格行
  已移除；`manifest_is_valid_json` 的工具数 16 → 15；`MANIFEST_FIELDS` 里那一行移入
  新增的 `WITHDRAWN_TOOLS`，并加测试 `withdrawn_tools_are_not_advertised` 钉住"收回"。
- `core/acowork-pm/src/workflow_mcp/manifest.rs`：`workflow_create` 工具条目移除，
  头部清单 23 → 22；`WF_MANIFEST_FIELDS` 的那一行移入 `WF_WITHDRAWN_TOOLS`，
  同名测试同上。
- handler（`pm_create_project` / `workflow_create`）与 dispatch match 分支**原样
  保留**——恢复工具 = 把行移回 MANIFEST_FIELDS + 把条目加回 manifest。
- `bots/project-manager-bot`：`manifest.toml`（version 1.4.0，两段工具清单各删一个
  + 注释说明理由）、`prompts/rules.md`（新增 "Containers Are Not Yours To Create"
  一节，`doc_path` 只由 `pm_get_project` 发布）、`skills/project-setup/SKILL.md`
  （1.2.0，步骤 1 从"创建项目记录"改为"定位人类已建的项目"），`bots/bot-packages/
  com.acowork.project-manager.bot` 已重建。

验证：`cargo test -p acowork-pm`（227 passed，含两条新的收回断言）、
`cargo clippy -p acowork-pm --all-targets -- -D warnings`、`cargo test -p acowork-sign`
（`example_packages` 通过，包与源树一致）。

仍待做（方案 A / B / C 的代码部分）：`reviewer::ensure_actor_can_review`、
`rules::ensure_human_owner`、`spawn_run` 入口节点 `Pending`。

**连带后果，待决**：撤掉 `workflow_create` 之后，PM 仍然声明着的 workflow 写工具
（`workflow_update` / `workflow_set_definition` / `workflow_add_node` /
`workflow_run` …）全部走 `Workflow::can_govern`（`actor == owner() || admin`，
MCP 侧 `is_admin` 恒 false）。owner 现在是人类，所以这些调用会被 owner gate 拒绝
——声明还在、能调用、每次都失败。两条路选一条：把 workflow 写工具一并从 bot
manifest 撤掉（PM 对 workflow 只读 + 建任务），或把治理模型改成
"owner + 受委托成员"（新字段 + 授权闸 + 前端）。本次未动。

历史文档（`docs/design/zh/32-*`、`docs/adr/*/ADR-069`、既有 plan 文档）仍按旧工具
面描述 `pm_create_project`：那些是决策快照，标注偏差即止，不回溯修改。

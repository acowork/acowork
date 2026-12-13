# ADR-125：无人值守任务链 —— 依赖闸门分级与验收后置

**状态**：已接受（2026-11-29，Nicholas 拍板：① 开关放依赖边上；② 默认值取"提交即解锁"；③ 设置权归消费方任务的创建者（含 Agent），人类随时可改回；④ 目标唯一——流水线必须能跑，卡只允许卡在任务 `submitted` 之后的审批上，**不允许卡在任务执行前**，故创建审批闸门一并取消）
**修订**：2026-12，Nicholas 确认撤销拍板 ④ 并恢复创建审批闸门（见 §10）。拍板 ①②③ 与依赖侧全部决策（D1–D4、D7–D10）不变。
**日期**：2026-11-29（修订 2026-12）
**决策者**：Nicholas

**关联**：
- [ADR-102](./ADR-102-turnorigin-vocabulary-and-pm-dispatch-chain.md)（派发触发/重试幂等归 PM 扫描器；`start_at` 空 = 未排期 = 不派发；本 ADR 复用同一条唤醒链，不新增唤醒机制）
- [ADR-117](./ADR-117-pm-storage-read-path-and-sqlite-triggers.md)（`props` 存序列化原文 + 投影列；本 ADR 的新字段全部落在 `props`，无 schema 变更）
- [ADR-076](./ADR-076-multi-user-account-system.md) / [ADR-073](./ADR-073-agent-instance-identity-decomposition.md)（`created_by` 身份；配额按身份计）
- 设计 21 §4（任务六态状态机与"审批闸门"条款，本 ADR 修正其一半）、设计 27 §5.4（派发链）
- 实现取证：`core/acowork-pm/src/store/sqlite/business.rs`、`core/acowork-pm/src/store/sqlite/mod.rs`、`core/acowork-pm/src/store/rules.rs`、`core/acowork-pm/src/api/tasks.rs`、`core/acowork-pm/src/dispatch.rs`

> 中文文档为 source of truth，英文对照按约定同 commit 维护。

---

## 1. 决策摘要

### 1.1 一句话

**依赖是"产出顺序"，不是"审批状态"：一条 `blocks` 边默认在上游进入 `submitted` 时即解锁下游（`unblocks_on: submitted`），只有显式写成 `approved` 才等人类验收；人类把关点收敛为唯一一处 `submitted → done`，而驳回一个上游会把它 `submitted` 的下游自动打回并重排。**

一句话概括本 ADR 改变了什么：**人类审批的总量不变（一条 N 段链仍是 N 次点击），变的是位置——从关键路径挪到旁路。**

### 1.2 为什么需要这条决策

Agent 7x24 工作，审批的人类不是。取证显示卡住流水线的是**三道**闸门，而不是表面上的那一道：

| # | 闸门 | 取证 | 效果 |
|---|---|---|---|
| A | 创建审批 | `create_task_as` 对 Agent 创建的任务写 `review_status=pending`（`store/sqlite/business.rs:518`）；派发候选集把它过滤掉（`store/sqlite/mod.rs:545`）；`claim` 经 `ensure_creation_approved` 返回 409（`store/rules.rs:75`） | Agent 建的任务在人类点"批准开工"前**既不会被派发也不会被 claim** |
| B | 依赖闸门 | 判据 `上游 status ∈ {Done, Cancelled}` 被实现了**两遍**：`compute_blocked_by`（`business.rs:1008`，服务 claim / `is_blocked` / `only_blocked`）与 `dispatch_blocked`（`mod.rs:460`，服务派发扫描器） | 上游未验收 ⇒ 下游不开工 |
| C | 结果验收 | `submitted → done` 的唯一入口是人类调 `POST /tasks/:id/review`（`api/tasks.rs:280`；MCP 不暴露 review） | 每条链结束时积压 N 次点击 |

由于 `Done` 只能由闸门 C 产生，闸门 B 实际把"人类验收"塞进了**执行关键路径**；闸门 A 又在其前面加了一次点击。一条 N 段链最多需要人类点 **2N 下**，且每一都发生在 Agent 开工之前——这正是"Agent 无法 7x24"的根因。

两个实现级事实决定了方案的形状：

1. **闸门 B 有两处判据**。只改 claim 不改派发扫描器，结果不是报错而是静默：任务在面板上"不阻塞"，但没有任何人唤醒下游 Agent。任何本 ADR 的落地都必须同时改掉两处（D3）。
2. **`cancelled` 是终态**（`types.rs:179` 无后继），而 `rejected → pending → in_progress` 是现成合法转移。因此失效传播走 `rejected` 重排，绝不走 `cancelled`。

### 1.3 关键决策表（D1–D13）

| # | 决策 | 结论 |
|---|---|---|
| D1 | 开关位置 | **依赖边**，不是任务：`Dependency { task_id, kind, unblocks_on }`。一个上游对下游 B 可能"产出即够"，对下游 C（发布/验收节点）必须"人看过"；任务级布尔在多个消费者下二义 |
| D2 | 默认值 | `#[serde(default)] unblocks_on = Submitted`。**默认即"提交即解锁"**——这是本 ADR 的行为变更本身，不是兼容缺口：漏写开关而静默停摆，比默认放行更不可接受（fail-open 于开工）。旧数据无该字段 ⇒ 升级后同样按 `Submitted` 解释 |
| D3 | 判据单点 | `store/rules.rs::dependency_satisfied(upstream, gate)` 是**唯一**实现；`compute_blocked_by` 与 `dispatch_blocked` 改为调用它（顺带消除 D1.2.1 的重复实现缺陷） |
| D4 | 无抢占 | 闸门只在**进入 `in_progress` 时**判定一次。上游事后回退（`submitted → rejected`）不会把已在执行的任务拽回来；失效传播由 D9 级联负责，不由判据负责 |
| D5 | ~~取消创建审批闸门~~ **已被 §10 修订撤销** | 创建审批闸门恢复：Agent 创建的任务落 `review_status=pending`，人类批准（可批量）前不派发、不可 claim。人类创建仍 `not_required` |
| D6 | `review_status` 语义收敛 → **修订为两段式** | 修订后该字段重新身兼二义，由 `status` 消歧：`pending` 卡上的 `pending` = 待批准开工，`submitted` 卡上的 `pending` = 待验收。`pm_list_tasks(review_status=pending)` 需叠加 `status` 过滤才是验收积压 |
| D7 | 不可绕过的边 | 上游 `type ∈ {checkpoint, bug}` 时，指向它的边**必须** `approved`，写 `submitted` 返回 400。判据复用既有 `TaskType::requires_review()`（`types.rs:206`，此前无消费者）——checkpoint 存在的意义就是人类检查点，绕过它等于删掉它。落点：边规则已有单点 `store/rules.rs:138 normalize_dependencies`（创建/更新两条写路径共用），但校验需要上游 `type`，故判定放在图校验段 `store/sqlite/mod.rs:371 validate_dependency_graph` 内，MUST NOT 在 `create` / `update` 两处各写一遍 |
| D8 | 消费版本快照 | `Task.consumed_inputs: Vec<{ task_id, submitted_at }>`，在 **claim 时**对所有 `unblocks_on=submitted` 的上游写入。`submitted_at` 每次提交刷新，天然是提交代次标识；没有它就无法回答"下游吃的是上游 v1 还是 v2"，只能全链重审 |
| D9 | 驳回级联（分级、不静默、不毁数据） | 人类驳回一个 `submitted` 任务时，沿 `unblocks_on=submitted` 的边做一次传递闭包（BFS），按下游状态分级——见 §4.2 表。核心：`submitted` 的下游自动 `submitted → rejected` 并打 `basis_invalid`；`in_progress` 只标记不打断；`done` 只标记不退回 |
| D10 | 重驱动复用派发链 | 上游**重新 submit** 时，把带 `basis_invalid.upstream == 本任务` 且 `status=rejected` 的下游放回 `pending` + `clear_dispatch_generation()`；此后由既有扫描器按 D5 唤醒。**不新增唤醒机制**（对齐 ADR-102 D5：派发触发归扫描器） |
| D11 | 刹车与配额 | 取消闸门 A 的替代控制：① 人类 `cancel` / `reject` 会关闭执行会话（既有 `close_task_context_if_terminal`，`api/tasks.rs:436`，终态含 `cancelled/rejected/done`）——即时刹车仍在人类手里；② 新增 `PmConfig.max_agent_tasks_per_day`（默认 **200**/项目/24h，**只数 Agent 创建的任务**，人类不受限；`0` 关闭），超限 **429** `task_quota_exceeded`——防"一夜之间 spawn 500 个任务烧预算"。选 429 而非 409：这是"慢下来"，不是"状态冲突"，调用方该退避而不是改状态；只数 Agent 是因为配额要挡的是 7x24 循环，不是打字的人 |
| D12 | 可见性 | Desktop：依赖列表显示每条边的解锁条件；验收卡显示"本次验收/驳回影响 N 个基于未验收产出的下游"；`basis_invalid` 在卡片上显式标记。派发 brief（`dispatch.rs:70`）加一句：上游尚未验收，你的产出可能需重做 |
| D13 | 修正两处既有契约失真 | ① `pm_submit_task` 的 manifest 描述写着"非 checkpoint/bug 自动批准 → done"，实现里**不存在**任何自动批准路径（`grep review_task` 调用点只有 `api/tasks.rs:280` 与测试）——按 D6 改写为真实语义；② 工具文档称 `review_status=pending` 是"审批积压"，实际只命中创建积压——D6 之后该说法才成立 |

### 1.4 不变量（MUST / MUST NOT）

1. 任务进入 `in_progress` 的唯一前置是"上游已产出"，**不是**"上游已验收"（除非该边显式 `approved`）。
2. ~~人类把关点**唯一**：`submitted → done`。MUST NOT 存在第二个执行前置闸门~~ **（§10 修订）** 人类把关点两处、分工不同：`pending` 卡上的批准开工（流程开始之前，可批量，不占关键路径）与 `submitted → done` 验收（旁路，永不作为下游依赖的解锁条件）。MUST NOT 存在第三道执行前置闸门（超时自动批准、Agent 自批仍在此列）。
3. **开工 fail-open，验收 fail-closed**：`done` 只能由人类给出，MCP 侧 MUST NOT 暴露 review 能力。
4. 失效必须可见：因上游驳回而失效的产出 MUST 带 `basis_invalid`，MUST NOT 静默。
5. MUST NOT 静默撤销已交付工作：`done` 下游只标记，退回由人类点。
6. MUST NOT 用 `cancelled` 表达失效（终态不可逆）。
7. 级联 MUST 幂等：同一上游重复驳回不产生第二波状态写与活动条目。
8. `checkpoint` / `bug` 上游 MUST NOT 被 `submitted` 边绕过（D7）。
9. 依赖判据 MUST 只有一个函数（D3）；出现第二处 `Done | Cancelled` 字面量即视为回归。

---

## 2. 被取代 / 修正的既有条款

| 条款 | 处置 |
|---|---|
| 设计 21 §4「审批闸门：`review_status=pending` 的任务不得进入 `in_progress`」 | **废止**（D5）。该段与状态机图注（"Agent 的 `review_status=pending` 需人类批准才进入正式流转"）随本 ADR 改写 |
| 设计 21 §4「创建审批：approve 只翻 `review_status`，`status` 留在 `pending`」 | **废止**（D6：`review_status` 不再在 `pending` 态出现）。`review_task` 中 `status == Pending` 的分支随之删除 |
| 设计 21 §4 状态机图 `pending --> in_progress: 需 review_status≠pending` | 改写为「需依赖已满足（按边的 `unblocks_on` 判定）」 |
| `pm_submit_task` manifest 描述"otherwise auto-approved → done" | 改写（D13①） |
| `pm_claim_task` / 派发 brief 的 `409 review_not_approved` 分支 | 删除；`409 dependency_not_satisfied` 保留（D12） |
| Desktop `pending + review_status=pending` 的"批准开工"按钮与乐观更新（`pm-types.ts:309`、`boardStore.ts:243`、`TaskEditDialog.tsx:769`、`TaskListView.tsx:883`、`TaskStatusMove.tsx:15`） | 成为死代码，随本 ADR 删除 |
| `TaskType::requires_review()`（无消费者的死函数） | 由 D7 赋予真实消费者 |

---

## 3. 否决项

| 候选 | 否决理由 |
|---|---|
| 超时自动批准（N 小时后 `submitted → done`） | 审批变成谎言：人类的点击不再意味着"我看过"。属静默兜底，隐藏不安全状态 |
| Agent 提交时自批 / 让上游自己声明"我已通过验收" | 自我授权。验收闸门的存在意义正是禁止被验收者批准自己 |
| 任务级布尔开关（原始提案） | 粒度不足（D1）。保留为"新建边的默认值"这一 UX 糖，本轮不做（YAGNI：链通常一次性建好，边在创建时就能写清） |
| 全局"submitted 一律视为依赖满足"（无边级开关） | 无法表达"这一条必须等验收"，发布闸门会被静默放行 |
| 拆掉 `submitted`，改为「执行轴 + 验收轴」两个正交字段 | 语义最干净（`done` 今天把"干完了"与"验收了"混成一个，是病根），但要动看板四列、`review_status`、MCP 词表与 Desktop 全量。**推迟**；D3 的单点判据与之前向兼容——将来只把判据读的 `status == Submitted` 换成 `acceptance == Pending`，用户可见行为不变 |
| 级联时自动 `cancel` 下游 | `cancelled` 无后继状态，等于把可挽回的重做变成不可挽回的销毁 |
| 级联时打断 `in_progress` 的下游 | PM 无法可靠中断执行中的轮次；打断只省 token，不降风险，且引入第二个跨服务写路径 |

---

## 4. 精确语义

### 4.1 解锁判据（唯一实现）

```rust
// store/rules.rs
pub fn dependency_satisfied(upstream: Option<&Task>, gate: DependencyGate) -> bool {
    let Some(u) = upstream else { return true };        // 上游已删：不阻塞（与现状一致）
    match u.status {
        TaskStatus::Done | TaskStatus::Cancelled => true,
        TaskStatus::Submitted => matches!(gate, DependencyGate::Submitted),
        _ => false,                                      // pending / in_progress / rejected
    }
}
```

- 上游被删除：视为满足（沿用现状，MUST NOT 因删任务把下游永久锁死）。
- 上游回退到 `rejected`：**不满足**——但这只影响尚未开工的下游（D4 无抢占），已开工的由 D9 处理。

### 4.2 驳回一个 `submitted` 任务时的级联（D9）

闭包 = 沿 `kind=blocks && unblocks_on=submitted` 的边做传递 BFS（图规模：单项目任务数量级为百，一次写时计算可接受；MUST NOT 在列表读路径上重复计算）。

| 下游状态 | 动作 | 状态写 | 理由 |
|---|---|---|---|
| `in_progress` | 打 `basis_invalid` + 活动条目 + 群聊汇总 | 无 | 不打断执行中的轮次；成本上界 = 一个任务的运行时长 |
| `submitted` | 打 `basis_invalid` + **`submitted → rejected`** + 活动条目（actor=`system:upstream_rejected`，正文含上游 task_id 与机器可读原因） | 是 | 留在 `submitted` 会让审核队列出现"看起来可批准、其实基于已驳回产出"的行；`rejected` 是合法、非终态、可重开的 |
| `done` | 打 `basis_invalid` + 活动条目 + 通知 | 无 | 已交付不静默撤销；`done → in_progress` 由人类显式点 |
| `pending` | 无动作 | 无 | 判据（§4.1）已把它锁住，等上游重新 submit |

`approved` 边（D1/D2 的显式收紧）上的下游不在闭包内——它本来就没开工。

**幂等**：`basis_invalid.upstream` 已等于本上游且状态已是 `rejected` 时短路，不重复写、不重复通知。

### 4.3 重驱动（D10）

上游重新 `submit` 时（`submit_task` 内，同一次写事务）：对 `basis_invalid.upstream == 本任务 && status == rejected` 的下游执行 `rejected → pending` + `clear_dispatch_generation()` + 清 `basis_invalid`。此后扫描器按既有规则（`status=pending AND dispatched_at IS NULL AND start_at<=now AND assignee` 是 Agent）唤醒下游 Agent，brief 里带上"上游已重交，请基于新版本重做"。

`in_progress` / `done` 档的 `basis_invalid` **不**在此清除——前者的产出仍是旧版本吃的，后者已交付；两者都在各自下一次 `claim` / 人类退回时清除。

### 4.4 设置权与审计（D1/D12）

- 边的 `unblocks_on` 由**消费方任务的创建者**在 `pm_create_task` / `pm_update_task(depends_on)` 时写入；Agent 与人类同权（拍板 ③）。理由：承担重做成本的一方决定风险，且写入本身是一条可审计声明——"下游可以基于我未验收的产出开工"。
- 人类 MUST 能在 Desktop 随时改回 `approved`；改边只影响**尚未进入** `in_progress` 的下游（D4）。
- 上游 `type ∈ {checkpoint, bug}` ⇒ 建边/改边时强制 `approved`，否则 400（D7）。
- 配额（D11）超限：409 `task_quota_exceeded`，错误文本含当日上限与已用数；不静默截断、不降级为"建成但不派发"。

### 4.5 失败的精确语义

| 情况 | 行为 |
|---|---|
| 级联中途某下游写失败 | 已写的保留，失败项记 `tracing::error!` + 项目群聊一条"级联未完成"汇总；MUST NOT 回滚驳回本身（驳回是人类的权威写，优先成立） |
| 重驱动时扫描器不可用 | 任务已回到 `pending` 且代次已清，扫描器恢复后自然补派；无补偿逻辑 |
| 上游被删除而下游带 `basis_invalid` | §4.1 判其"满足"，标记保留（它是历史事实，不是闸门条件） |

---

## 5. 后果

**正面**

- 流水线不再等人类：链上所有 Agent 可连续执行到 `submitted`；人类的点击从"开工前 2N 下"降为"完工后 N 下"。
- 把关点从两处收敛到一处（`submitted → done`），`review_status` 单义，验收积压查询变得真实可查（D6/D13②）。
- 消除了依赖判据的重复实现（D3），这是本 ADR 落地时顺带修掉的既有架构缺陷。
- 失效可见且可挽回：`basis_invalid` + 活动流 + 群聊，三重记录，无静默。
- 前向兼容"执行轴/验收轴"拆分（§3 末行）。

**代价 / 已知边界**

- **审批积压不消失，只是离开关键路径**：人类第二天面对的是 N 条 `submitted`，不是 0 条。批量验收（一次批准一条链）是后续 UI 项，不在本 ADR 范围。
- 驳回成本变高：以前驳回 A 只重做 A，现在 A 的未验收下游会连带重做。这是 fail-open 的定价，写进已知风险。
- 在飞的 `in_progress` 下游会浪费一轮产出（D9 第一行）。
- 取消闸门 A 后，Agent 建的任务即刻开工，人类失去"开工前看一眼"的机会；替代控制是 D11 的两条（会话级即时刹车 + 每日配额）。配额默认 200/项目/日，是拍板值，非实测阈值。
- `basis_invalid` 是新增持久字段，面板不展示就等于没有——D12 的 UI 腿与后端腿必须同批落地，否则级联变成只有日志的静默。

---

## 6. 迁移与回滚

- **无 schema 变更**：`depends_on` / 新字段都在 `tasks.props` 原文 JSON 里（ADR-117），`#[serde(default)]` 直接可读。
- **一次性语义回填**（`store/sqlite/mod.rs` 的 `PmMaintenance`，沿用 `backfill_start_at` 先例）：`UPDATE tasks SET ... WHERE status <> 'submitted' AND review_status = 'pending'` → `review_status='not_required'`。理由：D6 之后 `review_status=pending` 专指"已提交待验收"，存量"待批准开工"行若不改写会污染验收积压查询。项目未上线，按 ADR-111 D9 / ADR-124 §6 的纪律：**回填而非兼容分支**，不在代码里留"旧行按旧义解释"的双义逻辑。
- **升级即生效的行为变更**（有意为之，需在发布说明里写明）：① 存量 `review_status=pending` 的 Agent 任务不再等批准，会被派发；② 存量 `blocks` 边按 `submitted` 解锁。若不希望某条链放行，升级前把该边改成 `approved`。
- **回滚**：revert 整 commit 即可——新字段被 `serde(default)` 忽略，边退回"等 `Done`"，创建审批闸门重新生效，`basis_invalid` / `consumed_inputs` 成为无害冗余字段。无任何数据销毁，故无回滚脚本。

---

## 7. 验证（可证伪判据）

- 默认不变性：既有 `409 dependency_not_satisfied` 用例（`mcp/mod.rs:2795`）在上游仅 `submitted` 且边被显式写成 `approved` 时**仍绿**；反过来即 D2/D7 未落地。
- **派发腿**：上游 `submit` 后，下游在同一 tick 内既 `claim` 成功、又出现在 `dispatch_due_ids` 结果里。只验 claim 不验派发 ⇒ 抓不住 D3 的重复实现缺陷（本 ADR 的头号陷阱）。
- D5：Agent 创建的任务不经任何人类点击即可被派发并 claim（旧用例 `mcp/mod.rs:784` 断言 `review_status=pending` 需按 D6 改写）。
- D6：`submit` 后 `review_status=pending`；`pm_list_tasks(review_status=pending)` 返回的正是 `status=submitted` 集合。
- D7：指向 `checkpoint` 的边写 `submitted` → 400；指向 `task` 的边写 `submitted` → 201。
- D9 四档各一条：`in_progress` 只标记、`submitted` 自动 `rejected`、`done` 只标记、`pending` 无动作；重复驳回同一上游 ⇒ 活动条目与状态写不增加（幂等）。
- D10：上游重交后，被自动打回的下游回到 `pending`、`dispatched_at` 为空，并在下一 tick 被唤醒（端到端断言"Agent 收到第二轮 brief"）。
- D11：配额耗尽返回 **429** `task_quota_exceeded`，且已有任务不受影响；人类创建不受配额约束。已落地（`business.rs` 的 `create_task_as`，配置项 `PmConfig.max_agent_tasks_per_day`）。
- 红线：`grep -rn "TaskStatus::Done) | Some(TaskStatus::Cancelled)" core/acowork-pm/src` 命中数 ≤ 1（§1.4 不变量 9）；并入 `dev/ci.sh` 的 `run_all_redlines`，不放单模式（CONTRIBUTING 纪律）。
- 契约文本：`pm_submit_task` 描述不再出现"auto-approved"；派发 brief 不再出现 `review_not_approved`。
---

## 8. 分层归属（数据模型 → 中间件 → 业务模块）

本 ADR 的每一块新代码都只有一个落点；依赖方向只向内，中间层与业务层 MUST NOT 重现闸门判据。

| 新增物 | 层 | 位置 | 为什么在这一层 |
|---|---|---|---|
| `DependencyGate`、`Dependency.unblocks_on`、`Task.consumed_inputs`、`Task.basis_invalid` | 数据模型 | `core/acowork-pm/src/types.rs` | 纯数据结构；该文件只依赖 `chrono` / `serde` / `uuid` / `indexmap` + `PmError`，不向上引用 store / api / mcp |
| `dependency_satisfied()`、`edge_gate_allowed()`、`cascade_action()` | 数据模型（纯规则） | `core/acowork-pm/src/store/rules.rs` | 无 I/O、只读 `types` 与 `PmError`；与既有 `validate_transition` / `normalize_dependencies` 同层同风格，因此可脱离数据库单测 |
| 三处闸门（`claim_task` / `compute_blocked_by` / `dispatch_blocked`） | 数据模型（契约 + 持久层） | `store/contract.rs` + `store/sqlite/` | 判据 MUST 只有一个实现（§1.4 不变量 9）；`api/`、`mcp/`、`dispatch.rs` 一律不重现 |
| `cascade_action()`（D9 四档表） | 数据模型（纯规则） | `core/acowork-pm/src/store/rules.rs` | 只有状态进、动作出，无 I/O；四档边界因此可以脱离数据库单测（`cascade_action_is_the_four_bucket_table`）。策略留在持久层里的写法，只能靠"真驳回一次"才验证得到 |
| `propagate_rejection` / D10 重驱动 | 数据模型（**inherent** 方法） | `store/sqlite/business.rs`（`impl SqlitePmStore`） | 多记录写必须在 store 里（放进 handler 会退化成 N 次 store 调用并失去顺序保证）。**不上 `PmStore` trait**：它们是驳回 / 提交在本后端的内部后果，不是服务对外提供的能力；trait 是对外契约，加进去等于让调用方以为可以各点一次。ADR-117 只有 SQLite 一个后端，所以不欠第二个实现 |
| 派发 brief 文案、`pm_*` manifest 描述 | 中间件 | `dispatch.rs` / `mcp/manifest.rs` | 面向 Agent 的契约文本，不含领域规则 |
| 解锁条件选择器、`basis_invalid` 徽标、爆炸半径提示 | 业务模块（前端） | `apps/acowork-desktop/src/lib/pm-types.ts`（类型镜像）→ `stores/pm/*` → `views/pm/*` | 前端同构遵守同一分层：类型 → store → 视图，视图 MUST NOT 反向解析闸门语义 |

两条落地纪律：

1. **D7 的规则拆两半**：判定（纯）在 `store/rules.rs`，取数（读上游 `type`）在既有 `store/sqlite/mod.rs:371 validate_dependency_graph` —— 与 `normalize_dependencies`（纯）/ `validate_dependency_graph`（IO）已有的分工线一致。MUST NOT 把规则分别写进 `create` 与 `update` 两个 handler。
2. **已知遗留违规，本 ADR 不扩大**：派发候选集的选择策略（status / attempts / assignee / priority）仍是 `store/sqlite/mod.rs:664 dispatch_due_ids` 里的 SQL，并被 `dispatch.rs:190`–`235` 的二次校验重复表达（成因是非重入锁，见 `mod.rs:662` 注释）。本次只删掉其中 `review_status != Pending` 子句，重复形态保持不变；拆解属独立重构。

---

## 9. 落地状态（2026-11 实现核查）

本 ADR 的决策与代码现状的对照。**未落地项写在这里，不留在文档里假装已完成**。

| 决策 | 状态 | 落点 |
|---|---|---|
| D1 边级开关 `unblocks_on` | ✅ 落地 | `types.rs`（`DependencyGate`，缺省 `Submitted`）、`manifest.rs` 两处 schema |
| D2 提交即解锁（缺省） | ✅ 落地 | `store/rules.rs:dependency_satisfied`（唯一判据） |
| D3 派发腿同步 | ✅ 落地 | `store/sqlite/mod.rs:dispatch_blocked` 改为调用同一判据；重复实现已删 |
| D4 不抢占 | ✅ 落地 | 判据只在 claim / 派发判定时读状态，无回退动作 |
| D5 取消创建审批闸门 | ✅ 落地 | `ensure_creation_approved` 已删；派发扫描器不再过滤 `review_status`；e2e 断言改写 |
| D6 `review_status` 语义收敛 | ✅ 落地 | `submit_task` 无条件写 `Pending`；存量回填 `migrate_submission_only_review_status`（`server.rs` 启动时跑，`meta` 标记幂等） |
| D7 checkpoint/bug 上游禁止 `submitted` | ✅ 落地 | `store/rules.rs:edge_gate_allowed` + `validate_dependency_graph`（取上游 `type`） |
| D8 消费版本快照 | ✅ 落地 | `claim_task` 写 `consumed_inputs` |
| D9 驳回级联（四档） | ✅ 落地 | `propagate_rejection`（inherent）；影响面**回写到被驳回那张卡**的活动流 |
| D10 重驱动 | ✅ 落地 | `rearm_invalidated_consumers`（inherent），由 `submit_task` 触发，唤醒仍归扫描器 |
| D11 配额 + 会话刹车 | ✅ 落地 | `PmConfig.max_agent_tasks_per_day`（默认 200，只数 Agent，`0` 关闭）→ **429** `task_quota_exceeded`；`close_task_context_if_terminal` 为既有能力 |
| D12 可见性 | ⚠️ 部分（影响面在**看板层**算一次，不在卡片里） | 依赖行显示上游状态 + 用 `Switch` 切换每条边的闸门（默认态也是一枚可见的开关，D7 的强制边置灰并给出理由）、看板验收卡显示**驳回影响面**、活动流记级联摘要 —— 均已落地；`basis_invalid` 的卡片徽标**未做**（当前只在活动流与 `pm_get_task` 里可见）。留作独立小切 |
| D13 契约文本修正 | ✅ 落地 | `pm_submit_task` / `pm_create_task` / `pm_claim_task` / `pm_list_tasks` 描述与实现对齐；派发 brief 换成"前置提交即可用、产出可能需重做" |
| §7 红线 | ✅ 落地 | `dev/ci.sh:run_pm_dependency_gate_redline`（判据实现数 ≤ 1、创建闸门不得复活），已并入 `run_all_redlines` |

**升级即生效**的提醒仍然有效（§6）：存量 `review_status=pending` 的 Agent 任务升级后立刻可派发；要保护某条链，把那条边在升级前改成 `approved`。

---

## 10. 修订（2026-12）：恢复创建审批闸门

### 10.1 误诊在哪

本 ADR 的原始问题只有一个：**依赖闸门（闸门 B）等的是验收后的 `done`，把人类验收塞进了执行关键路径**，任务链在第一个 `submitted` 处停摆。修法是把解锁条件放到依赖边上（D1–D4），这个修法是对的、全部保留。

错在拍板 ④ 把目标泛化成了"不允许卡在任务执行前"，于是连闸门 A（创建审批）也一并拆掉（D5）。这是把两类闸门混为一谈：

- **创建审批在任务流开始之前。** PM 批量建完卡，人类一次性批准整批，流程才启动——它不占关键路径，N 次点击压缩成一次批量操作，与 7x24 不冲突。
- **验收审批在任务流中间。** 把它当依赖解锁条件才会停摆——这才是当初的病。

拆掉闸门 A 的实际后果：PM 一建卡 Bot 立刻开跑，人类对**任务本身**（标题、验收标准、依赖声明是否成立）完全没有 review 机会；D11 的配额与会话刹车只是止损，不是把关。

### 10.2 改了什么 / 没改什么

| 项 | 处置 |
|---|---|
| D1–D4（边级 `unblocks_on`、默认 submitted 解锁、单点判据、无抢占） | **不变**——这才是治停摆的药 |
| D5（取消创建审批） | **撤销**。`create_task_as` 对 Agent 创建恢复 `review_status=Pending`（人类创建仍 `NotRequired`）；`claim_task` / `update_task(status→in_progress)` 恢复 `ensure_creation_approved`（409 `review_not_approved`）；派发候选集恢复 `review_status != Pending` 过滤 |
| D6（`review_status` 单义） | **撤销**。字段重新两段式，由 `status` 消歧（见 §1.4 D6 修订行）；原 D6 回填改为**反向回填**（`migrate_restore_creation_review`：Agent 建、仍 `pending`、被误清成 `not_required` 的存量卡重新入闸；人类卡与已开工/已提交卡不动） |
| D7–D10（checkpoint 强制边、消费快照、驳回级联、重驱动） | **不变**。级联打回再重排的下游不需要重新批准开工——创建审批批的是"这张卡可以做"，一次即够 |
| D11（配额 + 会话刹车） | **保留**，定位从"闸门 A 的替代控制"降回"防刷屏的独立防线" |
| D12（可见性） | 恢复"批准开工"入口（看板 / 列表 / 弹框三处同一 `needsHumanReview`），并新增**批量批准**：列表批量条上对选区内的待批准卡一键放行——这是闸门 A 不卡流程的前提 |
| D13②（`review_status=pending` = 验收积压） | 撤销该说法：需叠加 `status=submitted` 才是验收积压 |
| §7 红线 | 反转：从"禁止 `ensure_creation_approved` 复活"改为"要求创建闸门单点定义、两条 in_progress 写路径都调用、派发候选集不得丢过滤" |

### 10.3 修订后的不变量补充

1. 创建审批挡的是**尚未获批开工的卡**，不是"一生一次"：
   - **已批准**（`review_status=Approved`）后的结果驳回重开、以及级联重排（`rearm_invalidated_consumers` → `NotRequired`）**不**二次入闸。
   - **创建驳回**（从未交活，`submitted_at` 为空）经 `rejected → pending` 重开时，store 把 `review_status` 重置为 `Pending`，**再次**进入创建闸——修过的卡也要再过眼（与 MCP G1-c「派发方可改卡再派发」配套）。
2. 验收永远不解锁依赖的**反面也成立**：创建审批永远不参与依赖判定——下游是否被挡只看上游 `status` 与边的 `unblocks_on`，与上游是否被批准过无关。
3. 批量批准是闸门 A 的**义务配套**：没有批量入口的创建审批就是变相的 2N 次点击，红线与测试都按"两处把关、一处可批量"验收。

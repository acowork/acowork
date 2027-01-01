# Runtime 架构改进计划 — 以 TurnOutcome 为锚的层内治理

> 来源：群聊议题「ACowork runtime 软件架构改进点」（Architect.TB 主持，SSE / Ponytail 参与，已收口）。
> 用途：记录下一阶段的架构改进顺序。本文不改代码，任何条目落地前须先过 review。
> 事实基线：下列行数 / 计数均于本文件撰写时实测，核对方式见 §2 表末列；与讨论中的口头数字不一致处，以本表实测值为准。

---

## 1. 背景与结论摘要

ADR-133 的分层骨架已经收口——`adapter → service ← middleware/domain → middleware/common → model` 四个面就位，S0–S4 路径债已清，[docs/plan/zh/runtime-layering-debt.md](docs/plan/zh/runtime-layering-debt.md) 里只剩 D-008 / D-009 两条业务坏味道。**下一阶段的战场在层内，不在挪目录**：同一个 `middleware/domain/agent` 里堆着 6276 行的 `loop_.rs`、3051 行的 `agent_core.rs`、3007 行的 `context.rs`，结束一轮执行的「终止原因」没有任何单一可读点，日志散在 191 处 `tracing::` 调用里。所以本计划的第一件事不是重写循环，而是先给「这一轮怎么结束的」一个枚举 + 打点，其余（拆 server.rs、状态机收敛、修 D-009）都围绕它排期。

---

## 2. 现状证据（实测）

| 对象 | 实测值 | 核对方式 |
|---|---|---|
| [core/acowork-runtime/src/adapter/http/server.rs](core/acowork-runtime/src/adapter/http/server.rs) | **9978 行**（测试模块起 L4956，测试 5023 行 / 生产 4955 行） | `wc -l` + `grep -n '^#\[cfg(test)\]'` |
| [core/acowork-runtime/src/middleware/domain/agent/loop_.rs](core/acowork-runtime/src/middleware/domain/agent/loop_.rs) | **6276 行**（测试起 L2895，测试 3382 行 / 生产 2894 行） | 同上 |
| [core/acowork-runtime/src/middleware/domain/agent/agent_core.rs](core/acowork-runtime/src/middleware/domain/agent/agent_core.rs) | **3051 行**，`pub fn`/`pub async fn` **40** 个（另 18 个 `pub(crate) fn`）；`AgentCore` 结构体（L76–391）48 个字段 | `grep -cE '^[[:space:]]*pub (async )?fn '` |
| [core/acowork-runtime/src/middleware/domain/agent/context.rs](core/acowork-runtime/src/middleware/domain/agent/context.rs) | **3007 行**，`pub fn` **57** 个（另 4 个 `pub(crate) fn`） | 同上 |
| [core/acowork-runtime/src/startup/context.rs](core/acowork-runtime/src/startup/context.rs) | **390 行**，其中 `pub *_slot` late-bind slot 字段 **15** 个 | `grep -c '_slot:'` |
| `core/acowork-runtime/src/**/*.rs` | **280** 个 `.rs` 文件 | `find … -name '*.rs' \| wc -l` |
| `service/` 的 `pub trait` | **27 个，分布 27 个文件**（`service/` 共 33 个 `.rs` 文件） | `grep -rlE '^\s*pub trait ' \| wc -l`。讨论中出现的 45 为误报，以 27 为准 |
| 携带 `impl AgentLoop` 的分片 | **11 个文件 / 12 个 impl 块**：`loop_.rs`、`loop_approval.rs`、`loop_context.rs`、`loop_fallback.rs`、`loop_inbound.rs`、`loop_interaction.rs`、`loop_llm.rs`、`loop_persist.rs`、`loop_session.rs`、`loop_tools.rs`（2 个块）、`turn_deliverables.rs` | `grep -rn "impl .*AgentLoop"`。**注意**：`loop_detector.rs` 不是分片——它定义独立的 `LoopDetector` 结构体，没有 `impl AgentLoop` |
| `AgentLoop::run` 入口 | [loop_.rs:979](core/acowork-runtime/src/middleware/domain/agent/loop_.rs#L979)，`&mut self`，返回 `Result<String>`；本体 979–1048 共 70 行，真正的循环在 `run_inner`（1389–2367，**979 行单函数**） | 读码 |
| 终止出口单点 | `close_turn_round` [loop_.rs:1304](core/acowork-runtime/src/middleware/domain/agent/loop_.rs#L1304)，被 `run`（:1047）与 `replay`（:1377）各调一次 | `grep -n close_turn_round` |
| **已存在**的 `TurnOutcome` | [intent_turn.rs:330](core/acowork-runtime/src/middleware/domain/agent/intent_turn.rs#L330)，4 个变体（`Completed`/`Aborted`/`Waiting`/`Failed`），挂在 `AgentLoop.turn_outcome`（[loop_.rs:530](core/acowork-runtime/src/middleware/domain/agent/loop_.rs#L530)），最终写进 round 状态 | 读码。**同名类型在 `core/acowork-external-runtime` 也存在**（11 处引用）|
| `CancellationReason` 变体 | [cancellation/reason.rs:21](core/acowork-runtime/src/middleware/domain/cancellation/reason.rs#L21) 共 **7 个变体**：`UserStop{source,reason}`、`Pause`、`DebugStop`、`IterationLimit`、`BudgetExceeded(String)`、`SessionClosed`、`Error(String)` | 数变体。讨论中「8 个」有误，实测 7 |
| `tracing::` 调用（loop 分片内） | loop_*.rs 合计 **191 处**（`loop_.rs` 42、`loop_context.rs` 37、`loop_tools.rs` 27、`loop_llm.rs` 25 …） | `grep -c tracing::` 逐文件 |
| HTTP 路由 | `server.rs` 内 `.route(` **76** 处（75 在 `Router::new()` 链里，L751–1174）；子 router 先例已有 **4** 个：`debug_routes` / `prompts_routes` / `skills_routes` / `avatar_routes`（[server.rs:1149-1174](core/acowork-runtime/src/adapter/http/server.rs#L1149)） | `grep -c` |
| `adapter/http/` 其他文件 | 11 个（`session_control.rs` 1745 行、`debug.rs` 548、`global_search.rs` 551、`search_summary.rs` 535、`rounds.rs` 459、`uploads.rs` 434、`prompts.rs` 434、`skills.rs` 392、`avatar.rs` 371、`storage.rs` 110、`mod.rs` 25） | `wc -l` |
| 文档惯例 | `docs/plan/zh/` 共 **46 个 `.md`**（其中 `*-plan.md` 35、`*-debt.md` 2、其他 9），**无 `docs/plan/en` 目录** | `ls docs/plan` |
| 遗留债务 | `runtime-layering-debt.md` 仍开放仅 D-008 / D-009 | 读文件头「状态」行 |

---

## 3. 改进项清单

每项按「现状 / 为何别扭 / 建议方向 / 风险 / 量级」记。前半是已排期的 7 项（对应 §7 行动清单），§3.2 是记录但未排期的观察。

### 3.1 已排期

#### R-1 一轮的终止原因没有类型化的单一出口

- **现状**：`TurnOutcome`（4 变体，`Completed/Aborted/Waiting/Failed`）已经存在于 `intent_turn`，但它服务的是 Chat 终态行的写回，不是可观测分类——`Failed` 不携带「为什么失败」。loop 里还有 5 套各自独立的终止 / 降级策略：cancel（`cancellation/reason.rs` 7 变体）、retry（`retry.rs::RetryAction` 4 变体，含 `GiveUp`）、model fallback（`model_fallback.rs::ModelFailure` 3 / `DegradationStep` 4）、budget（`budget_guard.rs::BudgetCheckResult::Exceeded{reason: String, action: String}`）、loop detector（`loop_detector.rs::ResponseLevel::Break`）。五者的交界处没有任何一处能读到「这一轮最后怎么结束的」。
- **为何别扭**：没有终止原因枚举，就没有稳定的失败分布；没有分布，优先级只能靠拍脑袋，重构也只能靠感觉。
- **建议方向**：在 `model` 层定义一个携带终止原因与结构化细节的枚举（设计要求见 §5），由 `run_inner` 在返回处构造，`close_turn_round` 那个已有的单点负责发射与写盘。**不要**把它撒进 11 个 impl 分片。
- **风险**：与既有 `intent_turn::TurnOutcome` 同名、同语义边缘——先做命名与合并决策（§5.1），否则会出现两个 `TurnOutcome` 并各自演化。
- **量级**：数天（纯类型，不开行为 PR）。

#### R-2 没有打点，就没有频率

- **现状**：失败分类只能从 191 处 `tracing::` 的文本日志里人肉猜；零频路径（cancellation 各 reason、fallback 触发、budget 中断、loop_detector 判定、approval 挂起后恢复）在生产里几周出不了样。
- **为何别扭**：把测不到的路径交给重构，等于让重构去买彩票。
- **建议方向**：`run()` 返回处单点发射一条结构化 turn-end 事件（枚举 + 计数 + 耗时）；**进入即发**（zero-frequency 路径也必须有一条「进过这里」的证据），否则分不清「没发生」和「没记录」。
- **风险**：发射点一多就退化成今日的日志；约束「只允许 run() 返回处一处」必须写进 review 清单。
- **量级**：约 1 周。

#### R-3 `adapter/http/server.rs` 9978 行

- **现状**：单文件 9978 行（生产 4955 / 测试 5023），75 条路由写在同一个 `Router::new()` 链里（751–1174），69 个顶层 `async fn`（handler 与内部辅助混在同一层）。
- **为何别扭**：任何一条路由的 review 都要在近万行文件里定位；`.merge()` 的注释里已经自嘲「don't bloat this 6800-line server.rs」——数字已经从 6800 长到 9978。
- **建议方向**：照既有 `prompts_routes()` 先例，把 session / skills / uploads / search 各自收成子 router 模块，`server.rs` 只留组装。**同时加单文件行数红线**（例：>1500 行报警）——否则搬完还会长回来。
- **风险**：搬迁本身是机械的，但 diff 巨大、易 review 疲劳；必须与枚举引入的 commit 分开，避免把基线建在不干净的地基上。
- **量级**：机械重构（与 R-1/R-2 正交，可并行开工）。

#### R-4 固定观测窗口 2–4 周

- **现状**：无。
- **为何别扭**：「样本够了再说」是浮动条件，永远可以再等。
- **建议方向**：窗口先定死（2–4 周）；指标必须**三者同屏**——完成率、失败分类分布、单次成功成本。只报一个一定会被玩坏（例如把 `budget_exceeded` 的门槛调高雅一点，完成率就好看）。
- **风险**：窗口期占用 R-5 的启动时间——这是刻意的。
- **量级**：—（等待期，可与 R-3 并行）。

#### R-5 `AgentLoop` 收敛为显式状态机

- **现状**：`run_inner` 一个函数 979 行（1389–2367），阶段（inbound → 组 context → LLM 调用 → 工具执行 → 持久化）只存在于控制流里；相邻的 policy 模块已经有 8 个（`retry.rs` / `model_fallback.rs` / `budget_guard.rs` / `compression_constants.rs` / `history.rs` / `e2e_prompt_cache.rs` / `image_context.rs` / `context.rs`）。
- **为何别扭**：阶段边界不可命名 → 不可单测、不可替换、不可对比。
- **建议方向**：频率表 ∪ 代码枚举 → 显式状态机，各阶段为有输入输出类型的独立单元。低频路径必须由**代码枚举**补齐（生产几周不出样，只按频率设计会漏掉 cancel 的各 reason、fallback、budget 中断、loop_detector 判定、approval 挂起恢复）。前后对比用 R-2 的终止原因分布做黄金基线。
- **风险**：**全清单唯一的高风险动作**；没有 R-1/R-2 做基线，它就是一次没人敢 review 的大 diff。
- **量级**：大。

#### R-6 D-009 提前修，D-008 押后

- **现状**：两者都记在 [runtime-layering-debt.md](docs/plan/zh/runtime-layering-debt.md)。D-009（`apply_mcp_server_selection` 先 clear 再 persist、失败不回滚）/ D-008（avatar PUT 双写路径）。
- **为何别扭**：按代码坏味道排序会把两条同权重；按「用户可感知失败 × 出现频率」排，D-009 是「刚选的工具一保存就没了」且静默——会变成工单，D-008 用户几乎感知不到。
- **建议方向**：先修 D-009（小改动 + 一条回滚语义的测试），D-008 押后。
- **风险**：低。
- **量级**：小。

#### R-7 新服务一律构造注入，存量 late-bind slot 逐步收编

- **现状**：[startup/context.rs](core/acowork-runtime/src/startup/context.rs) 里 15 个 `pub *_slot`（`Arc<Mutex<Option<Arc<dyn …>>>>`），D-006 / D-018 就是靠它补的位。
- **为何别扭**：与 AGENTS.md 的「Boot is a dependency graph, not a script」相矛盾——编译期不再保证依赖齐备、测试要手动补 slot、启动顺序从类型上消失。
- **建议方向**：新服务构造注入；存量按域收编。**需要红线支撑**，否则挡不住新代码继续走 slot。
- **风险**：一次性收编会引爆启动期改动面；只能增量。
- **量级**：持续。

### 3.2 观察到但未排期

| 观察 | 现状（实测） | 为何别扭 | 方向 |
|---|---|---|---|
| 上下文组装没有独立 owner | `compression_constants.rs` 243 / `history.rs` 4940 / `e2e_prompt_cache.rs` 1601 / `image_context.rs` 309 / `context.rs` 3007 分散在 agent 域 | 「发什么给模型」没有单一决定点，而它是成本与质量的第一决定因子 | 等 R-5 落地后单独立项 |
| Agent 上帝对象 | `agent_core.rs` 40 个 `pub fn` / 48 字段；`context.rs` 57 个 `pub fn`；`SharedAgentCore = Arc<RwLock<Option<Arc<AgentCore>>>>` 这类锁原语集中且锁序未文档化 | 锁序只存在于作者脑里 = 下一个死锁的伏笔 | 按能力面收窄成 config / session / tools / status 几个接口，并把锁层级写进模块注释 |
| service 层 trait 粒度不均 | 27 个 trait；`round_read.rs` 4 个方法 / `session_action.rs` 1 个 / `inbound_dispatch.rs` 1 个；另一头 `session_metadata.rs` 12 个、`agent_tools.rs` 12 个 | 读写不对称，薄透传与真实业务混在一起 | D-005 已把 `SessionAction` 与 `InboundDispatch` 分轨，分界值得推广 |
| 产品侧：配置字段元数据 | `config_impl.rs` 已是 `ConfigField` + `FieldPatch` 的 patch 语义，基础可用 | 缺「必填 / 推荐 / 可选 + 默认值来源」 | 补齐后前端能生成引导流程而不是配置表单 |
| 产品侧：偏好与教训的对外表达 | `self_identity.rs` 320 / `session_config/delta.rs` 172 / `working_stats_impl.rs` 已是「第二次不用重教」的基础设施 | 只对运行时内部可见 | 若对外表达成用户可查看、可删除的清单，叙事就变成可交付对象 |

---

## 4. 执行顺序与依赖关系

```mermaid
flowchart LR
  R1["R-1 TurnOutcome 枚举（数天）"] --> R2["R-2 run() 单点发射 + 打点（约 1 周）"]
  R3["R-3 拆 server.rs（机械，可并行）"] -.-> R2
  R2 --> R4["R-4 固定观测窗口 2–4 周"]
  R4 --> R5["R-5 显式状态机（大，高风险）"]
  R6["R-6 修 D-009（小）"] -.-> R4
  R7["R-7 构造注入 + 收编 slot（持续）"] -.-> R5
```

**为什么打点必须早于状态机重构**（这是整张表的理由）：

1. 要让 loop 变成显式状态机，必须先有办法证明重构前后行为相同。今天终止 / 重试 / fallback / budget / 压缩五套逻辑的交界处没有任何一处能读到「这一轮最后怎么结束的」，191 处 `tracing::` 没有人消费。
2. 有了终止原因枚举，重构验收从「我觉得这样更清楚」变成「分布一致，或差异可解释」。没有它，一次循环重构会直接变成没人敢 review 的大 diff。
3. 优先级只能来自频率，而现在没人知道频率——`run_inner` 的 5 套策略里哪条最常走，没有任何数据。

**并行的边界**：R-3 与 R-1/R-2 正交、零行为变更、可 review 机械验证，因此可以同时开工；但**搬迁 commit 必须与枚举引入 commit 分开**，否则 review 无法区分「搬文件」与「改行为」。

---

## 5. TurnOutcome 枚举设计要求

### 5.1 先解决同名冲突（开工第一步）

`TurnOutcome` 这个名字已经被占用两次：

- `middleware/domain/agent/intent_turn.rs:330` 的 4 变体枚举，服务于 Chat 终态行写回（`AgentLoop.turn_outcome` → `close_turn_round` → `conv.end_round(status)`，status 是 `&str`）；
- `core/acowork-external-runtime` 里也有一个同名结构体（11 处引用）。

**决策要求**：要么把 loop 的新枚举建成 `intent_turn::TurnOutcome` 的超集并把 Chat 终态映射收敛成一次穷尽 `match`（推荐，避免两套词表漂移），要么在 `model` 层另起一个名字（例如 `TurnEnd` / `TurnTermination`）并明确「Chat 终态是它的一次投影」。无论选哪条，**不允许出现两个并存、各自演化的 `TurnOutcome`**。

### 5.2 硬约束：禁止 stringly-typed 变体

反面教材就在本仓——[cancellation/reason.rs:21](core/acowork-runtime/src/middleware/domain/cancellation/reason.rs#L21)：

```rust
pub enum CancellationReason {
    …
    BudgetExceeded(String),
    /// Internal error path used by callers that need to surface a non-standard
    /// abort reason without adding a new enum variant.
    Error(String),
}
```

注释自己写了「给不需要新增变体的调用方使用」。这种自由文本逃生舱的代价是：半年后统计「`Error("...")` 里都有什么」只能靠正则，统计不出任何有意义的分类。同类问题还有 `BudgetCheckResult::Exceeded { reason: String, action: String }`。

**因此**：

- 枚举变体**只表达分类**；自由文本、错误消息、模型名、路径一律放**独立的结构化字段**，不进变体、不进 payload 的分类位。
- 细节字段的类型也要窄：错误走 `RuntimeError` 已有的分类方法（`is_retryable` 那类），不要一段 `format!` 出来的 String 当字段。

### 5.3 变体集合来自代码枚举，不来自想象

已有出口就是候选集（实测）：

| 来源 | 已有类型 | 对应终止语义 |
|---|---|---|
| [cancellation/reason.rs:21](core/acowork-runtime/src/middleware/domain/cancellation/reason.rs#L21) | `CancellationReason` 7 变体 | 用户 Stop / Pause / DebugStop / IterationLimit / BudgetExceeded / SessionClosed / 内部错误 |
| [retry.rs:53](core/acowork-runtime/src/middleware/domain/agent/retry.rs#L53) | `RetryAction::{…, GiveUp}` | 重试阶梯耗尽后的放弃 |
| [model_fallback.rs:69](core/acowork-runtime/src/middleware/domain/agent/model_fallback.rs#L69) | `ModelFailure` 3 + `DegradationStep` 4 | 余额耗尽 / key 拒绝 / 不可达；换到了哪一级 |
| [budget_guard.rs:106](core/acowork-runtime/src/middleware/domain/agent/budget_guard.rs#L106) | `BudgetCheckResult::Exceeded` | token / cost 预算中断 |
| [loop_detector.rs:28](core/acowork-runtime/src/middleware/domain/agent/loop_detector.rs#L28) | `LoopDetectionResult` + `ResponseLevel::Break` | 循环判定终止 |
| [intent_turn.rs:330](core/acowork-runtime/src/middleware/domain/agent/intent_turn.rs#L330) | `TurnOutcome` 4 变体 | Chat 终态（`Completed` / `Aborted` / `Waiting` / `Failed`） |

### 5.4 形状要求

- 纯 `model` 层类型（`core/acowork-runtime/src/model/`），不依赖 `middleware`，不开行为 PR。
- `Copy`/`Clone`、`PartialEq`、`as_str() -> &'static str`（照 `ModelFailure::as_str` / `DegradationStep::as_str` 先例），稳定字符串是打点与日志的契约。
- 预留扩展空间：**不要把所有失败压进一个 `Failed`**；需要容纳未来新增的终止分类（讨论中未决的任务级维度也要留位，见 §6）。
- 与 Chat 终态的关系必须是穷尽 `match` 的投影函数，不能是 `as_str()` 透传字符串（现在 `close_turn_round` 把 `"failed"` 当字符串字面量用，见 [loop_.rs:1310](core/acowork-runtime/src/middleware/domain/agent/loop_.rs#L1310)）。
- 构造点唯一：只在 `run_inner` 的返回处；`close_turn_round` 只读不推断。

---

## 6. 遗留分歧（未解决，不阻塞第 1 步）

**TurnOutcome 应该是任务级还是轮次级？**

- 主持（Architect.TB）主张**一次设计进去**：终止原因 + 跨轮累计 + 外部派发来源。理由是 runtime 里没有 Task / Goal 一等对象——只有 session 与 round，session 由外部 dispatch 创建，因此自主性、无人派单任务、跨会话经验沉淀在当前数据结构里没有挂载点；只做轮次级，会对同一批文件改两遍。
- SSE 与 Ponytail **未回应**，本项列为待议。

**处理方式**：不阻塞 R-1 开工。但枚举定义时**必须留扩展位**（§5.4 第三条），使任务级维度日后可作为新增变体 / 新增独立字段加入，而不是推翻重来。

---

## 7. 行动清单（按序）

| # | 行动 | 量级 | 备注 |
|---|---|---|---|
| 1 | 定义 `TurnOutcome` 枚举 + 失败分类，纯 model 层类型，不开行为 PR | 数天 | 禁止携带自由文本的变体；变体集合来自上表代码枚举；先解决同名冲突（§5.1） |
| 2 | `run()` 返回值单点化 + 打点上线 | 约 1 周 | 发射只收在 `run()` 返回处（`close_turn_round` 是现成单点），不得撒进 11 个 impl 分片；零频路径进入即发事件 |
| 3 | 并行：拆 `server.rs`（9978 行）为挂载式子 router（session / skills / uploads / search 各自成模块，`server.rs` 只留组装） | 机械重构 | 与打点正交、零行为变更、可机械 review，故可并行；搬迁 commit 与枚举 commit 分开；建议同时加单文件行数红线（如 >1500 行报警），入口是 `run_all_redlines` |
| 4 | 固定观测窗口 2–4 周 | — | 不用「样本够了」这类浮动条件；指标三者同屏：完成率 / 失败分类 / 单次成功成本 |
| 5 | 频率表 ∪ 代码枚举 → `AgentLoop` 收敛为显式状态机（inbound → 组 context → LLM → 工具 → 持久化），各阶段为有输入输出类型的独立单元 | 大 | 全清单唯一高风险动作；用打点序列做重构前后黄金基线；低频路径由代码枚举补齐 |
| 6 | D-009 提前修，D-008 押后 | 小 | 按「用户可感知失败 × 出现频率」排序，而非按代码坏味道排序 |
| 7 | 新服务一律构造注入，存量 late-bind slot 逐步收编 | 持续 | 与 AGENTS.md「boot is a dependency graph」自相矛盾；需要红线支撑，否则挡不住新代码继续走 slot |

---

## 8. 风险提醒

1. **名字撞车**：`TurnOutcome` 在 `intent_turn.rs` 和 `acowork-external-runtime` 都已存在；不先做合并/改名决策就开工，会得到一个仓库里三个 `TurnOutcome` 的局面。
2. **发射点失控**：R-2 的价值全在「只有一处」。一旦允许在 11 个 impl 分片里随手打点，就退回今天的 191 处 `tracing::`。
3. **只报一个指标**：完成率单独看一定可以被「调高预算阈值」这类动作玩好看；三者同屏是硬要求，不是建议。
4. **以频率设计低频路径**：窗口 2–4 周内看不到的路径不是不存在（cancel 各 reason、fallback、budget 中断、loop_detector 判定、approval 挂起恢复），必须由代码枚举补齐。
5. **把 R-3 和 R-1/R-2 混在一个 commit**：机械搬迁的 diff 会淹没语义变更，review 失效。
6. **红线缺位**：单文件行数红线、slot 收编红线都还不存在（`dev/ci.sh` 目前没有任何按行数断言的检查）；没有红线，前脚搬完的文件后脚长回去。
7. **实测值与口头数字不一致**：`service` trait 数（27 而非 45）、`CancellationReason` 变体数（7 而非 8）、`loop_detector.rs` 不是 `AgentLoop` 分片、`docs/plan/zh` 共 46 个 md（其中 `*-plan.md` 35 / `*-debt.md` 2）——所有数字以 §2 表为准，引用于任何对外材料前请复测。

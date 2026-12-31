# 群聊多 Bot 协作（主持—参与者）· 实施计划

- 日期：2026-12-31
- 状态：提议中，**本文件只定义设计与切片，不改代码、不写 ADR**
- 关联：[ADR-137 群消息路由判定](docs/adr/zh/ADR-137-group-message-routing-decision.md)、[ADR-135 群聊 chat 子代理](docs/adr/zh/ADR-135-subagent-in-package-orchestration.md)、[ADR-106 Chat 行与执行回合](docs/adr/zh/ADR-106-chat-execution-reference-projection.md)、[ADR-076 多用户与单发起人](docs/adr/zh/ADR-076-multi-user-account-system.md)
- 实施时同 commit 补 ADR-138（zh 正本 + en 对照，规则见 [docs/adr/en/README.md](docs/adr/en/README.md)），建议文件名 `adr-138-group-panel-multi-bot-collaboration.md`
- 参考同风格计划：[group-message-routing-plan.md](docs/plan/zh/group-message-routing-plan.md)

---

## 0. 与既有实现的差异 / 需确认点（先读这段）

本计划每一条都回到代码上核过。以下 12 处与讨论时的描述**不符或更精确**，实现以本节的代码事实为准：

1. `core/acowork-core/src/intent/chat_kinds.rs` **不存在**：`chat_kinds` 是 [core/acowork-core/src/intent.rs](core/acowork-core/src/intent.rs) 里的内联模块（:251-375）。
2. `apps/acowork-desktop/src/components/chat/GroupChatPromptCard.tsx` 与 `canGovernGroup` **不存在**。真实的群设置卡片是 [GroupRouteCard.tsx](apps/acowork-desktop/src/components/chat/GroupRouteCard.tsx)（`/api/chat-sessions/{id}/route` 的 GET/PUT，权限由服务端返回的 `editable` 决定，前端只镜像），治理判据 `canGovern` 在 [views/pm/pmMembers.ts](apps/acowork-desktop/src/views/pm/pmMembers.ts)。新卡片照这个形状写，不要再造一个权限函数。
3. **群级 "chat.md" 机制不存在。** ADR-135 已退役 ADR-099 的 per-session `chat.md`（[chat_prompt.rs](core/acowork-core/src/chat_prompt.rs):9-12、[subagents.rs](core/acowork-runtime/src/middleware/domain/package/subagents.rs):758-770）。现存两样东西：聊天子代理身份 `subagents/chat/prompts/system.md`（全平台一份，[chat_prompt.rs](core/acowork-core/src/chat_prompt.rs):33-38），以及群级可编辑的 `route_prompt`（[chat_sessions.rs](core/acowork-user/src/chat_sessions.rs):646-649）——但 `route_prompt` **只喂给 routing 判定那一次调用**（[group_route/context.rs](core/acowork-gateway/src/middleware/domain/group_route/context.rs):226），不进 chat host 的提示词。所以「并发议题规则」不能塞进 `route_prompt`，必须走 §6 的注入块。
4. **sweeper 已经不再写 chat 行。** ADR-105 D5 的 2026-11-06 修订之后，超时回执是内存态告警（`record_delivery_alert` + `no_response`，[sweeper.rs](core/acowork-gateway/src/middleware/domain/intent/sweeper.rs):191-202），外加给发起方（仅当发起方是 agent 实例）推一条 `kind=response` 的 intent（:212-249）。`is_system_fallback` 这个字段**不存在**；`IntentMeta` 上的是历史遗留的 `fallback: Option<bool>`（[chat_sessions.rs](core/acowork-user/src/chat_sessions.rs):338-349）。**后果**：不能把超时当"这条参与者已经答了"——见 §7.4 的确定性兜底。
5. **agent_message 已经能带 `meta.mentions`。** 字段在 `IntentMeta` 上早已声明（[chat_sessions.rs](core/acowork-user/src/chat_sessions.rs):284-288），写入侧没有任何"只许 user 行"的校验，随行持久化。缺的只是写者（`append_chat_answer` 不填）和读者（`rowToTargets` 只看 `user_message`）。数据模型增量因此比预估小得多。
6. `rowToTargets` 第一行是 `if (row.to) return [row.to]`（[GroupChatPanel.tsx](apps/acowork-desktop/src/components/chat/GroupChatPanel.tsx):312），而 agent_message 的 `to` 就是 `env.from`（[subagent_host.rs](core/acowork-runtime/src/middleware/domain/package/subagent_host.rs):1673-1694）——人类。**多 TO 胶囊必须先判 `mentions` 再看 `to`**，否则永远不生效。
7. `params_json.chat_kind` 的**唯一**运行时读者是 `is_group_surface`（[chat_turn.rs](core/acowork-runtime/src/middleware/domain/agent/chat_turn.rs):28-30，判据是"非 `user_agent` 即群"）与它派生的会话键（[inbound_dispatch.rs](core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs):814-824）。两个新取值按这个判据天然算群，不用改；但 `chat_kind` 另有一处只做 usage 记账（值落库为空白，[loop_context.rs](core/acowork-runtime/src/middleware/domain/agent/loop_context.rs):1952-1959），不参与判定。
8. **chat-face 的并发机理与讨论时的描述不同。** `session_task` 只在空闲时读 `inbound_rx`（[session_task.rs](core/acowork-runtime/src/middleware/domain/agent/session/session_task.rs):1006、1106），所以第二条 `ChatMessage` 其实是排在通道里等上一轮结束，**不是插进第一轮中间**。真正的缺陷有两个：`TurnTerminalHub` 每条 session 只有一个 waiter（[subagent_host.rs](core/acowork-runtime/src/middleware/domain/package/subagent_host.rs):350-374），同一 chat session 并发两轮会互相顶掉 waiter，先到那轮只能靠 Idle/超时兜底；且 `RoutedIntent::NextTurn` 不记 pending 行（[session_manager.rs](core/acowork-runtime/src/middleware/domain/agent/session/session_manager.rs):80-82），人看不到"在等"。修法方向不变（chat-face 串行 + 排队可见），落点见 §7.3。
9. **participant 的 initiator 落点要改口径。** chat host session 的 `initiator` 是 bot 自己（[subagent_host.rs](core/acowork-runtime/src/middleware/domain/package/subagent_host.rs):1404-1410，`parent_instance_id`），不是 host agent；host agent 成为 initiator 的是它**派生出的执行 session**（`chat_dispatch(..., Some(projection.to))`，[intent_send.rs](core/acowork-runtime/src/middleware/domain/tools/builtin/intent_send.rs):422-428，`projection.to` = `env.from`）。因此 `panel_root` 打在**执行 session** 的 `SessionMeta` 上（[session_meta.rs](core/acowork-core/src/session_meta.rs):900+），chat host session 不分议题、也不打 `panel_root`（(agent, 群) 一个）。
10. **`is_chat_turn` 只认 `router_eligible` 的 origin**，即只有 `kind == "user_message"`（[intent.rs](core/acowork-core/src/intent.rs):130-137 + [chat_turn.rs](core/acowork-runtime/src/middleware/domain/agent/chat_turn.rs):111-118）。主持/参与者投递**必须**用 `kind: "user_message"`；用 `"request"` 会落到 `route_intent_legacy` 的执行 session，答案不会变成 chat 行。
11. **一个永不回来的参与者会让"全到齐才唤醒 host"永久挂起**（超时上限是 `[intent] response_timeout_secs`，默认 3600s，见 [sweeper.rs](core/acowork-gateway/src/middleware/domain/intent/sweeper.rs):25-28 与第 4 条）。必须给一条确定性兜底，见 §7.4。
12. `IntentMeta` 是存储边界的白名单：**未声明的 meta 键会被静默丢弃**（[chat_sessions.rs](core/acowork-user/src/chat_sessions.rs):273-280 的注释写明了这个坑）。新增 `panel_root` / `panel_close` 必须同时在 `IntentMeta` 上加字段，否则 Gateway 写了、读回来没了。

---

## 1. 问题陈述（结论先行）

群聊里现在只有**人类 → 单 bot**这一种"多轮"形态：

- 人类一条 `user_message` 带 N 个 mentions，[deliver_mentions](core/acowork-gateway/src/adapter/http/intent/chat.rs):685-823 就对这 N 个 target **各投一条独立 delivery**，并行、互不相识，各自回一条 `agent_message`。谁也不知道别人说了什么，没有"一个议题"的概念。
- bot 与 bot 之间唯一的通道是 `intent_send` 工具（instance_id 寻址、`kind="request"`），而 ADR-106 D12 明确决定 agent↔agent 的交换**不写 chat 行**——它只活在执行 session 的投影里。人类在群里看不到。
- `agent_message` 写进转录就结束了：[chat_append](core/acowork-gateway/src/adapter/http/intent/chat.rs):159-254 写行之后只做 mailbox 的 `mark_answered` 与活动戳，**没有任何下游把这一行变成一次投递**。

于是"@ 两个 bot 让它们讨论"这件事在 ACowork 里做不了。

**结论**：在群聊里引入**主持—参与者（星形）模式**。人类 @ 两个及以上 bot 时，第一个是 host，其余是 participant；host 负责开局、点名、汇总结论，participant 只回答 host。全部状态从会话转录推导，不新增隐藏内存状态。

---

## 2. 设计

### 2.1 触发与角色

| 场景 | 行为 |
|---|---|
| 人类 `user_message`，`mentions.len() >= 2` | 进入主持模式。`host = mentions[0]`，`participants = mentions[1..]`；只投 host 一条 delivery |
| 人类 `user_message`，`mentions.len() == 1` | **完全不变**（现有单 @ 路径） |
| 人类 `user_message`，`mentions` 为空 | **完全不变**（ADR-137 的 `auto_route` 判定卡 / 归档） |
| 群开关未开（§2.5） | 老的 N 路 fan-out 保底，行为逐字节不变 |

- 议题身份 `panel_root` = 根行 `message_id`。写进链上每一行 `meta.panel_root`，并随每次投递携带。
- `host` / `participants` 由**根行的 `meta.mentions` 推导**（`mentions[0]` 是 host），不新增表、不新增会话字段。
- 根行的 `meta.mentions` 仍然是**人类打的名字全表**（[chat.rs](core/acowork-gateway/src/adapter/http/intent/chat.rs):564-569 现状不变）——"谁被人类 @ 了"和"谁这轮被叫到"是两件事，前者在根行，后者在 host 的行上。

### 2.2 状态机（全部从转录推导，重启安全）

所有判据都只读本 `panel_root` 的行（`meta.panel_root` 相同、或就是根行）：

1. **host 的 `agent_message` 且 `mentions` 非空且全部 ∈ participants** → 对每个被点名的 participant 各投一条 delivery（`from_instance` = host agent 实例，`kind = "user_message"`，`chat_row_id` = 这条 host 行的 `message_id`，这样 participant 的答案行 `in_reply_to` 指向它）。
2. **participant 的 `agent_message`（带 `panel_root`）** → 只计数。本轮被点到的参与者**都**有了答案行之后，合并成**一次**唤醒 host，载荷是这几条回复的正文与作者。
3. **host 的 `agent_message` 且 `mentions` 为空** → 自然静默。不是"关闭"，发起方随时可以继续问。
4. **只有议题发起方（最初那个人类 A）能结束**：
   - 入口一：A @host 并在请求里带 `panel_close`（前端按钮走同一入口）；
   - 入口二：`POST /api/intents/mentions` 的 `MentionRequest` 新增可选 `panel_close: bool`。
   A 要求收口后，host 给最终结论；这一行的 `meta.panel_close = true` **由 Gateway 盖章**，不靠模型自报（见 §5.2）。
5. **人类 B 的消息与 A 的议题无关**：没有 `panel_root` 的 `user_message` 走各自正常路径（@谁投谁 / ADR-137 判定卡 / B 自己开的新议题）。**人类消息不得结束别人的议题**：`panel_close` 只在"发起方 == 本行 `from`"时生效，否则拒绝。
6. **participant @ 别人（或 @ 自己）** → 不投递，只写一条 audit 日志（`tracing::info!`），**不写 `system_notice`**（不往转录里加噪音）。这条规则由 kernel 的纯函数判定，属于"越界点名"，与"host 点了不在名单里的名字"同一分支。
7. **host 也是参与者**：每轮要有自己的看法。收口时给的是"我的意见 + 各位的意见 + 分歧在哪"的结论，不是复述式总结。这靠 §6.2 的提示块做软约束。

### 2.3 硬约束（用户明确要求，破例需回到 ADR）

1. **不加轮次硬上限。** 约束写在主持模式追加的提示词里（软性，如"建议在第 N 轮附近开始收敛"），N 在群聊右侧面板可改（默认 4）。
2. **不加墙钟硬指标。** 不设"议题最多存活多久"之类的计时器。停不下来的风险由**「只有被点名才自动唤醒」**这条结构性规则消解：host 不点名就没人被唤醒，participant 之间互不可见、互不投递，链路无法自延长。
3. **不自造超时计时器。** 单条投递本来就有响应期限（`[intent] response_timeout_secs`）与失联短路，由既有 sweeper 负责。本计划不新增任何定时器。
4. **不改 `chat_history_read` 的窗口上限**，不改任何 chat agent 的 prompt / 工具面 / 模型配置（除了 §6 的追加块）。

### 2.4 与既有不变量的关系

- **执行 session 只有一个发起方，非发起方只读**（ADR-076 决策 4）：participant 的投递 `from_instance` = host agent 实例，于是 participant 派生出的执行 session 的 `initiator` = host agent（第 9 条已核实其落点），人类进去是只读。不破这条不变量。
- **Gateway 边界**：Agent 私有数据只经 Runtime HTTP 读写。本计划在 Gateway 侧只读 chat 行（`chat_client::read_messages`）与写投递，**不碰任何 agent 私有目录**（`run_gateway_fs_redline` 不触发）。
- **ADR-106 D12**：chat 只记对话。participant 的回答是 `agent_message` 行（对话），符合 D12；不把执行输出复制进转录。

### 2.5 群级开关

「多 Bot 协作」在群设置里有开关（`panel_enabled`，默认 **关**）。理由：

- 多 @ 的投递语义会从"N 路并行回复"变成"只有第一个回"，这是**可见的行为变化**，不能让用户在不知情时踩到（§11 风险 1）；
- 关掉开关就等同于完全回退，这是最干净的回滚开关，与 ADR-137 的 `auto_route` 同一个形状。

---

## 3. 为何这样设计

### 3.1 星形拓扑消解了环路与预算问题

自由 A→B→A 的 mesh 有三个结构性毛病：

- **环路**：A 点名 B、B 又点名 A，没有任何一条转录里的事实能终止它；
- **扇出爆炸**：每个 bot 都可能点 N 个 bot，第 k 层就是 N^k 条投递与 N^k 次模型调用；
- **所有权缺失**：没有人对"这个议题什么时候算完"负责，人只能干等。

星形拓扑（hub = mentions[0]）把三者一次消掉：**边只有 host↔participant 两个方向，且 participant 的出边被砍掉**（第 6 条：participant 的 @ 不入图）。于是图是深 2 的星，最坏情形是「host 每轮点全部 participant」，一轮的投递数 = |participants|，与层数无关。收敛责任也明确落在 host 一个人身上——它是一个可以在提示词里被约束的对象，而不是一群互不通信的 bot 的涌现行为。

### 3.2 无硬上限为何不会失控

- **触发是被动点名的，不是定时/自发。** 只有 host 的 `agent_message` 里出现某个 participant 的名字，那条边才存在。host 不点名（第 3 条），链路就停在那——**这是静默而不是关闭**，人可以继续说话，但它不会自转。DRY。
- **participant 不能互相唤醒。** 第 6 条把非 host 的 mentions 变成审计日志，所以不存在"两个 participant 互相客气 100 轮"的形态。
- **每一轮都要花钱、都要经过一次完整的模型调用**，而每一次调用都落在既有的 intent 投递与预算/限流路径上（`wake_and_deliver` + 既有的 provider 桶）。软性轮次提示（"建议在第 N 轮附近开始收敛"）与人可见的「第 N 轮」计数共同作用：模型有收敛信号，人有更便宜的手段（结束议题按钮）。
- **硬上限的真实代价**：它会在模型正要给出关键结论的那一轮把它掐断，并写出一条"达到上限"的转录噪音。为了省下极少数跑飞的场景而破坏正常路径，是错的取舍。

### 3.3 为什么不新增隐藏状态

如果"待回复集合""这是第几轮""这个议题开着没"存在 Gateway 内存里：重启即丢，多机部署即错，且必然与转录漂移（重启后转录还在、内存没了，人看到的与系统认的是两回事）。全部从转录推导的代价是每次判定多读一页 chat 行（既有有界读，`chat_client::read_messages`），收益是**任何一次重启、任何一次漏触发，下一次有人写行时都自动自愈**。

---

## 4. 数据模型增量（最小）

| 位置 | 增量 | 说明 |
|---|---|---|
| [core/acowork-user/src/chat_sessions.rs](core/acowork-user/src/chat_sessions.rs) `IntentMeta` | `panel_root: String`、`panel_close: bool` | 必须声明（第 12 条：未声明即被丢弃）。`mentions` **已存在**（:288），无需新增 |
| 同上 `ChatSession` | `panel_enabled: bool`、`panel_rounds_hint: u32`（默认 4）、`panel_prompt: Option<String>` | 与 `auto_route` / `route_prompt` 同形（:639-649），同走一个 owner-or-admin 门禁的写入口（照 `set_route_options` :1709） |
| [core/acowork-core/src/session_meta.rs](core/acowork-core/src/session_meta.rs) `SessionMeta` | `panel_root: Option<String>` | 打在**执行 session** 上（第 9 条），用于 §7.1 的候选过滤与 §7.2 的历史窗口过滤。需要 [acowork-sqlite](core/acowork-sqlite) 的 sessions 表加一列 |
| [core/acowork-core/src/intent.rs](core/acowork-core/src/intent.rs) `chat_kinds` | `GROUP_PANEL_HOST = "group_panel_host"`、`GROUP_PANEL_PARTICIPANT = "group_panel_participant"` | 词表落在 :251-375 那个模块里 |
| 投递 `params_json` | 新增 `panel` 对象：`{ root, role, roster:[{id,label}], round, rounds_hint, close }` | `chat_kind` 只表达"是什么模式"；名册/轮次/收口是要传给 Runtime 的数据，放 `params`（既有关键 `message` / `chat_kind` 不动） |

**不新增**的表、会话、身份、部署级开关。`host` / `participants` / 轮次 / 待回复集合全部推导。

---

## 5. 模块落点与接入点

### 5.1 新模块：`core/acowork-gateway/src/middleware/domain/group_panel/`

照抄 [group_route](core/acowork-gateway/src/middleware/domain/group_route/mod.rs) 的三件套（pure kernel / context / service），分层照旧（domain → 不 import adapter）：

| 文件 | 层 | 内容 |
|---|---|---|
| `kernel.rs` | 纯 | `PanelRoster { host, participants }`、`parse_mentions(body, roster) -> Vec<id>`（@名字 → 名册内 instance id，命中不在名册的只进 `off_list`）、`PanelState { root, round, pending: Vec<id>, answered: Vec<id>, closed: bool }`、`derive(rows, root) -> PanelState`、`next_wake(state) -> Option<Wake>`。**无 I/O、无 `reqwest`、无 `tokio`**，纯值进纯值出，单测全在这层 |
| `context.rs` | 有界读 | 复用 [group_route/context.rs](core/acowork-gateway/src/middleware/domain/group_route/context.rs) 的 `eligible_agents`（:74-110）与 `RouteContext::label_of`（:45-52）装配名册**，不另造一份**；有界读本议题的行（`chat_client::read_messages` + `chat_page::apply_page_budget`，同一套上限） |
| `service.rs` | 编排 | `on_user_round(...)`（根行落地后：只投 host）、`on_agent_row(...)`（新 `agent_message` 落地后：判定下一跳）、`wake(host, payload, deterministic_id)`（`state.intent_delivery.wake_and_deliver`，与 deliver_mentions 同一条投递原语）。**与既有功能失败无关的静默：判定失败不改变已落地的行**（照 group_route/service.rs 的"best-effort 且静默"） |

**幂等键**（照 `fallback-{request_id}` / `round:{id}` 的既有写法）：唤醒 host 用 `panel:{panel_root}:wake:{host_row_id}` 作 `chat_row_id`，重复触发由 session 的 `already_seen` 去重（[subagent_host.rs](core/acowork-runtime/src/middleware/domain/package/subagent_host.rs):1296、`chat_inbound_idempotency_key`）。

### 5.2 接入点（只有两处）

1. **[core/acowork-gateway/src/adapter/http/intent/chat.rs](core/acowork-gateway/src/adapter/http/intent/chat.rs) `deliver_mentions`（:396）**
   - 在 :486-520 的寻址阶梯之后、:685 的 targets 循环之前插一段：`targets.len() >= 2 && session.panel_enabled()` → `targets = [targets[0]]`，并记 `panel_root = row_id`。
   - 行 meta 多写一个 `panel_root`（根行自身的 `panel_root` = 自己的 `message_id`）。
   - 投递的 `params` 走 §4 的 `panel` 对象，`chat_kind` 用 `group_panel_host`。
   - `panel_close` 请求（§2.2 第 4 条）也在这里校验"发起方 == 本行 from"，通过后把 `close: true` 放进 `panel` 对象。
   - **不动的部分**：:528-540 的名册门禁、:564-593 的 row meta、单 @ 与无 @ 两条路径。
2. **[chat.rs](core/acowork-gateway/src/adapter/http/intent/chat.rs) `chat_append`（:159）**
   - 取到 `kind == agent_message` 且该会话 `panel_enabled` 时：读本议题的行 → `kernel::parse_mentions` 给这一行**盖 `meta.mentions`**（第 5、6 条；`parse` 在 kernel，写行在 data model，合规）→ append 完成、`mark_answered` 之后调 `service::on_agent_row`。
   - 收口盖章：若本议题有 A 的 `panel_close` 请求且尚无 `panel_close` 行，则这条 host 行盖 `meta.panel_close = true`。
   - **顺序纪律照既有**：先 append（终态判定基于已落盘的事实），再 `mark_answered`，最后 `on_agent_row`。判定失败只 warn，不回滚行。

### 5.3 参与方投递的参数（`DeliveryRequest` 形状）

```
from_instance   = host agent 实例 id        // initiator = host（第 9 条）
target_instance = participant 实例 id
kind            = "user_message"             // 必须，否则不进 chat face（第 10 条）
chat_row_id     = host 行 message_id         // participant 的答案行 in_reply_to 指向它
in_reply_to     = 同上
source_chat_session_id = 群 chat session id
conversation_id = ""                          // 人类/群路径既有约定
params_json     = { message, chat_kind: "group_panel_participant", panel: {...} }
```

唤醒 host 的投递同理，`target_instance = host`、`chat_kind = "group_panel_host"`、`message` 是合并后的几条回复（带作者名）。

---

## 6. 提示词注入

### 6.1 载体

- `params_json.chat_kind` 新增两个取值（§4）；Runtime 侧 `is_group_surface` 天然把它们当群（第 7 条）。
- 名册/轮次/收口放在 `params_json.panel`，不要从提示词文本里反解。
- 追加块拼在当轮 user 文本之后（与 `chat_turn_prompt` 的 `[attachments]` 行同一手法：[chat_turn.rs](core/acowork-runtime/src/middleware/domain/agent/chat_turn.rs):157-164），**不进 system prompt**——system prompt 要字节稳定（[chat_prompt.rs](core/acowork-core/src/chat_prompt.rs):14-16，保 provider 前缀缓存命中）。
- 拼装函数落 [chat_turn.rs](core/acowork-runtime/src/middleware/domain/agent/chat_turn.rs)（纯函数，可单测，与 `chat_turn_prompt` 同一模块，两者一起被 `chat_turn` 的调用方使用）。

### 6.2 host 追加块

```
[主持模式] 你是本议题的主持（第 N 轮，软性建议在第 H 轮附近开始收敛）。
参与者：- <label> — <instance id>：<画像>   （名册来自 group_route::context::eligible_agents）
规则：
- 需要某位参与者发表意见时，在正文里用 @<名字> 点名；不点名即本轮结束。
- 材料够了就直接给结论，不要为了多问一轮而多问一轮。
- 你自己也是参与者：给结论时先讲你的判断，再讲各位的意见，并标出分歧。
- 不要 @ 名单之外的任何人。
（群自定义协作规则：<panel_prompt>，空则省略）
```

### 6.3 participant 追加块

```
[参与者模式] 群成员 <A 的显示名> 发起了这个议题，主持 <host 的显示名> 点了你的名。
只回答主持的问题；不要 @ 任何人（包括主持和自己）——点名不产生任何投递。
原始问题：<根行正文>
这一轮主持人问你的：<host 行正文>
```

### 6.4 并发议题提示（替代讨论里的"chat.md 规则"）

第 3 条已核实：群级 chat.md 不存在。这条规则改为两处注入，都不新增机制：

1. **随 `panel` 块注入**（同一轮，只在主持模式下附加；因为"多个议题"只可能出现在有 panel 的群里）：
   ```
   [同一群可能同时有多个议题] 收到哪条消息就答哪条；不同发信人的问题分别回应，
   不要把两个议题混成一段；本轮只涉及一个议题时不要接另一个的话头；拿不准归属时
   按发信人和话题就近作答，不要合并。
   ```
2. **全平台 chat 身份的一句**（可选、独立提交）：写进 [default_chat_agent.md](core/acowork-core/src/default_chat_agent.md)，即 `DEFAULT_CHAT_AGENT_PROMPT`。注意它只对**新播种/重置**的实例生效，既有实例的 `system.md` 是用户可编辑的（[chat_prompt.rs](core/acowork-core/src/chat_prompt.rs):33-38），所以这条是"锦上添花"，第 1 条才是真正的覆盖。

---

## 7. 多议题并发隔离

同一个群里两个议题同时开着，是这套设计的必然场景（A 开议题一，B 开议题二）。四条改动，缺一条都会串。

### 7.1 执行 session 的候选过滤带上 `panel_root`

- 位置：[chat_candidates.rs](core/acowork-runtime/src/middleware/domain/agent/session/chat_candidates.rs) 的 `CandidateQuery`（:51-57）、`is_visible`（:99-115）、`is_own`（:119-131），以及 `ChatScopeRule::allows`（:78-88）。
- 规则：`CandidateQuery` 增加 `panel_root: Option<&str>`；当它非空时，只有 `meta.panel_root` 相同的会话算可见（`meta.panel_root` 为空的旧行不算）。
- 为什么必须有：participant 的 delivery `from_instance` = host agent，同一个 host 在同一群里开两个议题时，两个议题的 `initiator` 都是它（第 9 条）—— `is_own` 无从区分，`GET /sessions?...` 会把议题一的执行 session 列给议题二。
- 开新议题要**明确用 `Target::New`**（[intent_send.rs](core/acowork-runtime/src/middleware/domain/tools/builtin/intent_send.rs):425-428 的默认分支），且新的执行 session 在创建时从 `params.panel.root` 打上 `panel_root`（`route_intent_session` / `chat_dispatch` 各加一个入参）。

### 7.2 `chat_history_read` 按 `panel_root` 过滤

- 位置：[chat_history_read.rs](core/acowork-runtime/src/middleware/domain/tools/builtin/chat_history_read.rs):89+（工具）、[traits.rs](core/acowork-core/src/tools/traits.rs):107-147（`ToolContext`）、网关侧 [chat.rs](core/acowork-gateway/src/adapter/http/intent/chat.rs):48-78（`chat_history_read` + `ChatHistoryQuery`）。
- `ToolContext` 加 `panel_root: Option<String>`（两个构造点都要填：[loop_.rs](core/acowork-runtime/src/middleware/domain/agent/loop_.rs):811、[loop_tools.rs](core/acowork-runtime/src/middleware/domain/agent/loop_tools.rs):170）。
- 来源优先级：执行 session 的 `SessionMeta.panel_root`（持久）> 当轮 `params.panel.root`（chat host 的一轮，因为 chat host session 不分议题，第 9 条）。
- 过滤放在**工具侧**（拿到 `panel_root` 就只留 `meta.panel_root` 相同的行），网关与 user 服务不动。**已知天花板**（打 `ponytail:` 注释）：议题行稀疏时一页可能只剩几行，agent 需要自己用 `offset` 翻页。升级路径是给 `/api/intents/chat-history` 加 `panel_root` 查询参数、由 user 服务过滤——等真的出现"翻页翻不到"再加。

### 7.3 chat-face 的投递改成排队，而不是并发

**已核实的机理**（第 8 条）：`session_task` 只在空闲时读 `inbound_rx`，所以并发两轮在 session 层其实是被通道串起来的；真正坏掉的是 chat-face 的 dispatch 层：

- `TurnTerminalHub` 每条 session 只有一个 waiter（[subagent_host.rs](core/acowork-runtime/src/middleware/domain/package/subagent_host.rs):364-374），第二个 `register` 顶掉第一个 → 先到的那一轮拿不到 terminal，只能靠 `wait_for_subagent_turn` 的 Idle 宽限/超时兜底（:621+），还可能把两轮的答案抓串（`assistant_fingerprint` 基线互相覆盖）。
- `RoutedIntent::NextTurn`（:1522、:1799 两处硬编码）不记 pending 行（[session_manager.rs](core/acowork-runtime/src/middleware/domain/agent/session/session_manager.rs):80-82），人看不到"在等"。

**修法（只改 chat-face 这一路）**：

1. `SubagentHost` 上给聊天子代理加**每 chat session 一把串行闸**（`tokio::sync::Mutex` 或"已知有轮在跑就排队"的等待队列）。`start_chat_turn` 拿到闸才 `send_routed_intent`；`finish_dispatch`（[inbound_dispatch.rs](core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs):937）放闸。这样任何时刻一条 chat session 上只有一轮 —— `TurnTerminalHub` 的一 waiter 假设重新成立，且**顺带修掉今天"两个人同时 @ 同一个 bot"的同一处冲突**（这就是它属于 root-cause 修法而不是给 panel 打补丁的原因）。
2. 排队中的那条用 `RoutedIntent::Queue(PendingIntent)` 记一行 pending，让执行 UI 与转录能看到"还有一轮在等"。
3. **不做按议题分区的 session**（用户已明确否决）：chat session 仍然是 (agent, 群) 一个；每个议题靠"各自一轮、各自一条 `agent_message`、各自 `in_reply_to`"分开。

### 7.4 失联参与者的确定性兜底（第 11 条带来的）

「全到齐才唤醒 host」在某个 participant 永不回来时会永久挂起，而 sweeper 已经不写行了（第 4 条）。兜底**不新增计时器**，复用既有事实：

- 若本议题有一轮唤醒 host 的投递已发出（`panel:{root}:wake:{host_row}` 已在 mailbox 里有记录），且该轮的 participant 中**至少一条**已经有了答案行 → **下一个写进本议题的行**（人类再问一句、某个 participant 回来、或任何收口请求）会重新触发 `derive`；kernel 的 `next_wake` 规则补一条：**"已经存在部分答案且 host 尚未对这一轮发过言" → 立即唤醒 host，载荷是已有的答案**。这样最坏情形是"少了一个人的意见"，而不是"议题卡死"。
- 兜底的触发依赖"还有下一次写"，不依赖墙钟；如果彻底没人再说话，议题就安静地停在那里 —— 这与 §2.2 第 3 条（自然静默）是同一个语义，不是缺陷。

---

## 8. 前端与 i18n（只做显示与交互）

| # | 位置 | 改动 |
|---|---|---|
| 1 | [GroupChatPanel.tsx](apps/acowork-desktop/src/components/chat/GroupChatPanel.tsx) `rowToTargets`（:308-320） | `agent_message` 的 `meta.mentions` 非空时出多个 `ToChip`（数据本来就是数组）。**必须排在 `if (row.to)` 之前**（第 6 条） |
| 2 | 同上，`GroupRowView` | host 头像加「主持」标；显示「第 N 轮」（只显示，无上限）；`meta.panel_close` 行打「结论」标 |
| 3 | 同上，转录列表 | 按 `meta.panel_root` 把同一议题的行**归组**（议题头 / 议题线）——两个议题的行会交错写进同一份转录，不归组人看不懂。归组是纯渲染，不改行顺序（`VirtualRowList` 的窗口化与 memo 契约不能破） |
| 4 | 同上，composer | @ 了 ≥ 2 个 bot 时，第一个 chip 标「主持」、其余标「参与」。**这条必须做**——否则"只有第一个会被回复"就是一条用户不知道的规则 |
| 5 | 同上 | 「结束议题」按钮，**只对议题发起方显示**（确定性入口，走 `/api/intents/mentions` + `panel_close: true`） |
| 6 | 新卡片 `GroupPanelCard.tsx`（与 [GroupRouteCard.tsx](apps/acowork-desktop/src/components/chat/GroupRouteCard.tsx) 同形，宿主是 [GroupMembersPanel.tsx](apps/acowork-desktop/src/components/chat/GroupMembersPanel.tsx):225 旁边） | 开关 + 软性轮次提示（默认 4）+ 可编辑协作规则文本 + 恢复默认。读写走 `/api/chat-sessions/{id}/panel`（照 `/route` 的 GET/PUT），权限只镜像服务端返回的 `editable`（服务端判 owner-or-admin，判据复用 `canGovern`，不要在前端再算一遍） |
| 7 | i18n | 五语 [en / zh-CN / zh-TW / ja / ko](apps/acowork-desktop/src/i18n/locales) 补文案；[localeKeys.test.ts](apps/acowork-desktop/src/i18n/localeKeys.test.ts) 会卡齐键（它补的正是 `check-i18n.mjs` 漏掉的 ja/ko/zh-TW），新键加进它或至少保证五语一致 |

Mobile 不在本轮范围内（与 ADR-137 的 M7 分批一致）。

---

## 9. 分阶段实施切片（每片可独立验证）

| 片 | 内容 | 独立验证方式 | 回滚 |
|---|---|---|---|
| **P0** | 纯 kernel：`group_panel/kernel.rs`（`derive` / `parse_mentions` / `next_wake`）+ `chat_kinds` 两个新值 + `IntentMeta` 两个字段 | `cargo test -p acowork-gateway group_panel`；`cargo test -p acowork-core intent`。零线上行为变化（无调用者） | 死代码 revert |
| **P1** | 群级开关与字段（`panel_enabled` / `panel_rounds_hint` / `panel_prompt`）+ `/api/chat-sessions/{id}/panel` GET/PUT + `editable` 门禁 | user 服务单测（owner/admin/旁观者三种身份）+ 旧行反序列化（缺字段 = 关） | 开关默认关；删路由即回退 |
| **P2** | `deliver_mentions` 多 @ 只投 host（含 `panel_root` 落行与 `panel` 参数） | adapter 级：开关关 → 仍是 N 路 fan-out（回归）；开关开 + 2 个 @ → 恰 1 次投递、`routed: "mentions"`、`results.len() == 1`；单 @ / 无 @ 两条路径逐字节不变 | 关开关 |
| **P3** | `chat_append` 后处理：盖 `meta.mentions` / `meta.panel_close` + `service::on_agent_row`（点名投递 participant / 全到齐合并唤醒 host） | 集成：host 行带 mentions → N 条 participant 投递且 `from_instance == host`；participant 全回 → 恰一次 host 唤醒且幂等（重复 append 不产生第二次投递）；越界 @ → 0 投递 + 1 条 audit | 关开关 |
| **P4** | Runtime 侧：`chat_turn.rs` 两个追加块 + `params.panel` 读取 + `ToolContext.panel_root` + `chat_history_read` 过滤 | chat_turn 单测（三份快照：host / participant / 非 panel 不变）；工具单测：带 `panel_root` 只返回本议题行 | 追加块由 Gateway 是否下发 `panel` 决定，关开关即失效 |
| **P5** | 执行 session 的 `panel_root`（`SessionMeta` + sqlite 列 + 创建时打戳）+ `chat_candidates` 过滤 | `chat_candidates` 单测（两个不同 `panel_root` 的会话互不可见；`panel_root` 为空的老数据行为不变）；sqlite 迁移测试 | 字段可留（旧行为 = 无过滤） |
| **P6** | chat-face 串行闸 + `RoutedIntent::Queue` pending 行 | 两个并发 chat 轮不互相顶掉 terminal waiter（新增并发测试）；同一 chat session 上两轮各自的答案行 `in_reply_to` 正确 | 单提交 revert（这是 P0-P5 之外唯一动既有热路径的片） |
| **P7** | 前端：TO 胶囊 / 主持标 / 第 N 轮 / 结论标 / 议题归组 / composer chip 标注 / 结束议题按钮 / 设置卡片 / i18n | `npx tsc --noEmit` + `npm run test`（全量 vitest：桌面测试套会扫源码类字符串，共享 token 改动跨目录会红） | 逐组件 revert |
| **P8** | ADR-138（zh + en 同 commit） | 文档评审 | — |

交付顺序 P0 → P1 → P2 → P3 → P4 → P5 → P6 → P7。**P2 + P3 是唯一让特性生效的两片**；P4/P5/P6 是并发与隔离的正确性，P7 是人能看见。P0/P1/P4/P5 可并行。

---

## 10. 测试清单

**必须"关掉修复就红"的反向验证**（先写测试、确认它在修复前失败）：

1. `deliver_mentions`：开关开 + 2 个 @ → 只投 1 条（修复前实际 2 条）。**红点在此**。
2. `chat_candidates`：两个不同 `panel_root` 的会话 → 各只看得到自己那条（修复前 `is_own` 只看 initiator，两条都可见）。**红点在此**。
3. chat-face 并发：同一 chat session 上并发两轮 → 两次 `wait_for_subagent_turn` 都拿到各自的 terminal（修复前第二个 `register` 顶掉第一个）。**红点在此**。
4. `chat_history_read`：带 `panel_root` 的会话读群历史 → 返回里不含另一个议题的行（修复前返回全量窗口）。**红点在此**。
5. `chat_append`：participant 越界 @ 第三个 bot → 0 条投递、0 条 `system_notice`、1 条 audit（修复前会走 N 路 fan-out）。**红点在此**。
6. `rowToTargets`：`agent_message` 带 2 个 mentions 且 `to` 非空 → 2 个 TO 胶囊（修复前返回 `[row.to]` 一个）。**红点在此**。

**正向与新行为**：

7. kernel `derive`：空议题 / 只有根行 / host 点名 2 人 / 回来 1 人 / 全到齐 / 已收口 / 收口后又被问 —— 表驱动，逐条断言 `next_wake`。
8. kernel `parse_mentions`：命中名册 / 名字带空格与标点 / 同一名字出现两次 / 点名不在名册（→ `off_list`，不投递）/ label 大小写与全角空格。
9. 幂等：同一 host 行重复 append → 只有一次 participant 投递（`chat_row_id` 幂等 + mailbox 去重）。
10. `panel_close` 权限：非发起方带 `panel_close` → 拒绝，且不写行；发起方带 → host 下一行 `meta.panel_close = true`。
11. 人类 B 的消息不结束 A 的议题：B 发一条 @host → 议题状态不变（`derive` 结果一致）。
12. 群开关关 → 全链路逐字节回到今天的行为（复用现有 fan-out 断言）。
13. `IntentMeta` 序列化：`panel_root` / `panel_close` 落盘再读回不丢（第 12 条那个坑）。
14. 追加块快照：host / participant 两份提示词各自稳定（不含时间戳、不含 message id）；非 panel 轮提示词字节不变。
15. 五语 i18n 键齐（`localeKeys.test.ts` 覆盖）。

---

## 11. 风险与已知取舍

1. **多 @ 的行为变化必须让用户看得见。** 开关默认关；打开之后 composer 就要标「主持 / 参与」，否则用户会以为两个 bot 都收到了。这是本设计里唯一"让人意外"的地方，靠 UI 与开关两重消解。
2. **participant 越界 @ 只记审计，不写 `system_notice`。** 代价：模型点了不该点的名字时，人看不出它点过。收益：转录里不出现"某某不能点名"这类谁也没要求过的噪音。审计日志留在 Gateway 的 `tracing` 里。
3. **chat session 不按议题分区。** (agent, 群) 仍然一个 chat session，两个议题共用一份模型上下文。所以 §6.4 的并发议题提示与 §7.3 的串行化是必需项，不是可选项——它们的失效会让两个议题在同一轮里被合并成一段。
4. **不设硬上限**（用户明确要求）。代价：模型可能把软性提示当耳边风，非要再多问几轮。缓解是结构性的（不点名即停）+ 人有「结束议题」按钮。**不要**在实现里"顺手"加个上限。
5. **每个议题判定都要读一页 chat 日志**（`derive` 的输入）。用既有的有界读，代价是一页 IO；收益是零隐藏状态、重启自愈。真成为热点时的升级路径：按 `panel_root` 建索引读（现在不建）。
6. **失联参与者靠"下一次写"兜底**（§7.4），不是靠计时器。代价：一个彻底静默的群会把半完成的议题挂在最后一条行上，直到有人再说话。这与"自然静默"是同一个语义。
7. **P6 动的是既有热路径**（任何人 @ 一个 bot 都走它）。它顺带修掉"两人同时 @ 同一个 bot"的既有一处冲突，所以必须独立成片、独立评审、可单独 revert，且不能被 P7 的前端改动混在同一个 commit 里。
8. **chat host session 的 `initiator` 是 bot 自己**（第 9 条），所以"议题发起方"这个人只存在于根行 `from`，不体现在任何 session 元数据上。将来若要"某议题里人类 A 能写、B 只读"之类的规则，必须回到根行判断，别去读 `initiator`。

---

## 12. 不在本计划内

- ADR-138 的撰写（与本计划同一改动里补，但不在本文件）。
- 议题内 participant 之间互相可见（那是 mesh，被 §3.1 否决）。
- 按议题分区的 chat session（用户已明确否决）。
- `chat_history_read` 的窗口上限与网关侧过滤参数（只做工具侧过滤，见 §7.2）。
- Mobile 端（与 ADR-137 同分批）。
- 任何 agent 的 chat agent prompt / 工具面 / 模型配置（除 §6.4 第 2 条那一句可选的全平台身份文本）。
- 定时器、"议题存活时长"、"轮次硬上限"。

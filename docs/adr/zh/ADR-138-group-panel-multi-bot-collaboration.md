# ADR-138：群聊多 Bot 协作——主持—参与者（星形）模式

- **编号**：ADR-138
- **状态**：提议中（Proposed）
- **日期**：2026-12-31
- **决策者**：大鱼
- **前置**：ADR-076 决策 4（执行 session 只有一个发起方）、ADR-096（有界读）、ADR-098（统一标准群组模型）、ADR-101（memory 是服务的事）、ADR-105（群级默认接收方）、ADR-106（chat-execution 引用投影，D12 / D15）、ADR-135（chat / execute 归一化）、ADR-137（群消息路由判定；已退役，仅作历史依赖）

> **实施记录**：本 ADR 与实现同一个改动落地。实施中被代码证伪的计划点集中在最后一节（「实施中的更正」），读本 ADR 时以那一节为准。

## 摘要

群里一条消息 @ 了两个及以上 Bot 时，ACowork 现在会把它们做成 N 条互不相识的独立投递：每条都回答人类一次，谁也不知道别人说了什么，没有"一个议题"这个概念。

本 ADR 引入**主持—参与者（星形）模式**：**第一个被 @ 的 Bot 是 host，其余是 participant**。只投 host 一条；host 自己开局并点名问谁；参与者只回答 host；同轮的答案齐了之后，合并成一次唤醒交回 host；只有**议题的发起人（最初那个人类）**能要求收口，结论由 host 给出、`panel_close` 由 Gateway 盖章。

全部状态从会话转录推导：`meta.panel_root` = 根行 `message_id`，没有表、没有会话级"当前议题"字段、没有内存状态机。重启即自愈。

群级开关 `panel_enabled` **默认关**；关闭时行为与今天逐字节相同。

## 背景（事实）

- 多 @ 的投递是 N 路并行 fan-out：`deliver_mentions`（[chat.rs](../../../core/acowork-gateway/src/adapter/http/intent/chat.rs)）把一条 `user_message`（`meta.mentions` = 人类打的全表）按 target 各投一条 delivery。
- `agent_message` 写进转录就结束：`chat_append` 只做 mailbox `mark_answered`，没有下游把这一行变成一次投递。
- Bot 之间的唯一通道是 `intent_send`，而 ADR-106 D12 决定 agent↔agent 的交换不写 chat 行——人类在群里看不见。
- `IntentMeta` 是存储边界白名单：未声明的 meta 键会被静默丢弃，所以 `panel_root` / `panel_close` 必须声明。

## 决策

### D1 — 星形拓扑：`mentions[0]` 是 host

人类 `user_message` 且 `mentions.len() >= 2`、且群开关打开时：`host = mentions[0]`、`participants = mentions[1..]`，**只投 host 一条**。participant 的出边被砍掉——participant 的 `@` 不入图，只写一条 audit 日志，不投递、不写 `system_notice`。

星形一次消掉 mesh 的三个结构性毛病：环路（图是深 2 的星）、扇出爆炸（一轮投递数 = |participants|，与层数无关）、所有权缺失（收敛责任落在 host 一个人身上，它是提示词可以约束的对象）。

`mentions.len() == 1`、`mentions` 为空、开关关闭三种情形**完全不变**。

### D2 — 全部状态从会话转录推导

议题身份 `panel_root` = 根行 `message_id`，写进链上每一行 `meta.panel_root`，并随每次投递携带。`host` / `participants` 由根行的 `meta.mentions` 推导。判据只读本 `panel_root` 的行：

1. host 的 `agent_message` 且 `mentions` 非空（全部 ∈ participants）→ 对每个被点名的 participant 各投一条 delivery。
2. participant 的 `agent_message`（带 `panel_root`）→ 只计数；本轮被点到的都答完之后，合并成**一次**唤醒 host，载荷是各条答案的正文与作者。
3. host 的 `agent_message` 且 `mentions` 为空 → 自然静默（不是关闭）。
4. 人类 B 的消息与 A 的议题无关：没有 `panel_root` 的 `user_message` 走各自的正常路径。**但"回复议题里的一行"就是把这一行接进议题**：人类在议题内回复某一行（通常是 host 那一轮的 execution_round 块，它指回本轮启动的那一行），该行会带上 `panel_root`，问的是 host 时还带 host 那一份事实（roster / 轮次 / 是否收口），所以答行会被盖回同一个议题、host 的 `@` 仍然到得了参与者。

幂等键：participant 投递 `panel:{root}:p:{host_row}:{participant}`，唤醒 host `panel:{root}:wake:{host_row}:{last_answer_row}`，重复触发由 session 的 `already_seen` 去重。

### D3 — 发起人可要求收口；结束标记 `panel_close` 由 Gateway 盖章

人侧入口：`POST /api/intents/mentions` 的可选 `panel_close: bool` + `panel_root: String`（前端胶囊 ✕）。`panel_root` 由请求给出而不是客户端猜：`@host` 无法区分同一群的两个议题。

- `topic.initiator != req.from_user` → 403，**在任何行落库之前**拒绝：陌生人的消息不能在别人的议题上留痕。
- 收口请求是一次 `user_message`（带 `panel_close`）；host 给出结论时，**由 Gateway** 在那一行盖上 `meta.panel_close = true`，不靠模型自报。
- 一次收口请求买恰一次结论：host 行盖 `panel_close` 的同时清掉 `close_requested`。
- 已有未答的收口请求时，再点一次是 no-op（`routed: "duplicate"`，不写行、不二次唤醒 host）；前端按钮在同一份转录事实下置灰。
- **修订（主持工具闭环）**：host 亦可经 `topic(conclude)` 主动结束——Gateway 在结论主持行盖同一 `panel_close`；胶囊消失不依赖发起人是否点过 ✕（见 D8）。

### D4 — 群级协作设置

`ChatSession` 新增 `panel_enabled: bool`、`panel_rounds_hint: u32`（默认 4，0 = 用默认）、`panel_prompt: Option<String>`（≤ `PANEL_PROMPT_MAX_CHARS` = 2000 字），同住 `session.json`，不新增表。读写走 `GET` / `PUT /api/chat-sessions/{id}/panel`：读是参与权，写是 owner-or-admin（复用 `can_govern_group`），响应里的 `editable` 是服务端的答案，前端只镜像、不重算。

**`panel_rounds_hint` 是软性提示，不是上限**：它只出现在 host 的提示词里。

### D5 — "谁被点名"由 Gateway 盖章

一行说它点到了谁，是 `meta.mentions`，由 Gateway 写（host 行 = 正文里 `@` 命中的、且在本题参与者名单内的名字；participant 行 = 空）。模型的输出不参与这个判定，前端也不解析正文。

### D6 — 群级开关默认关

多 @ 的投递语义会从"N 路并行回复"变成"只有第一个回"，这是可见的行为变化，不能让人不知情时踩到。关掉开关 = 完全回退到旧的 N 路 fan-out。

### D7 — 无轮次硬上限、无墙钟；不兜底

不设 max rounds，不设"议题最多存活多久"，不新增任何定时器。失控风险由结构性规则消解：**参与者的出边不在图里**，host 不点名就没人被唤醒，链路无法自延长。

一位 participant 永不回答，这一轮就停在那里：`next_wake` 只在一轮答全时唤醒 host，没有别的触发。唯一出口是发起人的 `panel_close`——那是直接投给 host 的请求，不经过 `next_wake`，host 据此写出结论收口。要么发起人点这一下，要么议题安静停着，两者都是"自然静默"，不是缺陷。

初稿设想过"还有下一次写"的兜底（本轮已有部分答案、host 尚未发言时，议题里下一个落地的行就唤醒 host）。实施后确认它不可达：`next_wake` 只对 agent 行调用，而能被盖章的 agent 行只可能是 host 行或 participant 的答案行，两者都已经在前两条规则里返回；人类在议题内的后续消息又不写 `panel_root`、不进议题状态。已删，见更正 11。

## 模块与接入点

### §5.1 新模块 `core/acowork-gateway/src/middleware/domain/group_panel/`

- `kernel.rs` — 纯函数：`parse_mentions` / `derive` / `next_wake`。零 IO，零锁，可穷举测试。
- `context.rs` — 读议题的行、读 roster（有界读，ADR-096）、`may_deliver` 权限判定。
- `service.rs` — 两个入口：`stamp`（行落库前盖章 `panel_root` / `mentions` / `panel_close`）与 `plan_wakes`（把这一行该做的事变成 `Vec<DeliveryRequest>`）。
- 经 `crate::service::group_panel` 门面暴露给 adapter，符合 ADR-133 分层。

### §5.2 接入点只有两处

1. `chat_append` 写完行之后调 `service::on_agent_row`（盖 `meta.mentions` / `meta.panel_close`，然后 plan + 投递）。
2. `deliver_mentions` 里、寻址阶梯之后、targets 循环之前：开关开且 `targets.len() >= 2` → `targets.truncate(1)` 并构造 `panel` 对象。

### §5.3 投递参数

`params.panel` 是数据、不是提示词文本（`chat_kinds::PANEL_PARAM`），四种形状：

| 角色 | 键 |
|---|---|
| 根行（人类，host 角色） | `root` / `role` / `roster` / `round: 1` / `rounds_hint` / `prompt` / `close: false` |
| 收口请求（人类，host 角色） | 同上，`close: true`，`round = topic.round + 1` |
| participant | `root` / `role: "participant"` / `round` / `host{id,label}` / `initiator` / `root_body` |
| host 唤醒 | `root` / `role: "host"` / `roster` / `round` / `rounds_hint` / `prompt` / `close` |

投递的 `kind` 用 `user_message`（不是 `request`）：只有 `user_message` 的来源能走 chat face。participant 投递 `from_instance` = host 实例、`chat_grant(chat, true, Some(false))`；host 唤醒 `from_instance` = 议题发起人（人类）、`chat_grant(chat, true, Some(true))`。

## §6 提示词注入

### §6.1 载体

`chat_turn.rs` 的 `panel_facts` 把 `params.panel` 读成 `PanelFacts`，`panel_block` 把它渲染成追加块——同一份数据，不解析文本。

### §6.2 host 追加块

角色、当前轮次、软性轮次提示、可点名的参与者名单（`roster`）、群自定义协作规则（`prompt`），以及"收口时给的是我的意见 + 各位的意见 + 分歧在哪"的要求。

### §6.3 participant 追加块

角色、主持人是谁、本轮问题——**本条消息正文就是主持人这一轮问你的问题**（不引用 host 行的原文：正文已经是它了）。

### §6.4 并发议题提示

同一群可能同时有多个议题。追加块明说：只回答本轮问你的问题，不要以为群里只有这一个议题。

## §7 多议题并发隔离

### §7.1 执行 session 的候选过滤带上 `panel_root`

`SessionMeta.panel_root: Option<String>`（acowork-sqlite 的 sessions 表加一列，迁移 18；`ConversationSession` 镜像一份内存态）。打在**执行 session** 上、**只在创建时**由 `stamp_panel_root` 打戳——chat host session 不分议题、也不打戳（(agent, 群) 仍然一个）。

`CandidateQuery` / `ChatScopeRule` 增加 `panel_root: Option<String>`；非空时只有 `meta.panel_root` 相同的会话算可见；空 = 不过滤 = 老行为。`ListSessionsQuery.panel_root` 是它的 HTTP 入口。开新议题必须显式用 `Target::New`。

### §7.2 `chat_history_read` 按 `panel_root` 过滤

`ToolContext.panel_root` 的来源优先级：**当轮的 `panel_root`（`TurnSurface`）> 执行 session 的 `SessionMeta.panel_root`（持久）**。session 的戳是 write-once（§7.1），所以一个被 `Target::Existing` 续用到别的议题的 run 仍带着原议题的戳——戳优先就会让这一轮读到**另一个**议题的行；反过来，当轮不带议题的投递（PM 派发、任何非议题投递）回落到戳，持久那一半仍然有用。过滤放在工具侧，网关与 user 服务不动。

> `ponytail:` 已知天花板 —— 议题行稀疏时一页可能只剩几行，agent 需要自己用 `offset` 翻页。升级路径是给 `/api/intents/chat-history` 加 `panel_root` 查询参数、由 user 服务过滤，等真的出现"翻页翻不到"再加。

### §7.3 chat-face 的串行闸

同一 chat session 上并发两轮会互相顶掉 `TurnTerminalHub` 的单 waiter——这是既有缺陷，任何人同时 @ 同一个 Bot 都会踩到。`SubagentHostManager` 增加 `chat_gates: HashMap<String, Arc<tokio::sync::Mutex<()>>>`，按 chat session 取闸；闸必须在 host-manager 锁**之外**取（在锁内 await 会与 `finish_dispatch` 死锁）。

闸被抢占时，等待中的那一轮只在日志里留一行 `tracing::debug!`，**不写 pending 行**（理由见末节第 2 条）；「还有一轮在等」由转录表达：被唤醒的那一行还没有答案。

## §8 前端（只做显示与交互）

- `rowToTargets` 先读 `meta.mentions` 再看 `to`（议题行的两者同时存在，先看 `to` 会把名单丢掉）。
- 主持标落在 host 行的名字旁；「第 N 轮」与「结论」是派生自转录的显示（host 行计数 + `meta.panel_close`），不是服务端字段。
- 议题归组是纯渲染：靠 `meta.panel_root` 画一条左边线与一个议题胶囊，不改行序，不破 `VirtualRowList` 的窗口化与 `React.memo` 契约。
- 「结束议题」按钮只对议题发起人显示（列表也从转录推导：我是根行的 `from`，且本议题尚无 host 的 `panel_close` 行）。
- 新卡片 `GroupPanelCard.tsx`：开关 + 软性轮次提示 + 协作规则 + 恢复默认，读写 `/api/chat-sessions/{id}/panel`，权限只镜像 `editable`。
- 五语（en / zh-CN / zh-TW / ja / ko）文案齐全。

## 被否决的方案

- **自由 mesh（Bot 互相 @）**：环路、扇出爆炸、无人负责，见 D1。
- **轮次硬上限**：用户明确要求不打。收敛靠提示词与结构性不可自延长，见 D7。
- **墙钟 / 超时收口**：不设任何计时器；状态全部从转录推导。
- **议题表 / 会话级"当前议题"字段**：会引入与转录不一致的第二份真相，见 D2。
- **由模型自报 `panel_close`**：模型可以撒谎或忘记，见 D3。
- **参与者的答案走 `intent_send` 而不是 chat 行**：ADR-106 D12 让 agent↔agent 的交换在群里不可见，本特性要的正是可见。

## 后果与回滚

- 关闭 `panel_enabled` 即完全回退（P2/P3 的全部行为都挂在这个开关上）。
- §7.1 的 `panel_root` 字段可留：为空 = 不过滤 = 老行为。
- §7.3 的串行闸顺带修掉既有的一处并发冲突；它动的是热路径（任何人 @ 一个 Bot 都走），因此独立成片、可单独 revert。
- 代价：一个议题每轮的投递数 = |participants|；每一轮 host 都要读一次议题的行（有界读）。

## 实施中的更正（与计划文档的差异，以本节为准）

1. **`chat_row_id` 的口径**。计划写的是「participant 投递 `chat_row_id` = host 行」，实施后补齐了另外两个坐标：participant 投递 `message_id = panel:{root}:p:{host_row}:{participant}`、`chat_row_id` = host 行；host 唤醒 `message_id = panel:{root}:wake:{...}`、`chat_row_id` = `in_reply_to` = 触发唤醒的那条答案行。两者都必须指向一行**存在的**行——`acowork-user` 的 `chat_sessions.rs` 会否决无法解析的坐标（ADR-106 D15）。
2. **§7.3 的第 2 项（排队的投递记一条 pending 行）改为「只记日志，不入队」**。三条事实决定了这个写法：pending 队列只有一个写入口（`SessionManager::send_routed_intent`）和一个清入口（`SessionTask` 取出 `SessionMessage::Intent` 时），而 chat face 投的是 `ChatMessage`，两者都不经过；`session_task.rs` 的清理条件 `!chat_id.is_empty()` 对 chat host 一轮**恒为假**（`TurnSurface.chat_host_turn` 的 `chat_session_id` 故意为空），所以写上去的行没有谁能清掉；而闸一旦把轮次串行化，`send_routed_intent` 只在空闲 session 上跑，那条行的寿命本来就只有毫秒级。结论：不为它开第二个写入口（那正是 pending 队列注释里禁止的事），改为在闸上 `tracing::debug!` 记一行「排队中」。「还有一轮在等」这件事由转录承担——被唤醒的那一行还没有答案，就是它的表达式。
3. **参数比计划 §4 多了四个键**：host 一方的 `panel.prompt`，participant 一方的 `panel.host{id,label}` / `panel.initiator` / `panel.root_body`，以及 `PanelState.root_body: String`。原因：参与者要能说"主持人是谁"、要能引用议题原话，而 chat host session 不分议题、不能自己去读转录。
4. **§6.3 的措辞**：不把 host 行正文再引用一遍，改为「本条消息正文就是主持人这一轮问你的问题。」——正文已经是它了。
5. **§10-5 的诚实说明**：参与方越界 `@` → 0 投递这条用例，在修复前也**会**通过（`agent_message` 从来不 fan-out），所以它不是"关掉修复就红"的反向用例；它由 kernel / service 层单测覆盖（越界点到名单外的名字，0 条投递 + 1 条 audit）。
6. **「第 N 轮」不是服务端字段**：前端从转录推导（本议题内 host 的 `from` 出现的次数）。根行不在已加载窗口里时 host 未知，此时不画主持标、不数轮次——不猜。
7. **有界读的深度（评审后更正）**：§5.1 / 计划 §11-5 说"每一轮 host 都要读一次议题的行（有界读）"，实施时只读了最新一页（50 行 / 32KB）。活跃群里根行被无关流量挤出这一页，`stamp_agent_row` 就返回 `None`，议题**静默死亡**——与 D2 "重启即自愈" 相悖。现改为 `context::topic_rows` 从最新行往回翻页，直到 anchor 行与根行都拿到为止，上限 `MAX_TOPIC_PAGES` = 5 页；32KB 预算**只花在议题自己的行上**，群里的其他流量不计。残留天花板：一个议题自身的行超过 32KB 时中间会被截断，`derive` 可能少数一条答案。
8. **roster 的 author（评审后更正）**：`eligible_agents` 按 "能接收 author 的 intent" 过滤。开场投递原以人类为 author 读 roster，而 `stamp_agent_row` 以 host 为 author——权限非对称时，host 的提示词里有一个它 `@` 不到的名字。现两处统一以 **host** 为 author。
9. **`parse_mentions` 最长匹配（评审后更正）**：名册里一个 label 是另一个的前缀时（"Data" / "Data Bot"），`@Data Bot` 原会同时命中两人。现按 label 长度降序扫描，落在已命中区间内的短 label 不再计数。
10. **`Target::Existing` 复用旧执行 session（评审后更正）**：§7.1 的 `panel_root` 只在创建时打戳（write-once），所以模型复用一个为别的议题、或不为任何议题创建的 session 时，那一轮的 `chat_history_read` 原会退化为读全群日志。现让议题**随这一轮传递**：`intent_send` 派发到执行 session 时，把当前 turn 的 `panel_root` 写进 `TurnSurface`，`turn_panel_root()` 以**当轮**优先、session 戳作回退（见 §7.2，原写反了：戳优先时续用到别的议题的 run 会读到上一个议题的行）。不改 session 的戳，write-once 不变；代价是该 run 在列表里仍不属于这个议题。
11. **D7 的部分轮次兜底已删除（评审后更正）**：`next_wake` 的第三分支（非答案行落地即唤醒 host 兜底）在生产不可达，按要求删掉，不留死代码。后果写明：某位 participant 永不回答时，该议题会挂着，只能由发起人 `panel_close` 收口。
12. **`topic_rows` 的行序（评审后更正）**：`topic_rows` 把翻回来的行反转成了最新在前，而 `kernel::derive` 与 `apply_page_budget` 都按最旧在前折叠——议题只要不止一行，`derive` 就是在倒着读（`close_requested` 漏判、轮次与 `pending` 错位）。现保持最旧在前，`e2e` 的重复收口断言正是这条顺序的哨兵。
13. **人类在议题内的回复接进议题（评审后更正）**：`chat-message` 的群回复（回 execution_round 块）原不带任何议题上下文，人类在议题里追问一句，那一行就落在议题外，且答它的那一行也盖不上章。现按 `in_reply_to` 链（`context::topic_root_of_reply`，最多 3 跳）找到议题，行与投递都带上。
14. **串行闸的等待可见**：最长的等待就是一轮的时长（`SUBAGENT_TURN_TIMEOUT`），但日志只有 `debug`，生产上看不见。现改为 `warn` 并带等待毫秒数。天花板：k 条投递排在慢 session 后面就要等 k 轮，升级路径写在 `chat_turn_gate` 的 `ponytail:` 注释里。

## 修订（2027-01-01）：主持工具闭环 + 可读议题号

> 本节修订 D2 / D5 / §6 / §8。Gateway **只做通道**（投递、回执、鉴权）；点名与收束是主持业务，经 Runtime 保护工具完成。人开题后可离席。

### D8 — 单一保护工具 `topic`（`invite` | `conclude`）

- Chat 宿主固定面常驻一个 builtin：`topic`，`action: "invite" | "conclude"`。列入 `PROTECTED_TOOL_NAMES`，Bot Setup **不可关**。
- **禁止**按议题热插拔工具表（破坏 `ChatRequest.tools` / 上下文缓存）。参与者轮 / 非主持轮用 `hidden_tools_for_turn` **隐藏** `topic`，避免空调用烧 token；仅 `params.panel.role=host` 的回合可见。
- `invite`：参数 `topic`（`topic_no` 或 `panel_root`，单题可默认当轮 root）+ 可选 `participants[]`（空=名册全员）。Runtime 调 Gateway `POST /api/intents/topic`；Gateway 校验调用方为本题 host → 把邀请写入主持行的 `meta.mentions`（通道事实，供转录推导 pending）→ 向参与者投递 → 回执回 tool result。**正文 `@` 不再驱动唤醒**（废止 D2 规则 1 / D5「从作文抠 @」作为真源）。
- `conclude`：主持在写出**最终结论**的同一回合调用；Runtime 可延迟到本轮 `agent_message` 落库后，由 Gateway 在该主持行盖上 `meta.panel_close = true`（与发起人 ✕ 触发后的盖章同一字段），胶囊据此消失。同回合若既 invite 又 conclude，以 conclude 为准（丢弃未投递的 invite）。发起人胶囊 ✕ 仍可主动要求收口（D3）；人开题后可离席，收束不必等人点 ✕。
- 不设独立 `topic_status`：名册 / pending / 回执摘要进当轮 `panel_block`（与 ADR-060 一致，不进 system）。

### D9 — 给人看的 `topic_no`（1…65536 循环）

- 机器身份仍是 `panel_root`（UUID）。`ChatSession.panel_topic_seq` 仅作序号发生器；开题时分配并写入根行及后续行 `meta.topic_no`。
- `MAX = 65536`，`seq = seq % MAX + 1`。短码可循环碰撞；点选/收口始终绑 `panel_root`。

### D10 — UI：输入区上方胶囊，不用输入框内 End topic

- 去掉 composer 内 End topic 芯片。输入框上方、todo 之上：`topic · N ✕`（进行中议题；✕=发起人收口）。
- 凡带 `panel_root` 的气泡同款 `topic · N`，多人多题可辨。

### §6.2 host 追加块（修订）

必须可执行、短：

1. 每轮先写自己的实质观点，再 `topic({action:"invite", ...})`；禁止只派发、禁止给参与者圈定主观框架。
2. 禁止一轮收口：正常至少 3 轮主持发言（讨论 → 汇总 invite 全体 → 结论+conclude）；第 1 轮不得 conclude；汇总回合禁止 conclude。
3. `rounds_hint` 只表示可多谈几轮再收敛，不得少于上述三步。
4. 发起人 ✕：可跳过「再多谈」与「汇总后再 invite」；本轮正文写判断+异同汇总并同回合 conclude。
5. 点名用名册 id/短名（块内列出）。

participant 块不提 `topic`。

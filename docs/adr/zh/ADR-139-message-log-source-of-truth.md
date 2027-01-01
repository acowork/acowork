# ADR-139：Agent 间通信——会话日志即唯一事实来源，MQTT 只做门铃

- **编号**：ADR-139
- **状态**：提议中（Proposed）
- **日期**：2027-01-01
- **决策者**：大鱼
- **前置**：ADR-033（MQTT 统一协议栈）、ADR-034（控制面 MQTT / 数据面 HTTP 边界）、ADR-096（有界读）、ADR-100（chat 事件日志）、ADR-105（群级默认接收方）、ADR-106（chat-execution 引用投影，D3 / D15）、ADR-135（chat / execute 归一化）、ADR-138（群聊多 Bot 协作）

## 摘要

当前的 Intent 链路是**两本账**：一本是会话日志（`acowork-user` 的 chat session），一本是 Gateway 的 `IntentMailbox`。任何一处对不上，系统就诚实地把错的那本当作真相——请求永远关不掉、超时后成批误报、回执又被写成普通 chat 行去惊动一个 LLM 回合。

本 ADR 把这两本账合成一本：

1. **单一身份体系**：`message_id`（ULID，单调全局唯一）、`conversation_id`，回复只用 `in_reply_to` 指一条 `message_id`；收件人是 `to` 字段，**id 里不塞路由**。一条消息扇出给 N 个收件人 = 1 条消息 + N 条收件状态。
2. **会话日志是唯一事实来源，日志写入就是确认**："回答"与"关闭请求"是同一件事；不存在第二个 `mark_answered` 之类的调用点；所有派生态（谁被 wake、panel 进行到哪、未读、超时）从日志尾部推导，删得掉、算得回。
3. **MQTT 是门铃，不是邮箱**：权限、持久性、顺序、去重都在 HTTP + 存储层；收件方被敲门后自己拉 inbox，每次启动也拉游标。at-least-once + 按 `message_id` 幂等去重。重启不丢轮次。
4. **控制面与对话面分离**：投递状态 / 超时 / 重试是**消息的状态位**，不是新消息，永远不进 LLM 上下文。

生命周期一处推进：`queued → delivered → working → answered`，旁支 `expired` / `failed`，迟到回答标 `answered-late`。超时用租约。明确不做 exactly-once、不做分布式一致性协议。

## 背景（事实）：三个同一根因的故障

### 事实 1 —— 请求永远关不掉

panel 派发的信封 id 是一个**复合路由键**：`message_id = format!("panel:{root}:p:{host_row}:{target}")`（[service.rs:413](../../../core/acowork-gateway/src/middleware/domain/group_panel/service.rs#L413)；同类 `panel:{root}:wake:{after}:{wake_row}` 在 [service.rs:468](../../../core/acowork-gateway/src/middleware/domain/group_panel/service.rs#L468)）。而回复行的 `in_reply_to` 是**宿主那一行的 chat 行 id**——panel 的主题推导必须用它（`topic_of`，[service.rs:75](../../../core/acowork-gateway/src/middleware/domain/group_panel/service.rs#L75)，调用点 service.rs:187-215）。

`IntentMailbox` 的 key 是前者，`IntentMailbox::mark_answered` 是**精确字符串相等**：找不到条目就静默返回 `Ok(())`（[mailbox.rs:334-345](../../../core/acowork-gateway/src/middleware/domain/intent/mailbox.rs#L334)）。调用方又是 `let _ = mb.mark_answered(...)`，两个调用点都如此：[chat.rs:272-276](../../../core/acowork-gateway/src/adapter/http/intent/chat.rs#L272) 与 [deliver.rs:541-547](../../../core/acowork-gateway/src/adapter/http/intent/deliver.rs#L541)。

**为什么是结构性的**：两个坐标系（mailbox 的路由键 vs chat 的行 id）之间没有转换点，因为 id 里塞了路由。这不是打错一个字，任何新的派发者（PM、群 `@`、下一个人）只要自己拼一个复合键，就会再踩一次——而 `mark_answered` 的静默成功让这个错误**没有任何观测面**。

### 事实 2 —— 超时后成批误报，噪声炸开

`response_timeout_secs` 默认 3600（[config.rs:892-903](../../../core/acowork-gateway/src/model/config.rs#L892)），`deadline_clock()` = `max(delivered_at, last_activity_at)`（[mailbox.rs:164-170](../../../core/acowork-gateway/src/middleware/domain/intent/mailbox.rs#L164)），sweeper 每 300 s 扫一遍（[sweeper.rs:85-129](../../../core/acowork-gateway/src/middleware/domain/intent/sweeper.rs#L85)）。

实测：2027-01-01 00:30:34 / 00:32:26 / 00:34:35 三轮 panel 派发 × 2 人 = 6 个请求；01:36:05.251～01:36:06.841 **同一秒内**6 条 `intent response deadline / liveness fallback receipt emitted`（gateway 日志 `20270101_002604.log`）。而真正的答复一小时前就到了。

**为什么是结构性的**：真答案到了，关单却是事实 1 里的静默失败，于是超时计时器看到的是一屋子"未答"请求。回执本身又被写成一条普通 chat 消息：它触发接收方一整个 LLM 回合，却不携带原请求（正文只有固定文案，[sweeper.rs:54-61](../../../core/acowork-gateway/src/middleware/domain/intent/sweeper.rs#L54)），接收方只能猜，并给出错误结论。**把状态放进消息里，状态就会变成噪声。**

### 事实 3 —— 重启丢轮次

Runtime 重启时在跑的轮次直接丢弃：`an interrupted turn is never resumed after a restart`（[restorer.rs:328](../../../core/acowork-runtime/src/middleware/domain/agent/session/restorer.rs#L328)，同一注释在 [loop_session.rs:653](../../../core/acowork-runtime/src/middleware/domain/agent/loop_session.rs#L653)）。上层只有一个 `retry_hint.retry_count = 5`（[agents.rs:2576](../../../core/acowork-gateway/src/adapter/http/agents.rs#L2576) / [agents.rs:2594](../../../core/acowork-gateway/src/adapter/http/agents.rs#L2594)）这种**面向客户端的重试提示**，没有任何终态确认、没有补偿；最后只能发出一句"本轮作废"。

**为什么是结构性的**：投递是一次 fire-and-forget 的 MQTT publish，`delivered_at` 只是"门铃响过"的发布事实（[mailbox.rs:88-91](../../../core/acowork-gateway/src/middleware/domain/intent/mailbox.rs#L88)），而轮次的存活状态只存在于被重启销毁的那个进程内存里。没有"谁还没答"的持久记录，就没有东西可以补。

## 决策

### D1 —— 单一身份体系：id 只做标识，不承载路由

- `message_id` 是 ULID：全局唯一、单调递增（按时间可排序，因此游标就是一次字符串比较）。由 Gateway 在追加时生成；客户端自报的 id 只在重放同一 `message_id` 时被接受（幂等重放），不做寻址。
- `conversation_id` 标识会话，语义沿用 design 27 §4.5（`task:{project}:{task}` 等前缀路由不动）。
- 回复**只用** `in_reply_to` 指一条 `message_id`。
- 收件人是 `to` / `to[]`；**id 里不塞路由**：`panel:{root}:p:{host_row}:{target}` 这种复合键退役，路由坐标改为 `meta.panel.{root,host_row,round,...}` 字段（可查、可索引，但不参与身份比较）。
- 一条消息扇出给 N 个收件人 = **1 条消息 + N 条收件状态**，不是 N 条新消息。

### D2 —— 会话日志是唯一事实来源，日志写入就是确认

- "回答"与"关闭请求"是**同一件事**：一条带 `in_reply_to` 的回复行落库，就完成了状态转移。**`IntentMailbox::mark_answered` 与它的两个调用点被删除**，不保留任何第二个关单入口。
- 所有派生态（谁被 wake、panel 进行到哪一轮、未读、超时、失败）**从日志尾部推导**，不是另一份记账本。判据：删掉任何派生表，能从日志重算回同一个视图。
- 推论：`IntentMailbox` 作为"请求账本"退役。它保留下来的只有**日志里不存在的事实**（见 D6 的收件状态：门铃发出 / inbox 拉到 / 心跳），并且里面**不再有 `answered` 字段**——那个字段就是这次全部故障的起点。

### D3 —— MQTT 是门铃，不是邮箱

- 权限、持久性、顺序、去重都在 HTTP + 存储层；MQTT 只负责"敲门"：
  - topic `acowork/agents/{instance_id}/inbox`，QoS 1、**非 retained**；
  - 载荷只有坐标 `{conversation_id, message_id}`，**不携带正文**——正文只有一处，就是 inbox。
- 收件方被敲门后自己 `GET /api/inbox?after=<cursor>`；**每次启动也拉游标**（不依赖收到门铃，离线期间的敲门丢失由启动拉取补齐）。
- at-least-once + 按 `message_id` 幂等去重：同一 `message_id` 重复进入 = 一次。
- 重启不丢轮次：轮次中断时，未答的消息仍在 inbox 里；启动拉游标把它重新交出去。

### D4 —— 控制面与对话面必须分开

- 投递状态 / 超时 / 重试是**消息的状态位**，不是新消息，**永远不进 LLM 上下文**，只在 UI 上可见（"对方没有回音 → 重发 / 忽略"）。
- 真要告诉 agent，就投一条**结构化事件**：`kind = system_event`，带原请求摘要，正文首行标明"这是系统事件，不是用户指令"；同会话同批次合并成一条。
- 由此 `sweeper` 的 chat 行回执（`NO_RESPONSE` 行 + `fallback-{request_id}` 推送，[sweeper.rs:12-21](../../../core/acowork-gateway/src/middleware/domain/intent/sweeper.rs#L12)）退役：超时不再产生任何消息。

### D5 —— 生命周期，一处推进

```
queued ──(inbox 拉到)──> delivered ──(开轮/首行/心跳)──> working ──(回复行落库)──> answered
                             │                              │
                             └────────────┬─────────────────┘
                                          ├─(租约到期，无回复)──> expired ──(迟到的回复)──> answered-late
                                          └─(路由/受理失败)─────> failed
```

- **一次只推进一格，且推进的全部输入都是事实**：追加一行、inbox 确认、心跳、`error_code`。状态本身是纯函数 `derive(facts, log, now)`，不落库。
- **租约**：`lease_expires_at` 只在 `working` 有值，收件方在 working 里持续产出行或心跳就自动续租（`= last_heartbeat + LEASE_TTL`）。`expired` 是推导出来的，**没有谁去"写一条超时"**——这就是事实 2 里那 6 条误报消失的地方。
- **迟到的回答照样落库**，并标 `answered-late`（`answered` 的旁支，不是丢弃）。**不允许出现"日志里明明有回答、系统却说没人答"。**
- **重发是发起方的一条新消息**，带 `supersedes: <老 message_id>`；幂等、可追溯，不在原地复活旧条目。
- 时长的口径：`intent.response_timeout_secs` 改为**租约 TTL**（沿用 3600 s 默认值），不再是一条到点开火的定时器。

### D6 —— 数据模型

**消息（日志行）**——沿用 chat session 行，不新开一张"消息表"；补三个字段：

| 字段 | 说明 |
|---|---|
| `message_id` | ULID，Gateway 生成（D1） |
| `conversation_id` | 沿用 design 27 §4.5 |
| `to[]` | 收件人（instance id）；空 = 不投递（仅归档） |
| `in_reply_to` | 指向一条 `message_id`；非空即关单 |
| `supersedes` | 重发指回老消息 |
| `kind` | `user_message` / `agent_message` / `execution_round` / `system_notice` / `system_event` |
| `meta` | 路由坐标住在这里：`meta.panel.{root,host_row,round,close}` 等 |

**收件状态（窄事实表，Gateway 侧）**——只记日志里没有的事实，主键 `(message_id, recipient_instance)`：

| 字段 | 写入者 | 语义 |
|---|---|---|
| `seen_at` | `POST /api/inbox/{id}/ack` | inbox 拉到了（`delivered` 的依据） |
| `working_at` | 心跳 | 收件方确实在干 |
| `lease_expires_at` | 心跳 | 续租 |
| `attempt` | 门铃 | 第几次催 |
| `error_code` | 路由/受理失败 | `failed` 的依据 |

**游标（= 订阅）**——`(consumer, conversation_id, last_message_id, updated_at)`；一行同时是"我订阅了这个会话"和"我读到哪了"。启动时 `GET /api/inbox/subscriptions` 一次拉回。

### D7 —— 接口面

| 面 | 接口 | 说明 |
|---|---|---|
| 追加 | `POST /api/messages` | **唯一写入口**（Gateway 盖章 `from`，沿用 D4 身份校验）。带 `in_reply_to` 的追加**同时**是关单，没有第二个接口 |
| 拉 inbox | `GET /api/inbox?after={cursor}&limit={n}` | 有界（ADR-096），返回消息 + 我的收件状态 |
| 确认 | `POST /api/inbox/{message_id}/ack` | 写 `seen_at` |
| 心跳 | `POST /api/inbox/{message_id}/heartbeat` | 写 `working_at` / `lease_expires_at` |
| 门铃 | MQTT `acowork/agents/{instance_id}/inbox` | QoS 1、非 retained、只带坐标 |
| 订阅 | `GET /api/inbox/subscriptions` | 订阅即游标，随启动拉 |
| 状态（UI） | `GET /api/messages/{message_id}` | 返回派生态，前端不重算 |

### D8 —— 归属

- **Gateway 是日志的仲裁者**：写入事务化——追加消息、写 N 条收件状态、（若 `in_reply_to`）关单，**同一个事务**。任何一半成功一半失败的路径都不存在，这就是事实 1 的结构性回答。
- **Runtime 的职责**：按 `message_id` 幂等去重；启动拉游标；在 working 里产出行即续租。
- **panel 只是策略层**：`derive(tail_of_log) -> next_wakes` 的纯函数（现 `group_panel::service::plan_wakes` + `kernel::derive`，ADR-138 D2），不是第二套投递机制；它的产出是一条普通消息（D1 的 `meta.panel.*`）。

### D9 —— 明确不做

exactly-once；分布式一致性协议（共识 / 两阶段提交 / 跨进程协调）。

## 被否决的方案

- **继续修 mailbox**（在 `mark_answered` 里加坐标转换，或建一张 chat 行 id → message_id 的映射表）：治的是症状。路由仍住在 id 里，下一个派发者会再造一遍同样的错，而"两本账"的架构——也是事实 3 无法补偿的原因——原样保留。
- **exactly-once**：需要跨进程共识，而收益被"日志可重算 + 按 `message_id` 幂等去重"完全覆盖。at-least-once 加上幂等，是同一效果的十分之一代价。
- **把状态机放在 Runtime 侧**：Runtime 每机多实例、可重启、可崩溃，把唯一事实来源放在会丢的东西上正是事实 3。
- **RPC 直连**（Gateway → Runtime 同步调用）：跨机时 Runtime 可能不在线，超时 / 重试 / 去重还是得做一套，且与 ADR-034 的控制面 / 数据面边界冲突。
- **把超时状态做成消息**（现状）：回执变成 LLM 回合，噪声放大，且不携带原请求——事实 2。

## 后果与代价

- **Gateway 从转发器变仲裁者**：写入需事务化（单写者 + 事务），多一次落库与一次提交。这是这个 ADR 最实的一笔成本。
- **收件方多一次拉取**：门铃 → `GET /api/inbox`，多一个 RTT；换来的是离线期间不丢、重启不丢。
- **必须按 `message_id` 幂等**：Runtime 侧一个去重集合（`already_seen` 一类的既有机制可复用，ADR-138 D2）。
- **延迟 / 吞吐预期**：写路径 = 一次本地事务（毫秒级）；门铃 → 拉取 = 一次本机或局域网 RTT。没有 exactly-once，就不需要任何跨收件人的协调；扇出 N 人只多 N 行收件状态。
- **`ponytail:` 天花板**：所有消息经 Gateway 单写者串行，写入吞吐上限 = 一个 SQLite 写者。升级路径是按 `conversation_id` 分片写者——等真的量到了再加。
- **迁移期两套并存**：老 mailbox 条目与新收件状态在收口窗口内会短暂并存，必须靠"单一写入口"（D7）而不是靠双写对齐。

## 迁移与分期

每一期可独立交付、独立验证、独立 revert；**P0 单独发货**，不等新模型。

### P0 —— 止血（不动架构，改错的那一半）

- `mark_answered` 改成按**回复行携带的 chat 行坐标**关单（信封里已有 `chat_row_id`，[delivery.rs:287-293](../../../core/acowork-gateway/src/middleware/domain/intent/delivery.rs#L287)），而不再拿 `in_reply_to` 去比 mailbox key；找不到条目时打 `warn`（静默成功本身就是故障）。
- `panel:` 复合键在 mailbox 里同时保留 `chat_row_id` 反查。
- 超时回执**不写 chat 行**：改为状态位 + 前端只读提示（与 ADR-105 D5 的 2026-11-06 修订同方向）。
- 验收：一轮 panel 全员答完 → mailbox 无 open 请求；24 小时窗口内 0 条 `fallback receipt emitted`；`GET /api/intents/{id}` 的 `answered` 与日志一致。

### P1 —— 身份与信封

- `message_id` 改 ULID；`to[]` 落地；`panel:` 复合键退役为 `meta.panel.*`；收件状态表与事务化追加上线（老 mailbox 双读不双写）。
- 验收：扇出 N 人 = 1 条消息 + N 行收件状态；任何 `message_id` 里不含路由坐标（单测钉住）。

### P2 —— 门铃与 inbox 拉取

- 门铃 topic 只带坐标；`GET /api/inbox` + `ack` + 启动拉游标；按 `message_id` 幂等。
- 验收：`kill -9` Runtime 后重启，未答消息仍被重新拉起并落答案；重复门铃不产生第二个轮次。

### P3 —— 租约与状态机

- `queued → delivered → working → answered` 由事实推导；续租、`expired`、`answered-late`；`IntentMailbox` 删除（含 `intent_mailbox.json` 的迁移读一次）。
- 验收：删掉派生表后从日志重算得到同一视图（对拍测试）；对同一份日志跑 `derive` 两次结果一致。

### P4 —— panel 成为纯粹的推导策略

- `plan_wakes` 收口成 `derive(tail_of_log) -> next_wakes`；串行闸与幂等键并入收件状态。
- 验收：`panel_enabled` 打开时议题行为与 ADR-138 逐字节相同。

## 与既有文档的关系

| 文档 | 关系 | 说明 |
|---|---|---|
| 设计 27 §5.5.1「回复写回」 | **修订** | 写回的触发条件（轮次边界、最终输出）不变；但"写回"= 追加一行 + 关单同一事务；`Runtime 崩溃 / 无任何事件` 那一格不再产出一行回执 |
| 设计 27 §5.7「投递、错误与可靠性」 | **修订** | `message_id` 稳定、接收侧按 `message_id` 去重、MQTT 发布成功 ≠ 已处理 均保留；新增门铃 / inbox 拉取 / 游标 / 租约；`accept` 回执并入收件状态 |
| 设计 27 §7.1「职责边界」 | **保留** | Gateway 不碰 bot-private 数据，chat 写经 `acowork-user` |
| 设计 27 §13-12（sweeper 那一版修订） | **被取代** | "到点写一条 `failed` 回执"的形态退役，改为状态位 + 租约推导 |
| 设计 27 §4.5（Intent 字段模型） | **修订** | 字段名沿用；`message_id` 改由 Gateway 生成 ULID（不再是调用方自选） |
| 设计 27 §5.4.1 / §5.4.5 R2 / R4 | **保留** | 寻址阶梯、会话计数上限（`max_conversation_requests` 默认 6）不动 |
| ADR-105 | **保留（D1–D3、D6、D7）；D5 被修订** | 默认接收方本身不变；"投递失败必须可见"改为状态位 / UI 提示，不是一行日志 |
| ADR-106 | **保留** | D3 / D15 的行坐标仍然生效；变化只在于**行坐标不再兼作 `message_id`** |
| ADR-138 | **保留；D2 的幂等键形态被 D1 取代；D7 被 D5 修订** | `panel:{root}:p:{host_row}:{target}` 退役为 `meta.panel.*` + 收件状态；议题本身仍无墙钟、无定时器——租约是**投递层**的，不是议题的 |
| ADR-137 | 已退役，不涉及 | 仅作历史依赖 |
| ADR-034 | **保留** | 控制面 MQTT / 数据面 HTTP —— 本 ADR 是这条边界在 agent 消息上的具体化 |
| ADR-033 / ADR-096 / ADR-100 / ADR-135 | **保留** | 分别约束传输、有界读、日志化与 chat / execute 归一化 |

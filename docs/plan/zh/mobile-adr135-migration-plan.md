# mobile 端 ADR-135 §9 归一化迁移计划

> 版本：v1.0 | 日期：2026-12-26 | 分支：`feat/adr-135`
>
> **设计依据（唯一真源）**：[ADR-135](../../adr/zh/ADR-135-subagent-in-package-orchestration.md) **§9（2026-12-23）**，决策 D17–D30；
> 桌面端的实施契约见 [chat-execute-normalization-plan.md](chat-execute-normalization-plan.md)。
> 本文件只记 mobile 的落点、验收与欠账，不新增设计。

## 0. 起点

桌面端早已按 §9 全面重构；mobile 此前只落地了 **P4b 第五片**（气泡渲染：
`components/ChatRunBubble.tsx` / `components/RoundCardDock.tsx`，`ChatExecutionBlock.tsx` 已删）。
归一化模型的下半截在手机上是空的：手机全仓 grep 不到 `subagent` 一词 ——
没有 chat 宿主会话坐标、没有 chat→execute 委托事件、没有 worker 委托。
本轮（M1–M3）把这三截补上。

已锁定、不许改主意的三条决策：

- **(a)** 「引用即入口」在 mobile 做成**整页只读转录**（新增 route），不做 sheet
  ——与 mobile「不嵌子视图」的既有决策一致。
- **(b)** worker 子会话的入口**合并进既有的「标题 → Action Sheet 会话切换」**，不新增胶囊条。
- **(c)** 本轮只做 **M1–M3**；M4/M5 记为欠账（见 §3）。

## 1. 本轮落地（M1–M3）

### M1 · chat 宿主会话坐标

| 落点 | 内容 |
|---|---|
| `apps/acowork-mobile/src/lib/api.ts` | `resolveChatHostSession(agentId, chatSessionId)` → `GET /api/agents/{id}/subagents/chat/resolve?chat_session_id=`（任何错误 → `null`）；`fetchSubagentSessionMessages(agentId, name, sessionId)` → `…/subagents/{name}/sessions/{sid}/messages?from_tail=true&limit=100`，走既有 `mapConversationEntries`。**没有新造后端端点。** |
| `lib/chatHostSession.ts`（新） | user 服务 chat log id → chat agent 的 conversation session UUID。`rememberChatHostSessionId` / `peekChatHostSessionId` / `resolveChatHostSessionId`：进程内缓存 + in-flight 去重；**`null` 答案不缓存**（宿主是首次委托时才由 Runtime 打开的，不能把「还没有」记成「没有」）。 |
| `lib/useChatHostSessionId.ts`（新） | `useChatHostSessionMap(agentIds, chatSessionId)` / `useChatHostSessionId` / `useChatHostStatus`。宿主在线状态**不加取数管线**：直接读 `agentStore.sessionStatuses[agentId][hostSid]`，也就是 fleet `acowork/agents/+/sessions/+/state` 推送里 inbox 红点读的同一份事实。 |
| 同上 | `hostTurnState(claimLive, hostFact, sending)` —— 两个 chat 面共用的唯一判定：宿主 `idle` 时否决发送声明（`turnLive=false`，无「正在处理…」）；宿主 working 时即使本机没发过也显示；**没有宿主事实（未解析 / 主执行会话承载的 chat）时原样退回旧行为**，不倒退。 |
| `screens/chat/AgentChatScreen.tsx`、`GroupChatScreen.tsx` | 顶部状态词改走 `hostTurnState`；群聊只在**单一应答方**（`turnHeaderId`）时读宿主，fan-out 保持既有 `chatTurnInflight` 规则。 |

验收：

1. 同一 chat log 重复进入只 resolve 一次（缓存 + in-flight 去重）；
2. 宿主 idle 时顶部不显示处理中，且输入框不锁；
3. 宿主 running 时显示「正在处理…」（群聊不退化）。

### M2 · chat → execute 的委托事件

| 落点 | 内容 |
|---|---|
| `lib/subagentCalls.ts`（新） | 三个纯解析函数：`parseSubagentTargetFromCall` / `parseInProcessSubagentResult` / `parseChatExecuteIntentResult`。**从桌面复制**，不跨 app import（两个 app 发布节奏不同）。 |
| `lib/chatExecuteEvents.ts`（新） | `collectChatExecuteEvents(agentId, messages)` 读 chat 宿主 transcript，产出 `dispatched` / `done` / `failed` 三态事件；mobile 的 `ChatMessage` 没有 `toolStatus`，所以「收据能不能解析成 execute 回执」就是成败判据，失败带 `receiptSummary` 摘要。`groupEventsByRow(items, events)` 按 **chat 行 `message_id`** 锚定：行不在当前窗口 → 丢弃，绝不堆到尾部；同一 run 已被 `execution_round` 折叠出的 run 气泡覆盖 → 丢弃，不画两次。 |
| `lib/useChatExecuteEvents.ts`（新） | 对每个宿主拉一次 chat 转录；没结果时 5s × 12 重试。 |
| `components/ChatExecuteEvents.tsx`（新） | `ChatExecuteEventBubble`（`data-testid="exec-event-bubble"`）：**一次委托一个气泡**，由最新事件说话（已派发任务 / 已完成 / 未完成），复用 `DelegationBubble`。 |
| `components/ChatRunBubble.tsx` | 抽出导出的 `DelegationBubble`，`ChatRunBubble` 改为渲染它（markup / `data-testid` / `data-session` 不变）。 |
| `screens/chat/AgentChatScreen.tsx`、`GroupChatScreen.tsx` | 事件组按 `groupEventsByRow` 挂在开启该 turn 的 chat 行后面（同一个 `Fragment` 内），点击 → `push` 既有执行会话页 `chat/detail`。 |

验收：

1. 一次委托一个气泡；
2. 续投（re-dispatch）更新同一个气泡，不新增第二个；
3. 已完成的委托停在原位，不被拉到尾部；
4. 事件行不在窗口内时不渲染。

### M3 · 执行面里的 worker 委托

| 落点 | 内容 |
|---|---|
| `stores/subagentCapsuleStore.ts`（新） | mobile 精简版：只记「哪个父会话产出过哪些子会话」（`byParent` / `view` / `note` / `openView` / `clearParent`）。**没有桌面那套 active 前景 / 胶囊条 / pin 簿记**；子会话状态不在此存一份，仍读 `agentStore.sessionStatuses`。 |
| `components/WorkerBubble.tsx`（新） | `workerStateWord(fact, hasResult)` + `WorkerBubble`（`data-testid="worker-bubble"`），复用 `DelegationBubble`；**遵守 D25 反向纪律：没有折叠、没有续投框、没有交付物行。** |
| `screens/chat/ChatDetailScreen.tsx` | `foldToolCalls` 把 `intent_send(subagent:…)` 的 tool_call 与 tool_result 从 explore 折叠里摘出来，配成 `worker` 项（`RenderItem` 新增 `worker` 变体，已导出）；transcript 里渲染 `WorkerBubble`；会话切换 Action Sheet 增加 `子会话` 一节（决策 b：不新增胶囊条）。 |
| `screens/chat/SubagentSessionScreen.tsx`（新）+ `routes.tsx` | **route `chat/subagent`**：子会话整页只读转录（`data-testid="subagent-transcript"`，`Banner` 标注只读，子会话不可用时显示「该子会话已不可用」），`push` 进入、系统返回退出。 |

验收：子会话能进能回（导航栈）；只读；不出现第二个气泡 / 重复行。

#### 与任务书的偏差：新增了 `chat/subagent` 路由

任务书要求「M1–M3 只用既有 route」。既有 `chat/detail` 读的是
`GET /api/agents/{id}/sessions/{sid}`，而 worker 子会话的宿主在 subagent 自己的
SessionManager 下，这个端点对子会话 404 —— 用既有路由无法满足 M3「只读 + 能进能回」的验收。
因此新增了只读整页 `chat/subagent`（决策 (a) 本来就要求整页只读转录，只是把它提前到本轮用于 worker）。
`chat/detail` 仍是 chat→execute 委托的入口，行为未变。

#### 与任务书的偏差：i18n 的真实目录是 `src/i18n/msgids.ts`

任务书写的是 `apps/acowork-mobile/src/i18n/locales.ts`，但那是启动/设置那一小撮 key 的目录；
真正的词条目录是 `apps/acowork-mobile/src/i18n/msgids.ts`。本轮新增的 4 个 key
（已派发任务 / 未完成 / 子会话 / 该子会话已不可用）已补进 zh-TW / en / ja / ko 四份
（zh-CN 回落为 key 本身），`__tests__/i18n-phase2.test.tsx` 的 key 计数 382 → 386。

### 顺带清理

`apps/acowork-mobile` 里仍写 `ADR-106 D1/D3/D4` / `four row kinds` 的文件头注释改成了
ADR-135 §9 / D25 的说法：`lib/chatBlocks.ts`、`lib/types.ts`、`lib/chatTranscriptGroups.ts`、
`screens/chat/AgentChatScreen.tsx`、`screens/chat/GroupChatScreen.tsx`。

### 测试

`apps/acowork-mobile/src/__tests__/adr135-delegation.test.tsx`（23 例）覆盖上表每条验收：
宿主解析一次 / null 不缓存 / idle 否决声明 / running 显示 / 无事实退回旧行为；
一委托一气泡、续投更新同一气泡、窗口外丢弃、round 覆盖不重画；
worker 配对与去重、store 幂等、状态词、气泡只带被调用方与状态词。

## 2. 本轮不做（明确不碰）

- 后端任何改动（唯一真相源：`/subagents/…`、`/rounds?ids=`、`fetchSessionState` 都已存在）。
- 流式（design 25 §8 v1 不流式）。
- 桌面那套 worker active 前景 / 胶囊条。

## 3. 欠账

### M4 · 引用即入口 + 群默认接收方卡片

- 「引用即入口」的整页只读转录：把本轮为 worker 加的 `chat/subagent` 模式推广到
  **任意被引用会话/消息**（引用块点击 → 整页只读，不嵌子视图）。
- 群聊「默认接收方」卡片（design 27 §5.3.1 的 default-responder 显式化）。

### M5 · 剩余的 chat 面零件 + 术语清理

- `CompactionCard`（D24 移窗事实的可见化）
- 交付物行
- `ChatPendingJobsRow`
- `ChatHistoryDialog`
- 术语清理：chat 面残留的 execution / round / block 用词统一到 §9 的「会话 / 委托」。

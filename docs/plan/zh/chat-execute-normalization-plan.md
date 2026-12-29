# chat / execute 归一化实施计划

> 版本：v1.0 | 日期：2026-12-23 | 分支：`feat/adr-135`
>
> **设计依据（唯一真源）**：[ADR-135](../../adr/zh/ADR-135-subagent-in-package-orchestration.md) **§9 修订（2026-12-23）**，决策 **D17–D30**。本文件只排实施顺序、落点与验收，不新增设计；任何冲突以 ADR-135 §9 为准。
> 已被取代的对外条款：ADR-106（§9.7）、ADR-099（§9.7）——两者的头部取代说明已同步。
>
> **一句话**：把 chat / execute 从「代码里的两种会话类型」变成「包内两个 agent 定义」，chat session 归位到 chat agent 自己的会话存储，父子关系归一为一种「委托」——**净效果是删除**（`chat_router/` 7718 行、轮次投影 2202 行、块折叠层 1244 行）。

---

## 1. D → 阶段映射（ADR-135 §9.2）

| 决策 | 内容 | 落在 |
|---|---|---|
| D25 / D26 | 委托视图归一、四层同构；块退役 | **P4a**（execute 面先做，已落地）→ **P4b**（chat 面，已落地 `4b597223d`，见 §3 P4b） |
| D17 / D18 | 角色三态；chat = 保留子名 `subagents/chat/` + 平台默认定义 | **P4c** |
| D19 | chat agent 工具面（禁止面 / 固定面 / 可编辑面；只读 MCP 由包声明；+`budget ≤ 2`） | **P4c** |
| D20 / D21 | 三值 `delivery`；拓扑四规则 R1–R4 | **P4c** |
| D22 / D23 | chat session 有状态、按对话方存储；群日志 vs chat session 分界；读作用域 `group` / `self` | **P4c** |
| D24 | 上下文不压缩、只移窗（复用 90% / 10%，窗口外可用工具读回） | **P4c** |
| D27 | `@ 执行会话` 退役（寻址阶梯 / route_confirm / 三个私有 act） | **P4c**（已落地 `05c26467d` desktop / `d1331459d` mobile / `ee1ba9186` core；残留见 §C2） |
| D29 | chat 宿主豁免回收，`max_live_hosts` 只数 worker | **P4c** |
| D28 | 老数据脚本迁移 + 清洗 | **P5**（前置：备份） |
| — | `rounds_cache.rs` / `chat_blocks.rs` / 门铃 / 等待行退役 | **P5**（前置：D24 可读回） |
| **D30** | **任务派发线不改** | **不在本次范围**（见 §2） |

---

## 2. 范围

**做**：§1 表中 P4a / P4b / P4c / P5。

**不做（明确边界，ADR-135 D30）**：
- 项目群聊里的任务派发保持今天的通道：PM → `action: "task"` intent（`TurnPolicy::PmTask.router_eligible = false`，[intent.rs:110](../../../core/acowork-core/src/intent.rs)）→ `conv:task:{project}:{task}` 的任务执行 session；`chat_turn::open` 写进群日志的通知行、执行结束回群的一行、`task-close` / `task-review` / `doc-review` 回执**一律不改**。
- 任务线不进 chat session，**不出现**在任何 chat session 的 transcript 里（回归检查项，见 §6）。
- 唯一新增的是一句提示词：chat agent 读群历史时看到的 `task_id` 行是**任务系统通知，不是派给它的指令**。

**在线改动零**：P4a/P4b 是前端渲染；P4c 是 runtime 的 chat session 归位。

> **订正（2026-12-25）**：本文档里凡是「开关 `chat_agent.enabled`」「关掉即今天行为」「回滚 = 开关
> = false」的表述都已过期 —— C5（§3 末尾）已把该开关连同 `chat_router/` 一起删除，用户明确定调
> **不保留**回退路径。现在**任何一片的回滚方式都是 revert 对应提交**。

---

## 3. 阶段与落点

### P4a —— 委托视图统一（execute 面，先行；短版）

**为什么先做这半边**：`SubagentJobCard` + `SubagentReadonlyView` + `SubagentCapsuleBar` 已经是 D25 的雏形（188 + 247 + 180 行），先把它做成通用件，chat 面照抄它，而不是反过来。

| 项 | 落点 |
|---|---|
| 气泡组件通用化 | `apps/acowork-desktop/src/components/chat/SubagentJobCard.tsx` → `DelegationBubble`（入参：callee 名 / `session_state` / 最新答复） |
| 只读转录通用化 | `SubagentReadonlyView.tsx` → `ChildSessionView`（读 `GET /agents/{id}/subagents/{name}/sessions/{sid}/messages`，[server.rs:1112](../../../core/acowork-runtime/src/adapter/http/server.rs)） |
| 胶囊条 | `SubagentCapsuleBar.tsx` 跟随改名，行为不变（D12 U6 绑定当前父执行 session） |
| 契约 | 一个 `(父会话, 子会话)` 一个气泡；续投更新同一气泡（D25 N1）；状态取 ADR-049 词表（D25 N2） |

**验收**：ADR-135 §9.8 **#24、#25**（气泡唯一性 / 组件复用尚未含 chat 面；反向纪律：子 agent 气泡没有折叠 / 续投 / 交付物行）。
**回滚**：纯组件重命名 + 抽 props，无开关。

**状态（2026-12-24 已落地）**：`DelegationBubble.tsx`（纯 props）+ `SubagentJobCard.tsx`（execute 侧适配器）+ `ChildSessionView.tsx`（新增 `target` 显式子会话入口，绕过 capsule store）+ `DelegationCapsuleBar.tsx`；`DelegationBubble.test.tsx` 3 例。`src/components/chat` 119 个测试文件 1039 例全绿。

### P4b —— chat 面换用同一对组件，块退役

> **顺序修正（2026-12-24，读码后确认）**：**P4b 不能独立先于 P4c 落地，两者合并为一次改动。**
> 理由是块今天**同时是那一轮的审批 / 提问卡片的抽屉**：`ChatExecutionBlock.tsx:934`（`BlockCardActions`）与
> `:800`（`projection?.card`）。块的挂载点换成只读气泡之后，chat 面里一个停在 `approval` / `ask_question`
> 上的轮次就没有作答入口了 —— 而 ADR-135 D25 N3 要求「Write 入口永远在父面」，那个父面入口只能建在
> 新的 chat session 模型上（派发即得回执、卡片挂在委托上，而不是挂在块内部的轮次上）。
> 结论：**P4b 与 P4c 同一个 `chat_agent.enabled` 开关、同一次合并**；「留一个迭代的本地 flag」不再需要
> （旧的块与 chat_router 一起退役，见 §3 C5）。
>
> **落地后的订正（2026-12-25）**：这个「必须合并」的理由最后由 **P4b 第三片**（卡片上移为父面 dock：
> `RoundCardDock` / `ChatAskDock`）与 **C5**（开关删除）各解一半 —— P4b 于是单独先落地了（`4b597223d`），
> 不再依赖开关。块退役后的作答入口是父面 dock，不是气泡。

| 项 | 落点 |
|---|---|
| 块折叠层退役 | `apps/acowork-desktop/src/components/chat/ChatExecutionBlock.tsx`（**1244 行**）：折叠 / 动作行 / 块底答案气泡 / 块内续投 → 换成 `DelegationBubble` + `ChildSessionView` |
| 父面容器 | `GroupChatPanel.tsx`（2316 行，挂载点 `:712`）、`AgentChatView.tsx`（1816 行，挂载点 `:495` 的 `ItemView`）里块的挂载点换成气泡 |
| 卡片入口 | 轮的 `approval` / `ask_question` 卡从「块内抽屉」上移为父面条目（D25 N3 的父面 Write 入口） |
| 引用行形状 | **换层不改形**：群日志行 → chat session 消息 seq 的引用（ADR-135 §9.7「换层保留」） |
| 旧块 | 已随 P4b 第四片删除（再无 `chat_agent.enabled` 开关，见 §2 订正） |
| 引用即入口（§9.10 R2 第 7 条） | 群日志行的 `(chat_session_id, seq)` 可点 → `ChildSessionView` 的 `target {name:"chat", sessionId}`，定位到 seq（**只读**，两跳都只读；入口仅 bot 所有者可见；读接口 `GET /agents/{id}/subagents/{name}/sessions/{sid}/messages` 已有，零新 API） |

**验收**：ADR-135 §9.8 **#24**（chat 面一次派发 → 一个气泡；execute 面点开是同一个 `ChildSessionView`）。
**回滚**：revert 该提交（开关已随 C5 删除；见 §2 订正）。

**P4b 第一片（已落地）**：`ChildSessionView` 增加 `agentSession` 目标（`ChildSessionView.tsx`）—— 引用即入口的**第二跳**读 bot 自己的 execute 会话（`fetchAgentSessionMessages`，`GET /api/agents/{id}/sessions/{sid}/messages`，只读），与第一跳的 `target {name, sessionId}`（chat 子会话）并列；显式 target 模式下不再画「返回主会话」（导航归调用方）。（当时的「仍待做」：挂载点替换、卡片上移、块退役 —— 三件已由第三片与第四片落地。）

### P4c —— chat session 归位（开关 `chat_agent.enabled` 后面）

**C0 入口（2026-12-24 读码核对；C5 的删除要沿着这几条拆）**

| 入口 | 位置 |
|---|---|
| 入站判 chat turn → 入队 | `core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs:787`（level-3 `@session` 分支）、`:856`（`is_chat_turn` → `chat_sessions.push_turn`，`:865`） |
| 每 chat 一个 drain 任务 | 同文件 `:896` `spawn_chat_router_drain` |
| service 层透传 | `core/acowork-runtime/src/service/inbound_dispatch.rs:6,20` |
| 启动装配（唯一有状态件） | `core/acowork-runtime/src/startup/gateway_loop.rs:139`（`ChatSessionManager::new()`）、`:403` |

替换点就是这几处：开关打开时，chat turn 不再进 `push_turn`，而是走一条以
`(bot, private|group, 对话方 id)` 为键的普通 session turn。

**C1 角色与定义（D17 / D18 / D19）**

| 项 | 落点 |
|---|---|
| `role` 枚举 + 保留名 `chat` | manifest 解析（`core/acowork-core/src/manifest.rs`）+ 子目录扫描（`subagents.rs` / `agent_init.rs`） |
| 平台默认 chat 定义 | 未声明 `subagents/chat/` 时顶上；内容 = 今天 Block A 的 prompt（`chat_router/prompt.rs`）+ D19 的固定工具面 |
| chat 工具面 | 禁止面（内置写/执行）在工具装配处按 role 过滤；固定面 = `intent_send`（白名单仅本 bot 的 execute）、`chat_history_read`（两个作用域）、memory recall（只读）、GET-only `http_request`；可编辑面 = prompt / skills / **只读 MCP 清单（不继承 execute）** / 模型 |
| 预算 | chat 每 turn 工具迭代 ≤ 2 |

**状态（2026-12-24 已落地，C1 大部分）**

- 角色枚举 + 位置推导：`subagents.rs` `AgentRole::{Execute,Chat,Worker}`、`CHAT_SUBAGENT_NAME`、`AgentRole::of_subagent`；`SubagentEntry.agent_role`。
- **角色按位置推导是定论**（用户 2026-12-24）：`manifest.role` 保持人读岗位名，不承载三态角色，零新字段。
- 禁止面：`subagent_host.rs` `is_chat_forbidden_builtin_tool`（bash / powershell / shell / file_write / file_edit / self_evolve）+ `is_role_forbidden_tool(role, name)` 在 `ensure_host` / `ensure_setup_workspace` 两处装配点按 role 选择；**`intent_send` 在 C2 的白名单落地前对 chat 也仍然关闭**（否则违反 R3/R4）。
- D29：`is_reclaimable` 对 Chat 早退、`live_worker_host_count()`、`make_room_for_new_host` 只数 worker。
- 开关：`agent_config.json` → `chat_agent.enabled`（`runtime.rs` `ChatAgentConfig` + `AgentConfig::chat_agent_enabled()`，**默认 true**（2026-12-25 翻转，见文末）；暂无 PUT 配置线字段）。
- D18 平台默认定义：`seed_default_chat_agent(package_dir, work_dir)`（`subagents.rs`），只在开关打开且包与实例都没有 chat 定义时，把 `{work_dir}/subagents/chat/` 写出来（`manifest.toml` + `prompts/chat.md` = 内嵌的 `default_chat_agent.md`，按 §9.3 + D19 + D30 写）；调用点在 `startup/agent_init.rs` 的 `prepare_subagents_for_boot` 之前。**未做**：MCP 白名单（只读 MCP 由包声明）。~~预算（`≤ 2` 迭代）~~ —— 2026-12-25 决定**不设**：chat 的约束来自工具面（禁止面 + 固定面）与 prompt，不是迭代次数（见 ADR-135 D19 修订）。

**C2 通信与同步性（D20 / D21 / D27）**

| 项 | 落点 |
|---|---|
| 三值 `delivery` | `intent_send.rs`（`in-process/sync` / `in-process/async` + 回执 `{session_id, round_id}` / `gateway/async`） |
| chat → execute = 进程内派发 | 复用 `deliver_intent_turn`（`dispatch/inbound_dispatch.rs:1200`） |
| 反向禁止（R3） | execute 侧不装配向 chat 的 intent 通路（装配级，不是检查级） |
| 退役（已落地 `05c26467d` / `d1331459d` / `ee1ba9186`） | `exec_session_create` / `exec_session_route_confirm` / `exec_session_read_round`（落地前代码里已无这三个私有 act，只剩注释）；`@ 执行会话` 二级寻址 UI（Desktop `ChatAddressPicker` + Mobile `ChatAddressSheet` + i18n）；`chat_refs` 通道整条（Gateway `refs` 字段 + 校验 + round pinning、`CHAT_REFS_PARAM`、Runtime 的 pinned round 渲染） |
| 残留（保留） | `TARGET_SESSION_PARAM` 的寻址分支——生产者还在：一级「回复引用行」（Gateway 从 `in_reply_to` 反查）与宫格卡作答（`target_sessions`），`group @Agent` 一级点名不动 |
| 残留（保留） | `target_sessions`——三级 `session_choice` 卡仍有生产者（`inbound_dispatch.rs` `emit_session_choice`，走 `route_confirm_e2e` 的纯卡作答契约），不是寻址阶梯的残壳 |

**C2 第一片（已落地）**：chat → execute 的进程内派发。`IntentSendConfig.chat_execute: Option<ChatExecuteLink>`（`intent_send.rs`）只有 chat 宿主拿得到，**持有它就是 R4 白名单**：`target = "execute"` 无 link 直接拒绝；`is_role_forbidden_tool` 对 chat 放行 `intent_send`（worker 照旧没有）。链路：坐标 `ChatExecuteCoords { chat_session_id, to, execute_session_id }` 由 `SubagentHostManager::start_chat_turn` 写进 `chat_coords` 表（与工具共享，不占 manager 锁）→ `SessionManager::chat_dispatch`（首次 `Target::New`，记住 `execute_session_id` 后续 `Target::Existing`）→ `send_routed_intent(SessionMessage::Intent, NextTurn)`，`TurnSurface` 带群日志坐标 → 返回 `{delivery: "in-process/async", session_id, round_id}`。

**已知打折（`ponytail:`）**：~~execute 轮的答复由它自己的 `TurnSurface` 写进群日志~~ —— 已按 §9.10 R2 改正（`ce6f589c9`）：execute 轮的 `TurnSurface` 留空（不写群行）；派发后 `relay_execute_result` 等执行轮结束（`wait_for_turn_complete` + `AssistantProgressProbe`）→ 取最后一条 assistant → `deliver_result_to_chat` 投成 `SessionMessage::ChatMessage` 进 chat 宿主会话 → chat 该轮答复 = 群日志的**结果行**（`in_reply_to` 指回人那条消息的行）。回执行（R2 第 3、4 条）：chat 派发过活而模型答复为空 → `chat_turn_row_text` 产出 `CHAT_RECEIPT_TEXT`（「已交给执行面，正在做」，不含任何 id），由 `spawn_chat_agent_turn` 写行。`mint_round_id(message_id)` 仍按 D22 算好 `round_id` 返回给模型。

**被委托的 execute 轮怎么拿到中高风险 shell（2026-12-24 定论，不改代码）**：该轮 surface 是 `has_human = Some(false)`，任何**送到**的授权请求被 `loop_tools.rs` 的 human-free gate 立即拒绝（`ask_user_question` 同理隐藏 + 臆造调用被拒）。要让这种轮子跑中高风险命令，**不要**在运行时替它点头，而是运营者把 `shell_approval_threshold` 设成 `auto_approve`（`core/acowork-core/src/permission.rs`，`loop_tools.rs:1071` 直接 `return None` —— 请求压根不产生，`Blocked` 硬地板仍在）。生效范围：**会话设置里改的是该会话的覆盖值（只影响这一个 session）**；bot 级 `agent_config.json` 才是所有 session 的默认。chat 子包首次物化时会拷一份父的阈值（`child_agent_config_from_parent`），**但物化之后归子包自己（D15），父的后续改动不会跟随** —— 已存在 `subagents/chat/agent_config.json` 的 bot 要同时改它。

**C3 会话存储与作用域（D22 / D23）**

| 项 | 落点 |
|---|---|
| chat session 存储 | `{work_dir}/subagents/chat/workspace/conversations/`（沿用 runtime 会话布局：`<sid>.jsonl` + `meta/<sid>.json`） |
| 会话键 | `(bot, private|group, 对话方 id)`，find-or-create by key（无映射表） |
| 入站幂等键 | 群日志 `message_id`（重投不产生第二行） |
| 出站（**§9.10 R2**，2026-12-24 定稿） | chat 的**每条答复**一行群日志（文本 + 引用 `(chat_session_id, seq)`），append-only 写完不改：**派发后的回执行 + 结果回到 chat 时的答复行都要写**；群里**没有状态行**；派发后模型答复为空 → 运行时按回执**程序化生成**回执行，且**不含任何 id**（例如「已交给执行面，正在做」）。落点：写回通路在 C3 新建（chat 宿主 SessionManager 没有主管理器那条回复出口） |
| `chat_history_read` 双作用域 | `source=group`（经 Gateway，硬上限 50）/ `source=self`（进程内 `RuntimeRoundReadService`，`conversation/round_read_impl.rs`） |
| 宿主 | chat 宿主豁免 D13 回收（`subagent_host.rs` 的回收判定排除 `role=chat`）；`max_live_hosts` 只数 worker |

**C3 备忘（2026-12-24 读码）：find-or-create 已经有了，不要另起一套。** `session::intent_routing::routing_key`（`core/acowork-runtime/src/middleware/domain/agent/session/intent_routing.rs:45`，`conv:{conversation_id}`）＋ `SessionManager::route_intent_session`（`.../session/session_manager.rs:644`）：键 → 会话的绑定就存在会话自己那一行的 `intent_key` 列，没有侧表。`subagent_host.rs` 的 `start_dispatch`（`:860`）正是这么用的 —— 同一个 `conversation_id` 的续投落回同一个子会话。**所以 D22 的会话键直接取 `conv:chat:{private|group}:{对话方 id}`，零新表、零新存储。**

**C4 上下文窗口（D24）**

| 项 | 落点 |
|---|---|
| 阈值复用 | `compression_constants.rs`（`CONTEXT_COMPACT_PERCENT` 90% / `MIN_COMPRESSION_RATIO` 0.90）——**不新增配置、不改数值** |
| 动作换成移窗 | chat session 达阈值只**前移窗口**（保留最新 10%），**不摘要、不改写**；落盘行不减少 |
| 读回 | `chat_history_read(source=self)` |

**C4 第一片（2026-12-24 已落地）**：窗口前移。`HistoryManager::shift_window(keep)`
（`history.rs`）从最旧的一轮开始丢，切点只落在**轮边界**（`is_round_start`：一条非 tool 结果的
user 消息）上，保留最新若干轮直到 token 合计 ≤ `keep × max_tokens`；**当前这一轮永远保留**，即使
它自己就超过保留目标（否则模型会看不见刚被问的活）。落盘一行不动 —— 只动内存窗口，所以
`chat_history_read(source=self)` 仍能读回被移出的行。触发点在
`compact_history_if_needed`（`loop_context.rs`）：`session_core.chat_session` 为真时走移窗并
`return Ok(())`，**不进 5 级压缩、不发 `CompactingStarted`**（没有 LLM 调用）。
谁是 chat session：`AgentCore::chat_session`（`agent_core.rs`，`ensure_host` 按
`entry.agent_role == AgentRole::Chat` 打标）→ 模板克隆进每个子会话的 `SessionCore`（`session_task.rs`）。
测试 `shift_window_tests`（2 例：切点 + 保住当前轮）。
**仍待做**：无（`source=self` 已落地，见下）。

**C4 第二片（2026-12-24 已落地）**：`chat_history_read(source="self")`
（`tools/builtin/chat_history_read.rs`）读 chat agent **自己的**会话转录 —— 复用现成只读接口
`GET /api/agents/{id}/subagents/chat/sessions/{sid}/messages`（Gateway 路由已在，零新 API），
`{id}` 取 `IntentSendConfig.chat_execute.instance_id`（父/bot 实例），`{sid}` 取 `ctx.session_id`。
没有 chat link 的宿主（worker / 主 agent）直接拒；窗口移出的行因此可读回（D24 / 验收 #22）。
测试 `source_self_is_refused_on_a_host_without_a_chat_link`。

**C5 删除**

`core/acowork-runtime/src/middleware/domain/agent/chat_router/` 整目录退役（**7718 行**：`context.rs` 1414 / `decision.rs` 261 / `mod.rs` 628 / `prompt.rs` 668 / `runner.rs` 3903 / `tool.rs` 844）；`is_chat_turn`（`runner.rs:225`）、`router_tools`（`tool.rs:295`）、`ChatSessionManager` slot 随之消失。prompt 文本进包定义。

**验收**：ADR-135 §9.8 **#15–#20、#22–#23**（默认定义 / 禁止面 / 只读 MCP 不产生执行会话 / 回执形状 / N 个 chat session / 幂等 / 移窗 / 字节不变）。
**回滚**：revert 该提交（开关已随 C5 删除；见 §2 订正）。

### P5 —— 退役与迁移

**前置**：P4c 的 `source=self` 读回（D24）可用 —— 它是删侧表的前提。

| 项 | 落点 | 行数 |
|---|---|---|
| 轮次侧表缓存 | `core/acowork-user/src/rounds_cache.rs` | 543 —— **已删** |
| 轮次投影读接口 | `core/acowork-gateway/src/adapter/http/chat_blocks.rs` | 1659 —— **已删** |
| 等待行 / `round_state` 门铃 / claim 窗口 / pending 重读 | ADR-106 各修订落点（Desktop + Gateway + user 服务） | 等待行无实现可删；门铃 + pending 重读**已于 2026-12-27 退役**（替代信号 = chat 行到达，见下） |
| D28 迁移脚本 | **临时目录，不入库**；见 §5 | — （#26，阻塞在网关机数据） |

**已落地的两片（2026-12-25）**：
1. **`3bfcbb667` 桌面侧换读源**：`lib/chatBlocks.ts` 的 `fetchChatBlocks` 不再打 `GET /api/chat-blocks/{chatId}?refs=`，改成经反向代理直接读
   Runtime（`/api/agents/{id}/sessions/{sid}/rounds?ids=`，按执行会话聚一次、64 个 id 一片）。`ChatBlockEntry` 形状与所有渲染面不变；
   契约里没人再读的 `source` 字段删掉；服务端没有缓存了，D10 的「绑定到本 chat」守卫也就没有可投毒的对象（读权限由
   Agent 访问权决定，ref 来自屏幕上已有的转录）。新增 `src/lib/chatBlocks.test.ts` 4 例钉住映射（ok/pending/not_found/
   unreachable + 按会话聚合 + 整片失败降级）。
2. **第二片（同一提交之后）删服务端**：gateway `chat_blocks.rs`（1659 行）+ `chat_client::rounds_read/rounds_write`，
   user `rounds_cache.rs`（543 行）+ `/internal/chat-sessions/{id}/rounds` 的 GET/PUT + `chat_sessions::rounds_read/rounds_write`
   （连带 14 个只测这套缓存的用例）。**移动端同构跟改**：`apps/acowork-mobile/src/lib/api.ts` 的 `fetchChatBlocks` 走同一
   条代理路径（本机原本缺 `node_modules`，接一份 junction 到 desktop 的之后跑起来了：68 文件 / 642 例通过，
  4 个文件缺 `jsqr`，见 #27）。

**还没做**：D28 迁移脚本。**#27 的「无回归」需要实机开一次 chat 面确认**（桌面单测与 clippy 都过了，没有真的看渲染）。

**结论（2026-12-27 更新）：门铃 + pending 重读已退役**。替代信号取「chat 行到达」：§9 之后 chat agent 每轮结束
都往群日志写一行（R2），所以桌面 `chatBlockStore.noteChatRows` / 移动端 `chatSessionStore.refresh` 在行到达时
重读该 chat 已挂载且仍可变的块。同一次改动删掉了 runtime 的发布侧（`ChunkEvent::RoundState`、`publish_round_state`、
`adapter/mqtt/client.rs::publish_round_state` 与 `RoundState` 三个组装用例）、proto 字段 34（`reserved 34` 占位）、
Tauri 桥的 `round_state` 分支、桌面 `chatStore` 的 case 与 `noteRoundState` + `PENDING_POLL_MS` 轮询、移动端
`presence.ts` 的 `ROUND_STATE_TOPIC` 订阅 + `proto-wire.ts` 的 `decodeRoundSignal` + `main.tsx` 的接线；
`ConversationSession::flush_now` / `WriterCommand::SyncBarrier`（只为「门铃先落地」而存在的同步屏障）一并删除。

**（原 2026-12-25 结论，留作记录）`round_state` 门铃 + pending 重读留着，不退役**。ADR-135 §9.5 把它们列进退役名单，但没有给出替代信号，
而代码里它们仍然是唯一的那条：chat 面的 run 气泡（`ChatRunBubble`）的状态词与「最新答复」读的是轮次投影
（`runState` / `latestAnswer` 都只看 `entries[ref].projection`），而一轮跑完**不写任何 chat 行**（D3 零写）——
转录的行集不变 → `useChatBlocks` 的 `ensure` 不会被再叫 → 没有门铃的话气泡只能等 `PENDING_POLL_MS`（15s）兜底。
execute 面那套实时信号（`subagentCapsuleStore` 的 `liveStatus`）喂的是父会话自己的工具调用流（`SubagentJobCard`
的 `isPending` / `isError`），chat 面这半没有对应的流。所以「退役」不是删代码，是**先给 chat 面一条实时信号**
（比如让气泡改读 capsule 的 liveStatus，或让 runtime 在答复回群那一行上带状态），那是设计决策，不在 P5 的删代码范围里。
「等待行」在代码里已经找不到实现（只剩 docs 里的词），无需退役。

**#16 后半（chat 角色的写工具告警）已落**：runtime 的 subagent 目录（`GET /agents/{id}/subagents`）加了
`agent_role` 与 `dropped_tools`（被角色禁止面默默丢掉的内置工具，`subagents.rs` 的 `entry_from_manifest` 算、
`catalog_snapshot` 透出）；桌面 `AgentPanelsDialog` 在 Setup 目标选中 `chat` 且 `dropped_tools` 非空时出一条告警
（`agentSetup.chatDroppedTools`，5 个 locale）。断言：runtime
`d19_a_declared_tool_the_role_drops_is_named_on_the_entry` + `catalog_snapshot_lists_entries_and_errors`，
桌面 `AgentPanelsDialog.test.tsx` 「warns about the tools the chat role dropped」。

**验收**：ADR-135 §9.8 **#21、#26、#27**。
**回滚**：P4b/P4c 的 flag **不能**回滚这一阶段（侧表删了）—— 所以 P5 必须排在 P4c 验证通过之后，单独一次发布。

---

## 4. 删除清单（汇总，ADR-135 §9.5）

| 对象 | 行数 | 阶段 |
|---|---|---|
| `chat_router/`（6 个文件） | 7718 | P4c |
| `ChatExecutionBlock.tsx` 的块折叠层 | 1254（+ 只有它用的 `RunBlockActionRow`/`RunAnswerBubble`/`runBlockText`） | P4b（**已删**，`4b597223d`） |
| 移动端同构的 `ChatExecutionBlock.tsx` | 移动端那份 + `RunAnswerBubble` + 只有它用的 `CollapsibleChatContent` + 十段死 CSS | P4b 第五片（**已删**，2026-12-26） |
| `rounds_cache.rs` | 543 | P5（**已删**）+ user 侧 `/internal/chat-sessions/{id}/rounds` GET/PUT 与 `chat_sessions::rounds_read/rounds_write` |
| `chat_blocks.rs` | 1659 | P5（**已删**）+ gateway `chat_client::rounds_read/rounds_write` + 路由 merge |

**只删不加**：本计划不新增运行时机制；新增的只有 3 个前端通用件（`DelegationBubble` / `ChildSessionView` / 胶囊条改名）与 1 个 `role` 枚举。

---

## 5. 迁移（D28）

**顺序（不可颠倒）**：

1. **备份**：源 = 网关机 `~/.acowork/acowork-user/chat-sessions/`（`<sid>/session.json` + `messages.jsonl` + `lines.index`）。先整目录快照到 `<备份根>/chat-sessions-<ts>/`，只读保留，**不删源**。
2. **`--dry-run`**：输出每对话方的源行数 / 目标行数 / 按类丢弃计数。
3. **迁移**：清洗后写入 `{bot work_dir}/subagents/chat/workspace/conversations/`。
4. **复核**：重跑幂等（不产生第二份）；迁移后的 chat 面转录逐条比对新模型读出的行。

**清洗规则**：每个对话方只保留「人对 bot 说」（`user_message`）与「bot 最终答复」（`agent_message`）两类行；**丢弃** `execution_round` / `system_notice` / `interaction_request`（引用行 / 通知行 / act 行 / 交付物行 / 等待行 / 轮次头）。按 D22 的会话键分桶。

**脚本**：一次性，**放临时目录，不提交**（用户 2026-12-23 决定）。

**已知阻塞**：chat 数据在**网关机 `192.168.3.67`** 的 `~/.acowork/acowork-user/chat-sessions/`；本机（node，192.168.3.55/61）没有该目录，Gateway API（`/api/chat-sessions*`）要 bearer token。**需在网关机上执行，或提供可用凭据。**

---

## 6. 回归与不变量检查

- **任务派发链路零变化**（ADR-135 §9.8 #28）：`TurnPolicy::PmTask.router_eligible == false`、`action:"task"` intent、群通知行、完成回行、`task-close` / `task-review` / `doc-review` 回执；**任务执行 session 不出现在任何 chat session transcript 里**。
- **不变量**（ADR-135 §3 + §9.7）：子 agent 无 `instance_id` / 无 MQTT 身份（#1）；深度固定 1（#4）；权限 = 父 ∩ 子（#3）；`delivery` 三值（D20）；chat agent 不得产出内置写/执行工具（D19）。
- **已有验收**：ADR-135 §7 的 1–14 条在 P4a/P4b 后必须仍然全绿（P1–P3 已落地，改动不得回退）。

---

## 7. 待定与债务

| 项 | 状态 |
|---|---|
| MCP `annotations.readOnlyHint` | **已透传（2026-12-25）**：`McpToolDef.annotations: Option<ToolAnnotations>` + `is_declared_writer()`（`acowork-mcp/src/protocol.rs`）；chat 宿主在 MCP 装配的唯一入口丢掉服务器自称会写的工具（`mcp_manager::chat_drops_mcp_tool`，`host == Some("chat")` 才生效，execute 面不受影响）。**剩下的债**：服务器不说 / 说 `true` 时一律放行 —— 「只读 MCP」仍是清单所有者的声明，不是证明 |
| chat agent 的「任务行是通知」规则 | 只写进提示词（D30），**不设运行时机制**；最坏是多派一次活 |
| 迁移脚本的执行方 | 待定：网关机上跑 / 给凭据（见 §5） |
| **D17 的 `role` 与既有 manifest `role` 撞名** | **已定（你 2026-12-24 拍板）：按位置推导**，零新字段 —— 包根 = execute · `subagents/chat/` = chat · 其余 = worker；`AgentManifest.role` 继续当人读岗位名（`SubagentEntry.role`），三态角色走 `AgentRole::of_subagent(name)`（`subagents.rs`）。已落地，见 §3 C1 |
| chat 面块退役的 flag 保留时长 | 已取消：块与 chat_router 同一次退役（见 §3 P4b 顺序修正） |

---

## 8. 顺序总表

```
P4a 委托件通用化（execute 面）        ← 无开关，可独立发　【已完成】
   ↓
P4c chat session 归位 + P4b chat 面换组件（块退役）
    （同一个 chat_agent.enabled 开关，false 默认；两者必须一次落地）
   ↓
P5  退役侧表/门铃/等待行 + 迁移脚本   ← 需网关机备份在先
```

**断点（2026-12-24 通宵进度）**：已落地的都是 P4c 的 **C1** —— 角色枚举 / 位置推导（`subagents.rs`）、
chat 禁止面 + 按 role 装配（`subagent_host.rs`）、D29 回收豁免、`chat_agent.enabled` 开关（默认 false）、
D18 平台默认 chat 定义（`seed_default_chat_agent` + 内嵌 `default_chat_agent.md`）。
**都没接进出站路径，开关打开也只是多出一个不会被派发的 chat 宿主。**
下一步（C3）卡在一处需要新代码的地方：chat 宿主的答复目前只会走 `child_chunk_tx` → `card_router` 投影
（要绑父会话），而群日志那一行是**主 SessionManager 的会话回复路径**写出去的；所以「把人的 chat turn
投进 chat 宿主 + 把最终答复写回群日志一行」必须新增一条写回通路（`deliver_intent_turn` 的
`SessionMessage::Intent` 走的是主管理器，宿主管理器里的会话没有这条出口）。
在此之前的候选小步：chat 工具面预算（`≤ 2` 迭代）、只读 MCP 白名单、`chat_history_read` 的 `source=self` 作用域。

**关键发现（2026-12-24 读码）**：写回通路其实已经有了 —— `POST /api/intents/chat-append`（`kind = agent_message`，幂等键 `meta.message_id`，`meta.in_reply_to` 关闭等待），runtime 侧已有封装 `intent_turn::append_chat_row`（[intent_turn.rs:850](../../../core/acowork-runtime/src/middleware/domain/agent/intent_turn.rs)），Gateway 侧 `chat_append`（[chat.rs:200](../../../core/acowork-gateway/src/adapter/http/intent/chat.rs)）只要求写者是会话参与者 + `meta.message_id` 非空。**不需要新接口。**
需要新代码的只有「这行由谁在什么时候写」：chat 宿主的 turn 当时只有一个空的 `TurnSurface`（不写自己的群行、不发卡片；2026-12-26 已补，见下 C3 第四片），所以答复行由 dispatch 层显式写。

**C3 第一片（2026-12-24 已落地）**：`SubagentHostManager::start_chat_turn(conversation_id, content)` —— `start_dispatch` 的尾段抽成私有 `begin_child_turn(name, TurnBody::{Intent,Chat}, conversation_id, parent_session_id)`，dispatch 与人的 chat turn 共用同一段路由/投递/等待；Chat body 走 `SessionMessage::ChatMessage` + `route_intent_session`（键 = `conv:chat:{private|group}:{peer}`，D22 find-or-create）。测试 `d22_chat_turn_keeps_one_session_per_counterparty`。

**C3 第二片（2026-12-24 已落地）**：`AgentBootContext.subagent_host` 本来就带宿主管理器（[context.rs:328](../../../core/acowork-runtime/src/startup/context.rs)），所以只多了一个参数：`chat_host: Option<&SharedSubagentHostSlot>` 穿过 `InboundDispatchService::dispatch` / `dispatch_inbound` / `route_intent_inbound`（`gateway_loop` 在 `phase_d_run` 里建 `chat_host`，`LoopDeps` 多一个字段；`route_intent_inbound` 的 6 处测试调用传 `None`）。`route_intent_inbound` 的 chat-turn 分支：`is_chat_turn && chat_agent_enabled` → `spawn_chat_agent_turn`（spawn 出去，键 `chat:{private|group}:{peer}`）→ `wait_for_subagent_turn` → `SubagentHostManager::append_chat_answer`（内部走 `append_chat_row`，`kind = agent_message`，`meta = {message_id, in_reply_to: chat_row_id}`）。`chat_turn_text` 改成 `pub(crate)` 以便复用。**开关关闭时这条分支整条不进**（`None` / 无 chat 宿主 / flag 关）。

**C3 第三片（已落地）**：R2 第 3、4 条的**程序化回执行** —— `chat_turn_row_text(reply, delegated)`（`subagents.rs`）：答复非空用模型自己的话，答复为空且本轮派发过就用 `CHAT_RECEIPT_TEXT`（「已交给执行面，正在做」，不含任何 id）；答不出也没派发就什么都不写。dispatch 层（`spawn_chat_agent_turn`）按它决定写不写行。测试 `d22_receipt_row_answers_a_delegating_turn_and_names_no_id`。
**C3 第四片（2026-12-26 已落地）：chat 宿主自己的 `TurnSurface`。** 2026-12-25 那次停手是对的
—— 填 surface 不是改一行而是改契约：`chat_session_id` 一个字段同时扛着三件不相干的事（会话的 Chat
**上下文绑定**、`execution_round` **引用行**义务、**卡片落点**）。落地的拆法是把「这一轮就跑在
Chat 之内」单列成 `TurnSurface::in_chat`（[intent_turn.rs:90](../../../core/acowork-runtime/src/middleware/domain/agent/intent_turn.rs)，
构造入口 `TurnSurface::chat_host_turn(message_id)`，chat 宿主两处 `TurnSurface::new(...)` 都换成它）：

- **不写引用行**：`echo_chat()` 对 `in_chat` 恒 `None`（唯一的消费者是 `publish_round_reference`），
  所以 D3「chat 面一轮跑完不写任何 chat 行」与 #17 的 `chat-append` 空断言都仍然成立。
- **没有卡片面**：`card_target()` 对 `in_chat` 恒 `None`，`loop_interaction::interactive_human()` 对
  `in_chat` 直接返回 `Some(false)` —— roster 说人**能到**这个会话，不等于这一轮能**画**卡片（chat 面
  的卡片 dock 认的是群日志里的 `execution_round` 行，chat 宿主轮没有那一行）。于是
  `hidden_tools_for_turn` 在 chat 轮隐藏 `ask_user_question`、`loop_tools` 同条件拒绝近似调用，
  落地前 chat 轮一问就会卡在 5 分钟 approval 超时上、没人看得见。要向人交代的事就是 chat 面那一行。
- **上下文绑定照样有**：`TurnBody::Chat` 新增 `chat_log`，`begin_child_turn` 在 `route_intent_session`
  之后调 `ConversationSession::bind_chat_context(chat)` —— 只设 `chat_session_id` 槽、**不改
  visibility**（`set_chat_binding` 那个 Members 授权是给 execute 会话的，chat 会话是 bot 私有记忆，
  §9.8 #29）。`session_task.rs` 的 ChatMessage 绑定回填对 `in_chat` 跳过：这条轮的上下文已经由
  `TurnBody::Chat` 带到，不再靠 surface 上的 chat id 反推。

新测试：`a_chat_host_turn_asks_no_card_even_with_an_intervener_roster`（`loop_interaction.rs`）、
`d23_a_chat_turn_is_bound_to_its_chat_log_and_still_writes_no_row`（`subagent_host.rs`）。

**C2 读码备忘（2026-12-24，动手前必读）**

| 事实 | 位置 |
|---|---|
| chat→execute 的回执 `round_id` 可**预算**，不必等执行侧 | `mint_round_id(message_id)`，[rounds.rs:119](../../../core/acowork-runtime/src/middleware/domain/conversation/rounds.rs)（`round-{message_id}` 折叠），loop 侧开轮时用的是同一个函数 |
| 进程内投递可复用的是**私有** `deliver_intent_turn` | [inbound_dispatch.rs:1308](../../../core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs)，需要 `&Arc<Mutex<SessionManager>>`（父管理器在 `ParentShares.parent_sessions`）、`Box<IntentEnvelope>`、`work_dir` |
| 父会话管理器拿到手的路径 | `IntentSendConfig` 现在只带 `subagent_host`；chat 宿主的 `intent_send` 需要新带 `parent_sessions: SharedSessionManagerSlot` + `execute_instance: String`（R4 白名单） |
| **缺的那半边**：execute 的答复怎么回到 chat | 进程内投递之后，execute session 的回复只走它自己的 chunk 出口（MQTT/HTTP 表面），**没有**「结果回到 chat 宿主的下一个 turn」的通路。没有它，chat 只能拿到回执、永远收不到结果 —— 违反 §9.10 R2 第 5 条 |

**结论：C2 的 chat→execute 必须双向一起做**（派发 + 回执 + 结果回流到 chat 宿主会话），单独把 `intent_send` 注册到 chat 宿主上会得到一个「派得出去、答复回不来」的半环，比不做更糟 —— 所以本轮没有动 `is_role_forbidden_tool` 里对 chat 的 `intent_send` 过滤。 —— `InboundDispatchService::dispatch` / `dispatch_inbound` / `route_intent_inbound` 三个签名 + `startup/gateway_loop.rs:526` 的调用点；然后在 `route_intent_inbound` 的 chat-turn 分支：开关打开 → `start_chat_turn` → spawn 等待 → `append_chat_row(kind = agent_message, meta = {message_id, in_reply_to: env.chat_row_id})`；模型答复为空且本轮发生过派发 → 程序化回执行（§9.10 R2 第 3、4 条，**不含 id**）。

**P4b 第二片（已落地）**：第二轮引用（§9.10 R2 第 7 条）的 store 侧 ——
`subagentCapsuleStore.agentSessionId` + `openAgentSession` / `closeAgentSession`；`ChatPanel`
的 overlay 用同一个 `ChildSessionView` 承载两种目标（胶囊 = 第一跳，`agentSession` = 第二跳），
「返回主会话」在第二跳时关的是 agent session。**调用点**（气泡点击 → `openAgentSession`）在第三片
一起接（`2c5fa4fa3`）。

**P4b 第三片（已落地）：卡片上移为父面条目（D25 N3）** —— 轮的 `approval` / `ask_question` / `pause`
卡不再只在块里画。
- `activeRoundCard(items, entries)`（`lib/chatTranscript.ts`）：跨可见窗口取**最新**一个仍在挂卡的轮
  （`entry.status === "pending"` 或 `projection.status === "waiting"`，与块内 `RoundItem` 的规则逐字一致）；
- `RoundCardDock`（`ChatAskDock.tsx`，与 `ChatAskDock` 同一位置与外壳）：把 `BlockCardActions`
  （`ChatExecutionBlock.tsx` 现在导出它）画在**父面**——两个面板的 composer 上沿；
- 两个面板（`AgentChatView` / `GroupChatPanel`）从 `useChatConversation` 取 `entries`，算 `dockedCard`，
  把 `dockedCardRef` 传给对应块；`ChatExecutionBlock` 新增 `dockedCardRef` prop，命中的那一轮
  只画问题不画控件（一张卡只出现一次），**不传时行为与今天完全一致**（块内测试因此零改动）；
- 测试 `lib/chatTranscript.roundCard.test.ts`（2 例）。

**仍待做**：无。

**P4b 第四片（已落地，`4b597223d`）：两个面板的挂载点换成委托气泡，块退役** ——
- 新增 `ChatRunBubble`（chat 面适配器，`SubagentJobCard` 的孪生）：`runState(block, entries)` +
  `latestAnswer(block, entries)` → `<DelegationBubble callee="execute" state summary onOpen />`；
  点开走两个面板各自的只读 `ChildSessionView`（1:1 面 `agentSession`，群面同理，`ChildSessionView`
  的返回键改为 `onClose` 优先）；
- `ChatExecutionBlock.tsx`（1254 行）+ `ChatExecutionBlock.test.tsx` 删除；只有它用的件一起删
  （`RunBlockActionRow` / `RunAnswerBubble` / `lib/runBlockText` 及各自测试）；
  `BlockCardActions` 迁到 `RoundCardActions.tsx`（唯一调用方是 `RoundCardDock`）；
- **随块退役的入口**（记在这，免得日后当成回退）：块头的 **task 坐标 chip**（`meta.task_id`）、
  **`@` 引用某个 run**、**查看执行 drill**（`openSession` + `setMode("exec")`）、**块内续投**。
  一个 run 是只读的，它的子转录就是入口（`ChildSessionView`，D25 N1）；
- **布局语义变化（隐含修复）**：run 的气泡不再画问题行，于是 `lib/chatTranscript.ts` 的「block 吞掉
  trigger row」整段删除 —— 凡有 trigger 的行就留在转录上（`questionOnTranscript`）。此前人的那句提问
  会从自己的转录里消失，只在块里出现一次；现在它站在转录上，气泡挂在它下面；
- 测试：`chatTranscript.test.ts` / `chatConversation.test.ts` 重写折叠断言，`AgentChatView.test.tsx`
  加「点气泡打开只读子转录（验收 #24）」；退役 `GroupChatPanel.blockRef` / `.exec` / `.taskChip` 三个
  测试文件。桌面全量：`2405 passed`（chat + lib），整套 `5241 passed / 1 failed`（唯一失败是
  `DocEditor.dirty-on-open` 的环境性超时，与本改动无关）。

**P4b 第五片（已落地，2026-12-26）：移动端移植** —— 移动端那份 `ChatExecutionBlock.tsx`（+ `RunAnswerBubble`）
与桌面同构，本片把它换成同一对组件后删除。
- `ChatRunBubble.tsx`（新）：`runState` / `latestAnswer` 与桌面 `ChatRunBubble` 同构，状态词经
  `lib/chatBlocks` 的 `blockStatusText` 复用转录已有的词（运行中 / 等待你回复 / 本轮执行失败 / 已完成），
  **零新增 i18n key**；DOM 是 `.chat-run` + `.delegation-bubble`（标题/状态行 + 三行答案预览）。
- `RoundCardDock.tsx`（新）：原 `ChatExecutionBlock` 的底部 sheet 应答逻辑整体搬出来（`sendApproval` /
  `sendAnswer` / `dismissAnsweredCard` / `reload`），挂在两个 chat 面的 composer 之上，卡片由
  `lib/chatTranscriptGroups.activeRoundCard(items, entries)` 选出「最新且仍 pending/waiting」的那一张。
  卡片**不再画在气泡里**（D25 N1 的反向纪律）——写入口只有这一个落点。
- **点气泡去哪儿（决策）**：移动端**不**新建子转录视图，也不加子会话读 API；点气泡走的是移动端**本来就有**的
  执行会话页 `chat/detail`（`onJumpToExec` → `openSession` → `push('chat/detail')`）。桌面那套内嵌只读
  `ChildSessionView` 不在移动端实现 —— 移动端一次只做一件事，整页看执行会话比在对话里嵌一层滚动面更合它的形态；
  返回走导航栈。
- 删除：`ChatExecutionBlock.tsx`、`RunAnswerBubble.tsx`，以及只有 `RunAnswerBubble` 用到的
  `CollapsibleChatContent.tsx`（+ 它的测试）；随块退役的入口与桌面一致（折叠、旧轮列表、操作行、就地续投、
  `@` 引用某个 run、task chip）。
- CSS：新增 `.delegation-bubble` / `-head` / `-icon` / `-callee` / `-state`（`.is-attention` 为待人类决断）/
  `-body`；删除块时代留下的十段死规则（`.chat-run-actions*`、`.chat-run-round*` / `-row*` / `-glyph*`、
  `.chat-run-older`、`.chat-run-detail`、`.chat-run-question`、`.chat-run-note.is-danger`、
  `.chat-block-answer`、`.chat-block-hole-action`、`.chat-block-reply*`、`.run-answer-*`、
  `.explore-toggle-live*` / `-spinner` / `-task`、`.chat-fold-*`）。
- 测试：`chat-block.test.tsx` 重写 21 例（4 折叠层 / 8 气泡 / 6 dock 拥有决断 / 1 截断 / 2 退役形状）；
  `chat-block-row-metrics` / `explore-toggle-header` / `button-vocabulary` 跟着删掉已不存在的选择器引用。
  移动端全量 `67 files / 605 tests passed`，4 个文件在 transform 阶段因本机缺 `jsqr` 失败（**与本次改动无关**，
  改动前就是这 4 个）；`npm run typecheck` 只剩同样两条 `jsqr` 报错。

### 引用即入口（§9.10 R2 第 7 条 / 验收 #29）—— 已落地

**运行时侧（`cb9e56518`）**：chat 写进群里的答复行带 `meta.chat_session_id` + `meta.chat_seq`。

- `SubagentHostManager::chat_session_last_seq(sid)`：读 chat 宿主会话转录，`total - 1` 就是最新一行的
  会话坐标（与 `read_messages_paginated` 同一套索引）。会话转录读不到就**不写引用**（行照写，
  群读的是话，引用是所有者的一条近路）。
- 两个写入点都带上 chat 宿主会话 id：`dispatch` 的答复行（`&chat_session_id`）与
  `deliver_result_to_chat` 的结果行（`chat_host_session_id`）。
- **坑（已踩）**：`acowork-user` 的 `IntentMeta` 是写入侧的键注册表，未声明的键被
  `check_write_contract` 直接拒。`chat_session_id` / `chat_seq` 已声明 —— 不声明，引用永远落不了盘。
- 测试：runtime `r2_a_group_row_cites_the_newest_row_of_the_chat_session`；
  user `a_group_rows_chat_citation_is_a_declared_key`。

**桌面侧（`f0ff0ddea`）**：群日志里带引用的那一行多一个「出处」chip（`groupChat.sourceChip`）。

- 点它 → `ChildSessionView` 以 `target = { name: "chat", sessionId }` + `citeSeq` 只读打开 chat 转录，
  自动滚到被引用的那一行并高亮（`subagent-cited-row`）；窗口起点由 `fetchSubagentMessages`
  多返回的 `total` 换算（`windowStart = total - messages.length`，被引用位置 = `citeSeq - windowStart`）。
- 这条转录里的委托气泡再点开 execute 会话 —— 两跳都只读。
- `ChildSessionView` 新增 `citeSeq` / `onClose` 两个 prop（显式 `target` 由调用方负责导航，
  所以关不掉的洞补在 `onClose` 上）。

**没做的两条（有意）**：入口对「bot 所有者」的可见性判断（桌面端当前登录者即本机 bot 所有者，
等账号域给出 owner 判定再接）；行 → execute 的直达捷径（ADR-135 明确不做）。

### 委托半圈的端到端（2026-12-25 已落地）

**`370a1ecb7 fix(runtime)`**：委派 → 结果回流的中点曾被采样错位。`delegate_to_execute` 先
`send_routed_intent`、再把 relay spawn 出去，relay 在 spawned 任务里才取 `baseline`（执行会话的
assistant 指纹）。执行轮快到在 spawn 之前就跑完时（mock，或一次只有一句话的答复），probe 再也等不到
「增长」，结果行要等到 600s 的 turn 超时之后才落。现改为**派发之前**取 baseline
（`assistant_fingerprint_locked` 提为 `pub(crate)`，`relay_execute_result` 多一个参数）。
不改的输出是：慢模型下看不出差别，快模型下丢 10 分钟。

**`54195d2f3 test(runtime)`**：`subagent_host.rs` 内 `r2_a_delegated_chat_turn_writes_a_receipt_and_a_result_row` ——
一圈真实的 chat → execute → 回执行，只有 Gateway 是桩（axum 收 `/api/intents/chat-append`）：

- 真实 `SubagentHostManager` + 真实 chat 宿主会话 + **真实父 `SessionManager`**（委派是进程内的，
  `chat_dispatch` 要有真父亲）；`MockProvider` 顶不住的正是「两个 loop 共用同一个 `Provider`」
  （provider-plane share 会把子宿主的 provider 换成父亲的），所以脚本换成**按请求内容回答**的
  `TurnScript`，不是按调用顺序 —— 否则 chat 轮与 execute 轮抢同一条脚本，测试会随机红。
- 断言：群里**恰好两行**（回执行 + 结果行，中间过程不进群）；回执行是 chat 轮的答复，第二行是
  chat 会话对执行结果的答复；两行都带 `chat_session_id`，`chat_seq` 递增，且用
  `read_messages_paginated` 读转录时两个坐标都落在 chat agent 真说过的那一行。

**仍待做**：无（挂载点替换已由 P4b 第四片落地，见 §3 P4b）。

### 翻转 `chat_agent.enabled` 默认值之前的阻塞（2026-12-25 读码发现）

`spawn_chat_agent_turn` 只把 `chat_turn_text(&env)` 的**文本**送进 chat 宿主：
`start_chat_turn(conversation_id, text, coords)`，`env.chat_attachment_ids` / `chat_attachments` 参数
（上传的图片）与 `turn_refs`（`@` 引用的会话/文档）**没有入口**。旧 `chat_router` 把这两者当 Block C
的一等内容（`turn_attachments` / `turn_refs` / `turn_has_content`），所以今天打开开关等于
**群里发图 / `@` 引用的那一轮丢附件与引用**（`chat_turn_text` 在只有附件时返回空串，还会变成一句空话）。

结论：**默认值不动**。翻转前先给 chat 宿主 turn 补上附件与引用的入口（`TurnBody::Chat` 现在只有
`content: String`），并有一例 e2e 覆盖「只带附件的一轮」；同一批里把 `is_group_surface` /
`chat_turn_text` 从 `chat_router` 挪出来（C5 删目录时它们还得活着）。

**（同一批读码确认的已满足项）** D19 的「chat 不继承 execute 的 MCP 列表」：子宿主 `agent_mcp.json`
的 `active_names` 种子是 `None`，`active_merged()` 因此为空 —— 目录抄给子宿主只为 Setup 面板不空白，
**连接面为零**。已有的 `ensure_setup_workspace_seeds_tools_and_mirrors_parent_mcp` 覆盖这一点。
`readOnlyHint` 那条债 2026-12-25 已透传并在装配处过滤（§7 已更新），「服务器不说就放行」那半仍是债。

### 阻塞已解（2026-12-25）

两处入口都补上了，`chat_agent.enabled` 的默认值随即翻转（见下）：

- **workspace 引用**（`params.attached_items`，ADR-046）：`TurnBody::Chat` 加 `attached_items: Option<Vec<AttachedItem>>`
  （`subagent_host.rs` 的 `start_chat_turn` 第 3 个参数），`begin_child_turn` 把它放进
  `SessionMessage::ChatMessage{ attached_items, .. }`，由 session 合成 content_parts（图片、路径提示）。
  测试 `a_chat_turn_carries_the_humans_attached_items`：只带附件、正文为空的一轮。以前必丢 ——
  `session_task` 丢弃「content 空且无 attached_items 且无 content_parts」的 ChatMessage，而 chat 宿主 turn
  恰好就是这么造出来的（变异测试：把该字段改回 `None`，测试直接挂住）。
- **上传文件 + 钉住的引用轮**（`params.chat_attachments` / `params.chat_refs`）：两者都没有原生载体，
  所以走文本，与 `chat_router` 当年 Block C 的渲染一致 —— 新函数
  `chat_router::runner::chat_turn_prompt(&env, &work_dir)`（追加 `[attachments] <附件行>` +
  `[referenced rounds]` 逐条），`spawn_chat_agent_turn` 改用它将 `work_dir` 传下去。
  `attached_items` **不**重复写进文本（它们原生随 turn 走）。测试
  `chat_turn_prompt_appends_uploads_and_pinned_rounds_but_not_workspace_refs`。
  `chat_turn_prompt` 与 `chat_turn_text` 一起搬出后再删 `chat_router`（C5）。

### 开关翻转（2026-12-25）

`AgentConfig::chat_agent_enabled()` 的 `unwrap_or(false)` → `unwrap_or(true)`（`agent/config/runtime.rs`），
测试 `chat_agent_is_off_unless_switched_on` 改成 `chat_agent_is_on_unless_switched_off`（默认 on，
写 `enabled: false` 才关）。开关本身保留：它是回到 `chat_router` 的唯一退路，C5 删目录时一起退役。

翻转后默认路径：`is_chat_turn` 且 `chat_host` 存在 → `spawn_chat_agent_turn`（chat 宿主的一次普通
session turn）→ 需要的时候 `intent_send` 派给 execute → 结果回流成群日志的结果行。
`subagents.enabled == false` 的 agent 仍然落到 `chat_router`（`chat_host` 为 `None`），所以回滚面还在。
**注意生效范围**：`[subagents] enabled` 在 manifest 里默认 **false**（`acowork-core/src/manifest.rs`），所以翻转真正的
生效面是「声明了 `[subagents] enabled = true` 的包」—— 今天只有 `bots/multi-agent-se-bot`。逐包 opt-in 仍在，
这也是 ADR-135 的发布节奏：先这个包，再铺开其它包。

验证：`cargo test -p acowork-runtime --lib` = 2407 passed / 0 failed / 4 ignored（无测试依赖「默认关」）。
**本机没有真实网关数据**，端到端由 crate 内 e2e 顶上（委派半圈、附件-only、引用即入口三例）。

### C5 第一片：把「一轮带什么」搬出 `chat_router`（2026-12-25，`3c616012e`）

新模块 `middleware/domain/agent/chat_turn.rs`（404 行，纯搬家、零行为变化）：
`is_group_surface`（原 `chat_router::prompt`）、`chat_turn_text` / `chat_turn_prompt`、
`turn_attachments` / `turn_refs`、`pinned_chat_refs(_from_params)` / `PinnedChatRef` /
`render_pinned_rounds` / `REFS_TOTAL_MAX_BYTES`、`turn_has_content` / `is_attachment_only` /
`attachments_line` / `join_capped`，以及它们用的 `human_size` / `sanitize_inline` /
`truncate_body` / `truncate_utf8` / `ATTACHMENT_META_MAX_BYTES` / `TRUNCATION_SUFFIX` /
`ATTACHMENT_ONLY_PLACEHOLDER`。`chat_router` 的三个文件改成 import；`inbound_dispatch.rs`
的 5 处调用改指新路径。

搬家前后 `cargo test -p acowork-runtime --lib` 都是 2407 passed / 0 failed；clippy 无新警告；
redlines 通过。

**仍待做（C5 剩下的）**：`ChatSessionManager` slot + `handle_intent` / `RouteAnswer` /
`PendingTurn` / `router_enabled` 一整条 chat_router 队列（`gateway_loop.rs`、`service/inbound_dispatch.rs`、
`adapter/http/server.rs`）、`chat_router::tool::Target`（新的 `session_manager::chat_dispatch` 还在用，
得先给它换个家）、`ChatRouterConfig` 的配置面（`config_impl.rs` / `service/agent_config.rs` /
桌面 `AgentSetupTab`）。约 145 处引用、17 个文件 —— 分片做，每片一次 `cargo test --lib`。
另外：`chat_turn_prompt_appends_uploads_and_pinned_rounds...` 与 `pinned_chat_refs_reads_the_quadruples...`
两例测试现在还在 `runner.rs` 的 `mod tests` 里（借它的 fixture 辅助），C5 删目录时一起搬。


### C5 完成：`chat_router` 整目录删除 + 开关退役（2026-12-25）

用户定调「**不保留**」回退路径 —— `chat_agent.enabled` 开关与 `chat_router/` 一起删，回滚方式变成
**revert 提交**（没有 flag 可关）。三笔提交：

| 提交 | 内容 |
|---|---|
| `80d857ac4` | `chat_router/` 六个文件（7821 行）删除；`route_intent_inbound` 只剩「level 1 addressed → level 3 bindings → chat agent turn（`spawn_chat_agent_turn`）→ `route_intent_legacy`」；`ChatSessionManager` slot、`route_intent_inbound` / `dispatch_inbound` 的 `chat_sessions` 与 `node_token` 参数、`finish_chat_turn` / `spawn_chat_router_drain` / `PendingTurn` 全部消失；`chat_turn.rs` 补上 `is_chat_turn` / `addressed_session` / `explicit_mention` / `force_new`；`resolve_legacy_route` 的续用条件改成 `force_new ∥ 有 pinned refs` |
| `8d6a552eb` | 配置面退役：`AgentConfig.chat_router` / `chat_agent`、`ChatRouterConfig`、`ChatAgentConfig`、`AgentConfig::{chat_router_config,chat_agent_enabled}`、五个 `ConfigField::ChatRouter*` 及其 wire 字段、`PUT /agents/{id}/config` 的映射、`internal http` 两处调用点；D18 的默认 chat agent seed 改成**无条件**（没有 router 可退，就没有开关留它） |
| `4d2e0d6f7` | 桌面：`lib/chatRouterConfig.ts` 删除；Agent Setup 的「Chat Session Router」整页（`AgentSetupTab` 的 section / `WiredField` / `WIRE_FIELD` / 路由下拉、`layoutStore` 的 `chatRouter` tab、`rightPanelGate` 的 primary-only、`AgentPanelsDialog` 图标）、`agentStore` 的四个 profile 字段、`agentSetupConfigSync` 的 `chat_router` 映射、五个 locale 的 8 个键；Chat 用量弹窗去掉百分比与预算编辑器（分母没了），圆环换成普通 `Gauge` 图标，保留「本轮 used」与按模型/按 agent 的累计 |

**验证**：`cargo test -p acowork-runtime --lib` = **2288 passed / 0 failed / 4 ignored**（删掉的约 120 例是
`chat_router/` 自带测试与开关/配置面测试）；`cargo check --workspace --all-targets` 干净；
`cargo clippy -p acowork-runtime --all-targets` 只剩既有 4 条 `field_reassign_with_default`（`subagents.rs`）；
`dev/ci.sh redlines` 通过；桌面 `npx tsc --noEmit` 在我改过的文件上零错（其余 19 个文件是缺
`@tiptap/*`/`@xterm/*`/`qrcode` 等依赖的环境问题），`npx vitest run` 5349 passed / 1 failed
（失败的是 `DocEditor.dirty-on-open` 的 rich engine 例，tiptap 缺包，与本改无关）。

**这一片留下的坑，后面要收**：

1. **`chat_token_usage` 的写手没了** —— 唯一的 `record_chat_llm_usage` 生产调用点是 chat router。
   Chat 用量弹窗现在读的是永远不会新增的行（`history_tokens` 更是永远 `NULL`）。要么把 chat agent
   自己那一轮的 usage 接进账本（`spawn_chat_agent_turn` 的 `SubagentTurnResult` 有 usage 可拿），
   要么把弹窗退役 —— 这是产品决定，这一片没做。
2. `route_intent_inbound` level 3 的 `emit_session_choice` 卡片还在（多候选时写一张选择卡、消息
   本轮不投递）。它原先靠 router 的 `claim_card_answer` 被「认领」；router 删掉之后没有等待中的
   turn 需要唤醒 —— 点击按 ADR-106 带着 `target_session` 重投，走 level 1 `route_intent_addressed`。
   链路是通的，但**这条「多候选 `@` → 选择卡 → 点击」的路由器-era 路径没有过回归测试**，
   验收 §9.8 里要覆盖。
3. 卸载了开关之后，`[subagents] enabled` 仍是逐包 opt-in：没开 subagent 的包 `chat_host` 为 `None`，
   走 legacy 确定性路由（行为回到 ADR-106 的规则路由）。

---

### 验收台账（ADR-135 §9.8 #15–#29，2026-12-25 核对）

逐条对着代码与测试名核过一遍。状态口径：**通过** = 有会红的测试断言；**部分** = 有断言但不是该条
的全部；**未做** = 功能没落地或阻塞；**未覆盖** = 功能在、没有断言。

| # | 验收点 | 状态 | 证据 / 缺什么 |
|---|---|---|---|
| 15 | 不声明 `subagents/chat/` → 平台默认顶替 | 通过 | runtime `d18_default_chat_agent_is_seeded_only_when_absent`（`subagents.rs`） |
| 16 | `role=chat` 工具面无写/执行内置；配了写工具 Setup 有告警 | 通过 | 前半：runtime `d19_chat_forbidden_face_drops_the_write_and_exec_builtins` / `d19_role_face_selects_the_right_forbidden_list`。后半：runtime 目录带 `agent_role` + `dropped_tools`（`d19_a_declared_tool_the_role_drops_is_named_on_the_entry`、`catalog_snapshot_lists_entries_and_errors`），桌面 `AgentPanelsDialog` 在 chat 目标上出告警（`warns about the tools the chat role dropped, and only for the chat target`，5 个 locale 的 `agentSetup.chatDroppedTools`） |
| 17 | 只读 MCP 提问不产生执行会话 | 通过 | 两半都在：`a_chat_turn_that_answers_alone_mints_no_execution`（chat 自己答完 → `chat_delegated == false`、gateway 一条 `chat-append` 都没收到，即不写 `execution_round`）+ `a_chat_turn_answering_through_a_read_only_mcp_tool_mints_no_execution`（axum stub 的 `read_note` MCP server 写在 chat 自己的 `subagents/chat/workspace/config/agent_mcp.json`，模型按请求形状作答：无 tool result → 调 `mcp_stub__read_note`，有 → 说「看完笔记了：42」；断言答复含 42、`tools/call` 恰好 1 次、`chat_delegated == false`、`chat-append` 为空）。注：`ChatFaceProvider` 按请求形状分流，因为 `MockProvider` 是全局队列、`compact_session_title_with_llm` 的 spawn 会抢走下一条脚本响应（写脚本式响应在这例会随机变成标题文本） |
| 18 | `intent_send` chat→execute 回执 `{session_id, round_id}`；跨 bot 被拒 | 通过 | `d20_execute_target_is_refused_without_a_chat_link`（`intent_send.rs`）+ 委派半圈 e2e `r2_a_delegated_chat_turn_writes_a_receipt_and_a_result_row`（回执形状在这一例里断言） |
| 19 | 群 N bot → N chat session；botA 看不到 `@botB` 的行但能读群日志 | 通过 | `d22_chat_turn_keeps_one_session_per_counterparty`（一会话一对话方）+ user `an_agent_reads_the_group_log_it_belongs_to_and_a_stranger_reads_nothing`（`/internal/chat-sessions/{sid}/messages?who=ag-1` 读得到点名 ag-2 的那行；`who=ag-3` 被拒）+ 既有的 `non_participant_cannot_read_or_write`。**订正**：D23 写 `source=self` 走「进程内 RoundReadService，不经 Gateway」，实现是经 Gateway 代理到 runtime 的 `/agents/{id}/subagents/chat/sessions/{sid}/messages`（`chat_history_read.rs` + `proxy.rs`），只读、按会话分页，语义一致 |
| 20 | 同 `message_id` 重投只有一份入站行 | 通过 | user `intent_message_id_is_idempotent`（`chat_sessions.rs`） |
| 21 | 群日志行 = 答复行 + 引用；中间过程不进群；回执行无 id；空答复程序化回执 | 通过 | `d22_receipt_row_answers_a_delegating_turn_and_names_no_id`（`subagents.rs`）+ 委派半圈 e2e（群里恰好两行）+ `r2_a_group_row_cites_the_newest_row_of_the_chat_session` |
| 22 | 90% 前移窗口、落盘不减少、`chat_history_read(source=self)` 读回 | 通过 | `shift_window_tests`（2 例：切点落在轮边界、当前轮永不丢）+ loop 级 `a_chat_session_shifts_its_window_and_never_rewrites_the_log`（真会话文件：窗口前移后行数不减，最旧一行仍能 `read_messages_paginated` 读回；把 `chat_session` 置 false 该例立刻红在 5 级压缩上）+ `source_self_reads_the_own_transcript_back_from_the_gateway`（`source=self` 打到 `/api/agents/{id}/subagents/chat/sessions/{sid}/messages`，带回 `from_tail=true` / 调用方的 `limit`）+ `source_self_is_refused_on_a_host_without_a_chat_link` |
| 23 | 落盘内容在移窗前后的字节不变 | 通过 | 同上的 loop 级用例：移窗前后 `std::fs::read(session.jsonl)` 逐字节相等（既挡住「顺手落盘」，也挡住「把摘要写回」） |
| 24 | chat 面一次派发 = 一个气泡；续投更新同一气泡；execute 面点开同一个 `ChildSessionView` | 通过（渲染侧） | 桌面 `AgentChatView.test.tsx`（一个 run 一个气泡 / 两个 session 两个气泡 / 点气泡打开只读子转录）+ `ChatRunBubble` + `DelegationBubble.test.tsx`。移动端 `chat-block.test.tsx` 的「the bubble」那组（一个 run 一个气泡；`data-session` 带 instance+session；点 `.delegation-bubble` 调 `onJumpToExec('ag','s1')` → `chat/detail`，**移动端不嵌子转录视图**，见 §3 P4b 第五片）。**execute 面那一半只有单测**，没有跨面的端到端 |
| 25 | 子 agent 气泡没有折叠 / 续投 / 交付物行 | 通过 | `DelegationBubble.test.tsx`（3 例）；移动端 `chat-block.test.tsx` 断言气泡里没有 `explore-toggle` / `chat-run-actions` / `chat-block-reply`（`data-status` 也不许凭空给 idle）；D25 反向纪律写在组件文件头 |
| 26 | 迁移脚本 `--dry-run` + 重跑幂等 | **未做（阻塞）** | 脚本要放临时目录，且数据在网关机 `192.168.3.67` 的 user 服务 chat-sessions 目录（见 §5） |
| 27 | `GET /api/chat-blocks` 与 `rounds_cache.rs` 在 P5 后不存在，chat 面无回归 | **部分** | 前半已做：`chat_blocks.rs` + `rounds_cache.rs` + user 的 `/internal/chat-sessions/{id}/rounds` 已删，桌面与移动端的 `fetchChatBlocks` 改走 `/api/agents/{id}/sessions/{sid}/rounds?ids=`（`3bfcbb667` + 后续删除提交）。后半「无回归」在单测层：桌面 `chatBlocks.test`/`chatBlockStore.test`/`chat+lib+stores` 344 文件全绿、gateway 1101 例、user 242 例通过；**移动端套件现在跑得起来**（本机原本没有 `apps/acowork-mobile/node_modules`，用 `mklink /J node_modules ..\acowork-desktop\node_modules` 接一份即可，已被 gitignore）：**68 文件 / 642 例通过**，4 个文件挂在缺 `jsqr` 上（transform 阶段就失败，与本次改动无关）。**2026-12-26 复测**（P4b 第五片之后）：67 文件 / 605 例通过 —— 少一个文件是删掉的 `collapsible-chat-content.test.tsx`，少的例数是随死 CSS 一起退休的断言，4 个 `jsqr` 文件照旧。顺手补掉最后一处过期断言 `chatBlockStore.test.ts:82`（`mock.calls[2]![1]` → `[0]`，`41ee01e2e`）。**实机渲染仍未验** |
| 28 | 任务派发链路零变化 | 通过 | 前半：`TurnOrigin::PmTask.policy().router_eligible == false`（`intent.rs` 有断言）+ 任务线整条没被改动。后半（「任务执行 session 不出现在任何 chat session 的 transcript 里」）钉在 `d22_chat_turn_keeps_one_session_per_counterparty`（`subagent_host.rs`）：拿 `task:p1:T1` 走同一个 chat 宿主跑一轮 → 会话与两条 chat 会话都不同，且 chat 工作区 `conversations/*.jsonl` 里除它自己那份之外再没有一行含任务文本（= 任务会话是独立 transcript，chat 日志吸收不了它）。**口径**：这里的「chat session 的 transcript」= chat 自己那份会话日志（P4b 后 chat 面读的就是它）；D30 明说保留的「群日志任务通知行 + `execution_round` 行」不在本条的排除范围（那是行，不是 transcript 内容）。真实链路上任务会话落在 execute agent 的 `{work_dir}/conversations/`，与 chat 的 `subagents/chat/workspace/conversations/` 本来就不同目录；这一例防的是「键被合并 / 会话被复用」 |
| 29 | 引用即入口两跳只读；普通群成员看不到入口 | 通过 | runtime `r2_a_group_row_cites_the_newest_row_of_the_chat_session` + user `a_group_rows_chat_citation_is_a_declared_key` + 桌面出处 chip → `ChildSessionView(citeSeq)`（两跳都只读）。**「只对 bot 所有者可见」已收口**（`19709f683` + `c800cbb51`）：Gateway 的权限分类器把 `subagents/chat/sessions/{sid}/messages` 判成 `manage`（= owner ∨ admin，`ownership::can_manage`），其他子转录（execute 会话、委派气泡第二跳）仍是 `view`，分类器加了断言（`subagents/chat/…` → Manage、`subagents/researcher/…` → View）；桌面按 `/api/agents` 的 `can_manage` 收出口 chip（`GroupChatPanel`：`agentsMap[row.from]?.meta.can_manage !== false`，`undefined` = 本地单机仍显示），新用例 `GroupChatPanel.chatCitation.test.tsx`（能管理 → 有 chip；普通群成员 → 没有）。**走过的弯路**：先怀疑是 runtime 的 `is_readable_by` 放行（chat session 以 bot instance id 为 initiator、`visibility` 留空），读码后发现 `initiator.is_some()` 会让新会话**默认 Private**（`session_manager.rs:1398`），真正的口子是这个子转录读端点**完全不做 scope 检查**（`adapter/http/server.rs:4577` 直接读盘），挡它的只有 Gateway 的 ACL —— 所以修在 ACL，不在 runtime |
| 30 | chat 宿主轮有自己的 `TurnSurface`：不写引用行、不打卡片、会话绑住 Chat log | 通过 | runtime `a_chat_host_turn_asks_no_card_even_with_an_intervener_roster`（`loop_interaction.rs`：`interactive_human() == Some(false)`、`ask_user_question` 被隐藏、`echo_chat()`/`card_target()` 均 `None`）+ `d23_a_chat_turn_is_bound_to_its_chat_log_and_still_writes_no_row`（`subagent_host.rs`：会话 `chat_session_id == 群 chat id`、visibility 不是 `Members`、`chat-append` 仍空） |

**结论**：15/16/17/18/19/20/21/22/23/24/25/28/29/30 通过；27 部分（实机渲染未验）；26 未做（阻塞在数据）。
（2026-12-25 补：#22/#23 原先「部分/未覆盖」，补了两例断言后转通过；#19 补了 user 侧的群日志读作用域一例后转通过；#17 的 MCP 夹具补齐后转通过；#16 后半补齐后转通过；#28 的 transcript 断言补上后转通过；#29 的「只对 bot 所有者可见」在 Gateway ACL + 桌面 chip 两处收口后转通过。）

**顺带修掉的一处**：跑基线时 `test_http_server_token_stats_endpoint` 约 50% 失败（`500`）。根因不是
超时 —— 是 `session_meta_store` / `session_sqlite_store` 的 check-then-open：两个线程同时错过注册表，
各自 `open_dim_agnostic` 同一个 `private.sqlite` 并各跑一次 schema 迁移，输的那个报
`database is locked` / `duplicate column name: version`。注册表锁现在跨住整个 open（两处都改），
`concurrent_first_opens_share_one_store` 在旧代码下 3/3 失败、新代码下 3/3 通过（`6e47d783c`）。

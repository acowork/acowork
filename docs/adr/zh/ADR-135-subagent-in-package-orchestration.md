# ADR-135：包内子 Agent —— 一主多从，复用 Agent 定义、运行时与 Intent 契约

**状态**：Proposed（2026-12-17）
**日期**：2026-12-17
**决策者**：admin
**前置**：
- [ADR-073](./ADR-073-agent-instance-identity-decomposition.md)（三层身份：`agent_id` / `instance_id`；Registry 按 `AgentInstanceId` 键）
- [ADR-104](./ADR-104-agent-manifest-declaration-surface.md)（manifest 能力声明面：能力是**对外契约**，其他 Agent 通过 intent 寻址）
- [ADR-124](./ADR-124-instance-writable-layer-and-self-evolve.md)（包内容 = 只读交付物，`{work_dir}` = 实例可写层）
- [ADR-009](./ADR-009-gateway-workspace-isolation.md)（Gateway 边界，不得直读 `install_path`）
- [ADR-111](./ADR-111-one-agent-one-name-one-file.md)（名字只有一个写者）
- [ADR-133](./ADR-133-runtime-gateway-layering-align-node.md)（Runtime 分层）
- [ADR-106](./ADR-106-chat-execution-reference-projection.md)（Chat 投影执行回合；卡片写入口在执行 session / `answerable_by`）
- [ADR-049](./ADR-049-session-status-substates.md)（`session_state` 实时状态词汇）
- [ADR-044](./ADR-044-cancellation-token.md)（请求级 `CancelHandle`；Stop 只取消当前 turn）
- 设计 27（Intent = 消息机制，**不是**任务状态机）

**取代**：D18 在**进程内子 agent 的子 session** 上取代 [ADR-099](./ADR-099-chat-session-llm-router.md) 的「仅创建时种子、复用时不再套用」规则。子 session 由父派发驱动，父执行 session 的 workspace / model / provider / account / reasoning_effort 是它的常态输入，因此每次派发都重新套用；子自有字段（`temperature` / `context_window` / `shell_approval_threshold`）仍只在子 session 尚无 override 时种一次初值。

## 1. 问题

一个 Bot 想拥有多种专长，今天只有两条路，都不好用：

1. **一个 manifest 装下所有专长**：工具权限一刀切（shell/fs 要么全给要么全不给）、系统提示被无关技能稀释、上下文被某个子任务的中间产物占满。
2. **让用户手工装 N 个 Bot，用 intent 跨实例协作**：每个都需要一次安装、一份 `instance_id`、一个 Runtime 进程、MQTT 身份与权限门；用户被迫自己当编排者，还要给每个 Bot 授权。

三处既有事实说明「子 agent」可以只靠装配实现：

- `AgentCore`（`core/acowork-runtime/src/middleware/domain/agent/agent_core.rs:76`）是一个由 manifest + 包目录 + provider 构造的能力束（config / manifest / tools / skills / prompt），**不是**传输面，本身不绑定 HTTP 或 MQTT。
- 一个 Bot 包（`bots/<name>-bot/`）= `manifest.toml` + `prompts/` + `skills/` + `assets/`，这是唯一的 agent 定义形态。
- intent 契约（`core/acowork-runtime/src/middleware/domain/agent/inbound.rs:90` `IntentEnvelope`：`from` / `action` / `params` / `message_id` / `conversation_id` / `in_reply_to`）已经在表达「会话之间的消息」。

但今日的 intent 传输**只能**经 Gateway：目标是已注册实例（`instance_id`）、要过双侧 `intent:send` / `intent:receive` 权限门（`core/acowork-gateway/src/middleware/domain/intent/gate.rs:43`）、投递成功 ≠ 拿到回复（`core/acowork-runtime/src/middleware/domain/tools/builtin/intent_send.rs:21`：回答稍后作为新 turn 到达）。所以「父子同步协作」不能照搬传输，只能复用契约。

## 2. 决策

| # | 决策点 | 结论 |
|---|---|---|
| D1 | 形态 | 一主多从：一个 Bot 包内可有 0..N 个子 agent。子 agent 定义 = **完整 agent 目录**，与独立 Bot 包内容同构，整包拷进 `subagents/` 即成为子 agent。无新格式、无 manifest 方言 |
| D2 | 存放位置（双源） | **定义双源**：预定义 = `{package_dir}/subagents/<name>/`（安装包，Merge/验签升级整体替换）；运行时自创 = `{父 work_dir}/subagents/<name>/`（`self_evolve`，实例层，同 skills/mcp）。同名 **实例覆盖包**。目录名 `<name>` = 寻址名（`[a-z0-9_-]{1,32}`，大小写归一）。子定义目录内的嵌套 `subagents/` 仍忽略 |
| D3 | 身份 | 子 agent **没有** `instance_id`：不注册 Gateway / Node，不出现在 `/api/agents`，不占 MQTT 身份，无 HTTP 端口，`triggers` 被忽略。唯一寻址 = `subagent:<name>`，仅在父进程内有效。ADR-073 三层身份**不扩张** |
| D4 | 运行时单位 | 不是「核心数组里多一个结构体」，而是 **子 agent 宿主**：`AgentCore` + 自己的会话空间 + 自己的 `work_dir`。宿主是**进程内、无传输面**的租户：有 core / 会话 / 工具 / 循环，**没有** HTTP router、MQTT client、chat router、workspace watcher |
| D5 | 生命周期 | 启动期扫描包层 + 实例层 `subagents/*/manifest.toml` 得能力注册表（**不**建 core；MCP 在首次派活建宿主时按子配置懒启）；首次派活才建宿主；空闲回收见 **D13** |
| D6 | 嵌套深度 / intent 面 | **固定 1**。子宿主 **不注册** `intent_send` / `subagent_send`（专家不做编排、也不和其他主 agent 发 intent）；只有主 agent 可 Gateway `intent_send` 与（启用时）`subagent_send`。装载时忽略子目录里的 `subagents/`（不是错误） |
| D7 | 通信 | **两个工具、两种传输**：`intent_send` = Gateway A2A（`target` = 实例 UUID；`attachments` / `session_config` / `conversation_id` 等）；`subagent_send` = 进程内同步（仅当 `[subagents] enabled`；`target` = 专家名；答复在同一 tool result）。入站 Gateway 路径仍复用 `deliver_intent_turn`（`core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs:1200`）。Desktop 对用户仍可把 `subagent_send` 显示为 `intent_send` |
| D8 | 同步性 | 进程内**同步**：工具调用等子 agent 本轮结束，返回其最后一条答复作为 tool result（超时默认 600s、硬上限、超时 = 明确 failed，不是空结果）。Gateway 路径保持「投递确认 ≠ 回复」。工具结果须标 `delivery: in-process \| gateway`，让主模型分得清 |
| D9 | 权限 / work_dir | 有效权限 = 子 manifest ∩ 父 manifest。统一 `work_dir` = `{父 work_dir}/subagents/<name>/workspace/`（无论定义来自包还是实例）；其下 `config/` 照搬主 agent 布局（`agent_tools.json` / `agent_mcp.json` / `agent_mcp_tools.json` / `agent_config.json`） |
| D10 | 能力注册 | 启动时把各子 agent 的 `manifest.capabilities`（`core/acowork-core/src/manifest.rs:1330`：`description` / `skills` / `input_schema` / `output_schema`）投影进主 agent 系统提示的一段「可用子 agent」清单，并写入 `subagent_send` 的工具描述。**派发前**用 `input_schema` 校验 `params` —— 补上今天缺的一环（`manifest.capabilities` 目前只被解析与自校验，运行期没有消费者）。未声明 capabilities 的子 agent 仍可寻址，但标注 `capabilities: []` |
| D11 | UI 合并 | 嵌入专家包是 Desktop Create Agent 向导的**构建期**可选步骤（skills 之后）：产出**包**（`subagents/` + 完整主 agent draft），签名与发布走既有 `dev/common/build-agent.sh`。不再保留「空宿主 + 只勾专家」的独立合并对话框。运行态不新增概念：结果就是一个普通 Bot |
| D12 | Desktop 运行态 UX | 子执行 session **不进**主 Session tab；主执行 transcript 用**轻量气泡**入口；已打开的子 session 以**二级胶囊条**展示（绑定当前父执行 session）；子 transcript **只读**；授权/提问卡**透传到父执行 session**；子轮次生命周期必须完整（有答复或显式 failed）。细则见下方 §2.1 |
| D13 | 宿主回收 | Runtime 进程内策略：懒建保持 D5；空闲卸 core/MCP（默认 `host_idle_secs=300`），保留 `{work_dir}` 与会话落盘；同时存活宿主默认 `max_live_hosts=3`（LRU）。关胶囊 ≠ 杀宿主。细则 §2.2 |
| D14 | Interrupt 级联 | 父 turn 的 `UserStop` **级联**到在跑的子 turn（ADR-044 `CancelHandle`）；子 → 父不反级联；超时同终态形状、不同 reason；Stop 不关胶囊、不杀宿主。细则 §2.3 |
| D15 | 配置子集 / Setup | 子 = 主的配置子集：可配 tools / MCP / skills / session+model（独立 `agent_config.json`）。**无** memory 模块与 memory 工具；**无** `chat_history_read`（子不绑定 Chat、无 Gateway 参与者身份）；Setup UI 选子时隐藏 memory / permission / schedule / chat session router。权限仍由父∩子 manifest 决定，不在子 Setup 改 |
| D16 | self_evolve 装子 | `self_evolve` 可 `install_subagent`：写入 `{父 work_dir}/subagents/<name>/`（定义，不含 `workspace/`）；刷新注册表后实例覆盖同名包定义。安全边界同 skills（禁路径逃逸）；不写包层 |
| D17 | Token / usage 记账 | **Bot 累计** = 主 + 全部进程内子宿主（共享 `agent_total_*`；`GET …/token-stats` 合并各 `{work_dir}/subagents/*/workspace/…/private.sqlite`）。父 **session** 累计仍只含父。子无 MQTT usage 身份（D3）；胶囊 Session Status 读 `GET …/subagents/{name}/sessions/{sid}/status`。二级胶囊激活时，Bot Setup **Session Status** 显示**该实例**子 session；Setup 目标切到某子类型时，Status 列出该父下该类型的**全部实例** session status（仍按 `sid` 区分）。**Agent Status** 始终显示汇总后的 bot 累计；Tools/MCP 配置仍按类型 `?subagent=<name>`（D15），不按 session 分档 |
| D18 | 父 session workspace / model 同步 | 子 `WorkspaceResolver` **合并**父的项目工作区根（保留子自己的 `__agent_home__` 沙箱）。每次进程内 `subagent_send` 派发时，子 session **重新套用**父执行 session 的 `workspace_id` / `model` / `provider` / `account` / `reasoning_effort`，并始终镜像共享的 `identity_context`。`temperature` / `context_window` / `shell_approval_threshold` 仅在子 session meta **尚无 override** 时种一次初值（之后由子自有 / Setup / agent_config 持有，不得覆盖） |
| D19 | 原子 brief / 长度预算 | **一次派发 = 一个单一目标任务**（Cursor 风格）。主矛盾是 **brief 与答复体积**，不是循环轮次：入站 `params` 序列化后 **≤ 4 KiB** UTF-8，超限 → 明确 reject（主 agent 须缩短或拆成多次 `subagent_send`）；出站子答复（tool result 正文、信封前）**≤ 8 KiB** UTF-8，超限 → 截断并附 `…[truncated N chars]`。`max_iterations` 不在此决策收紧 |

**D10 的注入额度**：每个子 agent ≤ 20 条 capability；`description` 截断；总量超限时标 `truncated: true`（与 ADR-124 `find` 的限额精神一致）——不能让 5 个子 agent 撑爆 system prompt。

### 2.1 D12 细则 —— 主 session 气泡、二级胶囊、只读与授权透传

今日 Session tab 固定为：**钉住的 Chat** + **主 agent 执行 session 列表**（`SessionTabBar` / `openSessionIds`）。子执行 session 若混入同一 strip，会与主执行 session 混淆，也违反 D3（子 agent 无独立实例身份、不进会话列表）。

| # | 面 | 决策 |
|---|---|---|
| U1 | 主 transcript 气泡 | 主 agent 对 `subagent:` 的一次派发，在**父执行 session** transcript 里落一条**独立气泡**。气泡是轻量入口，**不做**成 Chat 里 `ChatExecutionBlock` 那套回合折叠 / 块内续投 / 交付物行。气泡只展示：子 agent **实例显示名**（同父下同类型按派发序 `{name}-NN`，如 `reviewer-01`；寻址仍是 `subagent:<name>`）、**最新一条 assistant 消息**摘要、子 session 的**实时状态**（ADR-049 `session_state` 词汇：running / waiting_approval / idle / failed 等）。每次派发对应**独立**子 session，气泡与胶囊 **MUST NOT** 按类型名互相覆盖 |
| U2 | 点击气泡 | 打开该次子执行 session 的只读视图，并把该子 session 加入当前父执行 session 的二级胶囊条（见 U6） |
| U3 | 子 transcript 只读 | 用户 **MUST NOT** 向子执行 session 插入 `user_message`：无 composer、无块内续投、无 `can_write` 写入口。可滚动、可复制。干预只发生在父面（U4）。只读页的 `display` 投影：子日志里那条 agent 起源 intent 行若缺 `metadata.intent`，**仅**在该子 transcript 读路径（`get_messages_for_log` 的 `recover_envelope_display`）从正文首行信封重建，且信封 `from` **MUST** 是实例 UUID；主 transcript 读路径不启用该重建，主 chat 里历史的 agent↔agent / PM 行渲染不变 |
| U4 | 授权透传 | 子 session 上的工具审批 / 提问卡 **不在子面回答**。卡片投影到**父执行 session**（父若绑定 Chat，再按 ADR-106 投影进 Chat 块）。用户在父面点批准/作答，写回走父发起人身份，再下传到子宿主。形状对齐「Chat → 执行 session」透传：决策写入口始终在**上一层**拥有 `answerable_by` 的执行面，子面永不成为写入口 |
| U5 | Session tab | **不变**：仍是 Chat + 主执行 session。子执行 session **MUST NOT** 进入 `openSessionIds` / 主 strip / 历史下拉 |
| U6 | 二级胶囊条 | 在 `SessionTabBar` **下方**另开一行，仅当**当前激活的是某条父执行 session** 且该父下有已打开的子执行 session 时出现。胶囊 = 该父下已打开的子 session（**按 `child_session_id` 区分实例**，显示 `{name}-NN`）：可切换、可关闭（关胶囊 = 关视图，不杀宿主）。同类型多次派发 → 多颗胶囊，互不覆盖。**绑定当前父执行 session**：切换到另一条主执行 tab → 二级条换绑到新父（或隐藏）；**MUST NOT** 跨父宿主拼一条共享胶囊条 |
| U7 | 生命周期完整 | 子轮次 MUST 走到终态并产生可回传的答复，或显式 failed（超时/拒权/宿主错误）。进程内 intent 契约生效：投递 + **等回复**（与 D8 同步 tool result 对齐）。不允许「只投递、无答复」的半截生命周期 |
| U8 | 注意力 | 子面待授权时，父气泡与对应胶囊使用既有 attention 点（ADR-049）；父面未答前可高亮该胶囊；答完可回到摘要态 |

**否决的呈现**：把子执行 session 做成主 Session tab 的一等 tab；把主气泡做成 Chat 执行块的完整复刻；二级胶囊跨主执行 session 共享。

### 2.2 D13 细则 —— 宿主懒建与回收

Gateway 的 per-agent `idle_timeout_secs` / auto-sleep 已于 2026-09 退役；宿主回收是 **Runtime 进程内**策略，不写回 Gateway 配置面。

| # | 点 | 决策 |
|---|---|---|
| R1 | 懒建 | 保持 D5：启动只解析 manifest；首次 `subagent:` 才建宿主 |
| R2 | 回收卸什么 | 卸 core / MCP / 热会话任务；**保留** `{父 work_dir}/subagents/<name>/`（实例定义 + `workspace/` 会话落盘）。再次派活可重建宿主并打开既有会话 |
| R3 | 空闲条件 | 无在跑 turn **且** 无打开二级胶囊引用 **且** 距上次 turn 结束 ≥ `host_idle_secs`（默认 **300**）→ 可回收 |
| R4 | 存活上限 | 同时存活宿主默认 **≤ `max_live_hosts`（3）**；超出对满足 R3 的宿主按 LRU 回收；若皆忙则等下一次空闲 |
| R5 | 关胶囊 | 只关视图，**不**触发回收、**不**杀宿主（与 D12 U6 一致） |
| R6 | 配置 | 主 manifest `[subagents]`：`host_idle_secs`、`max_live_hosts`（缺省 300 / 3） |
| R7 | P0 校准 | 测空跑 Runtime RSS（A）、懒建最小宿主 ΔRSS（B）、跑完一轮后 ΔRSS（C）。机制形状不变；仅当 B 异常大时收紧默认上限，B 很小时可放宽 `max_live_hosts`。**P0 实测（2026-12-18，本机）**：A ≈ 25–57 MiB WorkingSet（多 Runtime 并存，安静个体约 25–30 MiB）；扫描+解析 8 个子 manifest 的进程 Δ ≈ 1.6 MiB（`p0_scan_rss_calibration`，**非**宿主构造）。完整宿主 B/C 待瘦 `AgentCore` 路径（P2）。工具：`dev/common/adr135-p0-memory.ps1` |

### 2.3 D14 细则 —— 父 Interrupt 级联子轮次

Stop 是请求级 `CancelHandle`（ADR-044）：只取消当前 turn，不杀 session。父在 `subagent_send` 内同步阻塞等子答复时，必须有明确级联契约。

```
用户 Stop 父执行 session 当前 turn
  → 父 CancelHandle（UserStop）
  → 若当前 tool 是 in-process subagent 派发且子宿主有在跑 turn
      → 对子 session 发同一套 UserStop
      → 子轮次以 aborted/failed 终态结束
      → 父 tool result = failed(reason=parent_interrupted)，delivery: in-process
  → 父 turn 按现有 Stop 路径收尾（aborted）
```

| # | 规则 | 定法 |
|---|---|---|
| C1 | 谁可级联 | **仅** `CancellationReason::UserStop`（及等价人点 Stop）。父侧 compaction cancel、debug Pause **不**级联 |
| C2 | 子 → 父 | **不**反级联。子失败/超时只影响 tool result，不 Stop 父 |
| C3 | 超时 | D8 时限（默认 600s）到点 → 先 Stop 子，再给父 `failed(timeout)`；与 UserStop 同终态形状、不同 reason |
| C4 | 授权等待中 Stop | 子卡已投影在父面：父 Stop → 取消子等待 + 作废未答卡（对齐 supersede pause cards）；父气泡标 failed |
| C5 | 胶囊 / 宿主 | Stop **不**关胶囊、**不**杀宿主；只结束当前子 turn；只读 transcript 可保留 aborted 现场 |
| C6 | 竞态 | 子已正常 reply、父 tool future 尚未 resume 时收到 Stop → **采纳已完成的 reply**（不事后改成 interrupted） |

**否决**：只断父、子继续跑；Stop 父 = 杀掉子宿主；子 Stop 反杀父。


## 3. 不变量（MUST / MUST NOT）

1. 子 agent **MUST NOT** 注册任何 Gateway / Node registry，**MUST NOT** 拥有 `instance_id` 或 MQTT 身份。
2. 子 agent 定义 **MUST** 来自包层 `{package_dir}/subagents/<name>/` 和/或实例层 `{父 work_dir}/subagents/<name>/`；同名 **MUST** 实例覆盖包（D2）。
3. 父 **MUST NOT** 经由子 agent 获得超出自身 manifest 的权限（交集，D9）。
4. 深度 **MUST** 固定 1；子宿主 **MUST NOT** 注册 `intent_send` / `subagent_send`（仅主 agent 可与其他主 agent 发 intent，或对包内子 agent 调用 `subagent_send`）。
5. 子定义目录内的嵌套 `subagents/` **MUST** 被忽略。
6. 失败 **MUST** 显式：manifest 解析失败 → 该子 agent 不注册 + 启动日志 + 面板可见错误项（**MUST NOT** 静默跳过）；派发超时 → failed。
7. 子 agent 的密钥读取与出站网络 **MUST** 走父的同一条授权链（同一 vault、同一授权确认）。
8. 子 agent 会话 **MUST** 与父的会话空间分离：不进父 session 列表、不进父 chat session、**不进** Desktop 主 Session tab / `openSessionIds`（D12 U5）。
9. 启动期 **MUST NOT** 为子 agent 建 core；MCP **MAY** 在首次派活时按子 `agent_mcp.json` 懒启，REGISTRY key **MUST** 含宿主名。
10. 用户 **MUST NOT** 向子执行 session 发送 `user_message`；子 transcript 对用户只读（D12 U3）。
11. 子 session 的工具审批 / 提问卡 **MUST** 经父执行 session（及可选 Chat 投影）透传作答，**MUST NOT** 在子面提供写入口（D12 U4）。
12. 二级胶囊条 **MUST** 绑定当前父执行 session，**MUST NOT** 跨父宿主显示（D12 U6）。
13. 子轮次 **MUST** 有终态答复或显式 failed；进程内派发 **MUST NOT** 以「仅投递成功」结束（D12 U7 / D8）。
14. 宿主回收 **MUST** 走 D13（进程内 `host_idle_secs` / `max_live_hosts`）；**MUST NOT** 依赖已退役的 Gateway `idle_timeout_secs`。关胶囊 **MUST NOT** 杀宿主。
15. 父 turn 的 `UserStop` **MUST** 级联到在跑的子 turn；子 **MUST NOT** 反级联 Stop 父；compaction / Pause **MUST NOT** 级联（D14）。
16. 子宿主 **MUST NOT** 注册 memory 工具 / 接入 memory 面板 / 注册 `chat_history_read`；memory 与 Chat 历史 **MUST** 仅属主 agent（D15 / D12）。
17. 子 `work_dir` **MUST** 为 `{父 work_dir}/subagents/<name>/workspace/`（D9）。
18. `self_evolve install_subagent` **MUST** 只写实例层定义目录，**MUST NOT** 改包层（D16）。
19. Bot 累计 token **MUST** 包含进程内子 agent 的 LLM usage；父 session 累计 **MUST NOT** 吞并子 session token；子 usage **MUST NOT** 依赖子 MQTT 身份（D17）。
20. 每次进程内子 agent 派发时，子 session **MUST** 镜像父执行 session 的 workspace / model / provider / account / reasoning_effort 与共享 `identity_context`；子 resolver **MUST** 包含父的项目工作区根；`temperature` / `context_window` / `shell_approval_threshold` **MUST** 仅在子 session 尚无 override 时种初值（D18）。

## 4. 拓扑

```mermaid
flowchart LR
  U["用户 / Chat"] --> P["主 agent（Runtime 进程，instance_id，HTTP/MQTT）"]
  P -->|"intent_send target=其他实例"| G["Gateway intent 路由（现状不变）"]
  P -->|"subagent_send target=researcher"| R["进程内路由"]
  R --> S1["宿主 researcher"]
  S1 --> WD["父 work_dir/subagents/researcher/workspace/"]
  S1 -.->|"无 intent_send / 无 subagent_send / 无 memory"| X["不可编排"]
  PKG["package_dir/subagents/researcher/"] --> Scan["注册表：实例覆盖包"]
  INST["父 work_dir/subagents/researcher/ 定义"] --> Scan
  Scan --> S1
```

## 5. 契约与落点

| 面向 | 落点 | 说明 |
|---|---|---|
| 包定义 | `{package_dir}/subagents/<name>/` | 预定义；Merge / 验签升级整体替换 |
| 实例定义 | `{父 work_dir}/subagents/<name>/` | `self_evolve install_subagent`；同名覆盖包 |
| 子 work_dir | `{父 work_dir}/subagents/<name>/workspace/` | 统一；`config/` 照搬主布局（D9/D15） |
| 装载 | `subagents.rs` + `agent_init.rs` | 双根扫描；实例覆盖包；`origin: package \| instance` |
| core 构造 | `SubagentHostManager::ensure_host` | 子 manifest + 子 workspace + 父 provider；无 intent_send / subagent_send / memory |
| 会话空间 | `SubagentHost { core, sessions, work_dir }` | 每宿主独立 `SessionManager` |
| 派发 | `subagent_send.rs` | 专家名 → 进程内同步 |
| 面板 | `GET /agents/{id}/subagents` | 含 `origin`；Setup 可按名读写子 `workspace/config` |
| Setup UI | Desktop Agent Setup | 顶栏主/子下拉；子隐藏 memory/permission/schedule/chatRouter（D15） |
| self_evolve | `self_evolve.rs` | `install_subagent` → 实例层定义（D16） |
| 合并入口 | `apps/acowork-desktop`（CreateWizard 之后） | 只产包；不引入运行态新概念 |
| 主气泡 | 父执行 transcript（Desktop） | 轻量气泡：子名 + 最新 assistant 摘要 + `session_state`；点击打开只读子视图（D12 U1/U2） |
| 二级胶囊条 | `SessionTabBar` 下方（Desktop） | 仅当前父执行 session 下已打开的子 session；可切换可关闭；不进 `openSessionIds`（D12 U5/U6） |
| 只读子视图 | Desktop（复用 transcript 渲染，禁 composer） | 无用户插入；授权卡不在此面回答（D12 U3/U4） |
| 授权透传 | Runtime → 父执行 session 写入口（对齐 ADR-106） | 子卡投影到父；`answerable_by` 仍是父发起人；写回下传到子宿主（D12 U4） |
| 宿主回收 | Runtime `SubagentHost` 生命周期 | `host_idle_secs` / `max_live_hosts`；卸 core/MCP，保留 work_dir（D13） |
| Interrupt 级联 | 父 `CancelHandle` → 子 session UserStop | 对齐 ADR-044；tool result `parent_interrupted` / `timeout`（D14） |

**按宿主分桶的进程级状态（显式债务清单）**：

| 结构 | 位置 | 处置 |
|---|---|---|
| `SharedAgentCore` 单槽 | `middleware/domain/agent/level_config.rs:39` | 保持单槽（父的槽）；子 agent core 不放这里 |
| MCP ensure / status REGISTRY（按名 keyed） | `middleware/domain/tools/mcp/mcp_ensure.rs:73`、`mcp_status.rs:94` | 子 agent 懒建期间不注册；启用 MCP 子 agent 时 key 必须含宿主名 |
| `LOG_INDEXES` | `middleware/domain/conversation/mod.rs:1303` | 已按 `PathBuf` keyed → 天然按宿主分桶，不动 |
| `SESSION_META_STORES` / `SESSION_SQLITE_STORES` | 同文件 `:4203` / `:4216` | 同上，不动 |
| `NODE` identity notifier | `service/instance_identity.rs:282` | 子 agent 不触达（不注册身份），不动 |
| MQTT 客户端 topic（`client.rs:1017`） | `adapter/mqtt/client.rs` | 父独占，子 agent **不得** 拿到 MQTT handle |

## 6. 被否决

| 方案 | 否决理由 |
|---|---|
| 子 agent 独立 Runtime 进程 + 同步 intent | 零重构，但 N 个进程各带 HTTP/MQTT/provider 栈的常驻内存；子 agent 需要 `instance_id`、装包、注册、权限门——用户眼里的「子 agent」会退化成「又装了一个 Bot」 |
| 仅允许包层定义、禁止实例层 | 堵死 `self_evolve` 与 skills/mcp 同族的运行时自创；改为双源 + 实例覆盖包（D2/D16） |
| 子 work_dir = 定义目录本身 | 与主 agent「定义 / workspace」分层不一致；定为 `…/subagents/<name>/workspace/`（D9） |
| 新造 `spawn_subagent` 专属工具 + 任务状态机 | 与设计 27「intent 不做任务状态机」直接矛盾；主 agent 要学两套心智模型 |
| 子 agent 也注册成实例走 Gateway | 需要扩张 3 处 registry（ADR-073 §2.2 的同一类问题）+ mailbox + 权限门，而为进程内父子并不需要跨机可达 |
| 把 `SessionManager` / HTTP server 改造成多租户 | 约 1.7 万行热路径重构，收益仅是端口/I/O 复用——而子 agent 本身没有传输面需要复用 |
| 子执行 session 进主 Session tab | 与主执行 session 混 tab，违反「子无列表身份」与 D12 U5；用户无法区分宿主 |
| 主气泡复刻 Chat 执行块 | Chat 执行块承载回合折叠 / 块内续投 / 交付物；子气泡只需最新 assistant + 实时状态（D12 U1） |
| 二级胶囊跨主执行 session 共享 | 授权透传与打开集都挂在父执行 session 上；跨父显示会串宿主（D12 U6） |
| 沿用 Gateway `idle_timeout_secs` 回收宿主 | auto-sleep 已退役；回收必须是 Runtime 进程内策略（D13） |
| 只断父、子继续跑 / Stop 父杀宿主 / 子反杀父 | 浪费或过重或误杀主对话；违反 D14 |

## 7. 分期与回滚

- **P0（零生产改动）**：测空跑 Runtime RSS 与最小宿主 ΔRSS（D13 R7 校准；**不**改变机制形状）；`subagents/` 扫描 + manifest 解析的纯读实现。
- **P1**：包格式 + 装载 + 能力注册进主上下文（**只可见、不可派发**）。回滚 = 关开关。
- **P2**：进程内派发（同步 `intent_send`）+ 宿主懒建/回收（D13）+ Interrupt 级联（D14）+ 权限交集 + 按宿主分桶 + 生命周期完整（D12 U7）。
- **P3**：`GET /agents/{id}/subagents` + Desktop 运行态（轻量气泡 + 二级胶囊条 + 只读子视图 + 授权透传，D12）+ Desktop 合并入口（D11）。
- **开关**：主 manifest `[subagents] enabled`（默认 **false**）；可选 `host_idle_secs` / `max_live_hosts`（缺省 300 / 3）。回滚 = 关 `enabled`：`subagents/` 被忽略，行为等同今天。
- **升级**：包层 `subagents/` 随包整体替换；`{父 work_dir}/subagents/<name>/`（实例定义 + `workspace/`）保留；同名实例定义继续覆盖新包（D2）。

**可证伪验收**：

1. 装载合并包后 `/api/agents` 无新增条目（D3）。
2. 主上下文出现「可用子 agent」段；一次 `subagent_send(target="x")` 在**同一** tool call 内返回子答复（D7/D8/D12 U7）。
3. 子 agent 请求父无权限的路径 → 拒（D9）。
4. 子宿主工具表无 `intent_send`、无 `subagent_send`、无 memory 工具、无 `chat_history_read`（D6/D12/D15）。
5. 包升级后包层定义被替换；`workspace/` 与实例层定义仍在；同名实例覆盖包（D2）。
6. 无双源 `subagents/` 的包，全量回归零变化。
7. 子执行 session 不出现在主 Session tab / `openSessionIds`；二级胶囊仅随当前父执行 session 切换（D12 U5/U6）。
8. 主气泡仅含最新 assistant 摘要 + 实时状态；子视图无 composer / 无用户插入（D12 U1/U3）。
9. 子面待授权时，用户在父执行 session（或 Chat 投影）作答即可下传；子面无批准写入口（D12 U4）。
10. 空闲宿主超 `host_idle_secs` 且无胶囊引用后被回收，ΔRSS 回落；再次派活可重建（D13）。
11. Stop 父在等子时 → 子 aborted + 父 tool `failed(parent_interrupted)`；子失败不 Stop 父；子已 reply 后的 Stop 不改写该 reply（D14）。
12. `self_evolve install_subagent` 写入实例层后 catalog `origin=instance`，并可覆盖同名包定义（D16）。
13. 子 `work_dir` 路径以 `/subagents/<name>/workspace` 结尾；其下可独立播种 `agent_config.json` 等（D9/D15）。
14. Setup 选子 agent 时隐藏 memory / permission / schedule / chatRouter（D15）。
15. `params` 超过 4 KiB → 派发拒绝；子答复超过 8 KiB → tool result 截断带标记（D19）。

## 8. 已关闭的未定项

- **常驻内存**：机制定为 D13；P0 只校准默认数字（R7），不改形状。
- **父 interrupt ↔ 子轮次**：定为 D14 级联契约。
- **定义双源 / work_dir 统一 / 实例覆盖包**：定为 D2/D9/D15/D16。

# ADR-135：包内子 Agent —— 一主多从，复用 Agent 定义、运行时与 Intent 契约

**状态**：Accepted（2026-12-17 立；2026-12-27 核落地状态，见 §9.11）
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

> **修订（2026-12-23 · chat / execute 归一化）**：新增 **§9** —— bot 的 chat / execute 归一为包内两个 agent 定义（`role = chat | execute | worker`，D17–D21）；chat agent **有状态**、按对话方存储、落在 `{父 work_dir}/subagents/chat/workspace/conversations/`（D22）；群日志与 chat session 的分界（D23）；上下文**禁止 LLM 摘要，fold tool + 移窗到 ≤10%**（D24）；父子关系归一为一种**委托**、块退役、四层同构（D25/D26）；**@ 执行会话退役**（D27）；老数据脚本迁移（D28）。**退役** `chat_router/` 无状态 turn 与 ADR-106 的轮次投影 / 块 / 门铃 / 等待行整套；**修订**本 ADR 的 D8 / D13 / D15 与 §3 的 #5 / #16。**D30 是边界**：项目群聊里的任务派发**不在本次归一范围内**（任务派发不是聊天，保留 `PmTask` 通道与群通知行）。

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
| D6 | 嵌套深度 / intent 面 | **固定 1**。子宿主 **不注册** `intent_send`（专家不做编排、也不和其他主 agent 发 intent）；只有主 agent 可 `intent_send`（含 `subagent:` 与 Gateway 实例）。装载时忽略子目录里的 `subagents/`（不是错误） |
| D7 | 通信 | **一个工具、两种传输**：主 agent 只见 `intent_send`，参数形状不变（`target` / `action` / `params` / `attachments` / `session_config` / `conversation_id`）。`target` 以 `subagent:` 开头 → 进程内路由；其余 → 今天的 Gateway 路径不变。入站复用 `deliver_intent_turn`（`core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs:1200`），不新写一份派发 |
| D8 | 同步性 | 进程内**同步**：工具调用等子 agent 本轮结束，返回其最后一条答复作为 tool result（超时默认 600s、硬上限、超时 = 明确 failed，不是空结果）。Gateway 路径保持「投递确认 ≠ 回复」。工具结果须标 `delivery: in-process \| gateway`，让主模型分得清 |
| D9 | 权限 / work_dir | 有效权限 = 子 manifest ∩ 父 manifest。统一 `work_dir` = `{父 work_dir}/subagents/<name>/workspace/`（无论定义来自包还是实例）；其下 `config/` 照搬主 agent 布局（`agent_tools.json` / `agent_mcp.json` / `agent_mcp_tools.json` / `agent_config.json`） |
| D10 | 能力注册 | 启动时把各子 agent 的 `manifest.capabilities`（`core/acowork-core/src/manifest.rs:1330`：`description` / `skills` / `input_schema` / `output_schema`）投影进主 agent 系统提示的一段「可用子 agent」清单，并写入 `intent_send` 的工具描述。**派发前**用 `input_schema` 校验 `params` —— 补上今天缺的一环（`manifest.capabilities` 目前只被解析与自校验，运行期没有消费者）。未声明 capabilities 的子 agent 仍可寻址，但标注 `capabilities: []` |
| D11 | UI 合并 | 嵌入专家包是 Desktop Create Agent 向导的**构建期**可选步骤（skills 之后）：产出**包**（`subagents/` + 完整主 agent draft），签名与发布走既有 `dev/common/build-agent.sh`。不再保留「空宿主 + 只勾专家」的独立合并对话框。运行态不新增概念：结果就是一个普通 Bot |
| D12 | Desktop 运行态 UX | 子执行 session **不进**主 Session tab；主执行 transcript 用**轻量气泡**入口；已打开的子 session 以**二级胶囊条**展示（绑定当前父执行 session）；子 transcript **只读**；授权/提问卡**透传到父执行 session**；子轮次生命周期必须完整（有答复或显式 failed）。细则见下方 §2.1 |
| D13 | 宿主回收 | Runtime 进程内策略：懒建保持 D5；空闲卸 core/MCP（默认 `host_idle_secs=300`），保留 `{work_dir}` 与会话落盘；同时存活宿主默认 `max_live_hosts=3`（LRU）。关胶囊 ≠ 杀宿主。细则 §2.2 |
| D14 | Interrupt 级联 | 父 turn 的 `UserStop` **级联**到在跑的子 turn（ADR-044 `CancelHandle`）；子 → 父不反级联；超时同终态形状、不同 reason；Stop 不关胶囊、不杀宿主。细则 §2.3 |
| D15 | 配置子集 / Setup | 子 = 主的配置子集：可配 tools / MCP / skills / session+model（独立 `agent_config.json`）。**无** memory 模块与 memory 工具；Setup UI 选子时隐藏 memory / permission / schedule / chat session router。权限仍由父∩子 manifest 决定，不在子 Setup 改 |
| D16 | self_evolve 装子 | `self_evolve` 可 `install_subagent`：写入 `{父 work_dir}/subagents/<name>/`（定义，不含 `workspace/`）；刷新注册表后实例覆盖同名包定义。安全边界同 skills（禁路径逃逸）；不写包层 |

**D10 的注入额度**：每个子 agent ≤ 20 条 capability；`description` 截断；总量超限时标 `truncated: true`（与 ADR-124 `find` 的限额精神一致）——不能让 5 个子 agent 撑爆 system prompt。

### 2.1 D12 细则 —— 主 session 气泡、二级胶囊、只读与授权透传

今日 Session tab 固定为：**钉住的 Chat** + **主 agent 执行 session 列表**（`SessionTabBar` / `openSessionIds`）。子执行 session 若混入同一 strip，会与主执行 session 混淆，也违反 D3（子 agent 无独立实例身份、不进会话列表）。

| # | 面 | 决策 |
|---|---|---|
| U1 | 主 transcript 气泡 | 主 agent 对 `subagent:` 的一次派发，在**父执行 session** transcript 里落一条**独立气泡**。气泡是轻量入口，**不做**成 Chat 里 `ChatExecutionBlock` 那套回合折叠 / 块内续投 / 交付物行。气泡只展示：子 agent 名、**最新一条 assistant 消息**摘要、子 session 的**实时状态**（ADR-049 `session_state` 词汇：running / waiting_approval / idle / failed 等） |
| U2 | 点击气泡 | 打开该次子执行 session 的只读视图，并把该子 session 加入当前父执行 session 的二级胶囊条（见 U6）。**群聊面例外（2026-12-29）**：群聊顶部的 tab 条 = 钉住的「群聊」+ 各成员**可写**执行会话 tab，点群聊里的执行会话胶囊就在**本群**的 tab 条里开/切一个 tab，**不再** `selectAgent` 跳去该 bot 的页面（群维度 tab 状态住在 `chatSessionStore.groupTabs`，形如 `(agentId, sessionId)` 二元组；单聊的「Chat→Execute 走该 agent 主执行 tab」不变） |
| U3 | 子 transcript 只读 | 用户 **MUST NOT** 向子执行 session 插入 `user_message`：无 composer、无块内续投、无 `can_write` 写入口。可滚动、可复制。干预只发生在父面（U4） |
| U4 | 授权透传 | 子 session 上的工具审批 / 提问卡 **不在子面回答**。卡片投影到**父执行 session**（父若绑定 Chat，再按 ADR-106 投影进 Chat 块）。用户在父面点批准/作答，写回走父发起人身份，再下传到子宿主。形状对齐「Chat → 执行 session」透传：决策写入口始终在**上一层**拥有 `answerable_by` 的执行面，子面永不成为写入口 |
| U5 | Session tab | **不变**：仍是 Chat + 主执行 session。子执行 session **MUST NOT** 进入 `openSessionIds` / 主 strip / 历史下拉 |
| U6 | 二级胶囊条 | 在 `SessionTabBar` **下方**另开一行，仅当**当前激活的是某条父执行 session** 且该父下有已打开的子执行 session 时出现。胶囊 = 该父下已打开的子 session：可切换、可关闭（关胶囊 = 关视图，不杀宿主）。**绑定当前父执行 session**：切换到另一条主执行 tab → 二级条换绑到新父（或隐藏）；**MUST NOT** 跨父宿主拼一条共享胶囊条 |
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

Stop 是请求级 `CancelHandle`（ADR-044）：只取消当前 turn，不杀 session。父在 `intent_send(subagent:…)` 内同步阻塞等子答复时，必须有明确级联契约。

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
4. 深度 **MUST** 固定 1；子宿主 **MUST NOT** 注册 `intent_send`（仅主 agent 可与其他主 agent / 包内子 agent 发 intent）。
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
16. 子宿主 **MUST NOT** 注册 memory 工具 / 接入 memory 面板；memory **MUST** 仅属主 agent（D15）。
17. 子 `work_dir` **MUST** 为 `{父 work_dir}/subagents/<name>/workspace/`（D9）。
18. `self_evolve install_subagent` **MUST** 只写实例层定义目录，**MUST NOT** 改包层（D16）。

## 4. 拓扑

```mermaid
flowchart LR
  U["用户 / Chat"] --> P["主 agent（Runtime 进程，instance_id，HTTP/MQTT）"]
  P -->|"intent_send target=其他实例"| G["Gateway intent 路由（现状不变）"]
  P -->|"intent_send target=subagent:researcher"| R["进程内路由"]
  R --> S1["宿主 researcher"]
  S1 --> WD["父 work_dir/subagents/researcher/workspace/"]
  S1 -.->|"无 intent_send / 无 memory"| X["不可编排"]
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
| core 构造 | `SubagentHostManager::ensure_host` | 子 manifest + 子 workspace + 父 provider；无 intent_send / memory |
| 会话空间 | `SubagentHost { core, sessions, work_dir }` | 每宿主独立 `SessionManager` |
| 派发 | `intent_send.rs` | `subagent:` → 进程内同步 |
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
2. 主上下文出现「可用子 agent」段；一次 `intent_send(target="subagent:x")` 在**同一** tool call 内返回子答复（D7/D8/D12 U7）。
3. 子 agent 请求父无权限的路径 → 拒（D9）。
4. 子宿主工具表无 `intent_send`、无 memory 工具（D6/D15）。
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

## 8. 已关闭的未定项

- **常驻内存**：机制定为 D13；P0 只校准默认数字（R7），不改形状。
- **父 interrupt ↔ 子轮次**：定为 D14 级联契约。
- **定义双源 / work_dir 统一 / 实例覆盖包**：定为 D2/D9/D15/D16。

---

## 9. 修订（2026-12-23 · chat / execute 归一化）

> **替代性修订**：把 bot 的 chat / execute 两个面，从「代码里的两种会话类型」归一为「包内的两个 agent 定义」（chat = `subagents/chat/`，execute = 包根主 agent），并把 chat session 归位到 Runtime 的 conversation 存储。**D1–D16 除本节点名修订者（D15）外全部继续生效**；被取代的对外 ADR 条款见 §9.10。

### 9.1 为什么改

今天 chat 与 execute 是两套平行体系；归一的净效果是**删除**，不是新增：

| 面 | 今天 chat | 今天 execute | 归一后 |
|---|---|---|---|
| 实现 | `chat_router/`（prompt / context / tool / decision / runner，**7718 行**专用代码） | `AgentCore` + session loop | 两个 agent 定义 + **同一个 loop**；prompt 从 Rust 挪进包里的 `.md`（D18） |
| 状态 | **无状态**：每 turn 从共享日志重建投影（Block A/B/C + `anchor_seq`） | 有 session | **chat agent 也有 session**，按对话方存（D22） |
| 工具 | `exec_session_create` / `exec_session_route_confirm` / `exec_session_read_round` 三个私有 act | 通用工具表 | 派活 = 普通 `intent_send`；只剩只读查询（D19/D27） |
| 模型配置 | `chat_router_config`（独立 router 模型） | `default_model` | chat agent 自己的 `agent_config.json`（同一套读写） |
| 投影 | ADR-106：`round_id` + 轮次侧表 + `rounds_cache.rs`（543 行，在 `acowork-user`）+ `GET /api/chat-blocks` + 等待行 + `round_state` 门铃 + pending 重读 | 委托气泡 | **一种委托边，四层同构**（D25/D26） |
| 呈现 | `ChatExecutionBlock.tsx`（1244 行：折叠 / 动作行 / 块底答案气泡 / 块内续投） | 气泡 + 只读视图 | 同一对组件（D25） |

一句话：**「chat 是无状态投影」是整套复杂度（块 / 门铃 / 等待行 / 轮次侧表）的唯一根因**。把 chat session 变成一个普通的、有状态的、按对话方存在的 session，这套机器就不再有存在的理由。

### 9.2 决策（D17–D29）

| # | 决策点 | 结论 |
|---|---|---|
| D17 | 角色三态 | 每个 agent 定义带 `role`：`chat` \| `execute` \| `worker`（缺省 **worker**）。`execute` 唯一 = 包根主 agent（今天的主 agent，零改动）；`chat` 至多一个；其余为 worker。role 是数据，不是代码分支 |
| D18 | chat 的位置与默认定义 | chat agent = **保留子名** `subagents/chat/`（`role = "chat"`，该名不可被普通子 agent 占用）。包**不声明**时，平台默认定义顶上 → 老包行为不变。D2 的双源 / 实例覆盖包 / 验签升级全部照用，不引入新容器格式 |
| D19 | chat agent 的工具面 | **禁止面**（任何来源不可授予）：内置写与执行类（`shell` / `file_write` / `file_edit` / `apply_patch` / `self_evolve` / `install_subagent` / schedule 与 task 写）。**固定面**（role 给定，不可删）：`intent_send`（目标白名单**只有本 bot 的 execute**，见 D21 R4）、`chat_history_read`（两个作用域，D23）、memory recall（**只读**，走 bot 唯一的 memory 服务）、GET-only `http_request`（带开关）。**可编辑面**：prompt / skills / **只读 MCP server 列表**（包显式声明，**不继承** execute 的 MCP 清单）/ 模型 / 上述开关。**不设迭代上限**（2026-12-25 修订）：管住 chat 的是它的**工具面**（禁止面把能长跑的东西全挡住，固定面只剩只读与一次性派发）加 **prompt 约束**，不叠一个每 turn 的工具迭代预算 —— 那个预算只会换来一个没人能按的「继续」（chat 面上没有暂停横幅）。MCP 的 `annotations.readOnlyHint` 已透传（2026-12-25）：chat 宿主在 MCP 工具装配的入口丢掉服务器**自称会写**的工具，但服务器不说或说 `true` 时一律放行 → 「只读 MCP」仍是**受信托的声明**，不是被证明的只读；强判留作债务。**chat 宿主轮没有卡片面**（2026-12-26）：Chat 的那一行就是这一轮的答复行，`TurnSurface::in_chat` 连带免掉引用行义务，`ask_user_question` 因此在该轮被 `hidden_tools_for_turn` 隐藏（问了没有面能答）；要向人交代的事情就是一句话（D25 N3） |
| D20 | 边的同步性（修订 D8） | 三值 `delivery`：`in-process/sync`（execute → worker，D8 不变，tool result = 子答复）、`in-process/async`（chat → execute，tool result = **回执** `{session_id, round_id}`，不是答案）、`gateway/async`（跨实例，投递确认 ≠ 回复）。**同步性是边的属性，由被调方 role 决定，调用方无权选** |
| D21 | 拓扑四规则 | **R1** 人的消息（私聊 / 群 @）MUST 只进 chat agent；**R2** bot ↔ bot（`instance_id` 寻址）MUST 只进 execute agent；**R3** **向下 = intent（消息），向上 = 只读投影**：execute **MUST NOT** 反向向 chat agent 发 intent（图是单向下行 DAG，天然无环，也不把 intent 变成任务状态机）；**R4** chat agent 的 intent 目标白名单 = **本 bot 的 execute，仅此一个**（不得发跨 bot intent —— 那是 execute 的活） |
| D22 | chat session 有状态、按对话方存储 | chat agent 是普通 agent，其 session 就是它的对话记忆，落在 `{父 work_dir}/subagents/chat/workspace/conversations/`（D9 的布局，目录名复数，见 `conversation/mod.rs`）。**会话键 = `(bot, private\|group, 对话方 id)`**：private = user id，group = 群 chat session id；**find-or-create by key，不建映射表**（键本身就是 1:N 映射）。入站只记 @我 / 私聊的消息，**幂等键 = 群日志 message id**（Gateway 重投 MUST NOT 产生第二份）。出站：chat 的**每条答复**都单独写一行群日志（文本 + 引用 `(chat_session_id, seq)`）—— **回执与答复都写**（§9.10 R2）：派发后的回执是一行，执行结果回到 chat 时的答复是另一行；派发后模型答复为空由运行时程序化生成回执行（不含任何 id）。中间过程（思考 / 工具调用 / 委托）只在 chat session 里，不进群日志。**chat 宿主会话绑定它答复的那个 Chat log 作为上下文**（`ConversationSession::bind_chat_context`，2026-12-26）：`chat_history_read` 靠这条绑定读群历史，但它**不**改 visibility（群不因此获得对该会话的读权，那是 execute 会话绑定的含义）；上下文绑定与引用行义务是两件事，已在 `TurnSurface` 上拆开（`in_chat`） |
| D23 | 群日志 vs chat session 的分界 | user 服务只剩**共享时间线**（人对人 + 人对 bot + 每个 bot 的答复行：回执与答复各一行，D22）；bot 的记忆归 bot 自己（D22）。**可读全群，只写自己**：chat agent 用 `chat_history_read` 分页读整个群日志窗口（今天已有的 builtin，经 Gateway，硬上限 50 条）—— 这是**群成员的基本操作，不是扩权，不设开关**。读**自己** session 窗口外更早的记录用同一工具的另一作用域（`source=self`，走进程内 RoundReadService，不经 Gateway）：**一个只读入口，两个作用域** |
| D24 | 上下文窗口：禁止 LLM 摘要；fold tool + 移窗到 ≤10% | chat session **MUST NOT** 被 LLM 摘要 / 改写落盘（记忆连续性是本角色的产品价值）。**复用既有阈值，不改数值、不新增配置**：`CONTEXT_COMPACT_PERCENT`（90% 触发）/ `MIN_COMPRESSION_RATIO`（保留 ≤ 10%）。**一旦触发（自动或手动），必须压到 ≤10%，两步连做、中间不停**：① 内存里把**非当前轮**的 tool result 占位折叠（`abandon_tool_result` 式，成对保留）；② 再把窗口**前移**到只保留最新 10%。禁止「只 fold 不移窗」——fold 已打断 prefix cache，不停到 10% 等于白付 miss。被移出 / 被占位的内容**仍在落盘**、只是不进模型窗口；需要时用 D23 的 `source=self` 读回。「忘了」MUST NOT 由 LLM 摘要造成。桌面 usage 菜单可手动触发同一条路径（文案区分于 execute 的摘要压缩；同步、无 cancel） |
| D25 | 委托视图归一 | 父会话里只有**一种**对子会话的引用：**委托（delegation）** = `(父会话, 子会话, callee 名, session_state, 最新答复)`。两条边（chat → execute、execute → worker）产出**同一个对象**。**N1** 一个 (父会话, 子会话) **只有一个气泡**（续投 = 更新同一气泡）；**「块」作为独立概念退役**（折叠 / `hasFollowUp` / 块底答案气泡 / 动作行全部由气泡 + 只读视图承担）。**N2** 一条投影契约：父行只存引用（child session id + round id + callee），状态取 `session_state`（ADR-049 同一套词），内容从子会话本身读 —— 「引用而非副本」升格为通用规则。**N3** 两个组件跨面复用：`DelegationBubble` + `ChildSessionView`（只读转录），Write 入口永远在父面。**只读子视图的形态随面而定**（2026-12-26）：桌面把 `ChildSessionView` 嵌在父面里，移动端点气泡直接进它**本来就有**的整页执行会话页（`chat/detail`，`push` 进导航栈）—— 契约是「气泡是通往子会话的唯一入口，子会话只读，回来是返回键」，不是「每一面都必须嵌同一个组件」。**反向纪律**：统一 MUST 是 chat 向气泡靠，MUST NOT 给子 agent 气泡加折叠 / 续投 / 交付物行（D12 U1 的否决条款保留） |
| D26 | 四层同构拓扑 | 群 / 私聊日志 →（引用）→ chat session →（委托）→ execute session →（委托）→ worker session。**每一层是同一种节点（一份转录），每一条边是同一种委托**；渲染组件、状态词汇、卡片投影规则四层共用 |
| D27 | 退役「@ 执行会话」 | 人**不再** @ 某个执行会话。ADR-106 D6 的寻址阶梯 1–2、`exec_session_route_confirm` 卡、`exec_session_create` / `exec_session_read_round` 三个私有 act **全部退役**：上一次执行的结果已经在 chat session 的窗口里成为记忆；「继续上次那件事」由 chat agent 对委托子会话再派一次 `intent_send` 自然表达。「强制新开」不再有专门控件，由自然语言表达 |
| D28 | 老数据迁移 | **写脚本**把旧数据搬进 chat agent 的 workspace，并清洗（内容格式有变）：旧 chat 行 → 新 session 行。清洗规则：每个对话方只保留「人对 bot 说」与「bot 的最终答复」两类行，**丢弃**引用行 / 通知行 / act 行 / 交付物行 / 轮次头 / 等待行；按对话方分桶到 D22 的会话键。要求：`--dry-run`、幂等（重跑不重复）、计数核对（源行数 → 目标行数，丢弃按类计数）。**旧数据只读保留、不删**；迁移开关关闭时行为等于今天 |
| D29 | 宿主与回收（修订 D13） | chat 宿主 **豁免回收**（必须永远在线），`max_live_hosts` 只数 worker。chat 宿主只有一个（多对话方 = 多 session，不是多宿主），R1 懒建对它同样成立（首条私聊 / 首次被 @ 时建） |
| D30 | **边界：任务派发线不改** | **任务派发不是聊天。** 项目群聊里的任务派发保持今天那条通道：PM → `action: "task"` intent（`TurnPolicy::PmTask.router_eligible = false`，`core/acowork-core/src/intent.rs`）→ `conv:task:{project}:{task}` 的**任务执行 session**；`chat_turn::open` 写进群日志的那一行是**任务系统通知**，执行结束回群的一行不变；`task-close` / `task-review` / `doc-review` 回执不变。**任务线不经过 chat agent、不进 chat session**；chat session 只记「群里对 bot 说的话 + bot 的最终答复」。chat agent 用 `chat_history_read` 读群历史时看到的带 `task_id` 行是**任务系统通知，不是派给它的指令**（写进 chat agent 的提示一句话，**不设运行时机制**；最坏情况是多派一次活，不会丢单）。**否决**把它归一为「群里的 @」——那需要 runtime 策略表 `dispatch` 列 + 委托票据表 + 迟写派发行 + 群日志过滤 + 崩溃 reconcile 一整串，只为了把「任务」塞进「对话」的轨道 |

### 9.3 分工规则（写进 chat agent 的 prompt，也是可验收的行为）

**chat agent 直接回答**（不派活）：纯查询（记忆 / 历史 / 群聊上下文 / 这个 bot 能做什么）、澄清与确认（`ask_user_question`）、寒暄、**答案能从已读到的上下文得出且无副作用**的一切。

**chat agent MUST 派给 execute**：任何有副作用的动作（写文件、跑命令、写接口、建任务、通知别的 bot）；需要工具链 / 多步 / 长耗时的工作；需要读 chat agent 权限外的数据。

**判据**：不确定就派（把 `background` 写清楚）—— 宁可多派一次，也不要 chat 自己动手或猜。

### 9.4 拓扑

```mermaid
flowchart TB
  L["群 / 私聊日志（user 服务，共享，人写）"]
  L -->|"@botB 一行 + 引用"| CB["botB chat session<br/>subagents/chat/workspace/conversations/"]
  L -.->|"chat_history_read（读全群）"| CB
  L -->|"引用（botA 最终答复 + 引用）"| CA["botA chat session"]
  CA -->|"委托 intent_send(in-process/async)<br/>回执 session_id + round_id"| EA["execute session"]
  EA -->|"委托 intent_send(in-process/sync)"| WA["worker subagent session"]
  EA -.->|"向上只有只读投影，无反向 intent"| CA
  O["其他 bot 实例（instance_id 寻址）"] -->|"直达，不进 chat agent"| EA
```

### 9.5 删减清单（本轮兑现）

| 对象 | 位置 | 处置 |
|---|---|---|
| `chat_router/` 无状态 turn（Block A/B/C、`anchor_seq`、`ChatSessionManager` slot、决策日志、三个私有 act） | `core/acowork-runtime/src/middleware/domain/agent/chat_router/`（7718 行） | **退役**；Block A 的 prompt 文本成为 chat agent 定义 |
| 轮次侧表缓存 | `core/acowork-user/src/rounds_cache.rs`（543 行） | 退役（bot 私有数据不再寄存在 user 服务，回到 `proxy.rs` 既有读路径，合 ADR-009） |
| 轮次投影读接口 | `core/acowork-gateway/src/adapter/http/chat_blocks.rs` | 退役 |
| 块折叠层 | `apps/acowork-desktop/src/components/chat/ChatExecutionBlock.tsx`（1244 行） | 折叠 / 动作行 / 块底答案气泡退役，换 `DelegationBubble` + `ChildSessionView` |
| 等待行 / `round_state` 门铃 / claim 窗口 / pending 重读 | ADR-106 各修订 | 退役（**「谁是响应者」不再是待定项**：派发即得回执） |
| 寻址阶梯 1–2、两级 `@`、`exec_session_route_confirm` | ADR-106 D6 | 退役（D27） |

### 9.6 被否决（本节新增）

| 方案 | 否决理由 |
|---|---|
| chat agent 无状态、每 turn 从共享日志重建投影 | 这是今天整套复杂度（块 / 门铃 / 等待行 / 侧表）的根因；chat session 归位后它自己就是历史 |
| chat session 与群日志是同一个对象 | 群日志是**共享时间线**（所有成员可见）；chat session 是 bot 的**私有记忆**。混同会让「一个群 N 个 bot」无法表达 |
| chat session 被 LLM 摘要压缩 | 记忆连续性是该角色的产品价值；LLM 改写会破 prefix cache。允许的是内存 fold tool + 移窗到 ≤10%（D24），落盘不变、可读回 |
| 把「读全群日志」做成开关或权限项 | 群成员的基本操作，不是扩权 |
| 保留 `@ 执行会话` 的寻址阶梯 | 执行结果已在 chat session 窗口里；人的心智是「和一个 bot 说话」 |
| 给 chat agent 授予内置写 / 执行类工具 | chat 是系统里唯一被**任意群成员输入**驱动的面；群聊文本能触达 shell = prompt injection 直达执行面。**禁止面与「能不能配 MCP」无关** |
| 把「砍掉 `rounds_cache`」与「换渲染模型」捆在一个改动里 | 两条独立的回滚面（P4a / P4c） |
| 把任务派发归一为「群里的 @ 消息」 | 为了把「任务」塞进「对话」轨道，要付出 runtime `dispatch` 策略列 + 委托票据表 + 迟写派发行 + 群日志过滤 + 崩溃 reconcile 一整套；而**任务派发本来就不是聊天**，它有独立通道。保留今天的 `PmTask` 策略与群通知行即可（D30） |

### 9.7 对既有决策 / ADR 的修订与退役

**修订 ADR-135 自身**：

- **D15**：「子隐藏 memory / permission / schedule / chatRouter」→ 对 `role=chat` **MCP 页可见可关**（只读白名单），仍隐藏 memory 管理 / permission / schedule / chatRouter。
- **§3 不变量 #5**（子宿主 MUST NOT 注册 `intent_send`）→ 保留于 worker；**chat 例外**（可 `intent_send`，白名单只有本 bot execute，D19/D21 R4）。
- **§3 不变量 #16**（子宿主 MUST NOT 注册 memory 工具）→ 保留于 worker；**chat 例外**（只读 recall，D19）。
- **D8**（`delivery: in-process | gateway`）→ 三值（D20）。
- **D13**（宿主回收）→ chat 宿主豁免、`max_live_hosts` 只数 worker（D29）。

**取代 ADR-106（chat / execute 的边界重划）** —— 保留：引用而非副本（升格为 D25 N2 的通用规则）、投递失败的实时告警（D5）、ADR-107 引用部件；**退役**：D6 寻址阶梯与两级 `@`、2026-11-03 的 claim 窗口与 `round_state` 门铃、2026-11-08 的轮次头、2026-11-10 的块折叠与块底答案气泡、动作行（块内续投 / `@` 引用 / 复制整块）；**换层保留**：引用行从（chat 行 → 轮次）改为（群日志行 → chat session 消息 seq）。

**取代 ADR-099**（chat router 是一次无状态 LLM turn）→ chat agent 是一个普通 agent 会话（D22）。

**修订 ADR-110**（chat router 模型 / 供应商）→ 就是 chat agent 自己的 `agent_config.json`。

**保留不动**：ADR-049（`session_state` 词汇）、ADR-044（Stop 只取消当前 turn，D14 级联照旧）、ADR-101（memory 归服务、每 bot 一个）、ADR-105（群级默认接收方，路由在 user 服务侧）、ADR-109（会话层工具收窄，拒绝列表语义）、ADR-107（引用部件）、ADR-009（Gateway 边界）。

### 9.8 分期与回滚

> 排期、落点（file:line）与删除清单见实施计划：[chat-execute-normalization-plan.md](../../plan/zh/chat-execute-normalization-plan.md)。本节只定阶段与回滚面。

- **P4a（渲染统一，只做 execute 面）**：`DelegationBubble` + `ChildSessionView`（D25）；这是简版，先做。
- **P4b（chat 面换用同一组件）**：块折叠层退役，旧块留在开关后。
- **P4c（chat session 归位）**：D22 + D24 + D19 角色工具面 + D23 读作用域；`chat_router/` 退役。
- **P5（退役与迁移）**：`rounds_cache.rs` + `chat_blocks.rs` + 门铃 / 等待行退役（D24 的可读回是前提）；跑 D28 迁移脚本（先 `--dry-run`）。
- **开关**：已退役（2026-12-25，与 C5 的 `chat_router/` 删除同一次落地）。`chat_agent` 的配置块与 `AgentConfig::chat_agent_enabled()` 一并删除：chat agent 是 chat 轮的**唯一**处理器，没有 router 可退。**回滚方式 = revert 提交**（没有 flag 可关）。渲染（P4a/b）与存储（P4c）仍可各自单独回退。

**验收（本轮新增，接 §7 的 14 条）**：

15. 一个 bot 不声明 `subagents/chat/` → 平台默认 chat agent 顶上，全量回归零变化（D18）。
16. `role=chat` 的工具表里没有 `shell` / `file_write` / `file_edit` / `apply_patch` / `self_evolve` / `install_subagent`；给它配一个含写工具的东西时 Setup 有可见告警（D19）。
17. chat agent 配一个只读查询 MCP，一次提问在**不产生执行会话**的前提下答出（D19）。
18. `intent_send` 从 chat agent 发往本 bot 的 execute 返回回执 `{session_id, round_id}` 而不是答复；发往别的 bot 实例被拒（D20 / D21 R4）。
19. 群里有 N 个 bot → 群日志 1 份，N 个 chat session；botA 的 chat session 里没有 `@botB` 那行，但 botA 能读群日志看到它（D22 / D23）。
20. 同一 `message_id` 重投两次 → chat session 只有一份入站行（D22 幂等）。
21. 群日志里 bot 的行 = 该次请求的**答复行**（回执行 + 结果行，append-only、写完不改）+ 引用 `(chat_session_id, seq)`；chat session 的中间过程行不在群日志里；**回执行不含任何 id**；派发后模型答复为空时由运行时程序化生成回执行（D22 / §9.10 R2）。
22. 上下文达 90%（或手动整理）→ 先 fold 非当前轮 tool result，再窗口前移到保留最新 10%；落盘行数不减少；`chat_history_read(source=self)` 能读回被移出的行（D24）。
23. chat session 落盘内容在 fold+移窗前后**字节不变**（无 LLM 摘要、无落盘改写）（D24）。
24. chat 面一次派发 → **一个**气泡；续投更新**同一**气泡；不出现第二个块；桌面 execute 面点开是**同一个** `ChildSessionView` 组件，移动端点开是它自己的整页执行会话页（D25 N3：只读子视图的形态随面而定）。
25. 子 agent 气泡没有折叠 / 续投 / 交付物行（D25 反向纪律）。
26. 迁移脚本 `--dry-run` 输出每对话方的源/目标行数与按类丢弃计数；重跑幂等（D28）。
27. ADR-106 的 `GET /api/chat-blocks` 与 `rounds_cache.rs` 在 P5 后不存在，且 chat 面渲染无回归（§9.5）。
28. **任务派发链路零变化**：`TurnPolicy::PmTask.router_eligible == false`、`action:"task"` 的 intent、群日志的任务通知行与执行结束回群的一行、`task-close` / `task-review` / `doc-review` 回执全部不变；任务执行 session **不出现**在任何 chat session 的 transcript 里（D30）。
29. **引用即入口**（§9.10 R2 第 7 条）：群里点开 bot 的一行 → 该 chat session 的只读转录并定位到 seq → 点气泡 → execute 会话；**两跳都只读**；普通群成员看不到这个入口。

### 9.9 已关闭的未定项

- **chat session 历史归属**：定为 D22 —— 归 bot 自己，Runtime conversation 存储；共享的只有群 / 私聊日志。（前几版讨论中「chat agent 无状态、chat 日志归 user 服务」的设定**作废**。）
- **chat agent 能否配只读 MCP**：能（D19，可编辑面）；`annotations.readOnlyHint` 已透传（`acowork-mcp` 的 `McpToolDef.annotations` + `is_declared_writer`），chat 宿主在 MCP 工具装配的唯一入口丢掉服务器**自称会写**的工具（`mcp_manager::chat_drops_mcp_tool`，2026-12-25）。**仍未强判**：服务器不说或说 `true` 时一律放行 —— 这是声明，不是证明；「只读 MCP」的准入仍是清单的所有者的责任（债仍在，见 §9.8 #17 备注）。
- **上下文策略**：禁止 LLM 摘要；先 fold 非当前轮 tool 再移窗到 ≤10%，复用既有 90% / 10% 阈值（D24）。
- **@ 执行会话**：退役（D27）。
- **读全群日志**：群成员的基本操作，不设开关（D23）。
- **老数据**：脚本迁移 + 清洗（D28）。
- **项目群聊里的任务派发**：**不改**，保留任务线；chat agent 只把群日志里的 `task_id` 行当作历史事实（D30）。

### 9.10 投影规则（两条，2026-12-24 定稿）

三条向上的边只有两种东西：worker→execute 与 execute→chat 上行的是同一个**委托视图**，chat→群日志上行的是**消息行**。
所以规则是**两条**，不是三条。

**R1 委托投影**（两条委托边共用这一条）

1. **键 = 子会话 id**（不是 `message_id`，不是 `round_id`）：一个 `(父会话, 子会话)` 一个气泡；续投更新**同一**气泡（D25 N1）。
2. **内容只有两样**：ADR-049 状态词 + 最新答复。中间步骤、tool call、chunk 流一律不上行 — 它们属于子会话。
3. **气泡只读；被委托方拿到的是结果，不是气泡。** 同步委托（execute→worker）得到工具返回值；异步委托（chat→execute）得到回执 `{session_id, round_id}`，答复在之后的 turn 到达。
4. **子会话要人拍板的事（approval / ask_question）落在父面**，不落在子面 — D25 N3「Write 入口永远在父面」。**chat 委托出的 execute 轮则连问都不问**：它只能通过 intent 应答和 chat session 交互，就一条直线。运行时把该轮的 surface 标成 `has_human = Some(false)`（`delegated_execute_surface`，`intent_send.rs`）——由此 `ask_user_question` 从工具表里消失、臆造的调用被拒、工具 approval 立即自动拒绝而不等人；而 `intent_send` 本来就被 responder 角色拿掉。**没有东西能让这个 turn 停住**，所以 chat 不会等一个永远不会来的答复；要问的问题由 chat 自己的答复行在群里问。
5. **点开气泡 = 只读 `ChildSessionView`**；父转录从不内联子转录。

**R2 群日志边**（append-only，写完不改）

1. **chat 的每条答复 = 一行**；一次请求可以有多行答复（回执行 + 结果行），用引用关联。
2. **群里没有状态行**：不写「正在处理」这类会变的行 — 那等于把 P5 正在拆的等待行装回来；可变性发生在子会话里，不在日志里。
3. **派发即回执**：chat → execute 派发之后，**同一个 turn 必须给出答复**；答复文本为空时由运行时按回执**程序化生成一句人话**（例：「已交给执行面，正在做」）— 程序保证，不指望模型自觉，否则人会盯着一条三十分钟没有下文的请求。
4. **该句不含任何 id**（session id / round id 都不给）：群里的人是群成员，不是开发者。
5. **结果回到 chat（下一个 turn）必须再答一条**，哪怕只是复述结论。
6. **只写最终答复**：chat session 的中间过程行不进群日志。
7. **引用即入口**（2026-12-24 定稿）：群日志行上的 `(chat_session_id, seq)` 可点，点开是该 chat session 的**只读**转录并定位到 seq；chat 面的气泡再点开是 execute 会话（R1 第 5 条同一句话往上用一次）。这是**顺指针按需读**，不是投影：无新状态、无新表、无新读接口（`GET /agents/{id}/subagents/{name}/sessions/{sid}/messages` 对 `name = chat` 已成立，`ChildSessionView` 的显式 `target` 入口已有）。**两跳都只读** —— 写入入口只在群日志，详情页能打字就会让同一个对话有两个写者。**入口只对 bot 所有者/操作者可见**：点进去是 bot 的私有记忆，群里的普通成员看不到它。**不做**：`行 → execute 会话` 的直达捷径（一个 chat turn 可能派 0..N 次，要跳就得建映射表，正是 §9.5 在退役的那类表）、面包屑、链路聚合接口。

**被否决**：把「正在做」做成可变状态行（三条规则 / 等待行复活）。

### 9.11 实施状态（2026-12-27 核）

P1–P5 的主体已落地（`chat_router/`、`rounds_cache.rs`、`chat_blocks.rs`、桌面与移动端 `ChatExecutionBlock.tsx` 均已删；`DelegationBubble` / `ChildSessionView` / capsule `/subagents` / `role` 工具面 / 群级路由都在）。以下是这次核对补上或记下的差额：

- **D18 与 D2 的冲突（已修）**：`seed_default_chat_agent` 写的平台默认定义落在**实例层**（`{work_dir}/subagents/chat/`），而 D2 规定「同名实例覆盖包」——包升级后新增的包层 `subagents/chat/` 会被早先的 seed 永久遮住。现在 seed 落 `.platform-default` 标记，且仅当 `manifest.toml` / `prompts/system.md` 与内置默认**字节相同**时才认作「未改动的平台默认」；`merge_subagent_scans` 里这种条目遇到包层同名定义即让位（包层胜出）。断言：`d18_seeded_default_never_shadows_a_package_chat_definition`。
- **子定义的写层与 Reset 门槛（已收口）**：D2 说「同名实例覆盖包」，那么**实例层才是可写层**——Setup 对包层 `subagents/<name>/` 的第一次写入会先把整个定义复制到 `{work_dir}/subagents/<name>/` 并把注册表条目指过去（`setup_prompt_target_writable` / `materialize_instance_definition`），包升级不再把管理员编辑静默覆盖。Reset 只对 `origin == Instance` 且（chat 时）带 `.platform-default` 标记的 seed 生效，包自带的定义一律 `unsupported`。断言：`d18_child_prompt_reset_refuses_package_origin_and_writes_nothing`。
- **group `chat.md` 覆盖面临退役（已删）**：ADR-099 留下的「每个群一份 `chat.md`」自 §9 起**没有任何消费方**（Runtime 不读、唯一入口的卡片已删）。按 §9.5「本轮兑现 = 删除」，user 服务的 seed / GET / PUT / DELETE 路由、gateway 投递的 `chat_prompt` 字段、桌面端编辑器里的 `__chat_group__` 哨兵面，连同 `acowork_core::chat_prompt` 里整套 ADR-099 router kernel（`CHAT_ROUTER_BASE_PROMPT` / scenario / `# Safety` tail applier / `default_chat_prompt`）一起删除，只留 `render_prompt` / `AGENT_NAME_PLACEHOLDER` / `DEFAULT_CHAT_AGENT_PROMPT`。要 per-group 覆盖时按 D22 的会话键重新设计，不要再从旧面复活。
- **chat 用量重新进账（已补）**：`chat_router/` 删除后 `record_chat_llm_usage` 零调用点，chat 的 token 不再进 `chat_token_usage`。现在 `AgentCore` 持 `chat_usage`（late-bind，`share_provider_plane_from` 复制到子宿主），chat 宿主轮在 `TurnSurface.in_chat` 时按 `conv.chat_session_id()` 把自己每次模型调用记进同一个漏斗。`chat_kind` 留空：chat 宿主轮不带这个事实，且该列无消费方（D22 的会话键已表达 private/group）。
- **chat 面实时信号（已换源，门铃已退役）**：D3 的零写让「一轮跑完」不产生 chat 行，气泡只能等 15 s 兜底；而 §9 之后 chat agent 每轮结束**都会**往群日志写行（R2）。信号源就用这条已有的流：chat 行到达 → 只重读该 chat 已挂载且仍可变的块（桌面 `chatBlockStore.noteChatRows`，由 `chatSessionStore.refresh` 调用；移动端同名函数，由 `chatSessionStore.refresh` 调用）。`round_state` 门铃的**唯一**剩余价值（轮次停在卡片上）随 R1 #4 一并消失：chat 委托出的 execute 轮 `has_human = Some(false)`、`ask_user_question` 被隐藏，没有东西能让它停住。因此门铃与 `PENDING_POLL_MS` 轮询已删：runtime 的 `ChunkEvent::RoundState` / `publish_round_state` / MQTT 发布、proto 字段 34（`reserved 34` 占位）、Tauri 桥分支、桌面 `chatStore` 的 case 与 `noteRoundState`、移动端 `ROUND_STATE_TOPIC` 订阅与 `decodeRoundSignal`，以及只为「门铃先于读落地」而存在的 `ConversationSession::flush_now` / `WriterCommand::SyncBarrier`。轮次侧表的写入（`note_round_state`）保留——那是投影本身，不是通知。
- **D28**：脚本已写（临时目录，不入库），`--dry-run` / 幂等 / 按类丢弃计数 / 源整目录快照备份 / `--rollback`（按写入清单只删自己写过的目标文件）。**2026-12-27 在网关机数据的副本上演练通过**：102 个 chat session → 11 个对话方（6 个写出、5 个空群无正文）、幂等重跑全部 `skip (already migrated)`、`--rollback` 6/6 删净且不碰 seed 行、被手改过字节的 jsonl 拒删，源目录 742 文件逐字节未动。真数据尚未跑。**迁移只搬正文**：附件（`files/` 下的图片 + 缩略图 + sidecar）与 `meta`（`message_id` / `task_id` / `in_reply_to` / `mentions` 等）不进新会话——真数据上 273 条保留行**全部**带 `meta`，其中 `task_id` 77 条，是对话与 PM 任务 / 执行产物的追溯链；源目录只读保留，回查靠 manifest 的 `source_sessions`。**回滚要趁早**：迁移之后只要该会话又有新消息，runtime 会往同一个 jsonl 追加行 → 字节变化 → `--rollback` 拒删，需显式 `--force`。
- **仍未验**：D13 R7 的完整宿主 ΔRSS、§9.8 #27 后半的 chat 面实机渲染。



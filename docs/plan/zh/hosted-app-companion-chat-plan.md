# 托管应用里的 Bot 协作计划（宿主旁挂面板 + 共编契约改写）

> 版本：v1.0 | 日期：2027-01-02
>
> 关联：[ADR-116](../../adr/zh/ADR-116-hosted-application-framework.md)（托管应用框架）、[ADR-121](../../adr/zh/ADR-121-hosted-app-dual-canvas.md)（双画布）、[ADR-135 §9](../../adr/zh/ADR-135-subagent-in-package-orchestration.md)（chat / execute 归一化）、[ADR-109](../../adr/zh/ADR-109-session-tool-narrowing.md)（per-session 工具收窄）、[设计 20](../../design/zh/20-doc-online-document.md)（doc 审核流）
>
> **本计划只做设计与排期，不动代码，不动 ADR 正文，不动 `app.toml`。** 每条判断带 file:line；结论先行，分歧留白。

---

## 0. 一句话结论

「app 里有个 Bot」的正确翻译：**宿主在 `AppFrame` 旁挂一个平台通用 chat 面板**，绑定 app manifest 声明的推荐 agent，按会话打通该 app 的 MCP，用 `app_get_context` + `if_version` CAS 保证单一真相与可撤销，破坏性写走 doc 的 PR 式审核闸门。共编的同意代理条件要从「**面板放哪**」改成「**显式声明 + 可见连接态 + 写闸门**」，因此必须修订 ADR-121 D7 与红线 1 / 红线 7。

---

## 1. 现状：三条边只缺一条

| 边 | 状态 | 证据 |
|---|---|---|
| App → Agent（工具面） | **已通** | `[mcp] auto_inject=true` → `catalog_apps()` → `acowork/global/mcps`（[app.rs:705](../../../core/acowork-core/src/app.rs#L705)、[global_resources_builders.rs:388-405](../../../core/acowork-gateway/src/adapter/mqtt/global_resources_builders.rs#L388)）；agent 连的是 Gateway 的 `{mcp.gateway_path}`，不是 app 端口（[app.rs:202](../../../core/acowork-core/src/app.rs#L202)「Agents always connect through the Gateway, never to the app port」）；`X-MCP-Actor = {instance_id}`（[global_resources_builders.rs:70](../../../core/acowork-gateway/src/adapter/mqtt/global_resources_builders.rs#L70)，ADR-073） |
| Agent → App（事件面） | **只有脚手架** | `/api/platform/notify` 仅写一行 tracing 并回 `accepted`，注释写明「a platform-side hint, never a command」（[platform.rs:186](../../../core/acowork-gateway/src/adapter/app/platform.rs#L186)）；`/api/platform/events` 只发 15s 心跳（[platform.rs:193](../../../core/acowork-gateway/src/adapter/app/platform.rs#L193)「richer event fan-out can layer on later」） |
| App UI → Agent（会话面） | **不存在** | 能力常量只有 6 个：`identity.read` / `context.read` / `agents.read` / `notify` / `secrets.read` / `events.subscribe`（[platform.rs:33-38](../../../core/acowork-gateway/src/adapter/app/platform.rs#L33)）；`agents()` 是 GET、只回 `instance_id/agent_id/name`（[platform.rs:149](../../../core/acowork-gateway/src/adapter/app/platform.rs#L149)）。且这条 API 由 **app 后端**持 internal service token 调用，webview 永远拿不到凭证（[platform.rs:10-11](../../../core/acowork-gateway/src/adapter/app/platform.rs#L10)） |

结论：工作量 = **一个能力 + 一个 UI 归属 + 一条会话语义**，不是新子系统。

---

## 2. 约束（红线，不可绕）

| 来源 | 条款 |
|---|---|
| ADR-116 §1.2 | #1 应用是应用不是插件，禁止往宿主 UI 注入菜单/命令/状态栏（[:28](../../adr/zh/ADR-116-hosted-application-framework.md#L28)）；#7 Desktop 只出 iframe 容器 + postMessage 窄桥（[:34](../../adr/zh/ADR-116-hosted-application-framework.md#L34)）；#10 平台接口按 `permissions.platform` 默认拒绝（[:37](../../adr/zh/ADR-116-hosted-application-framework.md#L37)） |
| ADR-116 §1.3 | 平台不提供改写平台状态的宿主 API（[:45](../../adr/zh/ADR-116-hosted-application-framework.md#L45)） |
| ADR-121 §1.2 | D7 共编仅当应用**自己的 UI** 内嵌聊天/Agent 时才允许 MCP attach 用户画布，**平台聊天默认不提供共编**（[:36](../../adr/zh/ADR-121-hosted-app-dual-canvas.md#L36)）；D8 library vs visual 区分的是预览通道（[:37](../../adr/zh/ADR-121-hosted-app-dual-canvas.md#L37)）；D10 禁止为接平台改上游引擎/UI 源码（[:39](../../adr/zh/ADR-121-hosted-app-dual-canvas.md#L39)）；D11 `auto_inject` 走 `catalog_apps()`（[:40](../../adr/zh/ADR-121-hosted-app-dual-canvas.md#L40)） |
| ADR-121 §1.3 | 红线 1 MCP 默认不 attach 用户 webview（[:45](../../adr/zh/ADR-121-hosted-app-dual-canvas.md#L45)）；红线 2 Agent 的稿是工作区文件（[:46](../../adr/zh/ADR-121-hosted-app-dual-canvas.md#L46)）；**红线 7 共编是应用内功能，不是平台聊天默认**（[:51](../../adr/zh/ADR-121-hosted-app-dual-canvas.md#L51)） |
| ADR-135 §9 | D19 chat 面 **禁止面** = 内置写与执行类；固定面 = `intent_send` / `chat_history_read` / 只读 memory recall / GET-only `http_request`；可编辑面含**只读 MCP server 列表，不继承 execute 的 MCP 清单**（[:259](../../adr/zh/ADR-135-subagent-in-package-orchestration.md#L259)） |

**本场最大分歧的根源**：D7 把「聊天在应用自己的 UI 里」当成**用户同意的代理条件**。所以「面板放哪」不是布局问题，是**共编合法性的开关**。只改 D7 而留着红线 7，会留下一条自相矛盾的不变量——两者同源，必须一并修订。

---

## 3. 真相源必须按 D8 拆两类（本场定案）

| 类别 | 权威 | 冲突源 | `dirty` 能否当门 | 证据 |
|---|---|---|---|---|
| `visual`（FigCraft 类，canvas = 工作区文件） | **工作区文件**（ADR-121 红线 2）；host 能 echo | 无——同一份文件 | **能，且零新增协议** | `dirty` 上行已接（[AppFrame.tsx:53-54](../../../apps/acowork-desktop/src/components/apps/AppFrame.tsx#L53)、[:389-391](../../../apps/acowork-desktop/src/components/apps/AppFrame.tsx#L389)），语义是「quit/replace 该不该问」（[hostedAppDocumentStore.ts:40](../../../apps/acowork-desktop/src/stores/hostedAppDocumentStore.ts#L40)，无 dirty API 时保守为「问」） |
| `library`（DOC / PM 类） | 服务 DB + version | webview 的未保存编辑 | **不能**——webview 的 dirty 与库的 version 是两个事实 | [editorStore.ts:8-9](../../../apps/acowork-desktop/src/stores/doc/editorStore.ts#L8)：保存带 `base_version`，409 `version_conflict` 才置 `conflict=true`，即**惰性检测** |

明确否掉两个答案：**不接受「app 内存态为唯一权威」**（违红线 2）；**不接受「bot 和 app 各存一份再同步」**（两份真相）。

---

## 4. 桥通道核查结果

- **下行已存在**：[AppFrame.tsx:278-280](../../../apps/acowork-desktop/src/components/apps/AppFrame.tsx#L278) 注释写明 follow-up `openFile`（MCP autosave / disk echo）**就地刷新画布**，不再盖 "Opening …"；带双去重 `sameBytes`（`lastSaved` / `acked`，[:266-267](../../../apps/acowork-desktop/src/components/apps/AppFrame.tsx#L266)）与 bridge v2 的 ack + 重试（`armDelivery`，[:238](../../../apps/acowork-desktop/src/components/apps/AppFrame.tsx#L238)、[:285](../../../apps/acowork-desktop/src/components/apps/AppFrame.tsx#L285)）。所以「bot 改完人永远看到旧画面」的前提**不成立**；真实缺陷是 library 类只在 409 时才发现（§3）。
- **上行缺失**：桥的 app→host 消息只有 `hello/ready`、`openRequest`、`opened`、`openFailed`、`error`、`notify`、`openUrl`、`dirty`、`saveFile`（[AppFrame.tsx:335-392](../../../apps/acowork-desktop/src/components/apps/AppFrame.tsx#L335)），**没有 selection / cursor / page**。这是唯一必须新增的桥消息，形状复用现有 `dirty` 上行路。
- **红线的约束**：`run_craft_bridge_redline` 双向对齐模板与宿主（[dev/ci.sh:1986](../../../dev/ci.sh#L1986)）。方向不对称是**有意的**——宿主处理而 Craft 模板不发的通道是「能力」不是缺陷（[ADR-116 §3.4](../../adr/zh/ADR-116-hosted-application-framework.md#L132)），所以新增上行只改 `AppFrame.tsx` 一侧即不触发红线；但六个 Craft 适配器要真的发这条消息，必须先进模板 `dev/craft-bridge/hosted-bridge.js`。

---

## 5. 设计定案

| # | 决策 | 依据 |
|---|---|---|
| 1 | **面板归属**：宿主在 `AppFrame` 旁挂平台通用 chat surface；共编权限改为显式契约（app 声明 + 可见连接态 + 写闸门），**需修订 ADR-121 D7 + 红线 1 + 红线 7**（zh 与 en 同笔） | §2；ADR-121 D7 今天的代理条件是「位置」而非「同意」 |
| 2 | **会话**：chat 面作唯一入口，由 **chat agent 用 `intent_send` 委托给自己的 execute**（async 回执，白名单 = 本 bot 的 execute）；不新建 agent 类型、不给 app 开第三条 session 创建路径 | 人的 chat turn 就是 chat agent 自己 session 上的普通 turn（[inbound_dispatch.rs:752-757](../../../core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs#L752)）；D20/D21 R4（[ADR-135:260-261](../../adr/zh/ADR-135-subagent-in-package-orchestration.md#L260)）与 `ChatExecuteLink`（[intent_send.rs:70-75](../../../core/acowork-runtime/src/middleware/domain/tools/builtin/intent_send.rs#L70)）；D27 已退役人工 `@ 执行会话`（[:267](../../adr/zh/ADR-135-subagent-in-package-orchestration.md#L267)） |
| 3 | **上下文三通道，没有一条每轮注入**：`app_get_context` 工具（易变，按需取，回 `{doc, rev, page, selection, object ids}`）／manifest `[agent].addendum` 稳定段／用户点「引用」写 `context_refs` | 易变内容进固定前缀会让 prompt cache 每轮 miss（ADR-060）；`app_get_context` 今天**不存在**（全仓无此符号） |
| 4 | **写安全**：显式 `if_version` CAS（doc_write 已支持）+ visual 用 `dirty` 门控 + DOC 补**服务端**版本推送 + 破坏性写走审核闸门 | `if_version` 缺省即 last-writer-wins（[tools.rs:849-855](../../../core/acowork-doc/src/mcp/tools.rs#L849)），必须显式传；闸门 = `gate_write`（[tools.rs:865](../../../core/acowork-doc/src/mcp/tools.rs#L865) → `pending_review` [:923](../../../core/acowork-doc/src/mcp/tools.rs#L923)），契约见 [设计 20 §5](../../design/zh/20-doc-online-document.md)（Q4，PR 式审核流） |
| 5 | **记账接现有 chat usage 口径，不另开** | chat 宿主 turn 已把自身 model call 记进 per-chat ledger（[loop_context.rs:1953-1974](../../../core/acowork-runtime/src/middleware/domain/agent/loop_context.rs#L1953)） |
| 6 | **跨接**（存 DOC / 发 agent / 建 PM 任务）列 P2，但它是「app 不再是孤岛」的真正判据 | — |

---

## 6. 命名与落点纠正（重要，防止实现走偏）

- **`chat_kinds` 不得复用**。它是 **Chat transcript 的行类型**（[intent.rs:251](../../../core/acowork-core/src/intent.rs#L251)），注释写死「Exactly four kinds may exist」（[:245-246](../../../core/acowork-core/src/intent.rs#L245)），并警告拼写跨三个 crate、写错即「一行静默不再渲染」（[:246-249](../../../core/acowork-core/src/intent.rs#L246)）。把「会话来自哪个界面」塞进去是范畴错误。
- **正确落点 (a)**：conversation-id 命名空间照 `TASK_CONVERSATION_PREFIX` + `task_conversation_id()` + `is_task_conversation()` 三件套范式（[intent.rs:191](../../../core/acowork-core/src/intent.rs#L191)、[:201](../../../core/acowork-core/src/intent.rs#L201)、[:206](../../../core/acowork-core/src/intent.rs#L206)）新增 `chat:app:{app_id}:{doc}` 的 builder + test，**禁止 feature 代码里裸 `starts_with`**（[:19](../../../core/acowork-core/src/intent.rs#L19) 已是既有约定）。
  ⚠️ 先看清：`chat:{surface}:{peer}` **已经存在且是裸 format**（[inbound_dispatch.rs:820](../../../core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs#L820)，surface ∈ `private|group`）。提议的名字正好是同一家族（surface=`app`），所以要么先把这一家族收进三件套、要么换前缀；否则任何按 `:` 切分的旧解析会把它读成 `(app, doc)` 而不是 `(app_id, doc)`。另注：`chat:` 键不经过 `intent_lookup` 映射（[session_manager.rs:679-680](../../../core/acowork-runtime/src/middleware/domain/agent/session/session_manager.rs#L679) 注释），与 `task:` 同名不同法。
- **正确落点 (b)**：渠道语义放 `TurnOrigin`（[intent.rs:23](../../../core/acowork-core/src/intent.rs#L23)，现有 `Chat / PmTask / AgentRequest / AgentResponse`）+ `policy()` 表（[:132](../../../core/acowork-core/src/intent.rs#L132)）的新变体。
- **`AppManifest` 没有 agent 段**：字段实为 id / version / name / description / icon / builtin / process / mcp / ui / activation / permissions / package（[app.rs:305-325](../../../core/acowork-core/src/app.rs#L305)）。`[agent].recommended` 与 `[agent].prompt.addendum` 属**新增声明面**。
- **`activation.events` 今天只是声明**：`AppActivationSpec` 注释「Informational in the first release」（[app.rs:255-257](../../../core/acowork-core/src/app.rs#L255)），`onStartup` / `onNavigate` 仅见于样例 manifest（[:87](../../../core/acowork-core/src/app.rs#L87)）。要加触发事件，得先决定激活是否从信息性变成执行性——这是独立决策，不跟着本计划走。

---

## 7. 明确不做（4 条）

1. **每个 app 一个「AppBot」包**——N app × M 用户 = agent 碎片，prompt / skills / 权限 / 配额全分裂。app 只应拥有 MCP、提示词附加段、上下文工具、挂载点。
2. **把文档全文塞进 prompt**——token 爆，且拿到的是会过期的副本 = 两份真相。
3. **app 自己实现聊天框或自己接 LLM**——绕过认证、配额、用量记账。
4. **给所有 agent 默认打开所有 app 的 MCP**——工具面膨胀，违背 ADR-109 的收窄方向（会话层只能拿掉、不能加回，[session_meta.rs:368](../../../core/acowork-core/src/session_meta.rs#L368)）。

---

## 8. P0 最小刀（5 项，不含 ADR 修订之外的新架构）

| # | 内容 | 前置检查 |
|---|---|---|
| 1 | 桥新增 `context` 上行（复用 `dirty` 形状）+ app MCP 侧 `app_get_context` | 六个 Craft 适配器要发这条消息 → 先进 `dev/craft-bridge/hosted-bridge.js` 模板 |
| 2 | `chat:app:{app_id}:{doc}` conversation-id builder 三件套 + `TurnOrigin` 新变体 | 见 §6 ⚠️：`chat:{surface}:{peer}` 家族先收编 |
| 3 | `AppFrame` 旁挂面板，绑 `[agent].recommended`，按会话打通该 app 的 MCP | **今天做不到，见 §9(a)**——会话层只能收窄 |
| 4 | 写路径显式带 `if_version`；visual 用 `dirty` 门控；DOC 加服务端版本推送 | doc 服务无 SSE（`core/acowork-doc/src` 无 event-stream），推送是新建通道 |
| 5 | ADR-121 D7 / 红线 1 / 红线 7 修订草案（zh + en 同笔） | 红线 7 与 D7 同源，改一留一即自相矛盾 |

P1 = app manifest 的 `[agent]` 声明面 + 面板内 agent 切换；P2 = 跨接（§5 #6）。

---

## 9. 前置项（阻塞，且不在本仓库内能独立完成）

**(a) 前提 0 —— chat 面的 app MCP 通路（不是「没有 MCP」，是「不进 catalog」）**

chat 面**今天有** MCP 面：`chat_drops_mcp_tool`（[mcp_manager.rs:157](../../../core/acowork-runtime/src/middleware/domain/tools/mcp_manager.rs#L157)）在装配入口只丢「自称会写」的工具（`readOnlyHint: false`，[protocol.rs:105](../../../core/acowork-mcp/src/protocol.rs#L105)）与 `memory_*` 写侧。真实缺口是两条：

| 缺口 | 证据 |
|---|---|
| chat agent 的 MCP **catalog 起点为空**，不继承 execute 的清单，只会 seed 官方 memory | [subagent_host.rs:2798-2807](../../../core/acowork-runtime/src/middleware/domain/package/subagent_host.rs#L2798)（注释 + `seed_catalog = if role == Chat { Vec::new() }`）、[:2863-2864](../../../core/acowork-runtime/src/middleware/domain/package/subagent_host.rs#L2863)（`seed_chat_memory_defaults`）。app MCP 的落点是 Gateway 全局 `acowork/global/mcps` → 到不了 chat agent |
| **会话层只能收窄、不能加**，所以「按会话 enable 该 app 的 MCP」在既有两层模型下无法实现 | [session_meta.rs:368](../../../core/acowork-core/src/session_meta.rs#L368)「The session layer can only ever *remove* tools, never add them back」，理由是 MCP wrapper 在 agent 连接期物化 |

所以要 P0-3 成立，必须先二选一：**(i)** 给 chat agent 层加「按 conversation 激活一个 app server」的槽位（新机制），或 **(ii)** 放宽 D19（让 chat 面拿到 app 的写工具，再把写安全全压在 §5 #4 的闸门上）。这是本计划唯一需要新架构决策的地方，建议独立成项。

**(b) app 开发者契约**：要求 app 的 MCP server 与其 UI **共享同一份进程内状态**，并声明哪些工具是破坏性的（`readOnlyHint` 不只是给 chat 面过滤，也是写闸门的输入）。内置 app 可直接实现；第三方 app 属对外 SDK 契约，需进 app 开发文档，**本场无法定完，标为外部依赖**。

---

## 10. 保留的分歧（不写成已解决）

1. **入口形态**：一派主张直接开 execute session、对用户伪装成「app 助手」（理由：有完整工具集才能驱动 app）；定案采 chat 入口 + `intent_send` 委托（理由：不新增 session 创建路径）。**分歧未消除，是规则优先级压过的**——而且承压点正是 §9(a)：chat 面的工具面天生是窄的（D19），其诉求目前**没有被满足**，只看 §9(a) 选 (i) 还是 (ii)。
2. **真相源**：主张「单一答案」vs 按 D8 拆两类；采后者（§3）。
3. **「宿主注入的面板算不算应用自己的 UI」**：必须写进 ADR，不能留白——否则共编的门开着，却没人知道谁能进。
4. **activate 语义**：`activation.events` 是否要加「面板打开」类触发事件，取决于激活从信息性变执行性（§6 末）。

---

## 11. 核查记录

逐条核实了讨论给出的全部 file:line。**9 处需要修正**，其中 1 处是判断被代码推翻：

| # | 原判断 | 核实结果 |
|---|---|---|
| C1 | §9(a)「chat-face 今天的工具面不含 MCP」 | ❌ **被推翻**。chat 面有 MCP 面（[mcp_manager.rs:157](../../../core/acowork-runtime/src/middleware/domain/tools/mcp_manager.rs#L157) + ADR-135 D19）。真实缺口是「catalog 起点为空 + 不继承 Gateway 全局目录」与「会话层只能收窄」（§9a 新表述） |
| C2 | §5 #2「由 router 升级成 execute session」、§2 引「只有 chat session 或 intent_send 能创建 execute session」 | ❌ router 已退役。ADR-135 §9（[:234](../../adr/zh/ADR-135-subagent-in-package-orchestration.md#L234)）删除 `chat_router/` 无状态 turn，人的 chat turn 是 chat agent 自己 session 上的普通 turn（[inbound_dispatch.rs:752-757](../../../core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs#L752)）；唯一委托路径是 `intent_send`（D20/D21 R4）。design 27 决策 29（[:265](../../design/zh/27-intent-messaging-and-group-chat.md#L265)）是旧表述。**结论不变，依据换成活的** |
| C3 | §5 #4「破坏性写走 ADR-076 审批闸门」 | ❌ 闸门是 doc 的 `gate_write`（[tools.rs:865](../../../core/acowork-doc/src/mcp/tools.rs#L865) → `pending_review`），契约在设计 20 §5 / Q4。ADR-076 是《多用户账号系统》，状态草案且实现形态已被 ADR-084 取代 |
| C4 | §3「library 类只在保存 409 时才发现」 | ⚠️ 部分修正：`applyMergedUpdate`（[editorStore.ts:470](../../../apps/acowork-desktop/src/stores/doc/editorStore.ts#L470)）已存在，本机 approve 后会把合并结果推给编辑器（[ReviewQueue.tsx:85-87](../../../apps/acowork-desktop/src/views/doc/ReviewQueue.tsx#L85)，dirty 时置 `conflict=true`）。缺的是**服务端推送**：doc 服务无 SSE/事件通道，他人或他窗口的写入仍只在 409 时暴露 |
| C5 | §1「Agent→App 事件面**半通**」 | ⚠️ 偏乐观。`notify` 只写日志（[platform.rs:186](../../../core/acowork-gateway/src/adapter/app/platform.rs#L186)），`events` 只发心跳（[:193](../../../core/acowork-gateway/src/adapter/app/platform.rs#L193)）。准确说法：**脚手架通了，没有事件** |
| C6 | §6「activation.events（现有 onStartup/onNavigate）是否要加触发事件」 | ⚠️ 补一条前提：它今天**只是声明**（[app.rs:255-257](../../../core/acowork-core/src/app.rs#L255)「Informational in the first release」），不是执行性触发器。加事件之前要先决定激活要不要变成真的 |
| C7 | §6 提议 `chat:app:{app_id}:{doc}` | ⚠️ 补一条碰撞风险：`chat:{surface}:{peer}` 已存在且是裸 format（[inbound_dispatch.rs:820](../../../core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs#L820)）。同名家族 + 段数不同，必须先收编成三件套或换前缀 |
| C8 | §2 只列 ADR-121「D7 / 红线 1」待修订 | ⚠️ 漏一条同源条款：**红线 7**「共编是应用内功能，不是平台聊天默认」（[:51](../../adr/zh/ADR-121-hosted-app-dual-canvas.md#L51)）。只改 D7 会留下自相矛盾的不变量 |
| C9 | 行号 / 小项 | ①`AppFrame.tsx:53` 是**注释**，字段在 :54，`onDirtyChange` 的「left-nav 用它守 quit/replace」注释在 :110-111；②ADR-116 #10 写平台接口 4 个，代码有 6 个（多 `secrets.read` / `events.subscribe`，[platform.rs:33-38](../../../core/acowork-gateway/src/adapter/app/platform.rs#L33)）；③`if_version` 是**可选**参数，缺省 `base_version = meta.version` 即 last-writer-wins（[tools.rs:849-855](../../../core/acowork-doc/src/mcp/tools.rs#L849)），CAS 只在调用方显式传值时生效 |

**核实无误（未修正）**：`platform.rs:33-38` 六个能力常量与顺序、`agents()` 在 :149 且只回三字段、平台路由 :39-47；ADR-116 #1/:28 #7/:34 #10/:37；ADR-121 D7/:36 D8/:37 D10/:39 D11/:40 红线 1/:45 红线 2/:46；`AppFrame.tsx:278-280` follow-up 注释、:266-267 双去重、:238/:285 `armDelivery`；`editorStore.ts:8-9` 惰性 409；`intent.rs:251` `chat_kinds` + 「Exactly four kinds」注释、:191/:201/:206 三件套、:23 `TurnOrigin` + :132 `policy()`；`app.rs:305-325` `AppManifest` 字段表（确无 agent 段）；`chat_usage` 口径仍活（[loop_context.rs:1953-1974](../../../core/acowork-runtime/src/middleware/domain/agent/loop_context.rs#L1953)）；`app_get_context` 全仓不存在（确为新增）。

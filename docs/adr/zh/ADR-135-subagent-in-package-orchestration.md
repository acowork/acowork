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
- 设计 27（Intent = 消息机制，**不是**任务状态机）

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
| D2 | 存放位置 | `{package_dir}/subagents/<name>/`（**包内**），不进 `{work_dir}`。理由：包内容是可验签交付物、随升级整体替换；`{work_dir}` 是实例可写层——ADR-124 §1.3 不变量 8 已为 skill 拒绝过未签名增量加入 → `skills/` 安装期校验只看包层。目录名 `<name>` 即寻址名（`[a-z0-9_-]{1,32}`，大小写归一，重名 → 装载拒绝） |
| D3 | 身份 | 子 agent **没有** `instance_id`：不注册 Gateway / Node，不出现在 `/api/agents`，不占 MQTT 身份，无 HTTP 端口，`triggers` 被忽略。唯一寻址 = `subagent:<name>`，仅在父进程内有效。ADR-073 三层身份**不扩张** |
| D4 | 运行时单位 | 不是「核心数组里多一个结构体」，而是 **子 agent 宿主**：`AgentCore` + 自己的会话空间 + 自己的 `work_dir`。宿主是**进程内、无传输面**的租户：有 core / 会话 / 工具 / 循环，**没有** HTTP router、MQTT client、chat router、workspace watcher |
| D5 | 生命周期 | 启动期只解析 `subagents/*/manifest.toml` 得能力注册表（**不**建 core、不建 provider 栈、不连 MCP）；首次派活才建宿主；空闲超时回收（沿用现有 `idle_timeout_secs` 语义） |
| D6 | 嵌套深度 | **固定 1**。宿主注入 `depth = 1`，其 `intent_send` 拒绝 `subagent:` 目标；装载时忽略子目录里的 `subagents/`（不是错误） |
| D7 | 通信 | **一个工具、两种传输**：主 agent 只见 `intent_send`，参数形状不变（`target` / `action` / `params` / `attachments` / `session_config` / `conversation_id`）。`target` 以 `subagent:` 开头 → 进程内路由；其余 → 今天的 Gateway 路径不变。入站复用 `deliver_intent_turn`（`core/acowork-runtime/src/middleware/domain/dispatch/inbound_dispatch.rs:1200`），不新写一份派发 |
| D8 | 同步性 | 进程内**同步**：工具调用等子 agent 本轮结束，返回其最后一条答复作为 tool result（超时默认 600s、硬上限、超时 = 明确 failed，不是空结果）。Gateway 路径保持「投递确认 ≠ 回复」。工具结果须标 `delivery: in-process \| gateway`，让主模型分得清 |
| D9 | 权限 | 子 agent 有效权限 = 子 manifest ∩ 父 manifest（filesystem / network / shell / intent 各自取交集），进程内重做与 `gate.rs:43` 同款检查。子 agent 默认 `work_dir` = `{work_dir}/subagents/<name>/`，除非派活时显式请求共享工作区 |
| D10 | 能力注册 | 启动时把各子 agent 的 `manifest.capabilities`（`core/acowork-core/src/manifest.rs:1330`：`description` / `skills` / `input_schema` / `output_schema`）投影进主 agent 系统提示的一段「可用子 agent」清单，并写入 `intent_send` 的工具描述。**派发前**用 `input_schema` 校验 `params` —— 补上今天缺的一环（`manifest.capabilities` 目前只被解析与自校验，运行期没有消费者）。未声明 capabilities 的子 agent 仍可寻址，但标注 `capabilities: []` |
| D11 | UI 合并 | 「把 N 个 Bot 合成一个」是 Desktop 的**构建期**动作：产出**包**（`subagents/` + 主 manifest），签名与发布走既有 `dev/common/build-agent.sh`。运行态不新增概念：合并结果就是一个普通 Bot |

**D10 的注入额度**：每个子 agent ≤ 20 条 capability；`description` 截断；总量超限时标 `truncated: true`（与 ADR-124 `find` 的限额精神一致）——不能让 5 个子 agent 撑爆 system prompt。

## 3. 不变量（MUST / MUST NOT）

1. 子 agent **MUST NOT** 注册任何 Gateway / Node registry，**MUST NOT** 拥有 `instance_id` 或 MQTT 身份。
2. 子 agent 定义 **MUST** 在签名包内；**MUST NOT** 从 `{work_dir}` 装载。
3. 父 **MUST NOT** 经由子 agent 获得超出自身 manifest 的权限（交集，D9）。
4. 深度 **MUST** 固定 1；子 agent 的 `intent_send` 对 `subagent:` 目标 **MUST** 结构化拒绝。
5. 子目录中的 `subagents/` **MUST** 被忽略。
6. 失败 **MUST** 显式：manifest 解析失败 → 该子 agent 不注册 + 启动日志 + 面板可见错误项（**MUST NOT** 静默跳过）；派发超时 → failed。
7. 子 agent 的密钥读取与出站网络 **MUST** 走父的同一条授权链（同一 vault、同一授权确认）。
8. 子 agent 会话 **MUST** 与父的会话空间分离（不进父 session 列表、不进父 chat session）。
9. 启动期 **MUST NOT** 为子 agent 建 provider 栈 / MCP 连接（D5 懒建）。

## 4. 拓扑

```mermaid
flowchart LR
  U["用户 / Chat"] --> P["主 agent（Runtime 进程，instance_id，HTTP/MQTT）"]
  P -->|"intent_send target=其他实例"| G["Gateway intent 路由（现状不变）"]
  P -->|"intent_send target=subagent:researcher"| R["进程内路由（复用 deliver_intent_turn）"]
  R --> S1["宿主 researcher（AgentCore + 会话 + work_dir）"]
  R --> S2["宿主 reviewer"]
  S1 -.->|"禁止：depth=1"| X["subagent:*"]
  PKG["{package_dir}/subagents/researcher/（manifest + prompts + skills + assets）"] --> S1
```

## 5. 契约与落点

| 面向 | 落点 | 说明 |
|---|---|---|
| 包格式 | `{package_dir}/subagents/<name>/` | 与 Bot 包同构；`dev/common/build-agent.sh` 原样打包（zip 已含子目录） |
| 装载 | `core/acowork-runtime/src/startup/agent_init.rs` | 启动期扫描 → 名字/解析校验 → 能力注册表；单条失败进错误清单 |
| core 构造 | `AgentCore::new`（`agent_core.rs`，`pub(crate)`） | 输入 = 子 manifest + 子 `work_dir` + 共享 provider/vault/catalog（父的） |
| 会话空间 | 新增 `SubagentHost { core, sessions, work_dir }` | **每个宿主持有自己的 `SessionManager` 实例**，不把 7924 行的单租户 `SessionManager` 改造成多租户 |
| 派发 | `middleware/domain/tools/builtin/intent_send.rs` | `subagent:` 前缀分流 → 构造 `IntentEnvelope` → `deliver_intent_turn` |
| 能力注入 | `middleware/domain/package/prompt_builder.rs` | 「可用子 agent」段与工具描述同源，避免两处真理 |
| 面板 | `GET /agents/{id}/subagents` | name / role / description / capabilities / `origin: package` / 装载错误 |
| 合并入口 | `apps/acowork-desktop`（CreateWizard 之后） | 只产包；不引入运行态新概念 |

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
| 子 agent 放 `{work_dir}/subagents/` | 未签名增量：升级/审计/复现都无解（ADR-124 §1.3 不变量 8 的同类问题） |
| 新造 `spawn_subagent` 专属工具 + 任务状态机 | 与设计 27「intent 不做任务状态机」直接矛盾；主 agent 要学两套心智模型 |
| 子 agent 也注册成实例走 Gateway | 需要扩张 3 处 registry（ADR-073 §2.2 的同一类问题）+ mailbox + 权限门，而为进程内父子并不需要跨机可达 |
| 把 `SessionManager` / HTTP server 改造成多租户 | 约 1.7 万行热路径重构，收益仅是端口/I/O 复用——而子 agent 本身没有传输面需要复用 |

## 7. 分期与回滚

- **P0（零生产改动）**：测一个空跑 Runtime 的常驻内存（定 D5 懒建的必要性）；`subagents/` 扫描 + manifest 解析的纯读实现。
- **P1**：包格式 + 装载 + 能力注册进主上下文（**只可见、不可派发**）。回滚 = 关开关。
- **P2**：进程内派发（同步 `intent_send`）+ 宿主懒建 + 权限交集 + 按宿主分桶。
- **P3**：`GET /agents/{id}/subagents` + Desktop 合并入口。
- **开关**：主 manifest `[subagents] enabled`（默认 **false**，灰度）。回滚 = 关开关：`subagents/` 被忽略，行为等同今天。
- **升级**：`subagents/` 随包整体替换（同 `skills/`）；`{work_dir}/subagents/<name>/` 下的实例数据保留（ADR-111 的 workspace 保留语义）。

**可证伪验收**：

1. 装载合并包后 `/api/agents` 无新增条目（D3）。
2. 主上下文出现「可用子 agent」段；一次 `intent_send(target="subagent:x")` 在**同一** tool call 内返回子答复（D7/D8）。
3. 子 agent 请求父无权限的路径 → 拒（D9）。
4. 子 agent 调 `intent_send(target="subagent:y")` → 拒（D6）。
5. 包升级后子 agent 定义被整体替换，`{work_dir}/subagents/x/` 的数据仍在（D2）。
6. 无 `subagents/` 的包，全量回归零变化。

## 8. 未定（P2 前必须有答案）

- **常驻内存实测值**（P0 出数，决定懒建与回收阈值）。
- **父 interrupt 与子轮次的关系**：建议父收到 interrupt 时向在跑的子宿主转发同一 interrupt 语义；需一版时序契约。
- **子 agent 会话的可见性**：建议只读 transcript 挂在父 session 之下，不单独出现在会话列表（P3 定）。

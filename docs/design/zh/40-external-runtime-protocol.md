# 40-external-runtime-protocol — 第三方 Agent 胶水协议与配置驱动接入

> **版本**: v0.1  
> **状态**: ✅ Wave 0–2 闭环 · Wave 3：W3.0–3.2b/c 完成（ship 门控 + P1 Beta + install/login UX）；W3.3：**opencode** verified，其余等登录/CLI · **实现（feat/ext-runtime）**: Profile Schema + 四 Transport；ARP-min；RuntimeBinding；lane/resume；权限；W2 model/MCP/compact/Relay；W3 ship + vendor-cli ensure/login；样例包 [`bots/dsh-external-bot`](../../../bots/dsh-external-bot/)。上市计划：[external-runtime-ship-plan.md](../../plan/zh/external-runtime-ship-plan.md)。   


> **英文对照**: [en/40-external-runtime-protocol.md](../en/40-external-runtime-protocol.md)  

> **范围**: `acowork-external-runtime`（独立进程）↔ 厂商 CLI；以及它向平台暴露的 **ARP 最小子集**  
> **参照**: Orca（`E:\projects\github\orca`）Structured Chat / ACP LaunchSpec+Dialect；内部调研 [docs/_internal/research/orca-third-party-agent-integration.md](../../_internal/research/orca-third-party-agent-integration.md)  
> **与 design 30 的关系**: [30](./30-runtime-protocol-and-pluggable-engine.md) 约束 **builtin**（`acowork-runtime` + EIP 全量）。本文定义 **external 轨**：先接进来、厂商登录、UI 可降级、**胶水层配置化**。两轨并存，约束不互相一刀切。  
> **一句话结论**: 扩展性落在 **Transport Driver（少、要重编）+ Engine Profile 配置（多、热更新）**；v0 协议面必须盖住 Orca 已结构化适配的全部种类，v1 再按引擎逐个验证与打磨。

---

## 1. 目标与非目标

### 1.1 目标

| ID | 目标 |
|---|---|
| **G1** | **先接进来**：用户已在使用的 Codex / Claude Code / Hermes / DSH / … 能在 ACowork 里起停、对话、停止 |
| **G2** | **胶水层可扩展**：新三方默认 = 新增/修改 Profile 配置；仅当出现**新线协议种类**时才改 `external-runtime` 并重编 |
| **G3** | **双轨清晰**：`acowork-runtime`（builtin）与 `acowork-external-runtime`（external）进程与契约分离 |
| **G4** | **账号归厂商**：不强制 Host 代持 API Key；登录在对方应用/CLI 完成 |
| **G5** | **体验可演进**：v0 最小控制 + 能力降级；v1+ 按 Profile 精细化（映射、权限、模型面板、hooks） |
| **G6** | **平台壳仍可用**：列表、生命周期、消息投影走 ARP **最小子集**，Gateway 零业务红线不变 |

### 1.2 非目标（v0）

- ❌ 与 builtin 功能齐平（完整 T1C 三件套语义、ParamDef、Host LLM 代理、跨引擎 resume）
- ❌ 把 ACP / Codex app-server / Claude SDK 提升为平台第二协议
- ❌ Gateway 内嵌 connector
- ❌ 每个引擎一套完整 Chat 产品（允许 **ui_profile + 降级表**，禁止无限分叉）
- ❌ 终端 PTY 一等公民（可后续加；v0 只做结构化 stdio 会话）

### 1.3 成功标准

| 阶段 | 标准 |
|---|---|
| **v0 协议冻结** | Schema 能表达 Orca Structured Chat 已覆盖的 **全部 transport 种类** + Profile 字段足以描述其 LaunchSpec 配置面；假引擎 + 配置加载 conformance 全绿 |
| **v1 验证** | 每个目标引擎：Profile 落地 → 能聊 → 能停 → 能力缺口仅表现为降级，不改 runtime 二进制（除非缺 driver） |

---

## 2. 双轨架构

```mermaid
flowchart TB
  subgraph plat [Platform]
    Desk[Desktop]
    GW[Gateway]
    Node[Node]
  end

  subgraph builtin [Track_Builtin]
    ART[acowork-runtime]
    EIP[EIP_full]
    Bot[.bot_package]
    ART --> EIP --> Bot
  end

  subgraph external [Track_External]
    XRT[acowork-external-runtime]
    Drivers[Transport_Drivers]
    Profile[Engine_Profile_config]
    CLI[Vendor_CLI]
    XRT --> Drivers
    XRT --> Profile
    Drivers --> CLI
  end

  Desk --> GW
  GW --> Node
  Node -->|spawn| ART
  Node -->|spawn| XRT
  ART -->|ARP_full| GW
  XRT -->|ARP_min| GW
```

| | Builtin（design 30） | External（本文） |
|---|---|---|
| 二进制 | `acowork-runtime` | `acowork-external-runtime` |
| 对内契约 | EIP（9 动作 / 7 事件 / Host 代理） | **EGP**（本文：Driver + Profile） |
| 对外契约 | ARP 全量 | **ARP-min**（§5） |
| 账号 | Host 代理 LLM | **vendor_login** |
| Desktop | 禁止 `engine_kind` 交互分支 | **允许** `ui_profile` / 能力降级表（受控） |
| 扩展 | 能力注册表 + schema | **Profile 配置为主** |

命名：

| 名称 | 含义 |
|---|---|
| **EGP** | External Glue Protocol — Driver API + Profile 配置语义（本文核心） |
| **ARP-min** | external-runtime 向平台暴露的 ARP 子集 |
| **Engine Profile** | 单个三方的配置包（`manifest.toml` + 可选 mapping） |
| **Transport Driver** | 一种线协议的内置实现（代码） |

> 避免使用 "Adapter" 作为对外名（与 ADR-040 Runtime Adapter 撞名，见 design 30 F14）。实现模块可用 `projection` / `driver`。

### 2.1 Runtime Binding（实例级；bot ≠ 引擎）

**结论**：`.bot` 只描述角色（prompts / skills / avatar / `agent_id`）。**哪条轨、哪个 Engine Profile** 是 **agent instance** 偏好，不焊进 `agent_id`。

| 层 | 内容 |
|---|---|
| Bot `.bot` | 角色身份；`package_kind` / 包内 `engines/` 仅作 **默认 binding** |
| `RuntimeBinding` | `{ track: builtin\|external, profile_id?: string }` |
| 持久化 | `{work_dir}/config/runtime_binding.json`（实例覆盖优先） |
| Engine Profiles | 平台侧 `acowork-external-runtime/engines/*` |

规则：

1. **builtin 与 external 对等**，均可作为绑定目标。  
2. Binding 挂在 **整 bot 进程**（非 per-session）。  
3. **禁止热切换**：有 in-flight turn → **409 Busy**；否则 stop → 写 binding → 按新 track spawn。  
4. External 仍支持 Host 多 session / 并发 turn；busy = 该实例任意进行中 turn。

实施笔记：[docs/plan/zh/runtime-binding.md](../../plan/zh/runtime-binding.md)。API：`GET/PUT /api/agents/{id}/runtime-binding`（Gateway 编排冷切换；Node 写文件并探 busy）。

---

## 3. 胶水层：Driver（稳）与 Profile（变）

### 3.1 扩展法则（硬约束）

| 变更类型 | 落点 | 是否重编 `external-runtime` |
|---|---|---|
| 新三方，线协议已支持 | 新增 `engines/<id>/` Profile | **否** |
| 微调 argv / env / 能力 / 事件映射 / 降级 | 改 Profile | **否** |
| 新线协议种类（第 N+1 种 wire） | 新增 Transport Driver | **是** |
| ARP-min / EGP 语义变更 | 协议版本 bump + 双端 | **是**（受 semver 约束） |

**默认路径必须是「只改配置」。** 若某次「接新引擎」不得不改 Rust，评审须回答：是否其实缺了一个可复用的 Driver 或 Profile 字段——优先补 Schema，而不是 if-else。

### 3.2 进程内结构

```text
acowork-external-runtime
├── ARP-min 端点（MQTT bootstrap + loopback HTTP 最小面）
├── ProfileLoader（读 engines/* ，热加载/安装目录监视）
├── SessionSupervisor（acquire / open / turn / cancel / dispose）
├── drivers/
│   ├── acp          # JSON-RPC NDJSON stdio（Orca 主路径）
│   ├── codex_app_server
│   ├── claude_stream_json
│   └── pi_rpc       # v0 预留，与 Orca 四种 Structured kind 对齐
└── projection/      # vendor 事件 → ARP-min 事件（表驱动 + Driver 钩子）
```

### 3.3 Engine Profile 布局（安装单元）

```text
engines/codex/
  manifest.toml          # 必选：身份、launch、transport、capabilities、auth、ui
  projection.toml        # 可选：事件/工具/权限字段映射（覆盖 Driver 默认）
  README.md              # 可选：人工说明（登录步骤）
```

Profile 可由：仓库内置、Hub/目录安装、用户数据目录覆盖（后者优先）。**不**打进每次业务逻辑的编译产物。

### 3.4 `manifest.toml` 草案（v0 Schema）

字段设计目标：**覆盖 Orca `AcpLaunchSpec` + Codex/Claude Structured definition 的配置面**（非其全部 TS 钩子；钩子能表驱动的进 `projection.toml`，不能的进 Driver 扩展点并记入「需代码」清单）。

```toml
# engines/hermes/manifest.toml — 示例（示意，非最终字面）

schema_version = 1
id = "hermes"
display_name = "Hermes"
transport = "acp"                    # acp | codex_app_server | claude_stream_json | pi_rpc

[launch]
command = "hermes"
args = ["acp"]
# 模板变量：{workspace} {full_access} {model} {profile_home}
version_args = ["acp"]               # 用于 --version 类探测；Hermes 避免裸 --version 触网
minimum_version = "0.23.0"
install_path_hints = [
  "{home}/.local/bin",
  "{hermes_home}/bin",
]

[env]
# 静态 env；禁止写入平台 MQTT/Gateway token
# HERMES_HOME 由 account 块注入

[account]
mode = "vendor_login"                # vendor_login | none
home_env = "HERMES_HOME"
default_home = "{home}/.hermes"
login_detect = ["hermes", "acp", "--check"]
login_hint_i18n = "external.hermes.login"

[permissions]
# 平台模式 → 引擎 mode；缺省由 Driver 默认
mode_map = { ask = "ask", accept_edits = "workspace_session", full_access = "session" }
full_access_answers_requests = true  # 宿主代答剩余 permission_request
enforcement = "host_mediated"        # host_mediated | provider

[capabilities]
# 布尔；未列出 = false。驱动 Desktop 降级，不是 engine_kind 分支丛林
turn_stream = true
tool_calls = true
cancel = true
model_list = true
reasoning = true
compaction = true
session_resume = false               # Hermes 0.23 Session History 限制 → 降级
ask_question = false
rewind = false
fork = false
usage = false

[model]
discovery = "session"                # initialize | session | command | none
# listing 细节由 Driver + projection 处理

[ui]
profile = "external_standard"        # external_standard | external_vendor_auth | …
show_model_picker = true
show_reasoning_picker = true
show_login_card = true

[platform]
# ARP-min 声明
arp_min_version = 1
engine_kind = "external.hermes"      # 仅展示/埋点/Profile 解析；交互逻辑走 capabilities + ui.profile
```

### 3.5 `projection.toml` 草案（表驱动映射）

```toml
schema_version = 1

# ACP session/update → ARP-min（Driver 已有默认；此处只写差异）
[[map.event]]
from = "agent_message_chunk"
to = "text_delta"

[[map.event]]
from = "tool_call"
to = "tool_call_begin"

[[map.permission]]
# 可选覆盖

[[map.tool_name]]
from = ".*"
# 规范化规则预留
```

**原则**：`ParamDef` 式开放字段可以进 Profile；**回调/组件/联动表达式禁止**进配置（避免配置变成第二套 GUI 程序）。Orca Dialect 中无法表驱动的部分（OpenCode SQLite 恢复、Hermes shared gateway 插件热更新等）记为 **Driver 可选扩展钩子** 或 **v1+ Profile 脚本沙箱（默认不做）**。

### 3.6 Transport Driver 最小 API（EGP 代码面）

每种 Driver 实现稳定 trait（示意）：

```text
TransportDriver {
  id() -> transport_id
  detect(profile, host) -> InstallState
  acquire(profile, session_req) -> ProcessHandle
  open(handle) -> VendorSession
  start_turn(session, input) -> stream<VendorEvent>
  cancel(session)
  set_option(session, key, value) -> Result   # 尽力；不支持 → 显式错误
  dispose(session)
}
```

`VendorEvent` 经 **Projection**（默认表 + Profile 覆盖）变为平台内部事件，再由 external-runtime 写成 ARP-min / JSONL。

---

## 4. Orca 覆盖矩阵 → v0 协议必须支持的面

### 4.1 Structured Chat 四种 kind（v0 Driver 集合）

Orca `StructuredAgentRuntimeCatalogEntry.kind`：

| Orca kind | Driver id | v0 | 代表引擎 |
|---|---|---|---|
| `acp` | `acp` | **必选** | Hermes、Cursor、DSH、OpenCode、Gemini、Grok、Goose、… |
| `codex` | `codex_app_server` | **必选** | Codex |
| `claude` | `claude_stream_json` | **必选** | Claude Code |
| `pi` | `pi_rpc` | **预留接口 + 空/桩** | Pi（验证可延后，Schema 与枚举占位） |

> v0 **冻结枚举与 Profile 字段**，不要求四个 Driver 全部生产可用；但 Schema/枚举不得在 v1 为 Pi 再破一次协议。

### 4.2 Orca ACP LaunchSpec 字段 → Profile 映射

| Orca `AcpLaunchSpec` | Profile | v0 |
|---|---|---|
| `agent` / command / args / env | `[launch]` + `[env]` | ✅ |
| `minimumVersions` / versionArgs | `minimum_version` / `version_args` | ✅ |
| `installDirectories` | `install_path_hints` | ✅ |
| `account` / home env | `[account]` | ✅ |
| `loginCommand` / auth | `login_detect` / `login_hint_i18n` | ✅ |
| `permissionModeConfig` | `[permissions]` | ✅ |
| `fullAccessAnswersRequests` | `full_access_answers_requests` | ✅ |
| `modelDiscovery` kind | `[model].discovery` | ✅ |
| `modelConfigFiles` | `[model].config_files`（可选监视） | ✅ |
| `compaction` | `capabilities.compaction` | ✅ |
| `transcriptImport` / `sessionHistory` | `capabilities.session_resume` + 后续 v1 | 🟡 能力位；实现 v1 |
| `sharedToolProcess` | `capabilities.shared_tool_process` + Driver 钩子 | 🟡 声明 v0；实现按引擎 v1 |
| `instructions` / workspace files | `[instructions]` 块（path 模板） | 🟡 |
| `dialect` TS 钩子 | `projection.toml` + 少数 Driver 钩子 | 🟡 表驱动优先 |
| `scrubEnvironment` | `[env].scrub_keys` | ✅ |
| `hostBackend` / managed runtime | 非目标（Orca 发行版捆绑）；ACowork 用 PATH/hints | ❌ v0 |

### 4.3 Orca Codex / Claude definition → Profile

| 能力（Orca） | Profile `capabilities.*` | 备注 |
|---|---|---|
| rewind / fork / compact | 同名布尔 | Desktop 降级 |
| mcpServers | `mcp` | Wave 2：`caps.mcp` 时注入 Host `config/mcp_servers.json` / active agent MCP → ACP `session/new\|resume` |
| contextUsage | `usage` | |
| imagePrompts | `image_prompts` | |
| steering | `steering` | |
| approvalEnforcement: provider | `permissions.enforcement = provider` | |
| accountHomeVariable | `account.home_env` | CODEX_HOME / CLAUDE_CONFIG_DIR |
| threadGoal | `thread_goal` | 默认 false |

### 4.4 Orca 已注册 Structured 引擎清单（Profile 目录规划）

**非 ACP（独立 Driver）**

| Profile id | transport | v1 验证优先级 |
|---|---|---|
| `codex` | `codex_app_server` | P0（体验深、账号在对方） |
| `claude` | `claude_stream_json` | P0 |
| `pi` | `pi_rpc` | P3 |

**ACP（同一 Driver，多 Profile）** — 与 Orca `ACP_LAUNCH_SPECS` 对齐：

| Profile id | v1 优先级 | 备注 |
|---|---|---|
| `dsh` | **P0** | 团队相关；`--profile acp` |
| `hermes` | **P0** | ACP 样板；shared gateway |
| `opencode` / `opencode2` | P1 | |
| `cursor` | P1 | 产品账号 |
| `gemini` | P1 | |
| `grok` | P1 | |
| `goose` | P2 | |
| `antigravity` | P2 | |
| `copilot` | P2 | |
| `kimi` / `kiro` / `kilo` / `mimo` | P2 | |
| `auggie` / `droid` / `cline` / `devin` | P2 | |
| `qwen_code` / `codebuddy` / `qoder_cn` / `omp` | P2 | |

**仅 TUI（Orca 无 Structured）**：Aider、Amp、Crush、… — **不进 v0 EGP**；不创建 Profile，避免伪承诺。

### 4.5 v0 必须落地的「协议能力」（相对实现）

| 项 | v0 要求 |
|---|---|
| Profile schema_version + 校验 | ✅ 实现 |
| 四 transport 枚举 | ✅ 枚举冻结；`acp` 可跑假/真；其余可桩但可加载 Profile |
| ARP-min 起停与一轮流 | ✅ |
| capabilities → Desktop 降级 | ✅ |
| vendor_login 卡片 | ✅ |
| CLI 缺失安装 / PATH 修复（`/vendor-cli/*`，落在 Runtime 宿主 Node） | ✅ |
| 登录引导：本机拉起 CLI / 远程复制命令 + 回检（G4 账号仍归厂商） | ✅ |
| 热加载 / 用户目录覆盖 Profile | ✅ |
| 全量 Orca 引擎生产可用 | ❌ 交给 v1 逐个验证 |

---

## 5. ARP-min（external → 平台）

external-runtime **仍是** Node 拉起的进程，走既有 enroll / status / http_endpoint 思路，但事件与 HTTP **瘦身**：

### 5.1 必选（接进来）

| 面 | 内容 |
|---|---|
| T0 | Bootstrap 子集：status / meta（含 `engine_kind`、`track=external`、capabilities）/ http_endpoint / LWT |
| 轮次 | 用户消息进；`chunk` / `tool_call` / `tool_result` / `done` / `error` / `stopped`（有则发） |
| 控制 | start/stop 实例；turn cancel（尽力） |

### 5.2 可选（有则声明）

| 面 | 内容 |
|---|---|
| model / reasoning 设置 | 仅当 `capabilities` 为 true；否则 UI 隐藏或只读展示厂商当前值 |
| permission / ask_question | 按 enforcement 模式 |
| resume / compact / rewind | 能力位 |

### 5.3 明确不要求（相对 design 30）

- Host `llm.*` 代理、引擎零密钥（external **允许**厂商登录态）
- ParamDef 必选面、三件套启动失败（改为：**缺失则降级**，不阻止启动）
- 禁止一切 Desktop 差异（改为：仅允许 `ui.profile` + capabilities，仍禁止随意 `if (id === "codex")` 新交互流程；新增交互必须进 ui_profile 注册表）

---

## 6. Desktop 降级与 ui_profile

| ui_profile | 行为 |
|---|---|
| `external_standard` | 通用 Chat：作曲框、流式区、工具行、停止；模型/reasoning 按 capabilities |
| `external_vendor_auth` | 标准 + 登录卡（检测失败时） |
| `external_provider_approval` | 审批文案表明「由引擎执行」 |

新增 `ui_profile` = 注册表 PR（类比 design 30 能力注册表），**不是**每个引擎一个 React 页面。引擎只选 profile id。

---

## 7. 分阶段

### 7.1 v0 — 协议与运行时骨架（不求接齐引擎）

1. 冻结 EGP Schema（本文 §3.4–3.5）与 ARP-min（§5）  
2. 实现 `acowork-external-runtime` + ProfileLoader + Projection  
3. Driver：`acp` 可用；`codex_app_server` / `claude_stream_json` / `pi_rpc` 接口 + 桩或最小 handshake  
4. 内置示例 Profile：`fake_acp`（conformance）+ 1 个真实 ACP（建议 `dsh` 或 `hermes`）证明「只加配置」  
5. Node：按实例 **RuntimeBinding** spawn（见 §2.1）；包内 `package_kind` / `engines/` 仅为默认  
6. Desktop：`external_standard` + `external_vendor_auth` + capabilities 门控；Setup 可选引擎并冷切换  

**退出判据**：假引擎 conformance；用**仅改 Profile** 的方式加载第二个 ACP id（可先指向同一假命令）而不重编。

### 7.2 v1 — 按优先级逐个验证

对每个引擎一张验证卡：

```text
引擎 id / transport / 登录方式
[ ] detect + version gate
[ ] acquire / open / 一轮 text
[ ] tool_call 投影
[ ] cancel
[ ] capabilities 与真实行为一致（谎报 = bug）
[ ] 未登录 UX
[ ] 零 runtime 重编（仅 Profile/projection）；若破例 → 记录是否应升 Driver
```

顺序建议：**fake → dsh 或 hermes → codex → claude → opencode → cursor → …**（§4.4）。

### 7.3 v1+ 精细化（体验）

在 **不破 Schema** 前提下加深：projection 映射、权限模式、模型列表、shared tool process、transcript import、MCP 桥等——全部优先 Profile / 可选 Driver 钩子。

---

## 8. 与 design 30 / 安全边界

| 议题 | 裁定 |
|---|---|
| design 30 REQ-01~04 | **仅绑定 builtin 轨**；external 轨以本文 G1–G6 为准 |
| Gateway connector | 仍 **否决**（F12） |
| 引擎持有 MQTT/Gateway token | 仍 **禁止**；厂商 API Key/登录态 **允许**留在厂商 home |
| 出网 | external 默认允许厂商 CLI 出网（否则 Codex/Claude 无法工作）；平台凭证仍不出网到引擎 |
| 选项 B（厂商自实现完整 ARP） | 仍非默认；external-runtime 是官方胶水 |

design 30 文首应交叉引用本文，避免评审时混轨。

---

## 9. 开放问题

| # | 问题 | 倾向 |
|---|---|---|
| Q1 | Profile 分发：打进 Desktop 资源 vs 独立 hub 包 | 先仓库内置 + 用户目录覆盖；hub 后置 |
| Q2 | `pi_rpc` v0 是否实现最小子集 | 枚举占位 + 桩；实现随 Pi 优先级 |
| Q3 | Codex/Claude 是否允许只读展示「当前模型」而不支持 set | 允许；capabilities.model_list=true 且 set_option 返回 unsupported |
| Q4 | 与 Intent/ACP 文档中的「ACP」一词冲突 | 平台对外称 ARP-min / EGP；厂商 ACP 仅作 transport id |
| Q5 | Windows 上 Claude/Codex 路径与 WSL | v1 验证卡单列；不进 v0 Schema 破改 |

---

## 10. 契约改动清单（供实现对照）

| 位置 | 改动 |
|---|---|
| 新 crate / bin `acowork-external-runtime` | EGP + ARP-min |
| 新目录 `engines/**` 或 `bots/external-engines/**` | Profile 包（配置，非 `.bot` 逻辑） |
| `acowork-node` spawn | 读实例 RuntimeBinding → 选 builtin/external 二进制 + `--profile` |
| Gateway `/runtime-binding` | GET/PUT；busy 拒绝；冷切换 stop→写→start |
| Desktop Setup | Runtime 选择器 + busy 文案 |
| Desktop | ui_profile 注册表 + 登录卡 + capabilities |
| `mqtt_payload` AgentMeta | `track` / `engine_kind` / capabilities（与 30 可共用字段，语义分轨） |
| design 30 | 文首增加「builtin-only；external 见 design 40」 |

---

## 11. 评审检查表

| 项 | 要求 |
|---|---|
| 扩展性 | 新 ACP 引擎能否 **零重编** 接入？ |
| Orca 覆盖 | §4.1 四种 kind 是否都在枚举内？§4.2 配置面是否可表达？ |
| 双轨 | 是否误把 REQ-02/D2 套到 external？ |
| 安全 | 平台 token 是否仍不下发？ |
| 演进 | v1 验证卡是否不依赖改 Schema？ |

---

## 12. 变更记录

| 版本 | 变更 |
|---|---|
| v0.1 | 首版：双轨、EGP（Driver+Profile）、ARP-min、Orca 覆盖矩阵、v0 冻结 / v1 逐引擎验证 |
| v0.2 | AgentMeta `track`/`engine_kind`/`ui_profile`/`capabilities_json`；CLI `detect`；英文对照 |
| v0.3 | Live 验证卡；四 Transport 实装；**RuntimeBinding**（实例级冷切换，bot ≠ 引擎） |

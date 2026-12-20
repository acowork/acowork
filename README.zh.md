<p align="center">
  <img src="assets/brand-mark.svg" alt="ACowork" width="303">
</p>

<h3 align="center">人与AI agents的协作平台</h3>

<p align="center">
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue.svg" alt="License" /></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/language-Rust-ff6600" alt="Language" /></a>
  <a href="./docs/design/zh/"><img src="https://img.shields.io/badge/docs-design-brightgreen" alt="Docs" /></a>
  <a href="./apps/acowork-desktop/"><img src="https://img.shields.io/badge/status-alpha-orange" alt="Status" /></a>
  <a href="https://discord.gg/4xGRnwvFQV"><img src="https://img.shields.io/badge/discord-join-5865F2?logo=discord&amp;logoColor=white" alt="Discord" /></a>
  <a href="https://deepwiki.com/acowork/acowork"><img src="https://img.shields.io/badge/deepwiki-ask-5B4EE8" alt="DeepWiki" /></a>
</p>

<p align="center">
  <a href="README.md">English</a>
</p>

---

<p align="center">
  <img src="assets/collab-map.svg" alt="ACowork 协作地图：人与 Bot 共用同一份项目计划、同一套流程、同一篇文档，Bot 运行在 PC、手机与嵌入式设备上。" width="440" />
  <br />
  <em>同一个工作区，同一份项目计划：人与 Bot 共用同一份计划、同一套流程、同一篇文档。脏活累活交给 Bot，决策和审批留给人。</em>
</p>

---

<p align="center">
  <img src="assets/desktop-chat.png" alt="ACowork 桌面端界面：左侧是机器人与工作区，中间是与 SSE.Rel 的对话，右侧是分支与任务面板。" width="66%" />
</p>

---

## ✨ 核心亮点

ACowork 是一个**多用户、分布式、AI 原生的协作平台**。人、AI agent、项目与文档装进同一个运行时，
共用同一份项目计划、同一套流程、同一篇文档。脏活累活交给 Bot——查资料、起草、跑那些重复又费时的
步骤；决策、审批、拍板留给人。规划工作、撰写文档、评审代码、交付功能，都像和人类队友并肩一样完成。

| | |
|---|---|
| 👥 **多用户，而不是单 actor** | 真实账号、角色、会话、按用户审计。人和 AI agent 共享同一个聊天 / 项目 / 文档面板——没有「AI 侧边栏」这种孤岛。 |
| 🌐 **分布式 Agent，一个控制面** | Gateway 负责 MQTT + HTTP 反代；Node Agent 跑在每台需要承载 Runtime 的主机（GPU 机 / 工位 / 云 VM）上——单机与多机走同一条协议路径。 |
| 🗂️ **AI 原生的项目 & 文档管理** | `acowork-pm` 和 `acowork-doc` 是一等公民服务；Agent 通过 REST + MCP 读写任务与文档，并支持实时多人编辑（Yjs CRDT）。 |
| 🚀 **同一份二进制，单机或多机** | 单机自用就起一个 Gateway；再在别的主机 enroll `acowork-node`，同一份二进制就横跨团队。Gateway 代码里没有「本地 / 远程」分支。 |
| 🤝 **同一份计划、同一套流程、同一篇文档** | 人和 Bot 在同一批协作产物上干活。Chat 阶段把方案理清，Execute 阶段端到端跑完——Chat 阶段不持有执行类工具，只能对话、读取、交接。 |
| ⚙️ **统一协议** | Runtime、Node 与各类设备共用同一份契约。PC、手机、平板乃至嵌入式设备——只要能说这套协议，就能接入网络。 |
| 🔒 **进程级隔离** | 每个 Agent 作为独立 OS 进程运行，自带文件系统、记忆数据库与沙箱化的工具执行。 |
| 🧠 **仿生记忆** | 每个 Agent 拥有私有 SQLite 存储，经历 / 语义 / 程序 / 自传体分层记忆，向量 + FTS5 混合检索。 |
| 🛡️ **多级权限体系** | 管理员 / 普通用户角色 · 按 Node、按 Agent、按会话的可见范围，需用户显式授权。默认最小权限。 |
| 🛠️ **全链路开发** | Desktop App（Tauri v2）内置 DevMode：对话调试、Skill 热加载、单步执行与恢复运行、发布向导。 |

每个 Agent 依然是独立的**"数字伙伴"**：拥有自己的运行时进程、私有记忆、工作区和配置——
完全独立的个性化认知。**调优 Prompt、Tools、Memory = 构建 AI agent**。Personal/Sensitive 数据在打包时
自动剥离，你可以自由分享 Agent 的能力，而不必担心泄露私有记忆。

---

## 🏛️ 架构

人可以通过 Desktop 或 Mobile 驱动它；AI Agent 与各领域服务则走同一条协议路径。Gateway 之下是一条扁平的三层
链路：**Gateway** → **Node Agent** → **Runtime**。

| 层级 | 数量 | 职责 |
|---|---|---|
| **客户端** · Desktop App · Mobile App | 每台设备 | Tauri v2 界面，走 HTTP + MQTT——同一套界面、同一个账号 |
| **Gateway** · `acowork-gateway` | 每集群 1 个 | HTTP `:19876`、MQTT `:19875`、反向代理、包管理、Intent 路由、全局资源 |
| **Node Agent** · `acowork-node` | 每台主机 1 个 | 进程表、本地包存储、反向代理 `:19900`、LSP 监督 |
| **Runtime** · `acowork-runtime` | 每个 `.bot` 1 个 | 加载包、LLM 主循环、工具执行、loopback HTTP |

四个常驻服务挂在同一条路径上，对人和 Agent 一律以 REST + MCP 暴露：
`acowork-user`（账号 · 角色）· `acowork-pm`（项目 · 任务）· `acowork-doc`（文档库）·
`acowork-memory`（记忆服务）。

**单机** —— Gateway 在本机自动 spawn 一个本地 Node。**多机** —— 在每台主机接入 `acowork-node`。
同一份二进制、同一条协议路径，Gateway 里**没有「本地 / 远程」分支**。

<p align="center">
  <img src="./assets/architecture.svg" alt="ACowork 系统架构" width="100%" />
</p>

> 完整拓扑、协议路径与冻结的设计边界：
> [`docs/design/zh/01-overview.md`](./docs/design/zh/01-overview.md) ·
> [`docs/module-design/zh/`](./docs/module-design/zh/) ·
> [`docs/adr/zh/`](./docs/adr/zh/)

---

## 🚀 快速开始

安装对应平台的 Desktop App——Windows `.msi`、macOS `.dmg`、Linux `.deb` / `.rpm` / AppImage。
安装包内含 Gateway 及其托管的全部服务。

首次启动时选择一种**传输方式**：**直连（Direct）** 或 **中继（Relay）**。

没有「本地 / 远程」开关。Desktop 只有**一个**连接设置——Gateway 服务器地址。该地址是否在本机是
**推论**出来的，不是你选的（ADR-115）；`localhost` 只是地址列表里的第一项。

### 1. 直连（Direct）

按地址直接连 Gateway。

- **第 1 步**——启动 Desktop App。
- **第 2 步**——在 **设置 → 网关 → 网关连接** 里保持**直连**，从列表里选一个地址（也可以直接输入）。

两种常见情况，用的是同一个设置：

- **本机**——`http://127.0.0.1:19876`。如果那里没有 Gateway 在跑，应用会替你启动一个。
  Gateway 会自动 spawn 一个本地 Node，所以单机就是一套完整部署。
- **另一台机器**——在那台机器上启动 Gateway：

  ```bash
  acowork-gateway --daemon
  ```

  然后填入 `http://<gateway-host>:19876`。要让局域网能访问，用
  `--addr 0.0.0.0:19876 --mqtt-addr 0.0.0.0:19875 --advertise-host <gateway-host>` 宽绑定。

### 2. 中继（Relay）

通过云端中继访问 Gateway——适合 NAT 后的主机，或者想在外面访问家里的 Gateway。

- **第 1 步**——在 Gateway 所在机器的 `gateway.toml`
（`~/.acowork/acowork-gateway/config/`）中启用隧道，然后重启 Gateway：

```toml
[relay]
enabled = true
url = "wss://<relay-domain>/tunnel"
```

- **第 2 步**——启动 Desktop App。
- **第 3 步**——在 **设置 → 网关 → 网关连接** 里选择**中继**，填入
  `https://<gw-id>.<relay-domain>`。`<gw-id>` 在 Desktop App 的 Gateway 设置里可以看到。

中继地址必须是 `https://`——它承载 WSS MQTT 桥。运维也可以在运行时用
`POST /api/relay/enable` 开关隧道，该接口需要已登录的账号令牌。

Agent 在应用内通过**创建 Agent 向导**创建。

---

## 🔨 从源码编译

开发构建——原生窗口 + 前端热更新：

```bash
cd apps/acowork-desktop
npm install
npm run core:build:debug      # 编译应用会调用的核心二进制
npm run tauri dev             # 原生窗口，前端热更新
```

发布安装包（`.msi` / `.dmg` / `.deb` / `.rpm` / AppImage）：

```bash
cd apps/acowork-desktop
npm run tauri build           # beforeBuildCommand 自动执行 core:build:release + npm build + tauri bundle
```

完整的编译、打包、CI 与部署说明：[`dev/README.md`](./dev/README.md) · [`AGENTS.md`](./AGENTS.md)

---

## 📚 文档

- 架构设计：[`docs/design/zh/`](./docs/design/zh/)
- AI 生成的代码 wiki（DeepWiki）：[deepwiki.com/acowork/acowork](https://deepwiki.com/acowork/acowork)
- 模块级设计：[`docs/module-design/zh/`](./docs/module-design/zh/)
- 设计与决策记录：[`docs/adr/zh/`](./docs/adr/zh/)
- 开发者约定：[`AGENTS.md`](./AGENTS.md)

---

## 🗂️ 相关仓库

ACowork 不是一个仓库。平台本体在这里，所有扩展都在各自的仓库里，各自独立发布。

| 仓库 | 内容 | 开发状态 |
|---|---|---|
| [**ACowork**](https://github.com/acowork/acowork)（本仓） | 平台本体：Rust workspace（`core/`）下的 Gateway · Node · Runtime 与 user / pm / doc / memory 服务，Tauri 桌面端与移动端，`bots/` 下的一方 Agent 源，以及 `docs/` 下的设计文档 | **活跃开发，Alpha。** 版本 `0.1.1`；`dev/ci.sh` 是 CI 契约，发布以 `v*` tag 触发 Tauri 安装包 |
| [**ACoworkBotHub**](https://github.com/acowork/ACoworkBotHub) | [hub.acowork.ai](https://hub.acowork.ai) 背后的社区 Agent 注册中心：`bots/<owner>/<name>` 一个 Agent 一个目录，`registry/` 存放信任锚点。CI 负责构建、签名并发布 `.bot` 包与 `index.json`，仓库内不提交任何二进制。`bots/official/**` 是主仓 `bots/` 的生成镜像 | **已上线。** 合并到 `main` 即发布；官方 Agent 因 id 与真源仍在主仓而可原地升级 |
| [**ACoworkAppGallery**](https://github.com/acowork/ACoworkAppGallery) | [gallery.acowork.ai](https://gallery.acowork.ai) 背后的托管应用注册中心：只做登记（每个应用一份 `gallery.json` + README + 图标），指向外部仓库及其 Release 产物与 `sha256`。Desktop 应用面板读取 `https://gallery.acowork.ai/data/index.json` | **已上线。** 已发布 6 个官方条目；在 Release 产物落地前条目仅停留在目录页——Gateway 会拒绝空摘要 |
| [**ACoworkRuntimeAndroid**](https://github.com/acowork/ACoworkRuntimeAndroid) | `acowork-runtime` 与 `acowork-node` 的 Android / Termux 移植：平台无关的 `acowork-platform-contract` 层、`acowork-android` 宿主层、`acowork-android` CLI 与 APK 构建 | **早期开发。** 636 个测试通过，整链已在真机（华为 BLA-AL00，adb）跑通；CLI 可用（`probe` / `exec` / `settings` / `evidence` / `serve` / `runtime`），APK 交付仍未闭环。尚未生产加固，文档仅中文 |
| [**deepseek-harness-runtime**](https://github.com/acowork/deepseek-harness-runtime) | ACowork 对 [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness)（`dsh`，基于 Cordis 的「一切皆插件」Agent harness）的镜像——可插拔 Runtime 协议的第三方引擎参照 | **镜像同步中，接入未开始。** 对齐上游 `dsh 0.2.3-alpha.2`（开发者预览，预计有破坏性变更）；尚无 ACowork 定制提交落地 |

---

## 🧪 参考与致谢

ACowork 的设计深受以下开源项目启发：

- [ZeroClaw 🦀](https://github.com/zeroclaw-labs/zeroclaw) — Trait 驱动运行时、安全装饰器、流式解析
- [Grafeo](https://github.com/GrafeoDB/grafeo) — 本地存储上的向量 + 词法混合检索；存储引擎此后已迁移至 SQLite（ADR-082）
- [Mem0](https://github.com/mem0ai/mem0) — 多层级记忆、用户/会话/Agent 状态
- [HippoRAG](https://github.com/OSU-NLP-Group/HippoRAG) — 神经生物学启发长时记忆、关联扩散
- [LightMem](https://github.com/zjunlp/LightMem) — 轻量级记忆压缩
- [OpenCode](https://github.com/anomalyco/opencode) — 多 Agent 协作、Provider 无关设计

---

## 🤝 贡献

项目处于 **Alpha 实现期**。欢迎提交代码、设计反馈与评审意见：

- 通过 issue 提交 bug 报告、提案或设计反馈
- 提 PR 前请先阅读 [`AGENTS.md`](./AGENTS.md) 了解项目约定
- 构建、测试与评审要求见 [`CONTRIBUTING.md`](./CONTRIBUTING.md)
- 安全问题请按 [`SECURITY.md`](./SECURITY.md) 私下报告
- 参与本项目须遵守 [`CODE_OF_CONDUCT.md`](./CODE_OF_CONDUCT.md)

---

## 📄 License

Apache-2.0 —— 详见 [`LICENSE`](./LICENSE)。

代码是开源的；**ACowork** 名称、文字标与 Logo 是 TRANXON（上海创科信智能科技有限公司）的商标，
不随该许可证授权，详见 [`LICENSE`](./LICENSE) 末尾的 TRADEMARKS 一节。

---

<p align="center">
  <b>ACowork — AI agents协作平台</b><br>
  <i>一个为人与AI智能体协作打造的一站式平台。</i>
</p>


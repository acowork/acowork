# PRD：Desktop「安装 Bot」对话框（Bot 库 / 本地 双 Tab）

| 项 | 内容 |
| --- | --- |
| 状态 | 待评审（v0.2 草案，v0.1 决策见 §14 的取代关系） |
| 作者 | Product |
| 日期 | 2026-11-04（v0.2 增补：2026-11-07） |
| 变更 | v0.2 把 Local tab 从"选文件的落地页"改为"本机 bot 文件库"（§14）：默认 tab 改为 Local、文件根改为用户数据目录 + 首次播种、publish 产物回写、签名不再展示、`examples/` 更名 `agents/` |
| 涉及仓库 | `ACowork`（`apps/acowork-desktop` 为主；`core/acowork-node` 仅一处默认 key 目录常量随目录改名同步，[publish.rs:432](../../../core/acowork-node/src/package/publish.rs#L432)；`dev/common/build-agent.*` 与三个示例包测试同步改名；Gateway HTTP 契约**无改动**） |
| 关联 | [prd-agent-hub.md](./prd-agent-hub.md)（官网 Hub 页）、[ADR-055](../../adr/zh/ADR-055-remote-runtime-node-topology.md) §6.13.3（多节点安装）、[ADR-073](../../adr/zh/ADR-073-agent-instance-identity-decomposition.md)（实例身份 / `ensure`）、[ADR-087](../../adr/zh/ADR-087-node-agent-owner-permissions.md)（节点 manage 门禁） |
| 明确不含 | 「已安装」聚合 Tab、版本比对与升级动作 —— 见 §11，另开任务 |

---

## 1. 摘要

把侧栏 `+` 菜单里的「安装 Bot」从"仅能选择本地 `.bot` 文件"改成一个对话框，含两个 Tab：

| Tab | 内容 |
| --- | --- |
| **Bot 库（默认）** | 从 `hub.acowork.ai` 读取已发布的 bot 列表，可直接安装 |
| **本地文件** | 选择 `.bot` 文件安装（现有行为）；拖放为 P1（REQ-020） |

一句话：**把"下载 → 再导入"的两段式，变成一步。**

---

## 2. 问题与背景

### 2.1 用户问题

ACowork 装机后的第一个真实问题不是"怎么用"，而是"能装什么"。今天唯一入口是 `+` → 安装 Bot → **系统文件框选 `.bot` 文件**（`apps/acowork-desktop/src/components/agent-list/AgentList.tsx:266`）。这个动作的前提是用户**手上已经有一个文件**，而文件从哪来，产品内没有任何说法。

### 2.2 证据

| 事实 | 出处 |
| --- | --- |
| Hub 站点已上线，8 个签名 bot | `https://hub.acowork.ai/data/index.json`（实测 200，`Access-Control-Allow-Origin: *`） |
| Hub 站点自己写着"下载后在 Desktop App 中导入" | `ACoworkBotHub/site/index.html` 首屏文案 |
| 官网 PRD 把这条列为验收标准：schema 被 Desktop 直接消费 | [prd-agent-hub.md](./prd-agent-hub.md) §2 G4「schema 被 Desktop App 直接消费，无需改造」 |
| 桌面端目前没有任何 Hub / registry 相关代码 | `grep -rn "hub.acowork\|agent_hub" apps/acowork-desktop/src` 无结果 |
| Gateway 已有异步安装能力（202 + OperationAck） | `core/acowork-gateway/src/http/agents.rs:1463`（`install_agent`）、`:1376`（`ensure_agent`） |
| Node 安装侧强制验签（非 dev 模式） | `core/acowork-node/src/package/install.rs:58` |

### 2.3 假设（未验证，落地时需确认）

- A-1：用户在装机后的前 5 分钟内会点开这个菜单。**无数据支撑**，本仓库无埋点基础设施（见 §10）。
- A-2：8 个 bot 的规模下客户端过滤足够，不需要服务端搜索（与 [prd-agent-hub.md](./prd-agent-hub.md) D1 同一判断）。
- A-3：Hub 包能被现有安装链路原样接受 —— 已由 Hub 侧 `tools/signing.py` 的字节兼容说明 + 主仓 `core/acowork-core/tests/hub_interop.rs` 漂移告警背书。

---

## 3. 目标与非目标

### 3.1 目标

| # | 目标 | 衡量 |
| --- | --- | --- |
| G1 | 从"打开对话框"到"bot 出现在侧栏"只需一次安装动作 | 点击安装 → 侧栏出现新 bot，无中间跳转 |
| G2 | 安装前权限可见、可决策 | 卡片层 100% 可见 `permissions`，高危权限独立警示 |
| G3 | 本地安装路径不回退 | Local tab 覆盖现有一切本地安装场景（含多节点） |
| G4 | 多节点拓扑不被吞掉 | 在线节点 > 1 时可显式选择目标节点 |

### 3.2 非目标（本次明确不做）

- 「已安装」Tab、版本比对、升级动作（§11，另开任务）
- 评分 / 评论 / 收藏 / 安装计数
- 服务端搜索、分类服务端聚合（用 Hub 已下发的 `facets` 客户端过滤）
- `acowork://` deep link 一键安装（官网 PRD Q2 仍未决）
- Hub 侧的发布流程改动、账号体系、付费
- 移动端（`apps/acowork-mobile`）同步
- `ExtensionsView` 视图的任何改动（见 §9 F7）

---

## 4. 用户与场景

| 角色 | 场景 | 本版满足度 |
| --- | --- | --- |
| 新装用户 | 装完 ACowork，不知道能装什么 | ✅ 默认 Tab 就是列表 |
| 有明确需求者 | "我要个写 PRD 的 bot" | ✅ 客户端搜索 |
| 谨慎者 | 担心 bot 在自己机器上干什么 | ✅ 权限 + 高危警示 + 签名渠道；⚠️ 无本地信任锚（§12 R3） |
| 开发者 | 自己打了 `.bot`，要装到某台机器 | ✅ Local tab + 节点选择 |
| 多机用户 | 同一个包要装到不同节点 | ✅ 底部节点栏 |

---

## 5. 关键决策

### D1 双 Tab，默认 Bot 库

> **v0.2 起默认 tab 改为 Local**（§14 D9 / REQ-022）：库依赖网络、Local 是本地同步读，默认落在要等的地方会把首屏变成一次网络请求。双 Tab 结构不变。

本地安装是"我已经有文件"的路径，属于少数派；默认落在库上，才能承接"我不知道装什么"的多数派。Local tab 永远可用，Hub 不可达不影响它（§7）。

### D2 两个动作、两个按钮：`安装` 与 `升级`

ADR-073 下**多实例合法**，intent 因此只有三种，端点一一对应：

| 端点 | 语义 | 用在 |
| --- | --- | --- |
| `POST /api/agents/ensure` | 目标节点上"确保存在"，最多一个实例（`resolve_ensure`，`core/acowork-gateway/src/http/agents.rs:1344`） | 目标节点没有该包实例时的 `安装` |
| `POST /api/agents/install` | 显式再装一个实例 | 已有实例后的 `安装`（文案「再装一个实例」） |
| `POST /api/agents/{instance_id}/upgrade` | 覆盖已有实例的包内容，保留 `workspace/`（`agents.rs:1931` → node `upgrade_package`） | `升级` |

`EnsureAck.already_present` 为真时不新增实例，直接用返回的 `instance_id` 选中。

**`安装` 的语义随目标节点已有的实例数走**：没有实例时是幂等的 `ensure`；有实例时改为非幂等的 `/install` 并如实显示「再装一个实例」——多实例是合法行为，按钮不能因为"已经装过"而变成死路。**本次打开内经 `ensure` 装过的包例外**：其按钮保持 `ensure` 不变（REQ-005），否则第一次点击会被读成"没生效"，第二次点击就落第二个实例。

**`升级` 与 `安装` 并存，不合并成一个按钮**（REQ-035）：升级是"覆盖已有的"，安装是"再加一个"，语义不可互换。`升级` 只在目标节点上存在**版本更低**的实例时出现，且只作用于这些实例（REQ-036）。

`/ensure` 不能顶替 `升级`：它按 `agent_id` 回答存在性，完全不看版本（`resolve_ensure` 同文件 `:1344`；node 侧闸门 `core/acowork-node/src/package/install_gate.rs:200`），所以新版本包点下去只会得到 `already_present`，磁盘一个字节都不变——这正是本版要修的缺陷。

### D3 不做包级状态；可升级判断按实例做

v1 否决的是**包级**三态：客户端比对 `agent_id` + `version` 得出"已装/未装"，因为**版本是实例级的**（`core/acowork-node/src/package/upgrade.rs:36` 按 `instance_id` 记录版本变迁），同包不同实例可停在任意版本，包级判断必然说错。

v0.3 起 `升级` 按钮需要判断，边界因此收窄为：**只允许按实例判断，不允许出现包级"已装/未装"**。数据全部来自本地事实 —— `agentStore.agents` 每个实例的 `version` + `node_id`，与候选版本（Hub 卡片 `version` / 本地行 `manifest.version`）逐实例比较（REQ-036，`lib/agentHub.ts` 的 `outdatedInstancesOnNode`）。仍不允许把 `ensure` 换成一个客户端算出来的存在性结论。

### D4 节点选择留在对话框内，不新开第二条安装路径

现状有两条：`handleInstall`（`AgentList.tsx:296`，>1 在线节点先弹选择器）和节点组空态的 `node-group-install`（`AgentList.tsx:866`，带 `nodeId` 直装）。两者都改为**打开同一对话框并预选节点**，节点选择收敛到对话框底部的安装目标栏。

### D5 Local Tab 是落地页，不是触发器

> **v0.2 起被 §14 D9 取代**：Local 不再是一块"选文件"的落地页，而是一份本机 bot 文件列表。原文保留：切 tab 即弹系统文件框仍然是坏交互，这条约束不变。

切到 Local 就弹出系统文件框是坏交互（用户只是切 tab，却被夺走焦点）。Local tab 是一块静态区域：选择文件按钮 + 一句来源说明（拖放见 REQ-020 / F11，验证通过再加）。

### D6 数据从 Rust 侧拉，不从 webview `fetch`

Cloudflare Pages 对不存在的路径返回 **200 + HTML**（实测 `/data/nope.json` → `200 text/html`）。webview 侧难以可靠区分"JSON"与"SPA fallback"，而 Rust 侧可用 `reqwest` 校验 content-type + 解析失败即报错，还能顺带做 sha256 校验与超时控制。`reqwest` 已是 `src-tauri` 依赖。

### D7 签名渠道如实展示，不造 Official 徽章

> **v0.2 起被 §14 D13 取代**：卡片与文件行都不再展示签名信息。原文保留作决策史。

对齐 [prd-agent-hub.md](./prd-agent-hub.md) R6：只显示 `signature.status` 的原始语义（`official-channel` / `third-party`），不出现"官方认证/未经审核"这类等级措辞。App 内更要克制——用户在这里点的是"装到我机器上"，一次点击的后果比在网页上重。

### D8 `dev_mode` 不由本次改动决定

`dev_mode` 的实际取值来自 **Gateway 配置**（`gateway_dev_mode`，`core/acowork-gateway/src/http/agents.rs:786`），客户端 multipart 里的 `dev_mode` 字段 Gateway 根本不读（`read_agent_upload`，同文件 `:1197`，只解析 `package` / `node_id` / `expected_version`）。所以本 PRD **不写**"Hub 安装传 `devMode: false`"这类验收标准——它不生效。详见 §9 F3。

---

## 6. 需求与验收标准

优先级：P0 = 本版必须；P1 = 本版尽量，可砍。

| ID | 需求 | 优先级 | 验收标准 |
| --- | --- | --- | --- |
| REQ-001 | `+` 菜单「安装 Bot」打开对话框；`node-group-install` 空节点入口打开同一对话框并预选该节点 | P0 | 两个入口进的是同一个组件；后者进入后底部节点栏已选中该节点 |
| REQ-002 | 对话框两个 Tab，默认选中 Bot 库 | P0 | 打开即见列表（不落在 Local）；Tab 可通过键盘切换 |
| REQ-003 | 拉取 `data/index.json` 并按 `bots[]` 渲染卡片 | P0 | 8 个条目全部渲染；字段见 §8 |
| REQ-004 | 卡片含：头像、`display_name`、`role`、`description`（最多 2 行）、`labels` 或 `capability_keys`（≤4 个 chip）、权限徽章、高危权限高对比标记、`package.size_bytes`、`signature.status` | P0 | 缩略插图核验；`high_risk_permissions` 非空时卡片层可见警示 |
| REQ-005 | 卡片主按钮调 `ensure`（目标节点） | P0 | 连点两次不产生第二个实例；第二次用返回的 `instance_id` 选中已有实例并提示"已在本节点"。**按钮语义在一次打开内不得漂移**：本次打开内经 `ensure` 装过的包，主按钮仍走 `ensure`（不因实例数 +1 就变成"再装一个"）——"再装一个"只由 `⋯` 菜单显式触发（REQ-006） |
| REQ-006 | 卡片 `⋯` → 「再装一个实例」调 `/install` | P0 | 执行后实例数 +1（多实例是合法行为，不是异常） |
| REQ-007 | 高危权限（`Shell` / `FilesystemWrite`）安装前二次确认 | P0 | 未确认不发起安装；确认文案列出具体高危项 |
| REQ-008 | 底部安装目标栏：单节点只显示节点名；多在线节点可切换 | P0 | 切换后计数与安装目标随之变化；节点名取自 `node_name ?? hostname ?? node_id` |
| REQ-009 | 无在线节点，或目标节点 `can_manage === false` → 安装动作禁用并说明原因 | P0 | 按钮 `disabled`，`title`/辅助文本给出原因；不出现"点了才失败" |
| REQ-010 | 客户端搜索 | P0 | 匹配 `display_name` / `name` / `role` / `description` / `labels` / `capability_keys` / `skills`；大小写不敏感；多词 AND；无结果显示空态 + 清除 |
| REQ-011 | Local Tab：选择文件按钮 + `.bot` 说明文案 | P0 | 走现有 `install_agent` 链路；非 `.bot` 文件被拒并提示 |
| REQ-012 | Hub 拉取失败 → 明确错误 + 重试；Local Tab 不受影响 | P0 | 断网时 Bot 库显示错误态，切到 Local 仍可安装 |
| REQ-013 | 安装结果收尾：刷新列表、选中新实例、toast、**保留对话框** | P0 | 沿用现有 `doInstall` 行为（`AgentList.tsx:266`）；成功**不自动关闭**对话框——一次打开里可连装多个，关闭只由页脚「关闭」/ 头部 `×` / Esc / 遮罩触发 |
| REQ-014 | 同时只允许一个安装操作在飞 | P0 | 安装期间所有卡片按钮与 Local 入口禁用或显示进行中；不出现第二个并行提交 |
| REQ-015 | 下载后校验 `package.sha256` | P0 | 不一致 → 中止并报错，不提交安装 |
| REQ-016 | 头像不可达时回落首字母占位 | P1 | Hub 离线或 avatar 404 → 占位不破版 |
| REQ-017 | `deprecated` 条目显示警示与原因 | P1 | 卡片可见标记；仍可安装 |
| REQ-018 | 卡片显示「本节点已有 N 个实例」灰字（信息性，不改变按钮语义） | P1 | 文案随节点切换变化；不可点击、不参与任何判断 |
| REQ-019 | 五个语言包 key 齐备 | P0 | `npm run check:i18n` 通过（`{{}}` 双括号；en + zh-CN 必须齐全） |
| REQ-020 | Local Tab 支持拖放 `.bot` 入对话框 | P1 | 见 F11：先验证 Tauri 窗口级 drag-drop 与 HTML5 `drop` 是否冲突；验证不通则退回"选择文件"单一路径，不作为阻塞项 |

---

## 7. 状态与边界

| 状态 | 行为 |
| --- | --- |
| 加载中 | 骨架卡片（同 Hub 官网），不显示空白 |
| 空结果（搜索） | 文案 + "清除搜索" |
| Hub 不可达 / 超时 | 错误态 + 重试按钮；Local Tab 正常可用 |
| 本地缓存命中 | 会话内复用上次成功结果，不发第二次请求 |
| 无在线节点 | 安装目标栏显示"无在线节点"；所有安装入口禁用 |
| 节点不可 manage | 同上，原因文案区分（权限 vs 离线） |
| 安装中 | 卡片按钮转进行中；其他安装入口禁用 |
| 安装失败 | toast + 保留对话框，用户可换节点重试 |
| 安装成功 | toast + **保留对话框**（不自动关闭），用户可在同一次打开里继续装下一个 |
| 部分成功（多实例场景） | 逐次独立反馈，不合并 |
| `deprecated` | 警示标记 + 原因 |
| 响应式 | 对话框 `max-w-4xl`，窄窗口卡片降为单列 |

流程：

```mermaid
graph TD
    A["+ 菜单 / 节点组空态"] --> B["对话框: Agent 库 / 本地文件"]
    B --> C["Rust: 拉 data/index.json"]
    C --> D["纯客户端搜索 + 卡片列表"]
    D --> E["安装: ensure(目标节点)"]
    D --> F["⋯ 再装一个实例: install(目标节点)"]
    B --> G["本地文件: 选择文件 (拖放 P1)"]
    E --> H["下载 .bot → 校验 sha256"]
    F --> H
    G --> I["复用 install_agent(packagePath)"]
    H --> I
    I --> J["Gateway 202 OperationAck"]
    J --> K["刷新列表 + 选中新实例"]
```

---

## 8. 数据契约

来源：`https://hub.acowork.ai/data/index.json`（`schema_version: 2`）。**只读取，不猜字段**；读到缺失字段按可选处理，不做等级展示。

| 字段 | 用途 |
| --- | --- |
| `agent_id` | 行标识；`ensure` / `install` 后的核对依据 |
| `display_name` / `name` / `role` | 卡片标题区 |
| `description` | 卡片副文（2 行截断） |
| `version` | 卡片展示（**本版不参与任何比较**） |
| `labels` / `capability_keys` | chip + 搜索 |
| `permissions` / `high_risk_permissions` | 权限徽章 + 高危警示 |
| `package.file` | 下载路径（**相对站点根**，基准 `https://hub.acowork.ai/`） |
| `package.size_bytes` | 卡片展示 |
| `package.sha256` | 下载后完整性校验 |
| `signature.status` | 渠道标注（`official-channel` / `third-party`） |
| `avatar` | 头像（相对站点根） |
| `deprecated` | 警示（可选） |

缓存键：`data/meta.json` 的 `build` 字段（每次发布变一次）。`index.json` 为 `Cache-Control: no-cache`，语义即"每次发布更新一次"，符合本用法。

规模策略：当前 8 条 / 25.8 KB，单请求足够。若注册表增长到数百条，Hub 侧已提供分片（`meta.pages` → `data/pages/p000.json`）可直接切换，**本版不做**。

---

## 9. 工程落地要点与地雷

| # | 事实 | 影响 |
| --- | --- | --- |
| F1 | Cloudflare Pages 对未知路径返回 **200 + HTML**（实测 `/data/nope.json`） | 必须校验 content-type 或 JSON 解析失败即报错；不能只看 status code |
| F2 | ~~桌面端**没有** `ensure` 的客户端方法~~ **已过期（v0.2 订正）** | `GatewayClient::ensure_agent` 已存在（[gateway_client.rs:558](../../../apps/acowork-desktop/src-tauri/src/gateway_client.rs#L558)，Hub 安装链路 [`hub.rs:126`](../../../apps/acowork-desktop/src-tauri/src/commands/hub.rs#L126) 已在用）。**缺的只是 Local 路径的 Tauri 命令**（`ensure_local_agent`），不要再"新增"一个已存在的客户端方法 |
| F3 | 客户端 multipart 的 `dev_mode` 字段被 Gateway 丢弃 | `read_agent_upload`（`agents.rs:1197`）只解析 `package` / `node_id` / `expected_version`；实际取值来自 `gateway_dev_mode`（`agents.rs:786`）。`install_form`（`gateway_client.rs:325`）发出的字段**不决定验签强度**；`agentStore.installAgent` 的 `devMode: true` 已按 F17 删除，`install_agent` 这个 Tauri 命令也不再暴露该参数 |
| F4 | 两处注释称"installAgent → `/api/agents/ensure`" | `SplashScreen.tsx:95` 与 `src-tauri/src/lib.rs:23`；实际打的是 `/install`（`gateway_client.rs:498`）。**属过期注释**，本版顺手修正，避免后来者据此判断 |
| F5 | `onboarding` 的 `install_bundled_agent` 同样走 `/install` | `commands/agent.rs:271` → `client.install_agent`。重跑引导会给每个推荐 bot 多落一个实例。**不在本 PRD 范围**，作为独立 issue 记录（是否改 `ensure` 需产品确认） |
| F6 | 安装是异步的（202 + OperationAck），单节点一并发 | 需客户端串行化 + 进行中禁用（REQ-014）；等待窗口现为 180s（`commands/agent.rs:29`） |
| F7 | `ExtensionsView` 是 Gateway extensions 的空壳，有独立 TODO | **不要**把 Bot 库塞进去，否则"扩展"与"bot"两个概念永久纠缠（`src/views/ExtensionsView.tsx` 头部注释） |
| F8 | 安装成功后 `AgentStorage` 以 `instance_id` 为键 | 选中必须用 ack 的 `instance_id`，用 `agent_id` 会 404 或选错实例（ADR-073） |
| F9 | Node 安装侧非 dev 模式强制验签 | Hub 包签名与主仓 `acowork-sign` v1 布局字节一致，可直接安装（`tools/signing.py` 有实测记录） |
| F10 | `AgentManifest.version` 是自由 `String`（`core/acowork-core/src/manifest.rs:601`），无校验、无 `semver` crate | 本版只展示不比较。将来做升级时必须定义可解析性兜底，禁止字符串比较（`1.10.0` vs `1.9.0` 会判错）——**v0.3 已实现**：`compareVersions`（`apps/acowork-desktop/src/lib/agentHub.ts`）按点分段 numeric 比较，段缺失按 0；预发布/构建元数据不比序（`1.0.0-beta` 视作 `1.0.0`），见该函数的 `ponytail:` 注释 |
| F11 | 拖放能力在本仓库**从未实现过**：`dragDropEnabled` 未配置、没有 `onDragDropEvent` 调用 | Tauri v2 默认开启窗口级 drag-drop 拦截，Windows 上可能吃掉 webview 的 HTML5 `drop` 事件。REQ-020 必须先做一次最小验证，不要按"HTML5 DnD 直接可用"排期 |

新增文件建议（命名待实现时定）：

- `src/components/agent-list/AgentLibraryDialog.tsx`（对话框 + 两个 Tab）
- `src/lib/agentHub.ts`（Hub 数据契约、URL 拼接、sha256 比对）
- `src-tauri/src/commands/agent.rs` 增 `ensure_agent`；`gateway_client.rs` 增 `ensure_agent` / `fetch_hub_index` / `download_hub_package`

---

## 10. 度量

**本仓库无埋点基础设施**（`grep -rn "telemetry|analytics|trackEvent|posthog|sentry"` 无产品埋点代码）。因此：

| 指标 | 本版口径 |
| --- | --- |
| Hub 拉取成功率 | `log.warn` / Rust `tracing` 记录失败与耗时，落 Desktop 日志（`~/.acowork/desktop-app/logs`） |
| 安装成功率（Hub 路径 vs Local 路径） | 同上，按入口打标 |
| 默认 Tab 是否正确 | **无法测**：需要先有埋点。作为已知缺口列入 §12 |

产品级度量（转化率、Tab 使用分布）待埋点方案落地后补，不在本版承诺。

---

## 11. 不在本 PRD 范围 / 已落地

**版本比对 + 升级动作 —— v0.3 已落地**（REQ-035–038）。四个前置阻塞点的解法：

1. **桌面端升级链路** —— 新增 `commands::agent_library::upgrade_instance`（共享给本地与 Hub 两条入口）、`upgrade_local_agent` / `upgrade_from_hub` 两条命令，`gateway_client::upgrade_agent` 打 `POST /api/agents/{instance_id}/upgrade`（route 变量是 `instance_id`，整包重传）。
2. **运行中的实例不能升级** —— `upgrade_instance` 先按 Gateway 的 `alive` 判定停实例，升级后**按原状态启回**（`dev_mode` 沿用当时的 `debug_state`），不把用户的 bot 留在离线。
3. **逐实例、无批量事务** —— 前端按实例循环，每个实例一次调用；失败即停并报出是哪个实例，不做"整批成功"的假象。
4. **版本比较** —— 前端纯函数 `compareVersions`（numeric 分段，`1.10.0` > `1.9.0`；预发布标签按相等处理，见函数的 `ponytail:` 注释）。Rust 侧不重复实现：node 的 `upgrade_package` 本来就不看版本方向，只校验 `agent_id` 一致。

仍需另开任务：**「已安装」聚合 Tab**（跨节点看"我装了什么"），本版只做了卡片/行上的升级动作。

---

## 12. 风险、依赖与待定问题

| # | 项 | 类型 | 说明 | 处理 |
| --- | --- | --- | --- | --- |
| R1 | Hub 不可达时默认 Tab 为空 | 产品风险 | 默认落在需要网络的地方 | Local Tab 始终可用 + 错误态明确指引（REQ-012） |
| R2 | Hub 域名成为桌面端硬依赖 | 依赖 | 站点/域名是外部资产 | URL 收敛为单一常量，留后续可配置；失败必须可恢复 |
| R3 | **无本地信任锚** | 安全 | `signature.status` 是 Hub 自己算的；`registry/trusted-keys.json` **未发布到站点**（实测 `/registry/trusted-keys.json` 返回首页 HTML） | v1 按"渠道标注"展示，不宣称已验证。可选后续：Hub 发布 `data/trusted-keys.json` |
| R4 | 多实例导致侧栏同名行 | UX | 同一包多实例行标题相同（取 `name`/`display_name`）；本文的"再装一个实例"会加剧 | 本版不解决；REQ-018 的计数至少让用户知道装了几个 |
| R5 | 安装包体积增长 | 运维 | 单包 5–86 KB，当前无压力 | 超过阈值再由 Hub 侧外链（[prd-agent-hub.md](./prd-agent-hub.md) 已有升级路径） |
| Q1 | 菜单文案 | 待定 | 「安装 Bot」进来看到「Bot 库」，语义略打架 | 建议菜单改「获取 Bot」、对话框标题「Bot 库」；或保留菜单文案、由标题承担语义 |
| Q2 | `onboarding` 的 `/install` 是否改 `/ensure` | 待定 | 见 F5，重复实例问题 | 独立 issue，不阻塞本版 |
| Q3 | F4 过期注释是否随本版修正 | 待定 | 纯注释，风险为零 | 建议顺手 |

---

## 13. 发布说明

- **灰度**：无灰度必要（纯前端新增入口，不动数据模型）。合入即生效。
- **回退**：删入口即可，无迁移、无数据残留；已安装的 bot 不受影响。
- **文档**：落地后更新 `apps/acowork-desktop/README`（若存在相关段落）与本 PRD 状态；[prd-agent-hub.md](./prd-agent-hub.md) §2 G4 可标注"已由 Desktop Bot 库满足"。
- **支持**：已知误解点写进文案 —— 重复点"安装"不会多装（`ensure`），要多个实例请用 `⋯` → 「再装一个实例」。

## 14. v0.2 增补：Local tab 改为「本机 bot 文件库」

### 14.0 与 v0.1 的取代关系

| v0.1 | v0.2 处理 |
| --- | --- |
| D1 默认 Bot 库 | D9 / REQ-021：默认 Local，库在后台预热 |
| D5 Local 是落地页 | D9：Local 是文件列表 + 末行添加入口（"切 tab 不夺焦点"仍然成立） |
| D7 签名渠道如实展示 | D13：不展示任何签名状态；REQ-004 的 `signature.status` 字段随之删除 |
| REQ-002 默认选中 Bot 库 | REQ-021 + REQ-022 |
| REQ-004 卡片含 `signature.status` | 去掉该字段（REQ-031） |
| REQ-011 Local 只有"选择文件" | REQ-023 ~ REQ-025 |
| §11「已安装」状态不做 | **不变**。本版不引入已安装徽章，重复点击靠 `ensure` 收敛（D11） |

### 14.1 问题

装完 Desktop，7 个已签名的 bot 包就已经躺在安装目录（`tauri.conf.json` 把 `bots/bot-packages` 映射成 `resource_dir/bot-packages`，[tauri.conf.json:55](../../../apps/acowork-desktop/src-tauri/tauri.conf.json#L55)），但产品里**没有任何入口把它们列出来**：用户唯一的本地路径是"我手上刚好有一个 `.bot` 文件"（[AgentLibraryDialog.tsx:850](../../../apps/acowork-desktop/src/components/agent-list/AgentLibraryDialog.tsx#L850) 的 `LocalPane` 只有一个 pick/drop 区）。出厂内容用户看不见，等于没出厂。

同时 `install_bundled_agent` 已经能按名字装这些包（[agent.rs:276](../../../apps/acowork-desktop/src-tauri/src/commands/agent.rs#L276)），但名字→文件是一张硬编码 match（[agent.rs:384](../../../apps/acowork-desktop/src-tauri/src/commands/agent.rs#L384)），且只有 onboarding 在用。**数据在一处、入口在另一处、命名在第三处。**

### 14.2 决策

#### D9 Local tab 是本机 bot 文件库（列表 + 末行添加入口）

Local = 一份"这台机器上现成的 bot 文件"列表，最后一行固定是「+ 添加 bot 文件」，保留现有一切手动安装场景（含拖放 REQ-020）。不再是落地页。排序按文件名升序（稳定、可预测），末行入口不参与排序。

默认 tab 改为 Local，理由不是"库慢"而是**默认不该落在一次网络请求上**：Local 是同步读目录，Library 依赖 `hub.acowork.ai`。库的预热带走——对话框 `open` 时 `void fetchHubIndex()` 不 await，切到 Library 命中会话缓存直接渲染（[agentHub.ts:252](../../../apps/acowork-desktop/src/lib/agentHub.ts#L252) 已有 session 缓存与并发合流，只需提前点火）；未命中保留骨架屏；预热失败**静默**，错误只在 Library tab 内联显示（对齐 REQ-012）。

Tab 文案 `本地文件` → `本地`（zh）/ `Local`（en）：它现在是列表，不是一个文件对话框。

#### D10 文件根 = 用户数据目录，每次启动用内置包覆盖同名文件

| 候选 | 判定 |
| --- | --- |
| `{app_local_data_dir}/agent-library`（`%LOCALAPPDATA%\com.acowork.desktop\agent-library`） | ✅ **采用** |
| 安装目录 `resource_dir/agent-packages` | ❌ `targets: all` 含 MSI（perMachine）时装在 `Program Files`，普通用户写不进；macOS 往 `.app` 里写会破坏 bundle 签名；应用升级整目录覆盖会吞掉用户文件；dev 下它是 `target/debug` |
| node 自己的 `packages_dir`（默认 `{gateway base_dir}/packages`） | ❌ 只在 local 单机成立，remote 模式读不到；且把 node 的内部目录布局变成 UI 契约（ADR-009 §5 边界） |

播种：每次打开 Local 列表都把 `resource_dir/agent-packages/*.bot` 按文件名复制进库，**同名覆盖**。**为什么不是"播种一次、永不覆盖"**：`resource_dir` 随每次安装包整目录替换，而新安装包里的 bot 只可能比旧安装包的新（发布流程保证 bot 升版先于打 tag）。"目录存在就跳过"会让**升级后的机器永远停留在上一个安装包带的 bot 版本**——本地列表显示 1.3.6，安装包和 Hub 都已经是 1.3.7。同名覆盖是唯一能把新安装包的 bot 送到老机器上的规则。

两个已接受的推论：① 用户手删的内置包会在下次启动回来（Local tab 没有删除入口，§14.6 列为 P2，只能手删）；② 与内置包同名的包会被回滚——但内置包名为 `com.acowork.*.bot` / `github.ponytail.bot`，publish 产物名为 `{agent_id}-{version}.bot`（D12），两者不会同名。库中不属于内置包的文件一律不动。

#### D11 列表主按钮走 `ensure`，「再装一个实例」走 `/install`

与 D2 完全一致，只是入口从卡片换成文件行。**不引入"已安装"徽章**（D3 不变）：存在性由服务端 `ensure` 回答，客户端不算状态。这样"自己 publish 的文件也在列表里"不会变成"点一下就多一个实例"——重复点击收敛到已有实例。

#### D12 publish 产物回写 = 复制进库目录

publish 侧不新增任何写盘能力：`build_publish` 已经返回 `output_path`（node 侧写 `{agent_id}-{version}.bot`，[publish.rs:410](../../../core/acowork-node/src/package/publish.rs#L410)；Gateway 传空 `output_dir` 让它落在 node 的 `packages_dir`，[publish_api.rs:111](../../../core/acowork-gateway/src/http/publish_api.rs#L111)）。向导走到 distribute 步骤时，Desktop 把该文件**复制**进库目录，随后 toast「已出现在本地列表」。

选复制、而不是给 node 传 `output_dir` 让它直接写库目录：node 写桌面端目录等于跨进程猜路径，而复制是桌面端对自己文件系统的操作，边界干净、失败也可控。

范围限制：**只在 local 单机模式成立**。remote 模式下产物在远端 node 上，桌面端读不到——按非目标处理（§14.6）。

#### D13 不展示任何签名状态

签名只回答"这个包的字节有没有被改过"，不回答"谁做的、可不可信"：验签用的是**包内嵌的公钥**做自洽校验（[verify.rs](../../../core/acowork-sign/src/verify.rs) 取 `signer.certificates[0]` 直接 `VerifyingKey::from_bytes`），全仓没有 trusted-keys / allowlist / CA 校验。任何人在自己机器上 keygen 一把钥匙签出来的包，在任何机器上都验签通过。

- 卡片与文件行**都不显示**已签名 / 未签名 / 渠道标注 —— 在没有信任根的前提下，任何签名标识都会被读成"可信等级"。
- 只在**安装失败**时把验签错误翻译成人话（如"这个包可能被修改过或下载不完整"），不做前置判断。
- 「信任根是谁」（Hub channel key / 本地 developer key / 用户导入的 key）是 ADR 级决策，另开任务，不塞进本 PRD。

#### D14 `examples/` 更名为 `agents/`（已执行）

理由：这个目录的出厂内容是"我们随包发布的 bot"，不是"示例"；更名后与 ACoworkBotHub 的已发布源树 `agents/<publisher>/<bot>/` 命名对齐。

范围：功能性命中 + 现行文档改，**ADR 正文保原样**（ADR 里写的 `agents/...` 是决策当时的事实，改写等于篡改历史）。子目录 `agent-packages/` 名字不变（产物路径被 ADR-104 定死，改名只放大 churn）。

数据流：

```mermaid
flowchart LR
    subgraph BOOT["首次启动"]
        B1["resource_dir/agent-packages<br/>7 个内置包"] -->|"复制，已存在则跳过"| B2["库目录<br/>app_local_data_dir/agent-library"]
    end
    B2 --> L["Local 列表（默认 tab）"]
    B3["publish 向导 build"] -->|"复制产物"| B2
    B4["拖放 / 选择文件<br/>不落库"] --> L
    L --> R["末行：+ 添加 agent 文件"]
    L -->|"安装（无实例）"| E["ensure（幂等）"]
    L -->|"安装（已有实例）"| I["install（多实例合法）"]
    L -->|"升级（有旧版本实例）"| U["upgrade（逐实例，保留 workspace）"]
    O["打开对话框"] -->|"不 await"| P["后台预热 Hub index"]
    O --> L
```

### 14.3 需求与验收标准（v0.2 增量）

| ID | 需求 | 优先级 | 验收标准 |
| --- | --- | --- | --- |
| REQ-021 | 对话框默认选中 Local | P0 | 打开即见文件列表或空态，不发任何网络请求即可用；键盘可切 tab |
| REQ-022 | 打开对话框即后台预热 Hub index（不 await） | P0 | 打开后立即渲染 Local；切到 Library 时命中缓存直接出卡片；预热失败不弹任何 toast |
| REQ-023 | Local 列表渲染库目录下全部 `*.bot`，按文件名升序 | P0 | 9 个内置包首屏全出；非 `.bot` 文件不出现 |
| REQ-024 | 每行含：文件名、`agent_id`、`version`、`name`、大小、权限项数，`description` 两行截断 | P0 | 全部字段来自包内 `manifest.toml`，**不靠文件名猜身份** |
| REQ-025 | 末行固定「+ 添加 bot 文件」，走现有选择文件路径 | P0 | 列表为空时仍可见、可点；选中后的行为与 v0.1 REQ-011 一致 |
| REQ-026 | 目标节点无该包实例时，行/卡片的 `安装` 调 `ensure` | P0 | 连点两次不产生第二个实例；`already_present` 时选中已有实例并提示"已在本节点" |
| REQ-027 | 目标节点已有实例时，同一个 `安装` 调 `/install` | P0 | 实例数 +1；多实例合法，不报错 |
| REQ-028 | 空目录（播种失败 / 无内置包）显示空态 + 添加入口 + 原因 | P0 | 不出现空白页；原因用 IO 原文，不写猜测式文案；"重新播种"按钮 P1（覆盖式播种后已无必要，保留为兜底） |
| REQ-029 | publish 向导 distribute 步骤把产物复制进库目录 | P1 | 复制成功后列表刷新一次即出现；同 `agent_id` 同 `version` 覆盖同名文件 |
| REQ-030 | 同 `agent_id` 不同 `version` 的文件分别成行 | P0 | 禁止按 `agent_id` 去重（否则新发布的版本被旧文件藏掉） |
| REQ-031 | 不渲染任何签名状态 | P0 | 卡片与行均无签名 / 渠道字样；组件内 grep「已签名 / official-channel / third-party」无命中 |
| REQ-032 | 列表刷新时机：打开对话框时、publish 复制后，各一次 | P0 | 不轮询，不引文件系统 watcher |
| REQ-033 | `examples/` → `agents/`（已执行），功能性命中与现行文档同步 | P0 | 三个示例包测试通过（`example_manifests` / `example_packages` / `bootstrap_integration`）；打包资源映射指向 `agents/agent-packages` |
| REQ-034 | 改名记录进 README / 本 PRD，ADR 正文不动 | P0 | 改动清单里 ADR 文件数为 0 |
| REQ-035 | 目标节点上存在版本更低的实例时，`升级` 与 `安装` 两个按钮并存 | P0 | 升级为主色、安装为次要；不存在旧实例时只有 `安装`，不得出现"升级"死按钮；两者语义分别是"覆盖已有"与"再加一个" |
| REQ-036 | 版本比较**逐实例**、numeric 分段 | P0 | `outdatedInstancesOnNode` 只选 `node_id` 与包 id 同时命中且 `version` 严格更低的实例；`1.10.0` 判为高于 `1.9.0`；条目版本不可读时不判可升级；不出现包级"已装/未装"文案 |
| REQ-037 | 升级前先停、升级后按原状态启回 | P0 | 运行中的实例先 `stop` 再 `POST /agents/{id}/upgrade`；`workspace/`（会话、设置、实例名）保留；升级完原来在跑就启回，`debug_state=enabled` 的沿用 dev_mode |
| REQ-038 | 升级逐实例执行，失败逐个呈现 | P0 | 一个包 N 个旧实例 = N 次调用；某次失败即停并报出该实例，不谎报整批成功；成功 toast 带 `from/to` 版本 |

### 14.4 状态与边界（补充 §7）

| 状态 | 行为 |
| --- | --- |
| 库目录不存在 / 播种失败 | 空态 + 添加入口 + 原因说明（REQ-028） |
| 单个文件损坏（不是合法 zip） | 该行标记不可安装并给出原因，**不移除**——用户拷进来的坏文件要让用户自己看见 |
| 文件正被 publish 覆盖 | 复制完成后重新枚举一次，不做增量 patch |
| 播种进行中 | 短同步操作不出进度条；>200ms 才出骨架 |
| 非 local 模式 | 列表照常可读（文件在本机），publish 回写不可用（D12） |

### 14.5 工程地雷（补充 §9）

| # | 事实 | 影响 |
| --- | --- | --- |
| F12 | `bundled_agent_package_path` 是硬编码 match（[agent.rs:384](../../../apps/acowork-desktop/src-tauri/src/commands/agent.rs#L384)） | 列表化后必须改成枚举目录，否则新增一个内置包要改两处（打包 + match），必漏 |
| F13 | `inspect_local_package` 只返回 `file_name` / `size_bytes` / `agent_id`（[hub.rs:66](../../../apps/acowork-desktop/src-tauri/src/commands/hub.rs#L66)、[agentHub.ts:76](../../../apps/acowork-desktop/src/lib/agentHub.ts#L76)） | 画行需要 `name` / `version` / `description` / `permissions`，须新增**批量**命令一次读完 N 个 `manifest.toml`；不要在前端 N 次 invoke |
| F14 | 播种必须**覆盖同名内置包**，且只碰内置包自己那批文件名 | "目录存在就跳过"会让升级后的机器永远用上一个安装包带的 bot（实测：v0.1.3 的安装包里是 1.3.6，Hub 上已是 1.3.7，老机器升了也还是 1.3.6）。代价是手删内置包会复活，见 D10 |
| F15 | 产物名 `{agent_id}-{version}.bot`（[publish.rs:410](../../../core/acowork-node/src/package/publish.rs#L410)） | 同版本重发 = 覆盖同名文件（正常）；不同版本 = 两行，禁止按 `agent_id` 去重（REQ-030） |
| F16 | Gateway `dev_mode` 默认 `true`（[config.rs:894](../../../core/acowork-gateway/src/config.rs#L894)），验签失败只 `tracing::warn`（[install.rs:58](../../../core/acowork-node/src/package/install.rs#L58)） | D13 的"错误翻译"在默认配置下几乎不触发；它是配置收敛到严格模式后唯一的失败文案，不要因为暂时用不上就删 |
| F17 | ~~桌面端 `installAgent` 传的 `devMode: true` 是死参数~~ **已订正（Local 库卡）**：选"删掉传参" | 原 `devMode: true` 被 Gateway `read_agent_upload` 的 `_ => {}` 丢弃（[agents.rs:1234](../../../core/acowork-gateway/src/http/agents.rs#L1234)）。已从 `agentStore.installAgent` 的 invoke 参数中删除，并从 `install_agent` 命令签名里去掉 `dev_mode`（唯一调用方是本前端，无人能选）。验签强度只由 Gateway 的 `dev_mode` 配置决定（F3/F16）。`GatewayClient::install_agent` 仍保留 `dev_mode` 形参，因为 `install_bundled_agent`（F5）与 Hub 安装链路在用 |

### 14.6 非目标（v0.2 明确不做）

- 远端 node 的包列表（需 node 侧新增 list 能力 + Gateway 端点，另开任务）
- 列表内删除 / 重命名 / 在文件夹中显示（P2）
- 文件系统 watcher 实时刷新（REQ-032 用一次枚举取代）
- 信任根与"已验证"语义（D13）
- 「已安装」徽章（D3 不变）
- 移动端同步

### 14.7 发布与回退

- **灰度**：不需要。纯新增只读列表 + 一次复制，不动数据模型、不动 Gateway 契约。
- **回退**：删掉列表渲染即回到 v0.1 的落地页；库目录里遗留的文件无害（只是没人列出来）。播种逻辑可单独关。
- **支持话术**：「本地」= 这台机器上现成的 bot 文件；「Bot 库」= 从 hub.acowork.ai 拉取；重复点击不会多装，要多个实例用 `⋯`。

# ADR-127：托管应用的客户端界面 —— 安装拆成 host 侧服务与客户端 UI，disable 归用户

**状态**：已接受（2026-12-03；用户定案「app 是本地、文件是远程，不是 app 和文件都远程」「安装包括两部分：后端服务一部分、前端 UI 一部分」「mcp 有单独开关，安装不代表 mcp 一定打开，所以 disable 和 uninstall 的唯一区别就是安装文件还在不在；disable 只对前端生效可以避免用户操作互相影响，真要禁用可以直接 uninstall」）
**日期**：2026-12-03
**决策者**：Nicholas

**关联**：
- [ADR-116](./ADR-116-hosted-application-framework.md)（托管应用框架：进程 / 反代 / catalog / iframe 壳）
- [ADR-121](./ADR-121-hosted-app-dual-canvas.md)（双画布：用户界面 vs Agent 工作区文件）
- [ADR-115](./ADR-115-desktop-single-server-address-model.md)（Desktop 只有一个服务器地址，local / remote 是推断）
- [ADR-123](./ADR-123-gateway-unified-cache-management.md)（缓存 / 数据二分；客户端缓存的治理形状）
- [ADR-069](./ADR-069-mcp-tool-level-optin.md)（MCP 工具级授权）、[ADR-055](./ADR-055-remote-runtime-node-topology.md)（Node 服务只托管 Agent Runtime）

> 中文文档为 source of truth，英文对照同 commit 维护。

---

## 1. 决策摘要

### 1.1 一句话

**一个托管应用装两半：host 侧的服务（进程 + MCP，全 host 共享，只有 install / uninstall），和客户端侧的 UI（`ui/` bundle，按机器缓存，用户可 disable）。** disable 从 host 级开关降为用户本地开关；真要停掉服务就 uninstall。

### 1.2 关键决策表

| # | 决策 | 结论 |
|---|---|---|
| D1 | 安装职责 | 拆分后语义见 §3.1。`install` = 在 host 上装服务并落地进程；`ui_install` = 在**当前这台机器**上缓存该应用的 `ui/` bundle。两者独立、可分别完成 |
| D2 | 缓存键 | `{app_data}/acowork/app-ui/{app_id}/{fingerprint}/`。`fingerprint` 取 `GET /api/apps` 已有的 `AppDto.fingerprint`（[api.rs:126](../../../core/acowork-gateway/src/app/api.rs#L126)），不新增标识 |
| D3 | 内容来源 | 与 host 侧**同一个 `.app` 产物**（本地文件或 app gallery，二者本就同源）。客户端只解压其 `ui/` 子树；进程、`bin/`、`app.toml` 的 `[process]` / `[mcp]` 段在客户端无角色 |
| D4 | 安装状态 | 由 Desktop 派生四态，见 §3.2。状态 MUST NOT 回传 Gateway：客户端状态属于客户端，否则 host 上要存所有用户所有机器的前端状态 |
| D5 | disable | 移到客户端：本地持久化的 `hidden`，只影响自己的导航与 iframe，不影响其他用户、不影响 MCP |
| D6 | host 侧开关 | 只剩 `install` / `uninstall` 与 `mcp.auto_inject`。`AppRegistry` 的 `disabled` 集合不再有 UI 语义；若将来需要「停进程但保留文件」，另立 host 级 `stop`，不复用 disable |
| D7 | 分发路径 | Gateway 对 `ui` 通道提供可缓存、可压缩的静态字节（`Cache-Control: public, max-age=31536000, immutable` + brotli + 流式转发），内容哈希命名已满足 `immutable` 前提 |
| D8 | 缓存治理 | 客户端 bundle 缓存属**缓存类**（删了只是下次重新下载），治理形状照 ADR-123：Desktop 侧可视、可清，不由 Gateway 自报 |

### 1.3 不变量（红线）

1. **MCP 永远在原生进程里，不在 wasm 里。** wasm 只是一个 UI：`/mcp`、`/health`、`/fonts` 都是原生路由。
2. **托管应用的 UI 包 MUST NOT 依赖它所在的 origin。** 现状已满足（`openFile` / `saveFile` 的字节走 postMessage 桥，[AppFrame.tsx:208](../../../apps/acowork-desktop/src/components/apps/AppFrame.tsx#L208)；宿主按 `event.source` 校验消息而非 origin，[AppFrame.tsx:277](../../../apps/acowork-desktop/src/components/apps/AppFrame.tsx#L277)）。新增托管应用若需要后端 REST，MUST 经 host 代理或显式 base URL，不得裸用同源相对路径。
3. **app 进程 MUST 留在 Gateway 可达的 loopback 上。** 反代目标固定 `127.0.0.1:{port}`（[registry.rs:34](../../../core/acowork-gateway/src/app/registry.rs#L34)、[mcp_proxy.rs:62](../../../core/acowork-gateway/src/app/mcp_proxy.rs#L62)），Agent 的 MCP 调用走这条路。
4. **Desktop 仍然零业务逻辑。** 客户端只做「取字节、存字节、按版本喂给 iframe」。

### 1.4 明确不做

- 不把 app 进程整体搬到 Desktop 机器（MCP 立刻不可达；需要 Node 侧 app 托管 + 网关按节点路由 + NAT 后注册，属另一条路）。
- 不把 wasm 拆成「后端一份 + 前端一份」。
- 不为本地化去 fork 任何应用源码；`.app` 产物与六仓代码不变。
- 不把 disable 继续留在 host 级注册表里。

---

## 2. 背景（事实）

- **现状**：iframe 的 src 指向网关 `${getGatewayUrl()}/api/apps/{id}/ui/`（[AppFrame.tsx:147](../../../apps/acowork-desktop/src/components/apps/AppFrame.tsx#L147)），Gateway 反代到 app 进程。远程网关下，UI 包每次跨网。
- **量级**：wordcraft 的 wasm 解包 162.7MB；gzip(6) 42.8MB（3.8×），brotli(5) 30.7MB（5.3×）。当前链条上没有任何一层压缩（app 侧 `ServeDir` 与 Gateway 均无 `Content-Encoding`），Gateway 还整包缓冲（[proxy.rs:163](../../../core/acowork-gateway/src/app/proxy.rs#L163) `upstream.bytes()`）。
- **没有缓存许可**：`ui` 通道无 `Cache-Control`，而文件名是内容哈希（`wordcraft-web-16e814da5ace4a6c_bg.wasm`），本就适合 `immutable`。
- **数据面已经分离**：文档字节已经走桥传输，wasm 里没有一条 HTTP 请求（wordcraft-web 无 `fetch` / `gloo_net`，字体也走桥）。所以「app 本地、文件远程」在今天的数据通路上已经成立，缺的只是字节来源。
- **安装状态是一维的**：`AppDto` 只有 `installed_version` / `installed_at` / `fingerprint` / `origin`（[api.rs:83](../../../core/acowork-gateway/src/app/api.rs#L83)），全 host 共享；`is_enabled` / `save_disabled`（[api.rs:268](../../../core/acowork-gateway/src/app/api.rs#L268)）一经关闭，`resolve_app_port` 返回 `None`，UI 与 MCP 一起断。
- **MCP 已有独立门**：注入目录的过滤条件是 `is_enabled && m.mcp.auto_inject`（[app.rs:704](../../../core/acowork-core/src/app.rs#L704)），经 `acowork/global/mcps` 下发（[global_resources_builders.rs:354](../../../core/acowork-gateway/src/mqtt/global_resources_builders.rs#L354)），Agent 也可在 Tools 面板自行添加。**安装 ≠ MCP 打开**已经成立。

---

## 3. 决策细节

### 3.1 两半的职责

| 维度 | 归属 | 内容 | 操作 |
|---|---|---|---|
| 服务 | host（Gateway / Node） | `bin/` 进程、`/mcp`、`/health`、`/fonts`、`app.toml` 的 `[process]` `[mcp]`、app 数据 | install / uninstall |
| MCP 可用性 | host（`mcp.auto_inject`） | `acowork/global/mcps` 是否下发该 server | 开关 |
| UI | 每台机器 / 每个用户 | `.app` 里的 `ui/` 静态字节 | ui_install / disable / 清缓存 |

### 3.2 派生状态

| 状态 | 条件 | Desktop 表现 |
|---|---|---|
| `not_installed` | host 无该 app | 安装按钮 |
| `backend_only` | host 已装，本地无当前 `fingerprint` 的缓存 | 「安装界面」（partial install 提示） |
| `ready` | 两半齐、未 hide | 正常使用 |
| `ui_stale` | 本地缓存 `fingerprint` ≠ Gateway 现值 | 后台更新界面，旧界面继续可用 |

### 3.3 传输与缓存

- `ui` 通道响应：`Cache-Control: public, max-age=31536000, immutable`（`index.html` 除外，`no-cache`）；`Content-Encoding: br`（做不到预压缩时退化为按请求压缩）；`Body::from_stream` 转发，禁止全量缓冲。
- 客户端缓存命中后 MUST NOT 再访问 `ui` 通道；`index.html` 每次打开仍向 Gateway 取（版本切换的唯一入口）。

---

## 4. 后果

**正面**：远程打开 docx 只传文档字节；A 用户 disable 不影响 B 用户与 Agent；首次安装从 162.7MB 降到 brotli 后的 30.7MB 量级，后续为 0；`/mcp` 通路、Agent 的工具可用性完全不变。

**代价**：客户端多一个需要治理的缓存目录（ADR-123 形状）；`installed_version` 不再等于「用户能打开」，前端所有依赖该字段的判定要改读派生状态；`AppRegistry.disabled` 的 UI 语义要删除（`save_disabled` 仍需保留给 host 生命周期使用）。

**回滚**：把 iframe 的 src 改回网关 URL 即可恢复旧行为；客户端缓存目录可整目录删除，无数据风险。

---

## 5. 落地顺序

1. Gateway：`ui` 通道加缓存头 + brotli + 流式转发（独立可交付，先解决首开慢）。
2. Desktop：`ui` 缓存（下载 / 校验 sha384 / 解压 / 按 fingerprint 选版本）+ iframe 改指本地 origin。
3. Desktop：§3.2 四态与 UI；`disable` 改为本地 `hidden`。
4. Gateway：移除 `disabled` 的 UI 语义，`resolve_app_port` 不再被用户意愿影响。
5. 清缓存入口接入 ADR-123 形状。

---

## 6. 被否方案

| 方案 | 否决理由 |
|---|---|
| 整体安装到 Desktop 机器（app 与 Desktop 一体） | MCP 在原生进程、反代固定 loopback，远程网关与 Agent 立刻够不到；要补 Node 侧 app 托管、按节点路由与 NAT 后注册，量级与本 ADR 不在同一档 |
| 把 wasm 拆成后端一份、前端一份 | MCP 不在 wasm 里，没有可拆的第二份 |
| 只加缓存不改安装模型 | 首开仍是 100MB+ 跨网，用户要等的还是它 |
| disable 留在 host 级 | A 用户的操作会波及 B 用户与 Agent，而 MCP 已经有自己的开关，host 级 disable 没有不可替代的语义 |
| 让 Desktop 把前端状态回传 Gateway | 共享 host 上必须存所有用户、所有机器的前端状态，等于把同一个问题搬了个位置 |
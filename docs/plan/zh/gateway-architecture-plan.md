# Gateway 架构改进计划 — 代理面契约、adapter 巨石化与部署形状

> 来源：群聊议题·3「ACowork Gateway 软件架构改进点」（Architect.TB 主持，SSE / Ponytail 参与，已收口）。
> 用途：记录下一阶段的改进顺序。本文不改代码，任何条目落地前须先过 review。
> 事实基线：下列行数 / 计数均于本文件撰写时**重新实测**，核对方式见各表末列；行号会随时间漂移，引用前请复测。
> 定位：与 [runtime-turn-outcome-plan.md](docs/plan/zh/runtime-turn-outcome-plan.md)（议题·2 产物）同级；[gateway-layering-debt.md](docs/plan/zh/gateway-layering-debt.md) 里的 G-001–G-019 已收口，本文不重述。

---

## 1. 背景与结论摘要

Gateway 的分层债收得比 Runtime 还干净——ADR-133 四个面就位，G-001–G-019 全部收口，[gateway-layering-followups.md](docs/plan/zh/gateway-layering-followups.md) 里只剩三条「明确不做」。**真正的债在分层之后，有三处**：① **代理面同构重复**——11 个反代面各写一套目标解析 / 鉴权注入 / 超时 / 错误映射（`build_trusted_headers` 在 4 个文件里各写一遍，`adapter/http` 下 `StatusCode::` + `timeout` 共 461 处）；② **adapter 巨石化**——`adapter/http` 一个目录 45,557 行 / 55 个文件，前 5 名合计 15,579 行，而 40 条红线里没有一条管文件长度；③ **部署形状**——单进程里装着嵌入 broker、5 个 sidecar supervisor、11 个反代面、包管理、ACL、intent 路由与 group panel kernel，它同时是控制面与全系统唯一的数据传输总线，**这条耦合红线管不到**。收口结论：**先做 plane × surface 拓扑矩阵测试（最便宜、不需要任何人同意枚举怎么设计），再统一上游失败契约，然后才是通用反代接缝与拆巨石。**

---

## 2. 现状证据（实测）

### 2.1 大盘

| 对象 | 实测值 | 核对方式 |
|---|---|---|
| `core/acowork-gateway/src` `.rs` | **196 个** | `find core/acowork-gateway/src -name '*.rs' \| wc -l` |
| 同上总行数 | **103,382 行** | PowerShell 逐文件 `(Get-Content $f).Count` 求和 |
| `adapter/` | 93 文件 / 63,656 行 | 同上，按目录聚合 |
| `adapter/http/` | **55 文件 / 45,557 行**（全 crate 的 44%） | 同上 |
| `middleware/` | 72 / 28,646（其中 `domain` 61 / 25,694） | 同上 |
| `startup/` | 5 / **6,037**（`mod.rs` 2,099 + `node_manager.rs` 1,674 + `state.rs` 1,022 + 其余 1,242） | 同上 |
| `service/` · `model/` | 17 / 2,224 · 6 / 2,628 | 同上 |
| `dev/ci.sh` 红线 | **40 条**，其中 **0 条**是单文件行数 | `grep -c '^run_.*redline()' dev/ci.sh` |

> **核对口径警告**：`agents.rs` 是 **4,490 行**（整文件）。上一轮讨论里出现的 2,216 是**行长 ≥ 40 字符的行数**——实测 `($lines \| Where-Object Length -ge 40).Count` = 2216，同一文件的另一种计数。两者都不是错数，但混用会凭空多出一倍误差。**本文所有行数一律指整文件行数。**

### 2.2 单文件 Top（整文件行数；「测试起」= `#[cfg(test)]` 行号）

| 文件 | 总行 | 测试起 | 生产 | 测试 |
|---|---|---|---|---|
| [adapter/http/agents.rs](core/acowork-gateway/src/adapter/http/agents.rs) | **4,490** | 2,954 | 2,953 | 1,537 |
| [adapter/http/models_api.rs](core/acowork-gateway/src/adapter/http/models_api.rs) | **3,412** | 2,309 | 2,308 | 1,104 |
| [adapter/http/proxy.rs](core/acowork-gateway/src/adapter/http/proxy.rs) | **3,241** | 2,079 | 2,078 | 1,162 |
| [adapter/http/embedding_api.rs](core/acowork-gateway/src/adapter/http/embedding_api.rs) | 2,292 | 1,578 | 1,577 | 714 |
| [adapter/mqtt/dispatch/mod.rs](core/acowork-gateway/src/adapter/mqtt/dispatch/mod.rs) | 2,259 | 1,005 | 1,004 | 1,254 |
| [adapter/http/intent/chat.rs](core/acowork-gateway/src/adapter/http/intent/chat.rs) | 2,144 | 1,908 | 1,907 | 236 |
| [model/config.rs](core/acowork-gateway/src/model/config.rs) | 2,137 | — | — | — |
| [startup/mod.rs](core/acowork-gateway/src/startup/mod.rs) | 2,099 | 2,005 | 2,004 | 94 |
| [adapter/http/nodes_api.rs](core/acowork-gateway/src/adapter/http/nodes_api.rs) | 1,997 | 834 | 833 | 1,163 |
| [adapter/http/intent/project.rs](core/acowork-gateway/src/adapter/http/intent/project.rs) | 1,974 | 1,202 | 1,201 | 772 |
| [startup/node_manager.rs](core/acowork-gateway/src/startup/node_manager.rs) | 1,674 | — | — | — |

`adapter/http` 前 5 名（agents / models_api / proxy / embedding_api / intent·chat）合计 **15,579 行**。核对方式：`(Get-Content $f).Count` + `grep -n '^#\[cfg(test)\]' $f | head -1`。

### 2.3 反代面清单 —— 实测 **11 个**（讨论里说的「12 个」把两个管理 API 也算进去了）

| 面 | 文件 | 行数 | plane 感知 | 出站 |
|---|---|---|---|---|
| agent HTTP 反代 | [proxy.rs](core/acowork-gateway/src/adapter/http/proxy.rs) | 3,241 | ✅ 问 `plane()`（[:484](core/acowork-gateway/src/adapter/http/proxy.rs#L484)），流式自己泵字节 | 共享 `runtime_http_client()` 30s/5s + `runtime_stream_http_client()` 无总超时 |
| shell HTTP + WS | [shell_proxy.rs](core/acowork-gateway/src/adapter/http/shell_proxy.rs) | 1,078 | ✅ 问 `plane()`（[:292](core/acowork-gateway/src/adapter/http/shell_proxy.rs#L292)） | 共享 `relay_proxy_client()` + 自写 `UPSTREAM_CONNECT_TIMEOUT` 5s / `FORWARD_TIMEOUT` 10s |
| LSP relay（WS + HTTP） | [lsp_proxy.rs](core/acowork-gateway/src/adapter/http/lsp_proxy.rs) | 508 | ❌ 直读 `node.info.http_endpoint`（[:203](core/acowork-gateway/src/adapter/http/lsp_proxy.rs#L203)-245） | 共享 `relay_proxy_client()` 5s connect |
| LSP registry admin | [lsp_admin_proxy.rs](core/acowork-gateway/src/adapter/http/lsp_admin_proxy.rs) | 427 | ✅ 走 `transport.call()`（[:181](core/acowork-gateway/src/adapter/http/lsp_admin_proxy.rs#L181)） | 接缝 `DEFAULT_CALL_TIMEOUT`；安装类请求显式无超时 |
| memory | [memory_proxy.rs](core/acowork-gateway/src/adapter/http/memory_proxy.rs) | 724 | 不适用（本机 sidecar） | 共享 `runtime_http_client()` |
| pm | [pm_proxy.rs](core/acowork-gateway/src/adapter/http/pm_proxy.rs) | 894 | 不适用 | 同上 |
| doc | [doc_proxy.rs](core/acowork-gateway/src/adapter/http/doc_proxy.rs) | 870 | 不适用 | 同上 |
| user | [user_proxy.rs](core/acowork-gateway/src/adapter/http/user_proxy.rs) | 737 | 服务面不适用；**但 [:299](core/acowork-gateway/src/adapter/http/user_proxy.rs#L299) 有一处 agent 直拨 ❌** | 同上 |
| hosted app MCP | [adapter/app/mcp_proxy.rs](core/acowork-gateway/src/adapter/app/mcp_proxy.rs) | 469 | 不适用（本机 app 进程） | 共享 `runtime_http_client()` |
| hosted app HTTP（ADR-116） | [adapter/app/proxy.rs](core/acowork-gateway/src/adapter/app/proxy.rs) | 509 | 不适用 | 共享（SSE 面用 stream 版，[:188](core/acowork-gateway/src/adapter/app/proxy.rs#L188)） |
| tunnel 字节泵（ADR-134） | [adapter/node_tunnel/http_proxy.rs](core/acowork-gateway/src/adapter/node_tunnel/http_proxy.rs) | 102 | 它**就是** tunnel 那条腿 | — |

被讨论误计为「代理面」的两个是**管理 API，不是透传面**：[adapter/http/relay_api.rs](core/acowork-gateway/src/adapter/http/relay_api.rs)（104 行，relay enable/disable/status）、[adapter/http/embedding_api.rs](core/acowork-gateway/src/adapter/http/embedding_api.rs)（2,292 行，embedding 模型下载/选择/状态）。它们的体积与出站 client 仍算进 §2.5，但不进「反代接缝」的合并范围。

### 2.4 错误契约现状：同一根因，三种答案

| 证据 | 实测 | 核对方式 |
|---|---|---|
| `adapter/http` 下 `StatusCode::` + `timeout` | **461 处 / 42 个文件**（`StatusCode::` 345 + `timeout` 116） | `grep -roh 'StatusCode::' . \| wc -l` 与 `grep -roh timeout . \| wc -l`，递归含 `intent/` 子目录 |
| `proxy.rs` / `shell_proxy.rs` 各写一套 | 46 处 / 32 处 | `grep -o 'StatusCode::\|timeout' <file> \| wc -l` |
| 单文件内多码并存 | [memory_proxy.rs](core/acowork-gateway/src/adapter/http/memory_proxy.rs)：400×2、500×2、502×1、503×2 | `grep -o 'StatusCode::[A-Z_]*' memory_proxy.rs \| sort \| uniq -c` |
| 根因同码不同 | 「memory service 没起来」→ 503 + `Retry-After: 2`（[:178](core/acowork-gateway/src/adapter/http/memory_proxy.rs#L178)）；连接失败 → 502 且把 `e.to_string()` 原文吐给前端（[:230](core/acowork-gateway/src/adapter/http/memory_proxy.rs#L230)/[:233](core/acowork-gateway/src/adapter/http/memory_proxy.rs#L233)） | 读码 |
| 前端只认 503 | `with503Retry` 只对 503 重试，502/500 是终态（[lib/httpRetry.ts](apps/acowork-desktop/src/lib/httpRetry.ts)），所以同一根因走哪条码路径，决定用户看到「转圈」还是「报错」 | 读码 |
| 已有结构化错误机制 | [core/acowork-core/src/error_codes.rs](core/acowork-core/src/error_codes.rs) 的 `StructuredErrorBody` + **封闭 5 码**（`dependency_not_ready` / `operation_uncertain` / `operation_expired` / `resource_version_conflict` / `handshake_timeout`）+ `RetryHint`，挂在 [routes.rs](core/acowork-gateway/src/adapter/http/routes.rs) `ApiError.structured` | 读码 |

**结论**：机制已经存在（ADR-059 §6.3），缺的是**一套描述「上游没起来 / 节点不通 / 上游超时」的码**，以及 blame 这条轴。今天这 5 个码一个都不覆盖代理面的失败。

### 2.5 出站 client：25 处自造 / 19 个文件，另有 3 个共享单例在跑

| 证据 | 实测 | 核对方式 |
|---|---|---|
| `reqwest::Client::builder()` | **24 处 / 18 文件** | `grep -rn 'Client::builder()' src --include=*.rs \| wc -l` |
| `reqwest::Client::new()` | **1 处 / 1 文件**（`middleware/domain/intent/chat_client.rs:181`） | 同上 |
| 合计 | **25 处 / 19 文件** | 两式取并集 |
| 5 个 supervisor 各自造 | `memory_supervisor.rs:293` · `pm_supervisor.rs:273` · `user_supervisor.rs:472` · `doc_supervisor.rs:303` · `embed_supervisor.rs:50/71` | 同上 |
| 其余（含下面两个共享单例本身） | `models_api.rs` 4 处 · `startup/self_update.rs` 2 处 · `proxy.rs` 2 处（即下述两个单例）· `adapter/app/api.rs` · `provider_api.rs` · `embedding_providers.rs` · `probe/runner.rs` · `hosted_app/supervisor.rs` · `service/node_transport.rs` | 同上 |
| 已存在的共享单例 | `runtime_http_client()`（[proxy.rs:2004](core/acowork-gateway/src/adapter/http/proxy.rs#L2004) 30s/5s + `no_proxy()`）· `runtime_stream_http_client()`（[:2023](core/acowork-gateway/src/adapter/http/proxy.rs#L2023) 无总超时）· `relay_proxy_client()`（[lsp_proxy.rs:268](core/acowork-gateway/src/adapter/http/lsp_proxy.rs#L268) 5s connect，被 lsp + shell 共用） | 读码 |
| 共享单例的使用面 | 12 个文件（全在 `adapter/`） | `grep -rln 'runtime_http_client\|runtime_stream_http_client'` |

> 上一轮讨论给的「20+ / SSE 估 25 处 / 19 文件（被 head_limit 截断）」——实测落在 SSE 的估计上：**25 处 / 19 文件**。
> **分层约束**：`run_gateway_layer_redline` 禁止 `middleware/domain` 引用 `crate::adapter::http`。所以「AppState 挂一个 client」的工厂**不能放在 `adapter/http/proxy.rs`**，否则 5 个 supervisor 拿不到；必须落在 `service/` 或 `middleware/common`。

### 2.6 G-019 接缝与现存旁路（实测）

接缝：[middleware/domain/mqtt_control/node_transport.rs](core/acowork-gateway/src/middleware/domain/mqtt_control/node_transport.rs)（347 行，`NodeDataPlane{Tunnel, Direct{endpoint}, Unavailable{reason}}` + `decide_plane` + `MAX_NODE_BODY` 32 MiB / `CONNECT_TIMEOUT` 5s / `DEFAULT_CALL_TIMEOUT` 30s）与 [service/node_transport.rs](core/acowork-gateway/src/service/node_transport.rs)（778 行，`NodeTransportService::{plane, tunnel_open, call, package_download_url}`）。接缝自述边界：「Scope of the seam is the **buffered control-plane call** … forcing them through a buffered call would break them, not unify them」。

| 已接缝（7 文件 / 10 处） | 旁路（**实测 5 处 / 3 文件**） |
|---|---|
| `proxy.rs:484/1812`、`shell_proxy.rs:292`、`lsp_admin_proxy.rs:181`、`agents.rs:579/1854`、`cache_api.rs:319/353`、`fs_browse.rs:353`、`nodes_api.rs:529` | ① [intent/project.rs:708/719](core/acowork-gateway/src/adapter/http/intent/project.rs#L708)、[:877/889](core/acowork-gateway/src/adapter/http/intent/project.rs#L877)、[:922/935](core/acowork-gateway/src/adapter/http/intent/project.rs#L922) 直拨 agent 端点；② [user_proxy.rs:299/312](core/acowork-gateway/src/adapter/http/user_proxy.rs#L299) 直拨 agent 端点（**G-019 未列，本次新发现**，fire-and-forget，失败只 warn）；③ [lsp_proxy.rs:203](core/acowork-gateway/src/adapter/http/lsp_proxy.rs#L203)-245 直读 `node.info.http_endpoint` |

- 旁路的失效机制在 `proxy.rs` 里被写明白了：「never fall through to a loopback advertise on a non-local node (would hit the Gateway host)」——旁路正好落在这条禁令里：`get_endpoint()` 拿的是 Runtime 经 `acowork/agents/{id}/http_endpoint` 发布的**节点本地**地址（[dispatch/mod.rs:235](core/acowork-gateway/src/adapter/mqtt/dispatch/mod.rs#L235)），Gateway 一拨就是拨自己。
- `lsp_proxy` 的失效是**已知且有断言**的：[lsp_proxy.rs:463](core/acowork-gateway/src/adapter/http/lsp_proxy.rs#L463) `lsp_is_503_when_node_tunnel_online` 直接断言 tunnel 在线时返回 503 `lsp_tunnel_disabled`。这是「远程拓扑受限」的显式记账，不是意外。
- **口径更正**：G-019 记录的第三条旁路 `adapter/http/chat_blocks.rs:710` **已不存在**——该文件 1,696 行在提交 `1f508d33c`（2026-12-25，refactor(gateway): retire the chat block projection endpoint and cache）整文件删除，旁路随文件消失。同理 G-019 里的 `lsp_proxy.rs:236` 行号已漂移（现行号见上表）。

---

## 3. 核心分歧与裁决

| 分歧点 | SSE | Ponytail | 裁决 |
|---|---|---|---|
| 要不要一个参数化通用反代组件 | 做；合并 doc/pm/user/memory/shell 五个同构代理，可砍 3000+ 行（五个体量合计 **4,303 行**，实测） | 反对统一转发实现：重复的是**超时预算与流式语义**，本来就不该一样（memory 是本机守恒调用、shell 是交互长连接、LSP 是会话态双向）；抽成一个后最可能的结果是「给 LSP 用上了 memory 的短超时」，多出一类难复现的断连 | **诊断是 SSE 的，风险是 Ponytail 的，解法是把管道切开**（见下） |

**裁决：可共享的与必须各自声明的，分开。**

- **可共享**：目标解析（plane 判定）、鉴权注入、错误 → 对外契约映射、出站观测、连接池。
- **必须每面各自声明**：超时预算、重试策略、流式 / 背压语义。

**硬验收条件（不可协商）**：descriptor 方案**禁止**为超时 / 重试 / 流式提供默认值——缺任一策略字段就**不许编译通过**。理由是今天这些差异是散在各文件里、没人对齐过的**隐式事实**（§2.3 表里 5s/10s/30s/无超时并存就是证据），去掉默认值之后合并反而**提高**它们的可见性。Ponytail 真正担心的是「一个共享默认悄悄套到所有人身上」，而无默认值的 descriptor 正好消除它。

**这一裁决有代码背书**：接缝模块自己就写了「强制流式面走 buffered 调用会打断它们，而不是统一它们」（[service/node_transport.rs:9](core/acowork-gateway/src/service/node_transport.rs#L9) 起的模块文档）。通用反代接缝的边界应与它一致：**递送策略，不吞掉流**。

---

## 4. 主持独立判断（与两位参与者观点无关，单成章）

### 4.1 Gateway 是「进程内微服务」，却没有微服务的隔离性 —— 这是部署形状问题，不是分层问题

单进程 `acowork-gateway` 里同时装着：嵌入的 rumqttd broker（[adapter/mqtt/broker.rs](core/acowork-gateway/src/adapter/mqtt/broker.rs) 1,407 行）、5 个 sidecar supervisor（memory / pm / user / doc / embed，`middleware/domain/lifecycle` 共 11 文件 4,150 行）、11 个反代面、包注册表、ACL（`permission.rs` 1,638 行）、intent 路由（`middleware/domain/intent` 11 文件 3,952 行）、group panel kernel（`middleware/domain/group_panel` 4 文件 1,974 行）、cron（1,783）、vault（1,394）、probe（3,843）、hosted app 监督（2,084）、node 控制面（`mqtt_control` 3,414）。**它既是控制面，又是全系统唯一的数据传输总线**：任何一个 supervisor 或 dispatch 分支把进程搞崩，代价是所有 agent 通信同时断，包括那些没在干活的。这条耦合 `run_gateway_layer_redline` / `run_gateway_fs_redline` 一条也管不到——红线管的是「谁引用谁」，不是「谁和谁共享一个崩溃域」。

**待核实项的实测结论 —— 有没有写明「什么时候该把 broker 拆出去」？未找到退出条件，只找到三条「将来可以」**：

| 出处 | 原文（节录） | 是退出条件吗 |
|---|---|---|
| [docs/adr/zh/ADR-033-mqtt-replace-grpc-websocket.md:212](docs/adr/zh/ADR-033-mqtt-replace-grpc-websocket.md#L212) 风险表 | 「rumqttd v0.x API 变动 \| 低 \| … 且 mosquitto 为备选，可随时切换」 | 否（是升级逃生通道） |
| [docs/adr/zh/ADR-055-remote-runtime-node-topology.md:914](docs/adr/zh/ADR-055-remote-runtime-node-topology.md#L914) 风险表 | 「Gateway 单点依旧（broker + HTTP 入口都在 Gateway 机器）\| 低 \| … **broker 可外置（mosquitto）作为后续演进**」 | 否（无判据、无阈值） |
| [docs/adr/zh/ADR-055:922](docs/adr/zh/ADR-055-remote-runtime-node-topology.md#L922) 范围声明 | 「Gateway 自身 HA（broker 外置 mosquitto + HTTP 无状态化 + DNS/VIP/负载均衡）与多 Gateway federation … 是明确的**范围外演进议题，需要时另立 ADR**」 | 否（「需要时」= 循环条件） |

`docs/adr/zh/` 与 `docs/design/zh/` 里没有任何一条 ADR 讨论 Gateway HA / broker 外置并给出触发判据（`ls docs/adr/zh` 无对应条目；`grep` 命中仅上述三处 + ADR-064 的一句职责声明）。**这就是待补的 ADR 缺口**：现状是「需要时另立 ADR」，但没有一处定义什么叫「需要时」。建议的判据形状（供新 ADR 用，不是本文结论）：多中继 SaaS 上线、单 Gateway 承载节点数越过某阈值、或出现「非活动 agent 的通信随 Gateway 一起断」这一具体故障。参考 [relay-saas-multi-tenant-plan.md](docs/plan/zh/relay-saas-multi-tenant-plan.md) 的 G10（第二节点 + 每节点独立域名）——它与这条缺口撞在同一个排期上。

### 4.2 拓扑正确性没有测试面，这才是三处旁路能活到今天的原因

旁路不是被看漏，是**没有任何东西会失败**：11 个反代面各自手写 plane 判定，就没有一张 `{代理面} × {local / node / relay}` 的矩阵测试，所以「本地全绿、跨机才炸」不是运气差，是没有断言。补上矩阵后，未来任何一次手写 plane 的冲动都会被 CI 挡住；不补，下次还会在别的面看到同样的旁路。

**待核实项的实测结论 —— 现状是「部分」，不是「没有」**：

| 测试面 | 覆盖了什么 | 覆盖不到什么 |
|---|---|---|
| [adapter/node_tunnel/wan_e2e.rs](core/acowork-gateway/src/adapter/node_tunnel/wan_e2e.rs)（1,316 行） | **真** `/node-tunnel` mount：agents 列表 + workspace 文件 R/W + shell WS 走 tunnel；50 请求 soak 单流复用；断流故障注入 | 只覆盖 `proxy.rs`(agents) + `shell_proxy` 两个面 |
| [tests/relay_full_path_e2e.rs](core/acowork-gateway/tests/relay_full_path_e2e.rs) + [tests/relay_client_e2e.rs](core/acowork-gateway/tests/relay_client_e2e.rs) | relay 域 → 隧道 → Gateway **自己的** HTTP 监听面（`/health`、`/api/fs/browse`、`/api/debug/mqtt/start`）+ MQTT bridge + 拆除后 502 | 不是逐 agent 的反代面 |
| [adapter/http/shell_proxy_bridge_e2e.rs](core/acowork-gateway/src/adapter/http/shell_proxy_bridge_e2e.rs) | WS 桥字节 / 1009 / 1011 契约 | `via_tunnel: false`，只用 Direct |
| [tests/git_proxy_e2e.rs](core/acowork-gateway/tests/git_proxy_e2e.rs)、[tests/user_proxy_e2e.rs](core/acowork-gateway/tests/user_proxy_e2e.rs) | 本地假 Runtime / 真进程链 | 单一 plane，无切换 |
| 单元级 | [adapter/node_tunnel/routing.rs](core/acowork-gateway/src/adapter/node_tunnel/routing.rs)（100 行）的 plane 判定、`node_transport.rs` 的决策表、`lsp_proxy.rs:463` 的 503 断言 | 只证明「判定函数对不对」，不证明「面接没接上」 |

**关键数字**：`grep -rn 'node_transport\|NodeDataPlane\|via_tunnel' core/acowork-gateway/tests/` → **0 命中**。集成测试目录里**没有任何一条**断言 plane 决策；plane 只在 `src/` 内联测试里被摸过。三个 plane 各自有测试，**没有矩阵**——这正是 §5 #10 要补的东西。

### 4.3 与两位都唱反调的三点

**(a) 反对把拆巨石排到最后当低风险填充。** `agents.rs` 4,490 行（生产 2,953 / 测试 1,537）正是 agent-private data 跨 Runtime 边界最密集的地方，也最可能藏着 fs 越界；拆它的目的不是美学，而是让**边界审查**在物理上成为可能——4,490 行没人 review 得动，grep 红线在这么长的文件里只是形式。
**待核实项的实测结论 —— agents.rs 里有没有直接 fs 访问？有 fs 调用，但 0 处 agent-private 数据访问**：实测 11 行命中 `std::fs|tokio::fs`，全部落在包注册表与临时暂存区——registry 读（[:942](core/acowork-gateway/src/adapter/http/agents.rs#L942)）、上传暂存与 `Drop` 清理（:1769/:1781/:1790）、registry 建目录与落盘（:1829/:1864/:1884），另 4 行在测试模块（:3011/:3012/:3187/:3188）。红线 grep 在该文件命中 2 处（[:1924](core/acowork-gateway/src/adapter/http/agents.rs#L1924) 拼 workspace 展示串、[:2078](core/acowork-gateway/src/adapter/http/agents.rs#L2078) 取 `file_name()` 当 instance id），都是**字符串派生，不读写磁盘**。所以「藏着 fs 越界」这句在今天是**没有证据的**；但同一条审查路径上更硬的结论是：**没有任何类型阻止下一个人在这里加一行读 `install_path` 的代码**（见 §4.4）。

**(b) 对 Ponytail：统一错误契约方向对，但没回答「统一之后谁来保证新代理面不会又自己造一套」。** 答案是接缝。所以 #1 与 #4 不是二选一：#1 定义契约，#4 让契约变成**写新代理时绕不过的东西**；只做到 #1，一年后 11 个面会变成 14 个面，每个都「基本遵守」。

**(c) 若只能做一件事：先做 plane × surface 矩阵测试。** 它比 #1 还便宜——不需要任何人同意枚举怎么设计，而且会**一次性告诉我们另外 9 个面在远程拓扑下现在是坏是好**。今天这个信息完全没有（§4.2 的 0 命中就是证据），而多中继 SaaS 的排期正建立在「应该是好的吧」上面。

### 4.4 保留项：fs 边界靠 grep 维持，不靠类型（安全属性，不该排在重构队列里等）

`run_gateway_fs_redline`（[dev/ci.sh:515](dev/ci.sh#L515)）挡的是「Gateway 不许直接 fs 读写 agent-private data」（ADR-009 §5），`memory_proxy` 是 ADR-101 的唯一入口。**但它是文本匹配**：

- 检查是**同一行内**的两段 grep（`install_path` 命中行再要求出现 `Path::new|PathBuf::from|\.join(|fs::read|fs::write|canonicalize|\.exists(`）。把路径存进变量、下一行再 `fs::read(p)`，两段就都命不中——逃逸不需要绕开逻辑，只需要换个换行。
- 它靠**行数天花板**维持而不是靠禁止：`ADR009_FS_CEILING` 为 `startup/mod.rs:2` / `adapter/http/agents.rs:4` / `adapter/mqtt/dispatch/reconcile.rs:2`。**实测当前命中**：`agents.rs` 2 处（[:1924](core/acowork-gateway/src/adapter/http/agents.rs#L1924)/[:2078](core/acowork-gateway/src/adapter/http/agents.rs#L2078)）、`reconcile.rs` 2 处（:67/:156）、`startup/mod.rs` 0 处——都在天花板下，而天花板本身**分不清**「派生展示串」和「读文件」：agents.rs 的那 2 处就是无害的字符串派生。
- 类型系统里没有任何东西表达「这份数据只能经 Runtime HTTP 拿」；`install_path` 是 node-local 这件事只写在文档里。

---

## 5. 行动清单（10 项，按依赖排序；编号沿用收口结论，不表示执行顺序）

| # | 行动 | 前置 | 验收 | 备注 |
|---|---|---|---|---|
| **10** | 补 plane × surface 拓扑矩阵测试 | 无 | 每个 plane × 每个 plane-sensitive 面一条；CI 可见；**先产出「另外 9 个面在远程拓扑下是好是坏」这张表** | 可以最先做：不需要先对齐枚举设计。若十项里只做一件，就做它（§4.3c） |
| **1** | 统一上游失败契约：`cause`（本机服务未起 / 节点离线 / 上游超时 / 未授权 / 参数错）+ `retryable` + `blame`（我的配置 / 平台 / 网络）；11 个面各自映射，前端只认一个类型 | 无 | 同一根因（如「那个服务没起来」）在全站只有一个 `cause`；`error_codes.rs` 的封闭码集合新增上游类码而不是复用 5 个协议码 | 是 [runtime-turn-outcome-plan.md](docs/plan/zh/runtime-turn-outcome-plan.md) 里 `TurnOutcome` 在网关侧的对应物，但更便宜：不动任何 proxy 转发逻辑，只在边界归类。`adapter/node_tunnel/routing.rs` 给 `/api/nodes` 的 link-mode 标签已是雏形。顺手把 `detail: e.to_string()` 这类内部错误原文从响应体里摘掉 |
| **2** | 并行：intent 面旁路迁进 `NodeTransportService` 接缝（`intent/project.rs` 3 处）+ `user_proxy.rs:299` 那处新发现的直拨；`lsp_proxy.rs` 的 WS 旁路殿后 | 无（与 #1 正交） | 跨机拓扑测试（#10 的矩阵）从红转绿；**零行为变更** | 纯迁移。intent 面是跑得最多的 agent 间通路，一旦调度到远端节点/relay 这几条第一批断，断法最坏（本地全绿、跨机才炸）。分类标签用「**远程拓扑受限**」而不是「分层债」——两者排期理由完全不同。验收不靠行为数据基线，所以与 #1 可并行 |
| **3** | 共享出站 reqwest client：一个工厂（`service/` 或 `middleware/common`，**不能放 `adapter/http`**），AppState 挂一个，各处 `clone()` 共享池 + per-purpose 配置派生 | 无 | 25 处 / 19 文件降到 1 个工厂 + 显式派生；连接池数可数 | 小改动、全站收益：Windows 上每次冷池都是实打实的握手成本。注意 3 个共享单例（30s/无总超时/5s connect）已经被 12 个文件用着，别把它们也当重复砍掉 |
| **4** | 通用反代接缝：descriptor（目标解析函数 + 路径重写 + 鉴权方案 + 是否流式 + 超时/重试策略，**无默认值**），先合并 doc/pm/user/memory/shell（4,303 行） | **#1**（错误契约先定义）；#3 建议先行 | 硬条件见 §3：缺任一策略字段不可编译；合并后每面的超时/重试在 descriptor 上可读 | 现在给所有代理加一个统一重试预算要改 11 个文件。承接 §3 裁决：只共享管道，不共享超时与流式语义 |
| **5** | 拆 adapter 巨石：`agents.rs` 4,490 / `models_api.rs` 3,412 / `proxy.rs` 3,241 / `dispatch/mod.rs` 2,259 / `embedding_api.rs` 2,292 / `intent/chat.rs` 2,144 → 按资源拆挂载式子 router，并给单文件设行数阈值红线 | 无 | 零行为变更、独立 commit；红线入口 `run_all_redlines` | 光 `adapter/http` 前五名就 15,579 行。40 条红线管住了「不许跨层调用」，没管住「单文件不许长成一栋楼」。按 §4.3a，拆 `agents.rs` 另有边界审查收益，不算机械填充 |
| **6** | startup 收编：`node_manager.rs` 业务部分迁 `middleware/domain/node/`，`startup` 只留组装 | 无 | `startup/` 只依赖 `service` 与 domain，不再承载业务；`Gateway::run` 从 1,746 行单函数降下来 | `startup/mod.rs` 2,099 + `node_manager.rs` 1,674 + `state.rs` 1,022 ≈ 4,795 行，`startup` 正在变成第二个 domain 层。黑板模式的隐性成本：每加一个服务要同时动 `state.rs` 和 `startup/mod.rs`，新逻辑就近写在 startup 里越滚越大。**G-017 dual-wire 本身搁置不变** |
| **7** | 把 G-017 与 followups 里两条「明确不做」的触发条件写进**代码注释**，并挂产品里程碑 | 无 | 触发条件在 `Intent plane` / MQTT dispatch 接线处与 supervisor 定义处就地可见 | 触发条件只写在 `docs/plan/` 里会腐烂：真正去改接线的人（或 AI）不会先读 plan，会照着现有 dual-wire 模式再写一个新的双接线字段。要具体到「多中继 SaaS 上线、plane 需按中继路由时」，不是「等哪天要改接线」 |
| **8** | fs 边界从 grep 升级为类型约束（新类型/私有字段 + 只经 Runtime HTTP 拿数据） | 无 | 「读 install_path 的磁盘」在编译期不可表达，`ADR009_FS_CEILING` 的天花板退役 | 安全属性，不该排在重构队列里等（§4.4）。今天这条红线是行内文本匹配 + 行数天花板，换行即可逃逸 |
| **9** | PRD 补一条：流式面断线续传的对外承诺（哪些面可续、续多久、续不上时用户看到什么） | 无 | 每个流式面有明确取值，且与实现一致 | 中继/弱网下用户最直接的体验是「断了会不会接着来」，现在每个面有自己的答案。统一的是**对外承诺**，不是实现；零代码成本 |

---

## 6. 依赖关系

```mermaid
flowchart LR
  T10["#10 plane × surface 矩阵测试（最便宜，先做）"]
  T1["#1 统一上游失败契约"]
  T3["#3 共享出站 client（工厂落在 service/common）"]
  T2["#2 intent 面旁路迁入接缝（可并行）"]
  T4["#4 通用反代接缝 + 无默认值 descriptor"]
  T5["#5 拆 adapter 巨石（机械，可并行）"]
  T6["#6 startup 收编"]
  T7["#7 触发条件写进代码注释"]
  T8["#8 fs 边界类型化（安全，不排队）"]
  T9["#9 PRD 流式续传承诺"]

  T10 -->|"矩阵先给出坏面清单"| T2
  T1 --> T4
  T3 --> T4
  T10 -.->|"回归断言"| T4
  T5 -.->|"agent 面边界可审查"| T8
```

**为什么 #10 必须早于 #2 与 #4**：矩阵测试是唯一能在合并前后都当断言用的东西——#2 迁移完是它转绿，#4 合并完是它没变红。没有它，#2 的验收只能靠「我觉得这样应该通」。
**为什么 #4 必须等在 #1 与 #3 之后**：descriptor 的「错误 → 对外契约映射」这一格，契约没定义就是空函数；「连接池」这一格，没有统一工厂就只能在 descriptor 里再管一份 client。
**为什么 #5 / #6 可以并行**：零行为变更、可按机制 review，但**搬迁 commit 必须独立**，不要把「搬文件」和「改行为」塞进同一个 diff。

---

## 7. 风险提醒

1. **descriptor 一旦有默认值，裁决作废**。§3 的验收条件是「缺字段就编译不过」。允许一个 `Default for TimeoutPolicy` 就等于把 Ponytail 担心的「共享默认悄悄套到所有人身上」原样实现；review 时要专门查这一条。
2. **#3 的工厂放错层会被红线挡回来**。`middleware/domain` 不能引用 `crate::adapter::http`（`run_gateway_layer_redline`），5 个 supervisor 拿不到 `adapter` 里的单例。工厂必须在 `service/` 或 `middleware/common`。
3. **别把已共享的三件东西当重复砍掉**。`runtime_http_client` / `runtime_stream_http_client` / `relay_proxy_client` 已被 12 个文件使用，语义各不相同（30s 总超时 vs 无总超时 vs 5s 连接）。合并要按「per-purpose 派生」走，不是合成一个。
4. **#2 的「零行为变更」很脆**：`intent/project.rs` 三处都是 fire-and-forget 且失败只记录，迁进接缝后失败语义会变成显式错误。迁移 commit 与错误语义 commit 要分开。
5. **`user_proxy.rs:299` 那处新发现的旁路不在任何清单里**。它失败时只 `tracing::warn`，跨机部署下 chat-usage 清理会静默丢失——不修也不会有人报 bug，只会慢慢积累脏账。
6. **矩阵测试会一次性暴露不止一处坏面**。这是好事，但要预留处置路径：若 lsp 之外的第二个面在 relay 下失败而短期不能修，需要像 `lsp_tunnel_disabled` 那样给**显式的 503 + 码**，而不是让它继续随机失败。
7. **行数红线别设成「报警」**。`runtime-turn-outcome-plan.md` 已提过同一风险：没有断言的阈值只会诱导把测试挪进别的文件凑数。阈值要配合「生产行数」口径（`#[cfg(test)]` 之前），否则 `nodes_api.rs` 这类测试占 58% 的文件会被误伤。
8. **实测值与讨论数字不一致处**（一律以 §2 为准）：`agents.rs` 2,216 → **4,490**；反代面「12 个」→ **11 个**（`relay_api` / `embedding_api` 是管理 API）；`adapter/http` 错误码计数 445/40 → **461/42**；出站 client「20+」→ **25 处 / 19 文件**；G-019 的 `chat_blocks.rs:710` **已删除**、`lsp_proxy.rs:236` 行号已漂移到 140/248。

---

## 8. 与现有文档的关系

| 文档 | 关系 |
|---|---|
| [docs/plan/zh/gateway-layering-debt.md](docs/plan/zh/gateway-layering-debt.md) | 本文**不重复** G-001–G-019。只在 §2.6 引用 G-019 的接缝与它的「剩余旁路」清单，并**更正**其中两条已失效的记录。G-017 的搁置结论原样有效 |
| [docs/plan/zh/gateway-layering-followups.md](docs/plan/zh/gateway-layering-followups.md) | 三条「明确不做」保持有效。本文 #7 只要求把它们的触发条件**下移到代码注释**，不改判「不做」 |
| [docs/plan/zh/runtime-turn-outcome-plan.md](docs/plan/zh/runtime-turn-outcome-plan.md) | 议题·2 产物，本文同级同格式。#1 的 `cause`/`retryable`/`blame` 是 `TurnOutcome` 在网关侧的对应物；#5 的单文件行数红线与它 R-3 的诉求同源 |
| [docs/plan/zh/relay-saas-multi-tenant-plan.md](docs/plan/zh/relay-saas-multi-tenant-plan.md) | 多中继 SaaS 的排期**建立在远程拓扑可用之上**。本文 #10 交付的矩阵表是它的前置事实；§4.1 的 ADR 缺口（broker 外置退出条件）与它的 G10 撞同一排期 |
| [docs/adr/zh/ADR-009-gateway-workspace-isolation.md](docs/adr/zh/ADR-009-gateway-workspace-isolation.md) §5.4（边界规则 + allowlist） | §4.4 / #8 的对象。红线现状在 [dev/ci.sh:515](dev/ci.sh#L515) |
| ADR-133 / ADR-134 §5.6 | 本文的分层前提与 #2 的接缝出处；本文不再重开分层议题 |
| ADR-059 §6.3 | `StructuredErrorBody` 封闭码。#1 走「新增上游类码」还是「并列一个网关侧契约」，是 #1 开工第一个决策 |

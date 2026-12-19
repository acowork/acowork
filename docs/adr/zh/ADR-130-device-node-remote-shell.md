# ADR-130：设备节点远程 Shell —— owner ∨ admin 授权，relay 显式放行

**状态**：已接受（2026-12-07；用户定案：admin 可开 shell；relay 模式放行；`portable-pty` 批准引入）
**日期**：2026-12-07
**决策者**：Nicholas

**关联**：
- [ADR-055](./ADR-055-node-service-architecture.md)（Node Service：每台设备一个守护进程，Host 全部 Runtime）
- [ADR-087](./ADR-087-unified-ownership-and-permission.md)（统一归属与权限模型，`can_manage` / `can_view` 层级）
- [ADR-089](./ADR-089-lsp-relay.md)（LSP relay：Gateway→Node WS 代理的既有先例）
- [ADR-091](./ADR-091-lsp-registry-sidecar.md)（node 侧独立 sidecar 的回滚形态）
- [ADR-126](./ADR-126-shell-soft-yield-background-jobs.md)（"shell" 一词在本仓的另一含义：agent 的执行会话，与本 ADR 的人机终端无关）
- 详细设计：[设备节点远程 Shell — 详细设计](../../../项目管理/p-66e68d1a/技术方案/设备节点远程Shell-详细设计.md)（仓库外，PM 文档库）

> 中文文档为 source of truth，英文对照同 commit 维护。

---

## 1. 决策摘要

### 1.1 一句话

**侧栏 node banner 上的 shell 图标，为一个 node 所在机器开一个真实的交互式 TTY**；授权口径是 `owner ∨ admin`（单点判定在 Gateway），经由 relay 隧道同样放行——这是唯一一条把机器 shell 暴露到公网的路径，是有意为之。

### 1.2 关键决策表

| # | 决策 | 结论 |
|---|---|---|
| D1 | 授权口径 | `can_shell` = **admin ∨ node owner**。今日取值与 `can_manage` 相同，但**独立成函数**：一次"manage 档放宽"（例如把 guest 纳入 manage）不得默默把整台机器的 shell 交出去 |
| D2 | 判定位置 | **只在 Gateway**。Node 不参与授权（它没有调用者身份），`X-ACowork-Subject` 只用于审计与会话列表 |
| D3 | 下发的字段 | `GET /api/nodes` 下发服务端算好的 `shell_access` 枚举（`granted` / `denied` / `node_offline` / `node_unsupported` / `gateway_disabled`）；客户端不重算，`None` = 老 Gateway → 不渲染 |
| D4 | Gateway 无状态 | Gateway 不记"谁开了几个 shell"；每节点并发上限在 **Node**（资源持有者）一侧。Gateway 重启/多实例不断现有会话 |
| D5 | 协议演进 | Gateway **不解析**帧。控制消息是 text 帧 JSON，字节流是 binary 帧原样双向搬运；新增消息 = 纯增量，改字节语义必须递增 `ready.proto` |
| D6 | relay 放行 | `remote_origin_policy` 对 `/api/nodes/{id}/shell*` 返回 `Allow`，并**用单测钉住**，防止将来把 guard 改成白名单时被静默带走 |
| D7 | 紧急关闭 | Gateway `[shell].enabled`（环境变量 `ACOWORK_SHELL_ENABLED` 覆盖）→ 路由 404 + 全部节点 `gateway_disabled`；Node `--no-shell` → 能力位不广播（单机、无需重启 Gateway） |
| D9 | 呈现形态 | shell 是**编辑器面板里的一个 file tab**（与打开的工作区文件同一条 tab 条，位置在聊天面板与右侧工作区之间），**不是**自有浮窗。理由：浮窗/非模态窗口会盖住整个界面，"开着 shell 的同时聊天"这个最常用的组合被它自己挡住了；换成 tab 后可以与文件、聊天并列，且 tab 的生命周期天然就是会话的生命周期 |
| D8 | 不可编程化 | 不为它提供任何 MCP tool / builtin tool / Intent action。`dev/ci.sh` 红线：除白名单文件外，任何位置出现 `/api/nodes/` 与 `/shell` 的拼接即失败 |

### 1.3 不变量（红线）

1. **一个 WS 连接 = 一个 PTY 子进程。** 没有"共享会话"，没有 tmux 语义；**标签页关即会话亡**（呈现形态见 D9：shell 是编辑器面板里的一个 tab，不是浮窗）。
2. **无无界队列。** 上行与下行都有界（32 帧），PTY 读线程随 WS 发送慢而阻塞，子进程随之阻塞——`yes` 打不爆内存。
3. **帧内容永不入日志。** 审计只记 `node_id` / `session_id` / `subject` / 字节数 / 时长 / 退出原因。
4. **环境白名单。** 子进程环境变量按白名单构造，**任何 `ACOWORK_*` 一律剔除**（node token、enrollment token 不能被子进程读到）。
5. **能力与路由同源。** 能力广播与 `/shell` 路由必须读同一个配置字段，判定与下发必须走同一个 `caller_can_shell` + 同一个关闭开关读取函数。

### 1.4 明确不做

- 不做命令录制/回放、不做文件传输（已有 workspace / fs_browse 通道）。
- 不做会话在桌面重启后的恢复（纯内存；relay 隧道断开 ≠ 会话恢复，桌面必须把 `transport_lost` 与 `shell_exited` 分开呈现）。
- 不做移动端（侧栏与 node banner 仅桌面）。
- 不做跨节点的每用户配额（owner ∨ admin 的门已经足够窄；将来若放宽到 guest，必须同时加 Gateway 侧配额）。
- 不引入运行时写接口来开关 shell：紧急关闭用 node 侧 `--no-shell` 更快，全局软开关留到有真实事件再说。

---

## 2. 背景（事实）

- Node 已经是"每台设备一个守护进程"（ADR-055），它持有本机的一切资源；人要在远程机器上排障，今天只能靠 agent 工具或 SSH。
- Desktop 已有既成的 WS 代理先例：LSP relay（ADR-089）就是 Gateway→Node 的 `ws_handshake_request` + 双向 `split` 搬运，`/mqtt` 也在远端 listener 上做 `ws.on_upgrade`。**"Desktop → Gateway → Node 的 WS"这条链路在本仓不是新东西。**
- relay 设备域是**纯字节管道**（yaml/HTTP 都不解析）：`entry.rs` 按 SNI 认领后 `copy_bidirectional` 进 yamux 流，Gateway 侧再 `copy_bidirectional` 到 loopback TCP，而对端 listener 跑的就是完整的 `build_router(state)`（含 auth 中间件）。⇒ `wss://{gw-id}.{domain}/api/nodes/{id}/shell` 不需要 relay 侧任何改动。
- relay 的 `PIPE_IDLE_TIMEOUT = 60 s` 是**真空闲**计时（任一方向有字节即 reset）。WS 心跳 = node 每 20 s 发一个 Ping ⇒ 任一条会话上字节间隔远小于 60 s；这条节奏不等式在 node 侧用编译期断言钉死（`2 × PING_INTERVAL + PONG_TIMEOUT < 60`）。
- **「对端是否回答了 Ping」是另一件事**：判死要同时满足「有一个 Ping 真的发出去了且至今没有 Pong 回来」**且**「双向已静默 `PONG_PATIENCE`(60 s)」。Pong 本身不算双向字节，所以缺第一条会把每个安静但健康的会话都判死；缺第二条会把仍在搬运字节的会话判死。一次迟到的 Pong（洪流/忙碌客户端把回答排在队列里）不得杀掉一个仍在搬运字节的会话——实测 2 万行洪水曾让单个 Pong 迟到十几秒。
- `remote_origin_policy` 是一张 6 条 **deny** 表，未列出的路径默认远程可达 ⇒ shell 会**自动**对公网开放。这是本 ADR 必须显式记录的原因：默认值是放行，不是拒绝。

---

## 3. 决策细节

### 3.1 为什么是 owner ∨ admin，且独立成函数

`can_manage` 今天恰好也等于 admin ∨ owner，但它是"管理这台机器的资源"（改名、可见性、转移、删除、安装）。shell 是"在机器上执行任意命令"，是这台机器上最强的能力。两者的取值今天相同，**语义与演进方向不同**：manage 档有可能因为产品需要而纳入 guest（读配置、装 agent），而 shell 一旦跟着放宽就是静默的提权。所以拆成两个函数，让放宽 manage 的人必须显式面对 `can_shell`。

无主行（`node_owners.json` 里没有这台机器）= admin-only，与 `can_manage` 的 fail-closed 口径一致。

### 3.2 为什么判定只在 Gateway

Node 上的 `authorize()` 只校验"你是不是 Gateway"（node token），它拿不到"用户是谁"。把用户身份透传给它做二次授权，等于让两个进程各持一半真相——这正是 ADR-087 §7 记录过的 `shell_access` 与点击行为漂移的病。Gateway 是唯一能同时看到"用户"和"机器归属"的地方，因此它是唯一执行点；`X-ACowork-Subject` 是**审计字段**，不是授权字段。

### 3.3 为什么 relay 放行

relay 模式下 owner 就是"远程的本人"。禁掉等于按拓扑阉割功能；而 relay 本就终止 TLS、能看到全部 Bearer token，shell 不引入新的信任假设。**代价与边界必须写清**：这是唯一一条把机器 shell 暴露到公网的路径，其安全性完全由 D1 那道两道窄门（owner ∨ admin）承担。若将来安全评审改主意，代价是 deny 表加一行 + `ShellAccess` 加一个 `remote_disabled` 变体。

### 3.4 拒绝形态（不泄露存在性）

| 判定 | 状态 | 语义 |
|---|---|---|
| 不可见（不存在 / 非 owner / 非 admin / private） | 404 | 不泄露存在性，与 LSP 代理同口径 |
| Gateway 总开关关闭 | 404 | 与"不存在"同为 404，不给探测面 |
| 可见但无权（guest） | 403 | 存在性对他本就不是秘密（列表里看得到这台机器），403 更好排查 |
| node 离线 / 无 `http_endpoint` | 503 | 可重试 |
| node 未广播 `shell` 能力 | 409 | 旧 node 或 `--no-shell` |
| 并发超限 | 429 | 附 `Retry-After` |

### 3.5 边界回滚

`portable-pty` 的唯一引用点是 `shell/pty.rs`：依赖出安全通告时摘依赖即摘功能，路由与帧协议不动。最坏情况（PTY 拖挂 Node 进程）把 `pty.rs` 挪进独立 sidecar（ADR-091 模式），`mod.rs` 改成端口转发，**接口与协议不变**。

---

## 4. 后果

**正面**：远程机器上有了一条与本地终端语义等价的通道（提示符、行编辑、`vim`、`Ctrl-C`、尺寸自适应），且不需要 SSH、不需要额外端口、不需要 relay 改动；会话可枚举、可被 owner 一键断开；关停有三层（节点 `--no-shell` / Gateway 总开关 / 单会话 DELETE）。

**代价**：一条新的长期连接类型（每会话 2 线程，节点上限 4）；Windows 上依赖 ConPTY（Win10 1809+），更老系统只能报 `shell_spawn_failed`；node 被 SIGKILL 时 `nohup` 出去的子进程会残留（与既有 Runtime 进程同语义，不额外处理）。

**未覆盖**：跨节点每用户配额；会话恢复（不做 mosh）；Linux/macOS 之外的平台矩阵承诺。

---

## 5. 落地时发现并已钉住的三个事实

这几条是实现期才暴露的，但它们是**契约级的**，不是实现细节——所以写进 ADR，而不是留在 PR 描述里。

**5.1 Windows ConPTY 要求客户端回答 DSR（`ESC[6n`）**

ConPTY 建会话时会向**终端**查询光标位置（DSR），在收到回答前不绘制任何内容。也就是说：一个只转发字节的客户端在 Windows 上会看到永久空屏，而 shell 其实活着。xterm.js 自带这条回答（它会把自己的行列回写进输入），所以 Desktop 无需额外代码；任何**非 xterm** 客户端（`wscat`、脚本、将来的移动端）必须自己回答 `ESC[<row>;<col>R`。

这条被两个测试钉住：`shell/pty.rs` 的 `pty_round_trip` 与 `shell/e2e_channel.rs` 的 `a_real_shell_round_trips_over_the_node_socket`（后者是真实 socket + 真实 PTY 的端到端用例，客户端手写 DSR 回答）。Node 侧**不做**代答：光标位置只有终端自己知道，代答等于让 PTY 与真实屏幕坐标错位。

**5.2 子进程退出时 PTY 读端**不会**在 Windows 上给 EOF——「shell 退出了」必须以子进程状态为准**

Unix 上 shell 退出会让 PTY 读端返回 0（或 EIO），所以「读到 EOF 即会话结束」是成立的；Windows ConPTY **不是**：`exit` 打出 `exit`、进程确实退出（`try_wait` 立刻返回状态码 0），但读端管道仍开着，`read()` 永远不再返回数据也永不返回 0。

实现的第一版只监听读端，后果是用户在终端里敲 `exit` 之后窗口毫无反应——会话要等 20 分钟空闲超时才被回收，期间占着一个槽位并持续发 ping。因此 `run_session` 的 `select!` 多了一条 250 ms 的「子进程存活」腿（`PtySession::try_exit_code` → `Child::try_wait`），由它产生 `shell_exited` 并携带**真实退出码**；读端 EOF 那条腿保留（Unix 上是更快的那条）。

钉住它的用例：`shell/e2e_lifecycle.rs` 的 `a_shell_that_exits_reports_its_real_exit_code`（真实 socket + 真实 PTY，断言 `reason=shell_exited, code=0` 且槽位已释放）。

**5.3 桥接的三条契约有独立端到端用例**

`http/shell_proxy_bridge_e2e.rs`（`#[cfg(test)]`，真实上游 + 真实客户端，两端都是 tungstenite）覆盖：字节与文本帧双向透传、**128 KiB 帧本地关闭 1009 且不转发**、上游接受 TCP 却不应答握手时 **5 s 内 1011** 关闭。桥是唯一一段会碰到每条会话全部字节的代码，光有分支单测不足以下结论。

## 6. 会话生命周期与并发（状态机是契约，不是实现细节）

一个 node 上**可以并存多个 client 会话**（上限 `MAX_SESSIONS_PER_NODE = 4`，服务端安全上限而非配额），彼此完全独立：各自的 PTY、任务、槽位守卫、状态与超时。一个 Desktop **可以同时连多个 node**（store 以 `nodeId` 为键：`sessions`/`connections`/tab 各一份），但同一个 node 在同一个 Desktop 里只开**一个**会话——多出来的那个是第二台 Desktop 或同账号的第二个人，这正是 4 存在的理由。Gateway 对每个请求独立做归属判定（`caller_can_shell`），无权者的请求根本到不了 node。

并发下的不变量由**显式状态机**保证，而不是靠几个布尔量的先后顺序：

```
   acquire                    ready 帧已发出               收到 kill / shell 退出
     │                              │                              │
     ▼                              ▼                              ▼
 Spawning ───────────────────► Ready ─────────────────────► Draining ──► Closed
     │                                                                      ▲
     └──────────────────── 收到 kill（同样进入 Draining）──────────────────┘
```

- **只进不退**：转移表写在一处（`SessionState::may_follow`），`advance()` 用 CAS 推进；非法转移被记录并**拒绝应用**，绝不"尽力而为"地写坏状态。
- **Draining 进入幂等**：`kill()` 与话任务自己的收尾路径都会调 `begin_drain()`，谁先到都一样——这正是"两个写者不能说两句不同的话"。
- **kill 不会被吞**：`request_stop` 先把退出原因写进 mutex，再置 `Draining` 并唤醒等待者；因此**在 Spawning 阶段被杀**的会话，原因也一定被带上，且不会浮在表里冒充存活。
- **Draining 不再接受输入**：`accepts_input()` 只看状态，不看时间差——即将被杀掉的 PTY 不该再收到按键。
- **槽位与 PTY 同生共死**：`SessionGuard` 的 `Drop` 移除表项，`spawn_blocking` 的回收也有 `SHUTDOWN_GRACE` 上限；处于 `Draining` 的会话**仍占槽位**，因为它的 PTY 还在。
- **状态可观测**：`SessionView.state` 让所有者能区分"卡在 Spawning"（PTY 没起来）与"活着"。

事件不丢、也不靠"等"来补：node 侧每一个 `sink.send` 都有 `SEND_TIMEOUT`——裸 `send().await` 会把 select 循环停在**它自己里面**，心跳、子进程轮询、空闲看门狗会一起失灵，而这恰恰是最需要它们的时刻。Desktop 侧三条钟（握手总时限、`ready` 时限、应用层心跳静默判定）补上浏览器只报 `close` 这一事实的漏洞：半开连接永远不会有 `close`。跨重连的帧按"发起它的那次尝试"归属，旧 socket 的滞后帧不能改写新会话。

钉住它的用例：`shell/session.rs` 的转移表、Spawning 期被杀、Draining 幂等、共享上限下的状态隔离、`shutdown_all`、8 线程并发推进收敛；`shellStore.test.ts` 的握手总时限与陈旧连接隔离；`shellConnection.test.ts` 的三条钟与 handler 隔离。

## 7. 客户端契约（Desktop 侧）

ADR 前六节定的是"谁能开、怎么开、什么时候关"。本节定的是**客户端与 node 之间、以及客户端内部**的三条契约——它们都不是实现细节：每一条都决定了用户看到什么，且改动会被第二个平台（Android）复制。

### 7.1 握手查询参数：`cols` / `rows` / `cwd`

`GET /shell` 的查询串是**线协议的一部分**，不是实现细节：Gateway 原样转发（`shell_proxy::shell_ws_url` 只拼 `?{query}`、不解析），解析与判定都在 node 侧，客户端不能指望任何中间层替它归一化。

- **`cols` / `rows`**：初始几何，缺省或非法时夹到 `[20,500]×[5,200]`（`protocol::parse_size_query`）。
- **`cwd`**：客户端希望提示符起始的目录。取值按 URL 语义**先百分号解码**（`protocol::parse_cwd_query`：`%XX` 与 `+`），因为浏览器侧 `URLSearchParams` 会把 `C:\work
epo` 发成 `C%3A%5Cwork%5Crepo`。空值与缺省等价，都表示"没提要求"。
- **不认识的键一律忽略**——这是 `cwd` 能作为纯增量字段加入而不动 `PROTO_VERSION` 的原因：老 node 照旧开在 `$HOME`，新 Desktop 配老 node 只是少了便利，不是错误。

`cwd` 的判定只在 node（`shell_cwd`）：必须是**本机绝对路径且是目录**，否则会话以 `shell_spawn_failed` + 明确 reason 拒绝，**绝不**静默回落到 `$HOME`。理由与"shell 本身是解析出来而不是猜出来的"同源：终端悄悄开在别处、用户既没得到他要的目录也没得到解释，比一句拒绝更糟。相对路径直接拒绝——它在 node 上没有意义。

越权面没有扩大：node 没有 workspace 概念，也无从校验某路径属于某个 workspace；也不需要——同一个调用者本来就能在刚开的 shell 里 `cd` 过去。Desktop 侧唯一的调用点是右侧工作区面板的 shell 图标，传的是文件树自己的根目录（`workspaceRootKey`），因此"面板里显示的目录"与"shell 起始目录"同源。

钉住它的用例：`shell/protocol.rs` 的百分号解码、与 `cols`/`rows` 共存、畸形转义按字面保留；`shell/mod.rs` 的"请求优先于默认""不是目录就拒绝而不是替换""相对路径拒绝"；`shellConnection.test.ts` 的 Windows 盘符/空格 URL 编码与空 `cwd` 省略；`shellTabs.test.ts` 的 cwd 穿透与"已有会话只聚焦不重开"。

### 7.2 五态判定与文案（`shell_access`）

Gateway 对每个 node 给出五态之一：`granted` / `denied` / `node_offline` / `node_unsupported` / `gateway_disabled`（字段缺省 = Gateway 比该功能更老，等同于"没有这个能力"，**不是** `denied`）。客户端**不重算**判定，只挑词：

- `granted`：图标可用，点击开会话。
- `node_offline` / `node_unsupported` / `gateway_disabled`：图标**灰显而非隐藏**，并给出各自的原因——三者的修复动作不同（等机器 / 升级 node / 关掉总开关），一句笼统的"不可用"会把用户引向错误的动作。
- `denied` / 字段缺省：**不渲染**。灰图标本身就是"这台机器有 shell，但你不能用"的信息，而调用者可能无权知道这台机器的存在。

映射只有一份（Desktop 的 `lib/shellAccess`），侧栏节点横幅与工作区面板工具条共用，避免两处对同一判定给出不同形态。WebSocket 升级被拒时同理：拒绝的 reason 是唯一幸存的诊断（客户端已握到 socket，没有 HTTP 状态可读），不得丢弃。

### 7.3 shell 即 tab：会话生命周期绑定在 tab 上

一个 shell **是编辑器区的一个 tab**，不是浮窗。tab 的 id 是 `shell:<nodeId>`，因此"同一个 node 在一个 Desktop 里只有一个会话"由 tab 的唯一性保证：第二次点击（侧栏图标或工作区面板图标）只聚焦已有 tab，不新建 PTY；关掉 tab 即关会话（关 socket，node 回收子进程），而不是留一个 20 分钟空闲超时。

`cwd` 因此只对**新会话**生效：已有会话只聚焦、不重开——运行中的 shell 不会瞬移到别的目录，为满足一个目录而杀掉它会丢掉滚动缓冲与它的子进程。重连（transport 丢失或会话重开）仍用同一 tab 的 `cwd`，因为它属于"同一个会话回来了"。

钉住它的用例：`shellTabs.test.ts`（开会话/聚焦/复用、tab 关闭即结束会话）、`shellSurfaces.test.ts`（tab 而非浮窗）、`shellStore.test.ts`（握手总时限、陈旧连接隔离）。

## 8. ConPTY 启动握手：终端应答不能外包给客户端

本节是**实测**出来的，不是推理：上一版的 `Ready` 诚实性有问题，而它的后果看起来像"node 死了"。

### 8.1 事实（2026-12-08 在 Windows node 上测得）

- **ConPTY 的子进程在终端应答它的开场 `ESC[6n`（光标位置查询）之前，一条指令都不执行。** 取证：子进程 `pwsh.exe`/`cmd.exe` 存在、1 个线程、CPU **0 ms**（`GetProcessTimes` 精确读数为 0，自测本进程读到 31 ms，说明测量本身没问题）、只映射了 `ntdll`/`kernel32`/`kernelbase`；而 PTY 上那 4 字节 `ESC[6n` 照常到达。把 `ESC[1;1R` 写回 PTY 的**同一瞬间**，子进程 CPU 变成 15.6 ms 并立刻吐出 banner 与提示符。
- 因此"有字节从 PTY 出来"**不能**作为"shell 已启动"的证据：那 4 字节是 conhost 发的，不是 shell 发的。
- 后果链（现场）：node 在 `CreateProcess` 返回时就发了 `Ready`；`ESC[6n` 被原样转给客户端；收到它的那个 `TerminalPane` 实例因 `sessionKey`（connecting→open）变化被销毁重挂，应答随之丢失；shell 从此冻结。node 侧会话快照为 `bytes_in=66, bytes_out=4`——用户的 `echo hi` 全部进了 PTY，一个字节都没回来，客户端只有空白屏与"输入了，没动静"。
- 冷启动首次打开更容易踩中：那一次挂载/重挂的时间窗最长。
- **仍未归因的残留（不要写成已解决）**：即使 node 已应答查询，本机仍偶发拿到"创建后 ≥30 s 一个 tick 都没跑"的子进程（并发起三个会话时更容易出现，实测 0 ms CPU 持续 30 s）。它与握手无关、node 也无法在进程内修复（候选：安全软件挂起新建进程）。启动门禁的意义是把这种情况从"白屏 20 分钟"变成"2 s 内报真实原因"，而不是让它不再发生。

### 8.2 决策

1. **node 自己应答开场查询，并且不再把它转给客户端。** 理由有两层：shell 能否启动不该取决于此刻谁握着 socket（多客户端、重挂、重连、冷启动都是同一个问题的不同面孔）；而如果两边都答，客户端那份应答会作为**普通输入**落到提示符上，屏幕出现 `ESC[1;1R` 字样。过滤只发生在**启动窗口内**（`pty::StartupFilter`）——shell 跑起来之后的 `ESC[6n` 属于全屏程序，必须原样送达终端。
2. **启动期间的输出由 node 暂存，作为会话的第一个数据帧下发。** 否则客户端拿到的是一个空屏，要等下一次击键才有重绘机会。暂存同时解决"查询跨两次读被切开"的问题：可能是查询前缀的尾巴必须扣住，不能转发也不能丢。
3. **`Ready` 的含义收紧为"子进程确实在执行"。** 启动窗口内 CPU 必须有过非零读数（`STARTUP_LIVENESS`，2 s），否则 kill → 重试一次（`SPAWN_ATTEMPTS`）→ 仍失败则 `shell_spawn_failed` + 明确 reason。测不出 CPU 的平台（`cpu_time() = None`，即所有 Unix）**不被判定**：把"测不到"当成"没启动"会杀掉健康的 shell。
4. 重试在**同一个会话槽位**内进行：不额外占 `MAX_SESSIONS_PER_NODE` 的名额，多个会话的启动彼此独立（各自 PTY、各自过滤器、各自暂存），一个会话的重挂无法影响另一个会话的启动。

**排除过的替代方案**：把"必须有客户端应答"写进客户端契约——那等于让 shell 的启动依赖 UI 的挂载时序，本次故障就是它；以及"接上就发一次 resize 逼 PTY 重绘"——重绘不等于启动，冻结的子进程不会因为 resize 而运行。

### 8.3 钉住它的用例

`shell/pty.rs`：过滤器三态（有查询/无查询/跨块切开）、只答一次、之后的查询原样透传、扣住的字节不丢。
`shell/startup_gate.rs`：**完全无客户端应答**时真实 shell 仍能起来并交出 banner 与提示符、三个会话并发各自启动、不可执行的程序立刻报错而不是重试到超时。
`shell/limits.rs`：`STARTUP_LIVENESS × SPAWN_ATTEMPTS` 必须落在客户端 20 s 连接时限内——否则用户看到的是客户端的通用超时，而不是真实原因。

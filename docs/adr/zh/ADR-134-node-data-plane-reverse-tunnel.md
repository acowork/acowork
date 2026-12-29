# ADR-134：外网 Node 的数据面反向隧道

**状态**：Accepted（2026-12-18；2026-12-16 Proposed；2026-12-17 评审修订 + 合规边界；2026-12-18 收口首连信任 / 控制协议 / 挂载 / CLI；2026-12-22 补 Gateway HTTP 回调桥（0x03）与 yamux 容量）
**日期**：2026-12-16
**决策者**：admin（任务 `t-9f821074`）
**前置**：
- [ADR-055](./ADR-055-remote-runtime-node-topology.md)（远程 Node 拓扑 —— Gateway → Node `:19900` 反代是今天的唯一数据通路）
- [ADR-088](./ADR-088-cloud-hub-application-layer-remote-access.md) / 设计 24（relay 定位为自托管 BYO 档，协议冻结在 `proto=1`）
- [ADR-009](./ADR-009-gateway-workspace-isolation.md)（Gateway 边界，不得直读 `install_path`）
- [ADR-034](./ADR-034-mqtt-http-boundary.md)（同一语义只用一条传输）
- [ADR-130](./ADR-130-device-node-remote-shell.md)（shell 显式允许走 relay 路径）

## 1. 问题

Gateway → Node 的反向代理（`Node :19900`：`/agents/{id}/*`、工作区文件读写、shell WS）方向是「Gateway 主动连 Node」，
外网 Node 只有出站连通，反代必然失败：外网设备只能做客户端、不能做 node 节点。
控制面同样受阻：relay 远程 listener 的严格 MQTT 鉴权只接受 `user:{name}:desktop|mobile:{id}`（`broker.rs` `check_remote_connect_auth`），`node:*` 被拒。

## 2. 决策

**数据面走反向隧道**：Node 主动出站 WS（经 relay 时为 WSS，TLS 终止在 relay 边缘；同机/内网直连是主 listener 的 `ws://`），**零新端口**；
隧道上跑 yamux，流的方向由**流首字节 tag** 决定（见 §5.1）：Gateway 为 HTTP 开流，Node 为 MQTT 与 Gateway HTTP 回调开流，两侧各自把流
`copy_bidirectional` 到对端（HTTP → Node `127.0.0.1:19900`；MQTT → Gateway 主 broker；Gateway HTTP → Gateway 主 HTTP listener）。控制面 MQTT 同隧道承载。

| 决策点 | 结论 | 理由 |
|---|---|---|
| 传输 | 反向隧道（yamux over WS/WSS） | 复用 `acowork-core::relay::{driver,ws_stream}`；relay 是纯字节管道（`core/acowork-relay/src/entry.rs`），**零改动** |
| 反代 | 保留，仍是主路径 | 隧道只是「Gateway 抵达 Node 的传输」，不是替代；覆盖 `:19900` 全部表面 |
| 鉴权 | Ed25519 设备密钥挑战-应答 | `auth_enabled` 默认 false；MQTT 明文；relay 模式 A 可见明文 → node_token 不够 |
| LSP | 隧道模式禁用（503） | 小众；唯一跨网消费者是 Desktop `LspTab` |
| shell | 保留 | ADR-130 §3.3 已放行 relay 路径；20s 心跳已存在 |
| 选路 | 按**节点**判定，不看 Gateway 启动模式 | Gateway 无 LAN/WAN 开关 |
| 拓扑 | **无中转优先**：Node 出站 WSS 直连 Gateway 的公网入口；**Gateway 在 NAT 后 → 只有客户自建（BYO）境内 relay 一条路，无其他兜底** | 平台运营公共 relay = 提供内网穿透/组网接入，属经营电信业务 |

## 3. 拓扑

```mermaid
flowchart LR
  D["Desktop"] -->|"HTTP / WS"| G["Gateway :19876 主 listener"]
  G -->|"local: reqwest"| N1["Node :19900（本机/内网）"]
  G -->|"tunnel: yamux 流"| N2["Node（外网）"]
  N2 -->|"loopback"| R2["Runtime"]
  R2 -->|"Gateway HTTP 回调 → 本地 HTTP 桥"| N2
  N2 -.->|"出站 WSS /node-tunnel"| RL["relay 设备域"]
  RL -.->|"字节管道 → :19877"| G
```

## 4. 选路契约（Gateway 单方裁决，请求起始定死、不漂移）

| 序 | 条件 | `link_mode` |
|---|---|---|
| 1 | `NodeRegistry::is_local_node(node_id)`（本机锚点，`node_registry.rs`） | `local` |
| 2 | 隧道注册表中该 node 在线 | `tunnel` |
| 3 | 其余 | `direct` |

**不得**用「`http_endpoint` 是 loopback」判 local：`advertise_host` 默认 `127.0.0.1`（`acowork-node` `model/config.rs`），外网 node 未改配置时会被误判为 local，Gateway 转而去打自己机器的 `:19900`（打到本机 node）。
`/api/nodes` 新增 `link_mode`（`local` / `tunnel` / `direct` / `unavailable`）与 `link_reason`；Desktop `LspTab` 过滤 `tunnel` 与 `unavailable`。隧道不可达且非 local/direct 时，`link_mode = unavailable` 且 **必须**给出可读原因（`tunnel not established` / `tunnel disabled on this Gateway`），不得静默超时。

**对端来源是 Gateway 的事实**：`/api/status` 返回 `remote_origin`（`bool`），为真表示该请求落在 remote-origin listener（即经 relay 抵达）。客户端据此决定本地 Node 是否走隧道（§5.5），Desktop 的 `gatewayMode` 也以它为准，URL 形状只在 Gateway 尚未作答时兜底。

## 5. 契约与落点

### 5.1 控制协议（**新模块，禁止塞进 relay `ControlFrame`**）

- 落点：`acowork-core::node_tunnel`（与 `relay` 并列）。**只复用** `relay::{driver, ws_stream, PIPE_IDLE_TIMEOUT, TEARDOWN_GRACE, STREAM_TAG_HTTP, STREAM_TAG_MQTT, STREAM_TAG_GATEWAY_HTTP}`；**不得**复用 `relay::proto::ControlFrame` / `PROOF_PREFIX`。
- 流 0 = 控制流（ndjson）：`Hello{node_id,pubkey,proto_version,caps,credential?}` → `Challenge{nonce}` → `Proof{sig}` → `Ok|Rejected`；其后 `Ping`/`Pong` **必须 < 60s**（`PIPE_IDLE_TIMEOUT`）。
- 签名域分离前缀：`acowork-node-tunnel-proof:`（**不是** `acowork-relay-proof:`），防止跨协议签名复用。
- 数据流方向由**流首字节 tag** 决定，不再有「只有 Gateway 能开流」的约束：
  - 流 0（无 tag）= 控制流，**Node 开** → Gateway 握手 + Ping。
  - `STREAM_TAG_HTTP 0x01`：**Gateway 开** → Node `copy_bidirectional` 到 `127.0.0.1:19900`。隧道只是字节管道，HTTP/1.1 由 hyper 客户端负责（chunked / keep-alive / `HEAD` / `204` / `304` / trailers）；Gateway 按会话持有 keep-alive 连接池（一条池化连接 = 一条 yamux 流 + 一条 HTTP 连接），一份请求不再付「开流 + 建连 + 握手」三个 RTT。
  - `STREAM_TAG_MQTT 0x02`：**Node 开** → Gateway 桥接到主 broker（`127.0.0.1:{mqtt_port}`，**不经** remote strict listener）。Node 每建立一条本地 MQTT TCP 连接（含重连）就开一条流，Gateway 无需猜「还要不要再开一条」。
  - `STREAM_TAG_GATEWAY_HTTP 0x03`：**Node 开** → Gateway 桥接到主 HTTP listener（`127.0.0.1:{http_port}`，**在 `build_router` 外层、照常经 bearer / permission 鉴权**）。Runtime 的 Gateway HTTP 回调（intent 写回、chat history、上传、MCP catalog 里的 Gateway 端点等）直连时打 Gateway 的 host:port，跨网不可达；隧道模式下 Node 提供一条本地 loopback HTTP 桥，每接受一条本地 TCP 连接就开一条 `STREAM_TAG_GATEWAY_HTTP` 流承接，Runtime 以 `--gateway-http-base` 指向该桥（§5.4）。桥接从本机 `127.0.0.1` 连入主 listener，因此最外层 peer-IP allowlist 对这类请求等同 loopback——它们仍照常经 bearer / permission 鉴权，门禁是隧道握手凭证 + 应用鉴权，而非来源 IP。
  - 方向白名单：Gateway 拒绝 Node 开的 `STREAM_TAG_HTTP`，Node 拒绝 Gateway 开的 `STREAM_TAG_MQTT` / `STREAM_TAG_GATEWAY_HTTP`（协议错误，立即 close）。单隧道并发桥接上限：MQTT 64、Gateway HTTP 128（每条长轮询 / 事件流回调各占一条），超出即拒绝并计入统计（§5.5 观测）。`0x03` 需 Gateway 先于 Node 升级：旧 Gateway 不识别该 tag，按协议错误拒绝并 close。
- 隧道生命周期：同一 node 至多一条（新的胜出、旧的立即关闭）；「在线」= 控制流最近一次 Pong 在 60s 内；断线指数退避重连（上限 60s）；`link_mode` 与 node online 同源。

### 5.2 首连信任链（已定案）

外网 Node **允许纯出站首次 enroll**，顺序固定：

1. Node 本地生成并落盘设备密钥（`identity.json` 增字段；私钥不出机）。
2. Node 拨 `/node-tunnel`，发 `Hello{node_id,pubkey,…,credential}`；`credential` 是 Node 当前的 MQTT 凭证——已 enroll 为长期 `node_token`，首启为一次性 enrollment token（enroll 回包到达后切为 `node_token`）。
3. Gateway **先验凭证**（在写 pin / 发 `Challenge` 之前）：`node_token_matches(node_id, credential)` 或 `validate_token_for(credential, node_id) == Valid`；缺失/不匹配 → `Rejected`（`credential required` / `invalid credential`），**不写 pin、不占名额**。此处只校验、不消费 enrollment token（消费归 enroll 握手）。凭证通过后：**已 pin 过该 `node_id` 的 pubkey → 必须匹配，否则 `Rejected`**；**未 pin → TOFU 写入 pin 表**（同设计 24 对 Gateway↔relay 的 TOFU），再发 `Challenge`。
4. `Proof` 通过 → `Ok`；Gateway 把该 node 标为隧道在线。
5. Node 起两条 loopback 桥：MQTT 桥与 Gateway HTTP 桥（端口持久化见 §5.5）。MQTT 客户端连本地 MQTT 桥，enroll 帧经隧道 `STREAM_TAG_MQTT` 进主 broker（**不经** remote strict listener，**不必**放宽 `check_remote_connect_auth`）；Node 随后以 `--gateway-host 127.0.0.1 --mqtt-port <mqtt_bridge_port> --gateway-http-base http://127.0.0.1:<http_bridge_port>` 拉起 Runtime（§5.4），其 HTTP 回调经本地 Gateway HTTP 桥、`STREAM_TAG_GATEWAY_HTTP` 进 Gateway 主 HTTP listener。首启（尚无 `node_token`）时 bootstrap 先 SUBSCRIBE `enroll_result` 再 PUBLISH enroll，并有界等待回包（5s）后才发 NodeReady，避免 Gateway 在节点还没有可下发凭证时就派活（§5.5）。
6. `NodeEnroll` 增可选 `device_pubkey`；Gateway 把 pin 表当唯一事实：**已 pin → 必须匹配**（不匹配或未带 pubkey → enroll 失败，防 TOFU 后偷换钥）；**未 pin → 以该 `device_pubkey` 写入 pin**（LAN 侧 enroll 也立刻钉钥，隧道 Hello 随后无法换钥）。该检查只在 enroll **被接受**之后、一次性 token 被消费之前执行 —— 未授权调用者不能抢注某个 `node_id` 的 pin，被拒的密钥也不会烧掉运营的 token。

LAN 上已 enroll、后改走隧道：Hello 的 pubkey 必须等于 enroll 时登记的值；否则 Rejected，需运营侧清 pin / 重 enroll。

P1 **只做 TOFU 绑定**；密钥轮换（镜像 relay 的 `RotateKey` 语义、但用 node-tunnel 前缀）留 P2。

### 5.3 `/node-tunnel` 挂载与鉴权（对齐 `/mqtt`）

- **一条路由、两处挂载**：主 listener `:19876` 与远程 listener `127.0.0.1:{relay.remote_http_port}`。
- **挂在 `build_router` 之后**（与 `/mqtt` 完全同构，见 `server.rs` LAN MQTT bridge / `remote_listener.rs`）：**不经过** HTTP bearer / permission / admin 层。设备鉴权只在控制流握手完成（凭证 + Ed25519 挑战-应答，§5.2）。
- **禁止**用户 JWT、**禁止** `X-ACowork-Node-Token`（remote 面本就拒该头）。远程 listener 其余路径**不放开** `node:*`。
- 主 listener 上仍受最外层 peer-IP allowlist 约束时：handler 内再检一次 allowlist（同 `lan_mqtt_bridge`），避免「路由在 layer 外」漏检。

### 5.4 CLI（已定案，二选一收口）

| 参数 | 语义 |
|---|---|
| `--gateway host:port` | **不变**：MQTT broker 地址（LAN / direct）。解析仍走 `split_gateway`（`adapter/cli.rs`）。 |
| `--gateway-tunnel <ws\|wss URL>` | **隧道唯一开关**。出现即隧道模式：MQTT **只**连 Node 本地桥；`--gateway` 的 host:port **不再用于拨号**（仍可写，供展示/日志，或省略时用 tunnel URL 的 host 作展示名）。 |
| `--gateway-http-base <http URL>`（Runtime） | **Gateway HTTP 回调基址**（环境变量 `ACOWORK_GATEWAY_HTTP_BASE`）。**两种模式都由 Node 注入** `http://127.0.0.1:<http_bridge_port>`（§5.7 起无条件注入，此前只有隧道模式）；缺省时 Runtime 仍按 `http://{--gateway-host}:{gateway_http_port}` 推导（与旧公式逐字节一致）。显式设置时：所有 Gateway HTTP 回调 URL 以该 base 为 origin；**仅 Gateway 标记 `gateway_hosted` 的 catalog 条目**在连接期把 origin 重写为该 base（保留 path/query，不落盘），第三方 MCP 的 URL 保留自己的 origin（§5.8）。 |

不把 `wss://` 塞进 `--gateway`，避免与现有 `host:port` 合约分叉。`--gateway-http` 在隧道模式下不参与数据面抵达（Gateway 经隧道打 `:19900`）；Runtime 的回调出口由 `--gateway-http-base` 指向 Node 本地 HTTP 桥，Node 自身的 Gateway HTTP 调用（memory migration 等）也把 `config.gateway_http` 覆盖为该桥地址。

### 5.5 其余落点

- **前置项（P1 内）**：`NodeIdentity` 加设备密钥字段落盘；`NodeEnroll`（`mqtt_payload.proto`）加可选 `device_pubkey`。
- **改动收敛**：Gateway `proxy.rs` / `shell_proxy.rs`（tunnel 走 yamux）/ `lsp_proxy.rs`（tunnel → 503；可选纵深：Node 隧道落点拒 `/lsp/*`、`/relay/*`）。**Node 反代 router 不动**；Runtime 只做两处：Gateway HTTP 回调地址统一走 `model::config::{gateway_http_origin, gateway_http_url}`（显式 `--gateway-http-base` 优先，缺省回退 `http://{gateway_host或127.0.0.1}:{defaults::gateway_http_port()}`，直连逐字节不变）；连接期（绝不在写盘路径上）由 `resolve_gateway_hosted_urls` 重写 Gateway 声明为 `gateway_hosted` 的 catalog 条目 origin（仅显式 base 生效，保留 path/query）；第三方 MCP URL 逐字节透传，它们的 origin 是厂商的、不是 Gateway 的（§5.8）。Desktop 无破坏性变更：`link_mode` 联合类型增加 `unavailable`，`LspTab` 同时过滤 `tunnel` 与 `unavailable`。
- 两侧配置：`node_tunnel.enabled`（Gateway 拒绝握手 / Node 不拨号）。Gateway **默认 true** —— relay 模式开箱即用，不为隧道改服务器配置；门禁由握手凭证 + 设备密钥挑战-应答承担（§5.2），`enabled = false` 时路由答 503（整特性回滚开关）。Node 侧仍以 `--gateway-tunnel` 为拨号开关（只接受 `ws://` / `wss://`，非法值启动即报错）；Desktop 启动本地 Node 时按 **Gateway 自报的来源**（`/api/status.remote_origin`，§4）决定：只有**经 relay** 抵达 Gateway 的这台机器才追加 `--gateway-tunnel wss|ws://<host>[:port]/node-tunnel`（`https→wss`、`http→ws`，保留显式端口）；直连的（loopback 与内网地址一视同仁）保持 `--gateway` 直连。**不得**用 URL 形状（是否 loopback / 是否 `https`）判断：内网地址同样是非 loopback，自建内网 Gateway 也可以是 `https`，两者都会被误投到隧道上。
- **握手硬化**：控制流、`Hello`、`Proof` 各步都有 10s 超时；并发隧道上限 512、握手在途上限 512（超出均 503）；`Hello` 无/错凭证即 `Rejected` —— 路由在 bearer 之外，不能让未鉴权对端靠「不发帧」长期占用 yamux driver 与任务，也不能让其抢先 TOFU 占坑。
- **会话世代**：`NodeTunnelRegistry` 为每条隧道分配单调 epoch，`touch` / `remove_if_current` 必须 epoch 匹配，旧控制循环不能摘掉新会话。
- **HTTP over tunnel**：请求体仍全缓冲（调用方给的是 `&[u8]`），响应体**流式**；`RESPONSE_HEADER_TIMEOUT` 30s、`CONNECT_TIMEOUT` 5s、每节点并发 32（背压阀）、空闲连接 30s 后丢弃。
- **pin 表归 model 层**（`model/node_tunnel_pins.rs`）：检查 + 落盘 + 内存发布在同一把锁下，先落盘后发布。
- **桥端口持久化与端点稳定**：Node 在 `{home}/tunnel_bridge_ports.json` 落盘 MQTT / Gateway HTTP 两条 loopback 桥的端口，重启优先复用（被占用才退回临时端口并重写文件；文件以同目录临时文件 + rename 原子替换落盘，避免写一半损坏导致退回临时端口）；桥 listener 在 supervisor 生命周期内只绑定一次，不随隧道重连变化。运行中的 Runtime 与重启后按 `--mqtt-port` 重新收养的孤儿 Runtime（ADR-055 §6.19）因此始终拨到同一端点。Node 自身 `config.gateway_http` 也覆盖为该本地 HTTP 桥（§5.7 起两种模式都如此）。
- **首启凭证时序**：bootstrap 先 SUBSCRIBE（含 `acowork/nodes/{id}/enroll_result`）再 PUBLISH enroll（clean session 下顺序反了会丢回包）；无 token 的首启在发完 enroll 后有界等待 `enroll_result`（5s，watch 世代计数确保不被上一会话的旧回包满足）再发 NodeReady；控制命令处理优先读 live identity 的 `node_token`，不用 MQTT 边缘可能落后一次的旧快照。
- **yamux 参数两侧共用一份**（`acowork-core::node_tunnel::tuning::yamux_config`）：`max_num_streams 256`（真实并发上限 = 32 Gateway 开的 in-flight HTTP + 8 池化空闲 HTTP + 64 MQTT 桥 + 128 Gateway HTTP 回调桥 + 1 控制流 = 233；各项上限共用 `tuning.rs` 常量并编译期断言 ≤ 256；仍低于 yamux 默认 512）、连接接收窗 128 MiB（yamux 硬断言 `窗口 ≥ 256 KiB × 流数`，256 × 256 KiB = 64 MiB；128 MiB 留出自动调优余量并让单隧道缓冲上限可乘算）、`split_send_size 32 KiB`（默认 16 KiB；不能再大——单任务驱动下「一帧」就是其它流的 HoL 延迟）。
- **观测不新增 HTTP 路由**：Gateway 无 `metrics` 注册表，`/api/*` 又受 ADR-087 permission-route 红线约束，为一个调试路由动权限表不划算。落点是**原子计数器**（`adapter/node_tunnel/stats.rs`）：每个计数器一次 bump 同时进会话与 Gateway 总计（被 supersede 的会话数字不会消失），对外两种读法——会话结束时一条带计数的结构化日志，以及进程内 `NodeTunnelRegistry::totals()` 快照，留给将来的暴露面。`CountersSnapshot` 按 tag 分账：`http_*`、`mqtt_bridges_{opened,refused}`、`gateway_http_bridges_{opened,refused}`、`inbound_streams_refused`。

### 5.6 数据面单一入口（P1 补齐，2026-12-23）

ADR-134 落地后发现两个方向各有漏网，症状不同、根因同源：**可达性判定与节点 HTTP 传输住在 adapter，没有单一入口**，于是每个调用点各自决定；而 relay 模式下节点宣告的是内网地址，Gateway 根本拨不通。修法不是在 adapter 里加一个共享函数，而是按 ADR-133 把这条策略放到它该在的层：

**Gateway → Node** 收口分三层：

- **策略 → domain**（`middleware/domain/mqtt_control/node_transport.rs`）：`decide_plane(PlaneFacts)` 只吃事实——`is_local` / `tunnel_open` / `online` / `advertised`——产出 `NodeDataPlane::{Tunnel, Direct{endpoint}, Unavailable{reason}}`；下发 URL 的塑形（`package_download_target` / `direct_package_download_url` / `dispatch_url_host`）与 `MAX_NODE_BODY`、`CONNECT_TIMEOUT`、`DEFAULT_CALL_TIMEOUT` 同处一模块。隧道注册表是 adapter 事实，由调用方注入，策略本身不碰传输。
- **入口 → service 接缝**（`service/node_transport.rs::NodeTransportService`，与本 crate 既有的 `node_topology` / `runtime_endpoint` / `relay_tunnel` 同构）：`plane()` 一次注册表读取、端点随答案返回（调用点不再二次查）；`tunnel_open()` 给只需要"是不是隧道"的流式代理；`call(node_id, NodeRequest)` 承载 buffered 控制面调用——node token 由接缝附加（节点 HTTP 在 enroll 后对该头 fail-closed，ADR-055 Phase 5a）、请求头透传并剔 hop-by-hop、调用方超时覆盖整轮（含 body）、两条路径共用同一 body 上限、读失败是错误而不是静默空 body；`package_download_url()` 塑形下发给节点的下载地址。接线在 `adapter/http/server.rs`，必须晚于隧道注册表。
- **流式面是接缝的显式例外**：agent 反代、shell WS、LSP WS 自己泵字节，只向接缝问 `plane()` / `tunnel_open()`。把流塞进 buffered API 是破坏而非统一——到这一层，"单一入口"就是单一**判定**。
- **调用点**：改名、fs/browse、节点缓存报告与清理（各自保留 3s 预算）、lsp-admin（保留节点头；`/install`、`/uninstall` 不设总超时）全部走 `call()`；节点返回的 4xx/5xx 由 `ApiError::from_node_status` 原样透出，不再一律压成 503、不再吞掉校验消息。它们此前各自直连 `http_endpoint`，在 relay 模式下必然 5xx（`Failed to reach node '…'`）。`adapter/node_tunnel/routing.rs` 只剩隧道事实注入与 `/api/nodes` 的 link-mode 标签——判定与传输都不再重复实现。
- **Node → Gateway**：安装包下载 URL 由 domain 的 `node_transport::package_download_target()` 唯一构造。**隧道在线时下发桥相对路径** `/api/packages/{id}/download`，直连时保持绝对 URL（含 Gateway 真实 HTTP 端口，非默认 `http.port` 仍可用）。Node 侧 `middleware/common/package_download.rs` 把相对路径解析到自己的 Gateway HTTP base（隧道模式=本地桥 `127.0.0.1:<bridge>`，直连模式=`http://{gateway_host}:{mqtt_port+1}`），并用**池化 client + 下载超时**（每次新建 client 且无超时 = 挂死的下载占死 install gate）。此前下发的是 Gateway 的 advertise 地址——NAT 后的 Gateway 对隧道节点不可达，安装挂在**下载**这一步。
- **已知边界**：CLI dispatch（`acowork-gateway install --node …`）是独立进程，读不到隧道注册表 → 显式调用 `direct_package_download_url()` 下发绝对 URL。对隧道节点安装走 HTTP API（Desktop 的安装路径），它知道隧道状态。

### 5.7 本地桥无条件 + 上游可换（2026-12-24）

§5.4 曾把本地桥限定在隧道模式（直连时 Runtime 拿真实 `--gateway host:port`）。代价在**换网**时暴露：Node 的 `--gateway` / `--gateway-tunnel` 在 spawn 时冻结，本机 WiFi 换热点、内网 Gateway 不可达后改连 relay，同一 `gw_id` 不算「换了 Gateway」（ADR-136），Desktop 便不停 Node —— 老进程一直重连已失效的内网地址，Runtime 还跟着它，只能手动杀进程。重启 Node 会连带重启 Runtime，打断进行中的任务，所以「URL 变了就 kill」不是解。

改法是把桥从「隧道专用」提升为**唯一数据面入口**：

- **桥常驻、与上游无关**：MQTT 桥与 Gateway HTTP 桥在 supervisor 生命周期内绑定一次（端口沿用 §5.5 的 `tunnel_bridge_ports.json`），直连模式下也绑。Node 自身 MQTT 客户端、它拉起的 Runtime（`--gateway-host 127.0.0.1 --mqtt-port <bridge> --gateway-http-base http://127.0.0.1:<http_bridge>`）、Runtime 的 Gateway HTTP 回调、Node 自身的 Gateway HTTP 调用（`config.gateway_http` 恒为桥地址）全部只认桥端点，**不知道上游是什么**。
- **上游是可换状态**：supervisor 持 `GatewayUpstream::{Direct{host,mqtt_port,http_port}, Tunnel{url}}`。Direct 时桥每次 accept 直拨 `host:mqtt_port`（HTTP 桥直拨 `host:http_port`）并双向拷贝；**两个端口都随上游显式携带**，桥不猜 `mqtt + 1` —— `--gateway-http` 把 HTTP listener 挪走时它照样拨对（不变量由 `NodeConfig::gateway_http_port` 与 `PATCH` body 的 `gateway_http_port` 共同保证，缺省才是配对规则）。Tunnel 时按原逻辑建/重连 yamux 会话，桥把每条本地连接开成 `STREAM_TAG_*` 流。两个 listener 从不为换上游重绑，端口不漂移 —— 这也是 §5.5「`--mqtt-port` 重新收养孤儿 Runtime」得以成立的前提。
- **换上游 = 一次 HTTP 调用，进程不动**：Node 新增 `PATCH /node/gateway`（`{gateway, gateway_tunnel?, gateway_http_port?}`，经 `middleware::common::auth::guard` 的 node token 鉴权，走 Node 反代端口 `:19900`），把上游写入 watch 并 `force_reconnect()` 自己的 MQTT 客户端；`validate_tunnel_url` 的规则由此下沉到 `model/config.rs`，CLI 与路由共用一份。**每次调用都是一个新世代**（watch 里带单调 generation）：重复请求同一个上游是「按我说的重拨一次」，不是 no-op —— 调用方可能正对着一个卡在退避里的死会话；`A → B → A` 的抖动也靠世代号识别，而不是比值。Desktop 的 `set_gateway_config` 在「同 `gw_id` 换地址」（`is_gateway_switch` 为假）时不再什么都不做，而是调这条路（`gateway_http_port` 取它刚连上的那个地址的端口）；probe 确认 `:19900` 上是本网关的 Node 才发，不在也不阻塞配置写入。
- **孤儿 Runtime 的归属按 `--node-id`，不按端口**：Runtime 拨的端口是 Node 桥的端口，传输一变就变（本条把直连也挪到桥上），拿端口当身份会在同一次升级里把自己的孩子判成别人的。`RuntimeCandidate` 因此解析 `--node-id`，`is_own_runtime` 优先比 node id，只有老 Runtime（无该参数）才退回端口比较（ADR-055 §6.19）。
- **Runtimes 由自己的 MQTT keepalive 带到新上游**：桥下的连接在换上游时断开（隧道会话被 abort，或旧直连 TCP 已死），Runtime 的客户端重连仍是同一个 `127.0.0.1:<bridge>`，无一需要重启，进行中的任务不受影响。接管上来的延迟是它的 keepalive 间隔，不是无限。
- **仍然开着**：自动（无人触发）故障切换 —— 判定「当前上游已死」并自行换到隧道，属 §7 P2 剩余部分；本次只由 Desktop 触发。

### 5.8 哪些 URL 走桥：由 `gateway_hosted` 一处定夺（2026-12-29）

§5.7 让桥无条件存在、`--gateway-http-base` 无条件注入，于是「有 base 就说明这一条在走隧道」这个前提不再成立 —— 而 catalog URL 改写正是建立在这个前提上的，结果把第三方 MCP（dashscope 的 TextGenerateImage / EnhancedSearch / WebFetch）也改写成 `http://127.0.0.1:<http_bridge>/api/v1/mcps/<name>/mcp`，打个 Gateway 自己的 `auth_middleware` 上，401 `malformed token`。根因不是改错了地方，是**没有规则**：

- **R1 分类是显式字段，不是推断**：`McpRef.gateway_hosted`（proto 字段 12）与 `McpServerConfigDef.gateway_hosted`（serde，缺省 false）标出「这条 MCP 是装在 Gateway 上、由 Gateway 提供服务的」（pm / doc / memory / app 之类）。**Gateway 发布时打标，Runtime 只读**；不从 url 长相、有没有 node token、base 是否为空反推。Gateway 从 `resource_cache` 构造的条目一律为 `false`，catalog 编辑接口里该字段服务端持有，客户端编辑不得把它从 false 改成 true。
- **R2 只有 hosted 条目换 origin**：`gateway_hosted` 的条目，其 origin 恒等于 Gateway 的 origin（连接期取当前 `gateway_http_base`，保留 path/query）；其余条目是第三方的，用自己的 url，逐字节透传。
- **R3 改写只在连接期，瞬态地址不落盘**：`resolve_gateway_hosted_urls` 与既有的 `resolve_node_token_template` 并排跑在 `mcp_manager` 的唯一 funnel 上，只作用于内存副本；`agent_mcp.json` 里保留规范 url（`https://dashscope.aliyuncs.com/...`），任何 `127.0.0.1:<桥端口>` 都不会被写进磁盘。
- **R4 身份不含解析后的 origin**：条目身份仍是名字 + 发布方的规范 url，桥端口变化不改变身份 —— 因此 `is_gateway_published` 的 name+url 锚点维持原样，既有的防提权约束不因本条被削弱。
- **R5 新拓扑只改「怎么到达 Gateway」**：桥 / 隧道 / 直连换的是到达 Gateway 的路径，不改变任何一个 MCP 服务自身是谁、在哪。

违反 R2/R3 的形态（`rewrite_http_origin` 出现在持久化路径上、或对非 `gateway_hosted` 条目生效）由 `dev/ci.sh` 的 redline 拦住。

## 6. 被否决

| 方案 | 否决理由 |
|---|---|
| HTTP-over-MQTT | ~90 个 handler 要双路径；违反 ADR-034「同一语义一条传输」；pub/sub 上重造流控/分片/去重；MQTT 包上限 10 MiB、in-flight 1 MiB 卡死大文件 |
| 端口映射 / Tailscale | 暴露 `:19900`；仅作兜底 |
| WebRTC / QUIC P2P | 设计 24 §1.3 已列非目标 |
| 全改 MQTT 事件、消灭反代 | 改动极大、破坏既有契约，且 ADR-009 禁止 Gateway 直读 `install_path` |
| 复用 `relay::ControlFrame` 做 Node 握手 | 角色相反、PROOF 前缀会串协议；维护成本高于新模块 |

## 7. 分期与回滚

- **P0 spike（零生产改动）**：复用 / 旁路 `relay_full_path_e2e` harness 验字节透明——64 MiB 上传、2 MiB 分片、shell WS 空闲 5 分钟。回滚 = 无。
- **P1**：设备密钥 + `--gateway-tunnel` + 隧道 + 每节点选路 + `link_mode`；两侧 `node_tunnel.enabled`。**同时交付** A 直连与 B BYO relay；**平台不托管 relay**。回滚 = 关开关，行为等同今天。
- **P1 验收**：增一条 WAN 模式用例（node 只出站、无入向端口），覆盖 `/agents` 列表、工作区文件读写、shell WS。
- **P2**：direct↔tunnel 故障切换（Desktop 手动触发的换上游已交付，见 §5.7；自动判定未做）、`Body::from_stream` 流式化、按 node 指标、设备密钥轮换。
- **P3**：流分类计数（按 tag 分账，不再只有「隧道在线」一个布尔）、yamux 参数调优、故障注入 + soak 验收。
- **P3 验收**（`adapter/node_tunnel/wan_e2e.rs`）：50 次请求共用一条池化流且计数进全局；会话在请求在飞时被拆除 → 该请求快速失败（不落到 30s 响应头超时）；传输静默死亡 → 会话被自行摘除；表满 → 升级被拒 503 且计入 `rejected`。
- 混版安全：老 Node 无隧道 → 保持今天；老 Node 手动走隧道时不带 `credential` → 被新 Gateway `Rejected`（`credential required`）；新 Node 遇老 Gateway → 握手 404 → 退避重连，无害。

## 8. 风险与开放问题

- **R1** relay 连接级限流按短连接客户端设计（设计 24 §5.5），常开隧道需确认不被误伤（P1 验收时对着 BYO relay 打一次长连接）。
- **R2** 单 TCP 单 yamux：大文件传输阻塞同节点 shell 键击（HoL），v1 接受，P2 观测。
- **R3** 全缓冲 + 128 MiB 连接窗：WAN 延迟明显。
- **OQ1** 隧道离线时是否允许回退 `direct`（P2 决定；P1 = 不回退，请求失败并在 `/api/nodes` 标明原因）。

## 9. 合规边界（中国大陆）

| 形态 | 谁运营 | 结论 | 依据 |
|---|---|---|---|
| A 直连（**P1 主线**） | Gateway 自己的公网入口（已备案域名 + TLS 443） | **合规**：普通 C/S 连接，无第三方中转、无穿透 | — |
| B BYO relay | 客户自建的境内 ECS（`acowork-relay` 本就是 BYO 档，不进 Desktop 构建） | **合规**，前提：境内 ECS + ICP 备案 + **自用**（不向他人提供接入/组网） | [`docs/runbooks/relay-selfhost-cn-deploy.md`](../../runbooks/relay-selfhost-cn-deploy.md) §0.1/§0.3：「自用自建不构成经营电信业务，不需要增值电信业务经营许可证（牌照）」；备案必需 |
| C 平台自营公共 relay | ACowork | **不做**：对外提供内网穿透/组网接入属经营电信业务，需增值电信业务经营许可证 | 产品红线 |
| D 境外 relay | — | **不做**：跨境数据 + 域名无法备案 | 出境合规 |

其余红线：只用标准 TLS 443 + WebSocket，不做协议混淆；relay 保持纯字节管道（不解析 HTTP）、不落盘内容；连接元数据日志按网安法留存 ≥ 6 个月，由 relay 运营方（即客户）负责。

**形态覆盖矩阵（已定案）**：Gateway 公网可达 → A；**Gateway 在 NAT 后 → 只有 B**（客户自建境内 relay），不提供第三种兜底；两者都不具备 → 外网 Node **不支持**，LAN 内 node 照旧 `direct`。此情形 `/api/nodes` 必须给出可读原因（无 relay / 隧道未建立），不能静默超时。

# relay SaaS 化：多租户中继与「一个账号绑定多个中继」

> **状态**: 草案 v0.5（供拍板，未实施）
> **日期**: 2026-12-22 · **作者**: Architect
> **参与**: 大鱼（诉求）、SSE、Ponytail（两份回执均已并入，见 §7）
> **一句话结论**: 现有 `acowork-relay` 可以在**不动隧道协议（`proto=1`）**的前提下做成多租户 SaaS。缺的是协议之外的三件新东西——**平台租户模型、设备绑定入口、用量计量**。真正的阻塞不在代码，是两条口径：电信业务定性（`ACoworkCloud/docs/01-cloud-architecture.md` §7 Q1）与我方运营节点能解密客户流量（[design 24 §7.4](docs/design/zh/24-cloud-relay-remote-access.md) 模式 A）。SSE 与 Ponytail 各自独立得出了同一结论。
> **v0.3 变更**：并入 SSE 回执——P0 绑定入口改为**事后认领**（零协议、零 Gateway 建连改动），计量改为**数据面外包 MeteredIO 适配器**（原「splice 末尾计数」方案被否：`CopyStats` 只在管道结束时返回，拦不住硬配额）；`/api/admin/*` 租户隔离提升为 **P0 前置必做**。分歧见 §7.3。
> **v0.4 变更**：并入 Ponytail 复审——**认领码不能由公钥指纹派生**（零熵：admin 设备列表直接吐 `pubkey`），必须本地随机熵 + 一次性 + TTL，**G3 因此需要一处 Gateway 改动**；另修三处 P0 硬伤：认领态写回 relay 缺路径、pending 记录在 admin 过滤里无规则、匿名 REGISTER 在 PROOF 前就能灌 `devices.json`；pending 隧道须独立小配额 + TTL。
> **v0.5 变更**：并入 SSE 复审——认领码口径改为**私钥签 nonce**（控制台发 nonce → Gateway 用已 pin 的 Ed25519 私钥签回），强度来自私钥持有而非指纹保密；补 5 处 P0 缺口（认领态只能在 REGISTER 时快照进 `TunnelHandle` 并由控制面推送、吊销要改**软删**、G1 要保 BYO 单 token 向后兼容、G5 区分准入类与运行类配额、Gateway 状态缺认领态）；补 2 条三人共漏的风险（**源站 IP 裸奔**、`devices.json` 写放大）；`LazyConfigAcceptor` 在路由前就做完 TLS 握手（新增 **G5c** 前置丢弃，P0/S）；G4 工作量由 M 改 **L**。

---

## 0. 结论

1. **能做，且不必改协议。** 隧道控制帧集（`Register/Challenge/Proof/Registered/…`）2026-10 已冻结 `proto=1`。SaaS 需要的四件事——租户归属、账号绑定、每设备配额、用量计量——全是**实现层**能力，落在控制帧之外。SSE 与 Ponytail 各自独立给了同一结论：**别动 `proto=1`**。
2. **「一个账号绑定多个中继」按「账号 1:N 中继接入点」建模**（每台 Gateway 一个接入点，主键仍是 `gw_id`）。多节点也是：**一节点一域名**，控制面记 `gw_id → node`，节点仍只持自己的进程内隧道表——**不需要**跨节点共享注册表，也就不必重开 v0.3 取消掉的 Redis 分流。
3. **两条前置口径必须先拍，否则不许收费**（都不是技术选型；SSE 在他的回执末尾也把这条单列为「非工程阻塞」）：
   - 电信业务经营定性（01 §7 Q1）未出书面结论前只能开发自测；且 01 §0 现在写的是**「官方不运营 Relay」**——做 SaaS 就是推翻它，需要一份 ADR 而不是一份方案。
   - **中继看得到明文**（设计 24 §7.4 模式 A：relay 终止 TLS 后把明文字节灌进 yamux）。客户自带 VPS 时无所谓；**我方运营**时这就是「平台握有一条能解密客户流量的多租户字节通道」。
4. **跨设备消息路由与状态同步不进中继**（SSE、Ponytail 均同意）。字节管道没有语义层，那是 Cloud Hub（[design 26](docs/design/zh/26-cloud-sync-hub.md)）的地盘。中继带出去的最小增量只有一份**设备目录读模型**（gw_id / 地域 / endpoint / 在线 / last_seen）——它同时就是多节点寻址所需。
5. **P0 切片 = 归属 + 计量 + 准入**（在 Ponytail 的收敛上叠加 SSE 的修正）：控制面账号与设备目录 + **事后认领** + relay 侧「未认领不转发」+ 字节计量（MeteredIO 适配器）+ 只读用量接口 + **`/api/admin/*` 按租户隔离（前置必做）**。**砍掉**：计费/支付、配额强制的复杂形态、Postgres、Redis 分流、拆层、多地域、SNI 多域名。认领码用**私钥签控制台 nonce**（不是公钥指纹），G3 因此含一处 Gateway 改动；pending 隧道走**独立小配额 + TTL**，不挤占全局隧道池。

---

## 1. 现状盘点（代码事实）

| # | 能力 | 现状 | 证据 |
|---|------|------|------|
| 1 | 账号 / 租户 | **没有**。管理面只有单一全局 Bearer token，未配置则 `/api/admin/*` 整个不挂载 | [entry.rs:444](core/acowork-relay/src/entry.rs#L444)、[entry.rs:476](core/acowork-relay/src/entry.rs#L476) |
| 2 | 设备记录 | 单文件 `devices.json`：`gw_id → {pubkey, created_at, last_seen_at}`，**没有 `tenant_id`**，每次写入全量重写 | [device_store.rs:19](core/acowork-relay/src/device_store.rs#L19)、[device_store.rs:84](core/acowork-relay/src/device_store.rs#L84) |
| 3 | 设备绑定 | 只有 TOFU 首连登记 / 管理面预登记；**没有认领、解绑、转移** | [device_store.rs:106](core/acowork-relay/src/device_store.rs#L106) |
| 4 | 设备凭据 | Ed25519 挑战-响应，私钥永在 Gateway；`RotateKey` 帧中继侧已实现，Gateway 侧未发出 | [tunnel.rs](core/acowork-relay/src/tunnel.rs)、[proto.rs:105](core/acowork-core/src/relay/proto.rs#L105) |
| 5 | 隧道路由 | `gw_id → TunnelHandle` **进程内** `HashMap`，单活（新注册踢旧），全局 `max_tunnels` 5000 | [registry.rs:87](core/acowork-relay/src/registry.rs#L87)、[config.rs:52](core/acowork-relay/src/config.rs#L52) |
| 6 | 限流 / 配额 | 全局隧道数、每 gw 连接信号量、REGISTER 速率、每 IP 连接数。**没有按租户的任何配额**，§5.5 承诺的字节速率限流未实现 | [registry.rs:164](core/acowork-relay/src/registry.rs#L164)、[entry.rs:138](core/acowork-relay/src/entry.rs#L138) |
| 7 | 计量 / 计费 | **没有**。`CopyStats` 只在管道结束时返回，不落盘、不累计 | [entry.rs:366](core/acowork-relay/src/entry.rs#L366) |
| 8 | 部署 | 单实例 ECS + Cloudflare 灰云 + 泛域名证书，`relay.acowork.ai` | [relay-ecs-cloudflare-deploy.md](docs/runbooks/relay-ecs-cloudflare-deploy.md) |
| 9 | Gateway 接入 | 一个 Gateway 只有一个 `relay_url`；建连是裸 URL，**没有请求头**；`identity.rs` 已能算密钥指纹 | [client.rs:339](core/acowork-gateway/src/adapter/relay/client.rs#L339)、[identity.rs](core/acowork-gateway/src/adapter/relay/identity.rs) |
| 10 | 客户端寻址 | Desktop 由地址派生 relay 模式（单一服务器地址模型），没有「我的设备清单」来源 | [gatewayUrl.ts:72](apps/acowork-desktop/src/lib/gatewayUrl.ts#L72) |
| 11 | 跨设备同步 | 无（中继是字节管道） | — |
| 12 | 协议状态 | `proto=1` 冻结，`relay_caps` 恒空；v0.3 起定位「自托管 BYO 档」 | [design 24 §5.4.1](docs/design/zh/24-cloud-relay-remote-access.md) |

**盘点结论**：数据面（SNI 路由、yamux 多路复用、设备鉴权、单活驱逐）已经够用且结实，是这套方案能立住的根本；缺的全在**外围**：谁拥有这台设备、超额拦不拦、用了多少。

---

## 2. 目标模型

### 2.1 三个名词，先定死

| 名词 | 定义 | 与现状的关系 |
|------|------|------|
| **租户 tenant** | 一个**平台账号**（客户）。**账号与租户建在平台库，不建在 relay 里**（Ponytail）：relay 只保留「信任锚 + 隧道枢纽」职责，设备表上多一列 `tenant_id`（可空），不做 FK、不做 JOIN。 | 与 Gateway 内的 `accounts.json` 是两套（ADR-114：网关账号归网关，平台身份走 D4 跨租户凭证）。中继侧不裁决用户登录，只裁决「哪个租户拥有这条隧道」。 |
| **接入点 device** | 一台 Gateway 在中继上的登记，主键仍是 `gw_id`。租户 **1 : N** 接入点。 | 现有 `DeviceRecord` 加 `tenant_id` 即可，其余字段不动。 |
| **节点 node / 中继 relay** | 我们部署的一个 relay 进程 = 一对域名（`service_domain` + `device_domain_suffix`）。 | 现有 `RelayConfig` 已支持两域名分离，[config.rs:59](core/acowork-relay/src/config.rs#L59)。 |

> **「一个账号绑定多个中继」两种读法都落在这一张表上**：账号下多台设备 = `tenant 1:N device`（P0 就做）；账号下多个中继节点 = `tenant 1:N node`（P1 可选：客户自带 VPS 的 BYO 节点也登记进同一账号，模型零增量）。

### 2.2 架构

```mermaid
graph TB
    subgraph Client["客户端（Desktop / Mobile）"]
        C["按目录里的 device endpoint 连接<br/>gw-id.node-device-domain"]
    end
    subgraph CP["控制面（新，闭源 SaaS）"]
        ACC["账号 / 租户"]
        DIR["设备目录读模型<br/>gw_id / 地域 / endpoint / 在线 / last_seen"]
        CLAIM["认领与 token 签发"]
        METER["用量拉取 + 计费"]
    end
    subgraph DP["数据面（现有 acowork-relay，多节点）"]
        N1["节点 relay-sg<br/>隧道表(进程内)"]
        N2["节点 relay-cn<br/>隧道表(进程内)"]
    end
    GW["Gateway（客户内网）<br/>Ed25519 设备密钥 · 本地显示认领码"]
    C -->|"TLS + SNI"| N1
    C -.->|"目录指路"| N2
    GW -->|"WSS /tunnel"| N1
    CP -->|"拉 /api/admin/usage 与设备表（租户隔离）"| N1
    CP -.->|"同"| N2
    ACC --> DIR --> CLAIM
```

### 2.3 关键决策

#### D-A 绑定入口：P0 走「事后认领」，P1 补「批量 token」——两个入口都不进控制帧

| 入口 | 走法 | 强度来源 | 阶段 |
|---|---|---|---|
| **认领**（SSE 主张，v0.5 定稿） | 控制台发 nonce → 用户在 Gateway 本地 UI 输入 → Gateway 用已 pin 的 Ed25519 私钥签 nonce → 把签名回贴控制台 → relay 用已存公钥验签 → 绑定 | 强度来自**私钥持有**（不是指纹保密）；一次性 + TTL | **P0** |
| **批量 token** | 控制台签发一次性 token → Gateway `POST /api/relay/enable` 带 token → 建立隧道时放进 WS 升级请求头 → relay 在 upgrade 前校验 | 账号侧签发的一次性凭据 | P1（企业批量开通 / 预绑定） |

**为什么 P0 选认领**：零协议改动、零 Gateway **建连**改动（`device_store` 已有 `gw_id → pubkey`），控制台先跑起来。⚠️ **认领码口径（v0.4 → v0.5 定稿）**：**不能**由公钥指纹派生——指纹是公钥的函数，而 `pubkey` 在 REGISTER 时就交给 relay 并落盘（[device_store.rs:171](core/acowork-relay/src/device_store.rs#L171)），admin 设备列表又直接把它吐出来（[entry.rs:491](core/acowork-relay/src/entry.rs#L491)），等于零熵——谁读得到 pending 列表谁就能抢认领（SSE、Ponytail 各自独立指出）。定稿采 SSE 的**私钥签 nonce**：控制台发 nonce → 用户在 Gateway 本地 UI 输入 → Gateway 用已 pin 的 Ed25519 私钥签名 → 回贴控制台 → relay 验签。同样零协议改动，且 **G3 仍需一处 Gateway 改动**（[identity.rs](core/acowork-gateway/src/adapter/relay/identity.rs) 现在只存 `gw_id` + `seed`，「零 Gateway 改动」这条不成立）。若一定要保留指纹码，底线是：不截断 + 每 `gw_id` 限速 + 认领成功即作废 + pending 列表只 ops 可见。**我的保留意见写成约束**：认领之后必须有**吊销名单**——被解绑/吊销的 `gw_id` 不得再被 TOFU 登记，否则「解绑」等于把门重新敞开（Ponytail 的同一条）。**且未认领的隧道只注册不转发**（数据面返回 502 `DEVICE_NOT_CLAIMED`），把「认领前窗口」的暴露面收到零。

**pending 不能白占隧道池**（Ponytail 复审）：`enroll_or_verify` 的 pin-check 在 `registry.register` 之前（[tunnel.rs:254](core/acowork-relay/src/tunnel.rs#L254) → [registry.rs:141](core/acowork-relay/src/registry.rs#L141)），所以**跨租户 gw_id 撞车踢不动别人的隧道**——这条安全边界没破。但匿名 REGISTER 不走认证就能占满全局 `max_tunnels`（[registry.rs:114](core/acowork-relay/src/registry.rs#L114)），而 `check_register_rate` 按 `gw_id` 计数、换个 UUID 即绕过（[tunnel.rs:247](core/acowork-relay/src/tunnel.rs#L247)），付费租户会被挤掉。**补一条**：pending 隧道走独立小配额 + TTL，不挤占 5000 的池子。

**两条红线**（SSE / Ponytail 一致）：不许在 `Register` 帧里加 `tenant`/`enrollment` 字段（违反 `proto=1` 兼容契约，设计 24 §5.4.1）；不许拿 `caps` 做准入（C4 只声明不消费）。

**注入点只有一处**（Ponytail）：`tenant_id` 在 `tunnel.rs` 的 REGISTER 处理入口查表得出，不蔓延到 yamux 数据面。

**现在先不要拆层**（Ponytail）：直接给 `DeviceRecord` 加字段（S）。SaaS 形态未定就按 ADR-133 拆 adapter/service/middleware/model，等于先把重构做完再改需求。

#### D-B 多节点 = 一节点一域名 + 控制面映射，**不要**共享隧道表

- 每节点一个独立 suffix（`relay-sg.acowork.ai` / `relay-cn.acowork.ai`），`service_domain` 与 `device_domain_suffix` 本来就是两个配置字段，**零代码改动**。
- SSE 提的 `<gw-id>.<region>.suffix` 更整齐，但要放宽 `gw_id_from_sni`——它明确拒绝多级前缀，并有一条测试把这个不变式钉住（[config.rs:59](core/acowork-relay/src/config.rs#L59) 与同文件的 `gw_id_from_sni` 单测）——还要多一层每地域通配证书。两者部署成本相同，**选不动代码的那个**（§7.3 裁决）。
- **节点只持有自己的隧道**；客户端从设备目录拿到完整 endpoint 直连 → 没有跨节点寻址需求，也就没有共享注册表需求。v0.3 取消掉的「Redis 多实例分流」不必复活；**扩容就是加 relay，不是加 Redis**（Ponytail）。
- ⚠️ **SSE 指出的真坑**：单活是**进程内语义**（[registry.rs:114](core/acowork-relay/src/registry.rs#L114) 新注册踢旧）。多节点之后，**必须由控制面保证一个 `gw_id` 只向一台节点注册**，否则两台各持一条隧道，单活静默失效。
- 代价：设备绑到哪个节点在认领/绑定时就定死；换节点 = 解绑重绑（在线迁移留 P1）。
- **一节点一域名是硬约束，不是偏好**（SSE 读了 [entry.rs:196](core/acowork-relay/src/entry.rs#L196)）：`with_single_cert` 只有一张证书、没有 per-SNI 解析器 ⇒ 同一进程里要挂第二个 suffix（BYO 白标域名）必须换成 `ResolvesServerCert`。这是选它的第二重理由。
- ⚠️ **`LazyConfigAcceptor` 的真实坑**（SSE）：`server_name().unwrap_or_default()` 之后**无条件** `into_stream`（[entry.rs:222](core/acowork-relay/src/entry.rs#L222)）——随机子域 `<rand>.suffix` 也会先做完整个 TLS 握手、才在路由里被关掉；而 `IpLimiter` 限的是并发连接数、不是握手率，443 的握手成本可被任意子域探测放大。修法：在 `into_stream` **之前**按 SNI 后缀直接丢弃（S，列 G5c）。无 SNI → 空串 → 关闭，这条行为本来就对。

#### D-C 计量：在数据面 splice 外裹一层 `MeteredIO` 适配器，**不动 driver、不用 stream tag**（SSE 方案，取代 v0.2）

- v0.2 我原打算「在 splice 循环已有 stats 上 `fetch_add`」——**这条被 SSE 否掉且他是对的**：`CopyStats` 只在管道结束时才返回（[entry.rs:366](core/acowork-relay/src/entry.rs#L366)），事后计数拦不住硬配额；而 `driver` 是 Gateway 侧共用复用件，往里塞租户策略是分层错误；stream tag 表的是协议种类，不是租户。
- 改法：包一层 `MeteredIO`，每次 `poll` 累加原子计数 + 令牌桶，超限即断流；开销与一次 memcpy 同量级。
- 并发类限制**复用现成件**：`max_tunnels` 在 REGISTER 时干净返 `429 + Retry-After`（axum 在升级前返回）；`conn_permits` 改 `try_acquire` 后走手写 503/429（仿现有 `write_device_offline`）；再加一层 per-tenant 信号量。
- ⚠️ **两类配额语义不同，别一刀切**（SSE 复审）：**准入类**（隧道数 / 并发连接数）超限就返 `429 + Retry-After`，没问题；**运行类**（字节速率）「超限即断流」会打断正在跑的 MQTT 隧道与上传——应先**节流**（copy loop 内 sleep）再断。
- 落盘：**转发路径绝不 `await` 存储**——发 channel，独立 task 批量写。云侧 metering 每 60s 拉一次 `GET /api/admin/usage` 落 `usage_meter`（D5 的 Stripe Meters 口径）；relay 不新增出站连接、不做账期。
- 崩溃最多丢一个批次窗口的用量；优雅停机 flush 一次。
- ⚠️ 计费要的就是「字节」——这会把「中继零内容」的口径从「不看内容」收紧成「只数长度」。写进协议说明，别留给客户去猜。

#### D-D 转移 = 解绑 + 重新绑定，不改协议

旧租户解绑 → relay 对活跃隧道 GOAWAY + kill（[entry.rs:549](core/acowork-relay/src/entry.rs#L549) 的 `revoke` 已是这个路径）→ 新租户重新认领 → 设备重连。设备 Ed25519 密钥不动（`gw_id` + `pubkey` 是凭据，不搬动），动的只有归属。

不做「原地 `UPDATE tenant_id`」：转移必须让设备侧知情，否则账号管理员可以静默接管别人的设备，审计链也会断。

⚠️ **现在的漏洞**：`revoke` 是「删记录」，删完 TOFU 又对任何人敞开——被吊销的设备 `gw_id` 可以被陌生人重新登记。所以托管档必须靠**吊销名单 + 认领准入**封死这条回路。

#### D-E 数据模型

**控制面（新，平台库）**——账号与绑定关系住这里，relay 里不建：

| 表 | 关键列 |
|---|---|
| `account` | `account_id`（平台账号） |
| `relay` | `relay_id`, `owner_account_id`, `region`, `host`, `status`, `proto_version` |
| `relay_device` | `relay_id`, `gw_id`, `pubkey`, `state`, `bound_at`, `unbound_at`, `last_seen_at` |
| `enrollment_token` | `token_hash`, `account_id`, `relay_id`, `gw_id_hint`, `expires_at`, `used_at` |
| `usage_meter` | `account_id`, `relay_id`, `gw_id`, `window`, `tunnels`, `conns`, `bytes_up`, `bytes_down` |

**绑定是 lease 不是外键**：解绑 / 转移 = 旧记录置 `revoked` + 插入一条新记录；设备凭据不搬。状态机：`pending`（未认领）→ `active`（已认领 / 隧道路由放行）→ `revoked`（解绑 / 租户停用）。`revoked` 的 `gw_id` 进吊销名单。

**设备目录读模型**（SSE）：`gw_id / 地域 / endpoint / 在线 / last_seen`——客户端连之前从这里拿域名，控制面也用它保证「一个 `gw_id` 只向一台节点注册」。

⚠️ **认领态要写回 relay**（Ponytail 复审：v0.3 的图只有控制面 → relay 的读）：G4「未认领不转发」的开关得靠控制面写 relay——复用现有 `POST /api/admin/devices`（[entry.rs:501](core/acowork-relay/src/entry.rs#L501)）或加一个端点；缺这条，认领完要么等拉取窗口、要么永远 502。

SSE 补了机制细节：relay 不落库 + 转发路径绝不 `await` 存储 ⇒ 认领态在 **REGISTER 时快照进 `TunnelHandle`**，之后由**控制面推送**更新（走 G1 的 ops token 写接口）——这条写接口就是 G4 的真实工作量所在（M 偏保守，按 **L** 估）。吊销名单也落在 relay 本地：现有 `revoke` 是 `devices.remove`（[device_store.rs:207](core/acowork-relay/src/device_store.rs#L207)），P0 改**软删**（`state=revoked` 留在 `devices.json`），控制面只当触发方（S）。

⚠️ **pending 记录的可见性**（Ponytail 复审）：G1 的「按租户过滤」对 `tenant_id IS NULL` 没有规则——要么被过滤掉（永远认领不了），要么漏给所有租户（跨租户认领别人的设备）。必须写死：**pending 只对 ops token 可见**。

**relay 侧（不改存储形态）**：`devices.json` 每条记录加一个可空 `tenant_id` 与 `state`，其余不动。

#### D-F 存储兼容：**不要升 `version`，不要现在引 Postgres**

- `device_store.rs:67` 对 `version != 1` 直接报 `Corrupt` → **绝对不能把 version 升到 2**，旧二进制一读就启动失败，「旧版不炸」做不到。
- 新字段用 `#[serde(default)]` + `skip_serializing_if` 加到 v1 结构体上；`serde_json` 忽略未知字段，旧二进制仍能读新文件。
- 升级前自动备份 `devices.json.bak`；回滚 = 换回旧二进制。
- Postgres / Redis 是 SaaS 托管档才有的事；真到那一步也应该先把存储换成 trait（memory impl 已有），而不是重写 `tunnel.rs`。
- ⚠️ **存量记录的 `state` 默认值**（Ponytail 复审）：`#[serde(default)]` 若默认成 `pending`，升级瞬间所有 BYO 存量设备一律 502。默认必须是 `active`（或 BYO 档完全不看 `state`）。
- ⚠️ **`devices.json` 会被匿名灌满**（Ponytail 复审）：`enroll_or_verify` 在 PROOF 之前就落盘（[tunnel.rs:254](core/acowork-relay/src/tunnel.rs#L254) → [device_store.rs:139](core/acowork-relay/src/device_store.rs#L139)），且每次全量重写整个文件。匿名连接换个 UUID 就能一直加记录 → 磁盘与 CPU 双爆。**P0 要把 TOFU 落盘挪到 PROOF 之后**，pending 只进内存小表并带 TTL 清理。

---

## 3. 差距矩阵与路线图

| # | 项 | 现状 | 目标 | 级别 | 工作量 |
|---|---|---|---|---|---|
| G1 | **`/api/admin/*` 按租户隔离**（SSE：多租户前置必做） | 单一全局 `admin_token`，谁拿到就能列全部设备 | 维护面 token 与租户面 token 分权，按 tenant 过滤；**`tenant_id IS NULL` 的 pending 只对 ops token 可见**；⚠️ 必须保住 BYO 向后兼容：`只配一把 admin_token` = 全量可见（[entry.rs:476](core/acowork-relay/src/entry.rs#L476) 仅在 `admin_token.is_some()` 时挂 admin，分权时改坏即自托管档升级即坏） | **P0（前置）** | M |
| G2 | 账号↔多中继绑定表 + 设备目录读模型 | 无 | `account` / `relay` / `relay_device` / 目录 API（`endpoint` 存**成品域名**，代码里不拼 suffix） | **P0** | M |
| G3 | 认领流程（控制台 nonce → Gateway 私钥签名 → 回贴验签） | 无 | 一次性 + TTL；**含一处 Gateway 改动**（[identity.rs](core/acowork-gateway/src/adapter/relay/identity.rs) 只存 `gw_id` + `seed`）；⚠️ Gateway 侧要看得见认领态（[client.rs:60](core/acowork-gateway/src/adapter/relay/client.rs#L60) 的 `RelayClientStatus` 无此字段，否则本地显示「已连接」而客户端全 502，排障地狱） | **P0** | M |
| G4 | relay 准入：`tenant_id` 列 + 未认领不转发 + 吊销名单（软删）+ **控制面写回认领态** | TOFU 全开；`revoke` 是 `devices.remove` | 认领态在 REGISTER 时快照进 `TunnelHandle`，之后由控制面推送（走 G1 的 ops token 写接口）；`502 DEVICE_NOT_CLAIMED`；pending 独立小配额 + TTL | **P0** | L |
| G5 | 字节计量（`MeteredIO` 适配器）+ 只读用量接口 | 只有管道结束时的 `CopyStats` | 每 device 计数 + `GET /api/admin/usage`；**准入类**（隧道/连接）429，**运行类**（字节速率）先节流再断 | **P0** | M |
| G5b | 落盘与存量兼容（Ponytail 复审） | TOFU 在 PROOF 前落盘、每次全量重写；`state` 无默认值 | TOFU 落盘挪到 PROOF 之后；pending 只进内存小表 + TTL；存量记录 `state` 默认 `active` | **P0** | S |
| G5c | SNI 后缀**前置**丢弃（SSE 复审） | `LazyConfigAcceptor` 里 `server_name().unwrap_or_default()` 后无条件 `into_stream`（[entry.rs:222](core/acowork-relay/src/entry.rs#L222)）：随机子域也先做完一整个 TLS 握手；`IpLimiter` 限的是并发连接数、不是握手率 | 在 `into_stream` 之前按 SNI 后缀直接丢弃（无 SNI → 空串 → 关，行为本来对） | **P0** | S |
| G6 | 合规前置：Q1 定性结论 + 推翻「官方不运营 Relay」的 ADR | 未决 | 书面结论 | **P0（硬阻塞）** | 法务 |
| G7 | 明文可见（模式 A）的口径或 TLS 透传（模式 B） | 模式 A 默认 | 决策 + 文档 | **P0（硬阻塞）** | 架构 + 法务 |
| G8 | 一次性 enrollment token（批量开通） | 无 | 升级请求头 + `enable` 带 token | P1 | S |
| G9 | 每租户并发配额强制（隧道数 / 连接数 / 带宽令牌桶） | 只有全局与 per-gw | per-tenant 信号量 + 429/Retry-After | P1 | M |
| G10 | 第二节点 + 每节点独立域名与证书 | 单实例单点 | 一节点一域名 + 单注册保证（**不含证书签发自动化**：每节点一条泛解析 + 一张 DNS-01 证书，且 API token 是 zone 级共享） | P1 | S/M |
| G11 | 计费接入（订阅 + 用量落库） | 无 | Stripe Meters 形态 | P1 | M |
| G12 | 设备转移流程 / 节点在线迁移 | 无 | 解绑重绑 + 迁移工具 | P1 | M |
| G13 | Key rotation 闭环（Gateway 发 `RotateKey`，SSE 顺带点出） | 半截 | Gateway 侧补发 | P1 | S |
| G14 | Desktop 登录平台账号、从目录拉设备清单 | 手填地址 | 免手填 | P1 | M |
| G15 | 审计导出 / 租户自助吊销 / 角色权限 | 无 | 租户级管理面 | P1 | M |

**明确不做**：按租户独立数据库（D2-A）；中继侧内容检查或业务审计（协议无关）；跨租户互通（D1-B 已否决，不是暂缓）；在 relay 做消息层 / 离线消息 / 状态同步；改 `proto=1` 控制帧集；DNS 按 `gw_id` 分片（SSE 否决：隧道会重连漂移，缓存 TTL 必然陈旧）；通用 DAG / 工作流引擎（沿用多 agent 架构调研结论）。

**P0 唯一垂直切片**：G1 + G2 + G3 + G4 + G5 + G5b + G5c → 一台设备上线、在控制台被认领、用量看得见、租户之间互不可见。出口 = 「一个账号管多台设备、用量看得见、不越权」。

---

## 4. 风险与回滚

| 风险 | 触发 | 兜底 |
|---|---|---|
| **跨租户 gw_id 撞车** | `registry` 是全局 `HashMap<gw_id, _>` | **已不成立**（Ponytail 复审）：`enroll_or_verify` 的 pin-check 在 `registry.register` 之前（[tunnel.rs:254](core/acowork-relay/src/tunnel.rs#L254) → [registry.rs:141](core/acowork-relay/src/registry.rs#L141)），撞别人的 `gw_id` 过不了键绑定检查。备选 key `(relay_id, gw_id)` 仍可留作分片手段 |
| **匿名 REGISTER 灌满隧道池 / 灌满 `devices.json`** | `max_tunnels` 全局共享（5000）；`check_register_rate` 按 `gw_id` 计数、换 UUID 即绕过（[tunnel.rs:247](core/acowork-relay/src/tunnel.rs#L247)）；`enroll_or_verify` 在 PROOF 前就落盘且每次全量重写 | pending 独立小配额 + TTL；TOFU 落盘挪到 PROOF 之后、pending 只进内存小表（G5b） |
| **源站 IP 裸奔**（三人共漏，SSE 复审补） | [relay-ecs-cloudflare-deploy.md](docs/runbooks/relay-ecs-cloudflare-deploy.md) 硬要求 A 记录直指 ECS（灰云、不过 CF 边缘） | 任何客户都能解析到源站、绕开全部租户级限流直打 443。BYO 时代这是客户自己的事，**托管档变成平台责任**。可选兜底（待定）：收敛到 CF 全代理（需评估 WS 长连接超时）／源站只放平台出口 IP 或加 mTLS |
| **`devices.json` 写放大**（三人共漏，SSE 复审补） | [device_store.rs:84](core/acowork-relay/src/device_store.rs#L84) 每次写全量重写；TOFU 登记外部可触发；G4 还要再加认领态写入 | 千台量级单文件争用。P0 至少加**去抖 / 批量落盘**（并入 G5b）；真成瓶颈再换存储 trait 后端 |
| **多节点下双注册 → 单活静默失效** | 一台设备同时向两台节点注册 | 控制面保证一个 `gw_id` 只向一台节点注册（SSE 指出的必补项），并做一致性巡检 |
| **全局 `admin_token`** | 一旦有租户 | 维护面与租户面绝不能共用这把 token；拆成 ops bootstrap token + 每中继 token，否则泄露一个 = 泄露全部（SSE 列为前置，Ponytail 同条） |
| **限流是进程内滑窗** | 加 LB 或多实例后形同虚设 | 别「顺手加 Redis」（design 24 已砍多实例）；扩容走**多 relay** |
| 合规定性未决就对外收费 | 01 §7 Q1 | 未出结论前只内部试用、不对外宣称不收费 |
| 未认领窗口被占用 | 认领制先注册后认领 | 未认领隧道只注册**不转发**（502 `DEVICE_NOT_CLAIMED`）；吊销的 `gw_id` 不得再被 TOFU 登记 |
| `devices.json` 存量用户升级 | BYO 用户 | version 保持 1 + `serde(default)`；升前备份 `devices.json.bak`；回滚 = 换回旧二进制 |
| 用量口径被质疑 | 计费上线 | 计量在 `MeteredIO`（只数长度）；做对账工具，先出账单再扣费 |
| **租户自带域名 / 证书规划** | 「一个账号多中继」若含客户自有域名 | **未决**（Ponytail：这会是比上面所有项都更晚暴露的坑）——最迟在 P0 切片开工前定域名方案 |
| 回滚 | — | 控制面可整体关掉，relay 退回 BYO 单实例模式（`--data-dir` 文件后端）；协议没动，回滚不动对端 |

---

## 5. 需要拍板的

| # | 问题 | 归属 | 阻塞什么 |
|---|---|---|---|
| Q1 | 电信业务经营定性；是否推翻「官方不运营 Relay」的口径 | 法务 + 大鱼 | **收费** |
| Q2 | 我方运营节点可见明文（模式 A）是否接受；若否，先做 TLS 透传 | 架构 + 法务 | P0 的部署形态 |
| Q3 | 计费维度：按设备数订阅，还是按流量，还是两者叠加 | 产品 + 商业 | 配额与计量粒度 |
| Q4 | 域名方案：只由我方提供节点域名，还是允许租户自带域名 | 产品 + 架构 | **不阻塞 P0**（Ponytail 复审：`endpoint` 是目录里的字面量字段，一节点一域名已把节点钉在同一 suffix，自带域名只改节点部署与证书，不动设备模型 / 协议 / 客户端）。约束：**代码里不许拼 suffix，目录必须存成品域名** |

---

## 6. 待澄清（一个）

> 「一个用户账号下面可以绑定多个中继」——本方案按 **账号 1:N 接入点（每台 Gateway 一个）** 落 P0，并顺手支持 **账号 1:N 节点**（客户 BYO 的 VPS 也可以挂在同一账号下）。若原意是「一个账号买多个中继服务器做多地域冗余、同一台 Gateway 同时挂多条隧道」，那要另加「一设备多隧道」，与现有单活设计（新注册踢旧）冲突，需单独评审——**这一条不合并进来**。

---

## 7. 外部意见

### 7.1 SSE（2026-12-22，已回执）

| 问题 | 他的结论 | 处置 |
|---|---|---|
| Q1 绑定模型 | 同意不动 `proto=1`，但**主方案是事后认领**（控制台按指纹认领，零协议改动、零 Gateway 改动；认领码由 Gateway 本地显示；TOFU 强度来自「码出自设备内部」）；token 走 WS 升级头是**批量开通**的正解；**前置必做：`/api/admin/*` 必须按 tenant 隔离**，否则跨租户可读设备列表；顺带补 Gateway 一直没发的 `RotateKey` | 采纳为 P0 主路径，见 D-A；`admin` 隔离升为 G1 前置；RotateKey 记为 G13 |
| Q2 多实例 | 先做每地域独立子域（`<gw-id>.<region>.suffix`）；Redis 查表留到真需要多节点同域；**DNS 按 `gw_id` 分片否决**（隧道重连漂移，TTL 必然陈旧）；**真坑：单活是进程内语义，多节点后必须由控制面保证一个 `gw_id` 只向一台注册** | 采纳「控制面单注册保证」写进 D-B 与风险表；子域形态取「一节点一域名」（§7.3） |
| Q3 计量 | **数据面 splice 外裹 `MeteredIO`**，不动 driver、不用 tag；理由是 `CopyStats` 只在线路结束才返回、事后计数拦不住硬配额，且 driver 是 Gateway 侧共用件、tag 表协议不是租户；并发类复用 `max_tunnels`（REGISTER 前 429 + Retry-After）+ `conn_permits` 改 `try_acquire` + per-tenant 信号量；**落盘只发 channel、独立 task 批量写，转发路径绝不 await 存储** | 全文采纳，重写 D-C（v0.2 的「splice 末尾计数」作废） |
| Q4 边界 | 同意 relay 保持哑管道；**最小增量只有一份「设备目录」读模型**（gw_id / 地域 / endpoint / 在线 / last_seen）——客户端从目录拿域名，恰好也是 Q2 粘性所需 | 采纳，并入 D-E 与 G2 |
| 非工程阻塞 | v0.3 把 relay 定为 BYO 自托管、闭源 01 写明「官方不运营 Relay」、§7 Q1 定性未结论前不对外收费——SaaS 化与这两处直接冲突 | 与本文 §0 第 3 条一致，列入 Q1/Q2 待拍 |

### 7.2 Ponytail（2026-12-22，已回执）

| 问题 | 他的结论 | 处置 |
|---|---|---|
| Q1 数据模型 | 账号不要建在 relay 里；relay 只保留信任锚 + 隧道枢纽，`tenant_id` 加进设备记录（可空、无 FK）；绑定是 lease 不是外键（revoke + insert 新记录）；转移后必须 `goaway_and_kill` 且不再依赖 TOFU；`tenant_id` 注入只在 REGISTER 入口；**先加字段，不要先拆层** | 采纳，见 D-A / D-D / D-E / D-F |
| Q2 迁移 | **不要升 version**（`version != 1` 直接 Corrupt，旧二进制会启动失败）；`#[serde(default)]` 加字段；Postgres 是 SaaS 档才有的事，届时先换存储 trait；升级前备份 `devices.json.bak` | 采纳，见 D-F |
| Q3 P0 切片 | 只做「归属 + 计量」：绑定表 + `gw_id` 白名单 + 字节数定时写盘 + 只读用量接口；砍掉计费、配额强制、Postgres、Redis、拆层、多地域、SNI 多域名。理由：挡着收费的是合规定性，不是代码 | 采纳其收敛，另按 SSE 补上 `admin` 隔离与认领入口 |
| Q4 易改坏点 | ① 单活驱逐跨租户成攻击面；② 进程内限流 → 多实例即失效，**别加 Redis**；③ 全局 `admin_token` 不能接租户调用；④ 凭据生命周期缺撤销路径 | 全部写入 §4 风险表 |
| 不确定项 | SNI / 证书路由他没读 `entry.rs`，不给结论；租户自带域名会是最晚暴露的坑 | 记为 Q4 待拍板 |

### 7.3 两位的分歧与裁决

| 分歧点 | SSE | Ponytail | 裁决 |
|---|---|---|---|
| 绑定入口 | 事后认领（P0），token 作批量（P1） | 每中继 `gw_id` 白名单，**未绑定一律拒绝注册**（P0） | **合流**：注册可以、**转发要等认领**——未认领隧道在线但不转发（`502 DEVICE_NOT_CLAIMED`），认领即放行。白名单（预绑定）作为同一状态机的另一个入口留 P1。两者要的其实是同一件事：把「谁拥有这台设备」变成一把开数据的钥匙 |
| 多节点域名形态 | `<gw-id>.<region>.suffix` | 未表态 | 取**一节点一域名**：`gw_id_from_sni` 明确拒绝多级前缀且有单测钉住该不变式，改它要动既有约定 + 每地域独立通配证书；两种形态部署成本相同，选不动代码的那个 |
| 是否引 Postgres | 未表态 | 不要现在引 | 维持：relay 不落库，只有控制面用库 |

### 7.4 复审轮（v0.4 → v0.5，终稿 v0.3 送审）

**Ponytail（2026-12-22，已回执）**

| 项 | 他的复审结论 | 处置 |
|---|---|---|
| F1 三条裁决 | 全认。F1-a：单活驱逐没被破（`enroll_or_verify` 的 pin-check 在 `registry.register` 之前）；但「可注册」另开一个口——匿名 TOFU 不认证就能占满 `max_tunnels`，`check_register_rate` 按 `gw_id` 计数、换 UUID 即绕过 | 采纳：pending 独立小配额 + TTL（D-A、G4） |
| F2-1 认领码 | 指纹派生 = **零熵**（`pubkey` 在 admin 设备列表里直接吐出来）→ 必须本地随机熵 + 一次性 + TTL；校验方只能持设备侧秘密 → **G3 至少要有一处 Gateway 改动** | 采纳；v0.3 的「零 Gateway 改动」撤回（D-A、G3） |
| F2-2 认领态写回 | v0.3 的图只有控制面 → relay 的读；「未认领不转发」的开关要控制面写 relay | 采纳（D-E、G4） |
| F2-3 pending 可见性 | `tenant_id IS NULL` 在 G1 的过滤里没有规则：要么认领不了，要么漏给所有租户 | 采纳：pending 只对 ops token 可见（G1） |
| F3-a `devices.json` 无界增长 | `enroll_or_verify` 在 PROOF 前就落盘、且每次全量重写 → 匿名可灌盘 | 采纳：TOFU 落盘挪到 PROOF 后 + pending 只进内存小表 + TTL（D-F、G5b） |
| F3-b `state` 默认值 | `serde(default)` 若默认 `pending`，升级瞬间所有 BYO 存量设备 502 | 采纳：默认 `active`（D-F） |
| F4 自带域名 | 推 P1，不阻塞 P0；约束：代码里别拼 suffix，目录存成品域名 | 采纳（§5 Q4、G2） |

**SSE（2026-12-22，已回执）**

| 项 | 他的复审结论 | 处置 |
|---|---|---|
| F1-a 折中裁决 | 认折中——「未认领不转发」把窗口从数据面挪到控制面，比他上轮的纯事后认领更强 | 采纳，裁决保留（§7.3） |
| F1-a 认领码 | 指纹派生不成立：`pubkey` 在 REGISTER 时就交给 relay 并落盘（`device_store.rs:171`），读得到 pending 列表就能抢认领 → 定稿**私钥签 nonce**：控制台发 nonce → Gateway 本地 UI 输入 → 已 pin 的 Ed25519 私钥签 → 回贴验签；零协议改动（S） | 采纳为定稿口径（D-A、G3） |
| F1-b 一节点一域名 | 认，且**是硬约束不是偏好**：`entry.rs:196` 的 `with_single_cert` 无 per-SNI 解析器 | 已写进 D-B 的理由与代价 |
| F1-c 不引 Postgres | 认（relay 不落库） | 维持 |
| F2-1 认领态怎么进 relay | relay 不落库 + 转发路径绝不 `await` 存储 ⇒ 认领态只能在 REGISTER 时快照进 `TunnelHandle`，之后控制面推送；走 ops token 的写接口就是 G4 的真实工作量，**M 偏保守** | 采纳：G4 改 **L**，D-E 补机制 |
| F2-2 吊销名单存处 | `revoke` 是 `devices.remove`（`device_store.rs:207`），删完 TOFU 即重开 → P0 改**软删**（`state=revoked` 留在 `devices.json`），名单在 relay 本地，控制面只当触发方（S） | 采纳（D-E、G4、G12） |
| F2-3 G1 漏 BYO 兼容 | `entry.rs:476` 仅在 `admin_token.is_some()` 时挂 admin ⇒ 分权后必须保持「只配一把 `admin_token` = 全量可见」 | 采纳（G1） |
| F2-4 G5 语义要拆两类 | 准入类（隧道数/连接数）429 没问题；运行类（字节速率）断流会打断 MQTT 隧道与上传 → **先节流再断** | 采纳（D-C、G5） |
| F2-5 G3 漏 Gateway 可见性 | `client.rs:60` 的 `RelayClientStatus` 无认领态字段 → 本地显示「已连接」而客户端全 502 | 采纳（G3） |
| F3-1 源站 IP 裸奔 | runbook 要求 A 记录直指 ECS（灰云）→ 任何客户都能绕开全部租户级限流直打 443；BYO 是客户自己的事，托管档是平台责任 | 采纳：新增 §4 风险行，兜底方案待定 |
| F3-2 `devices.json` 写放大 | 每次全量重写 + TOFU 外部可触发 + G4 再写认领态 → 千台量级争用，P0 至少去抖/批量 | 采纳：§4 风险行 + 并入 G5b |
| F4 `LazyConfigAcceptor` | `server_name().unwrap_or_default()` 后无条件 `into_stream`（`entry.rs:222`）→ 随机子域也先做完完整握手，而 `IpLimiter` 限的是并发连接数不是握手率 | 采纳：新增 **G5c**（P0/S）——`into_stream` 之前按 SNI 后缀丢弃 |
| F4 G10 工作量 | S/M **不含证书签发自动化**（每节点一条泛解析 + 一张 DNS-01 证书，API token 为 zone 级共享） | 采纳：G10 已注明 |

---

## 8. 参考

- [design 24 — 云端瘦中继](docs/design/zh/24-cloud-relay-remote-access.md)（§5.4 隧道协议、§5.5 限流、§7.3 凭据、§7.4 模式 A/B）
- [design 26 — Cloud Hub](docs/design/zh/26-cloud-sync-hub.md)（跨设备消息与状态同步的正主）
- [ADR-088 — Cloud Hub 应用层远程访问](docs/adr/zh/ADR-088-cloud-hub-application-layer-remote-access.md)（两种模式并存）
- [ADR-114](docs/adr/zh/ADR-114-account-system-decoupled-from-network-topology.md) / [ADR-115](docs/adr/zh/ADR-115-desktop-single-server-address-model.md)（账号与拓扑解耦、客户端单一地址）
- 闭源商业仓：`ACoworkCloud/docs/01-cloud-architecture.md`（D1–D5、§7 待决 Q1）、`02-cloud-hub-saas.md`（多租户表集先例）
- 部署：[relay-ecs-cloudflare-deploy.md](docs/runbooks/relay-ecs-cloudflare-deploy.md)

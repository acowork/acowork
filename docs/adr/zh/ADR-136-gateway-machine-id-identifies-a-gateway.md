# ADR-136：Gateway 用机器 id（`gw_id`）唯一标识，连接模式与地址不再是身份

**状态**：Accepted（2026-12-24）
**日期**：2026-12-24
**决策者**：大鱼
**修订**：
- [ADR-115](./ADR-115-desktop-single-server-address-model.md) §「relay 显式入口」——删掉 relay 模式旋钮（`relayActive` / `setRelayGateway` / 设置页的连接方式 radio + 独立 relay 输入框），mode 完全由地址派生
- ADR-055（Node 拓扑）中「Node 身份按 Gateway 地址归档」的实现：bucket key 改为 `gw:{gw_id}`

**前置**：ADR-055（Node 拓扑）、ADR-114（账号体系与网络拓扑解耦）、ADR-115（单一地址模型）、ADR-134（反向隧道）

---

## 1. 问题

同一台 Gateway，从不同地址连上去，Desktop 与 Node 会认为是**两台** Gateway：

```
identity bucket key = link mode + gateway address（host:mqtt_port）
```

实测（本机 `~/.acowork/acowork-node/identity.json`，同一个 Gateway 三个 bucket、三个 `node_id`）：

| bucket key | node_id |
|---|---|
| `127.0.0.1:19875` | `4103782e-…` |
| `192.168.3.67:19875` | `25445c85-…` |
| `293471cd-….relay.acowork.cn:19875` | `182aec8f-…` |

于是用户把本机从 relay 切到 direct（同一局域网直连）后：Gateway 侧按 `node_id` 识别节点，看到一个全新节点（无 bot），原来那个显示离线；
点左下角 `switch gateway server` 切回 relay 地址，又冒出第三个节点。第二个缺陷加剧了它：
`settingsStore.switchGateway()` 写死 `commitGatewayUrl(url, false, false)`，所以从任何入口切到 relay 域名，模式都被写成 direct。

根因不是两个 bug，而是一个设计缺陷：**Gateway 本来就有身份（`gw_id`），却拿「模式 + 地址」当身份**。

## 2. 决策

**一台 Gateway = 一个 `gw_id` = 一个身份**；地址与连接路径（直连 / 局域网 / relay）只是**到达方式**，不参与身份。

| 决策点 | 结论 | 理由 |
|---|---|---|
| id 从哪来 | 复用 relay 那份 `gw_id`（`relay_identity.json`，UUID v4），**开机无条件生成**；不新增第二个 `gateway_id` | 两个 id 描述同一个东西，必然漂移 |
| 发布 | `GET /api/status` 增字段 `gw_id`（公开路径，登录前可读）；`/api/relay/status` 的 `gw_id` 不变 | 前端 / 启动器在连上之前就要知道它 |
| bucket key | `acowork_core::addr::gateway_bucket_key(id, addr)` → `gw:{gw_id}`；无 id（旧 Gateway）才回落 `host:port` | 同一个 Gateway 的 loopback / 局域网 / relay 地址落进同一个 bucket |
| 谁传 id | Gateway 拉起 Node（`startup/node_manager.rs`）与 Desktop 拉起 Node（`commands/gateway.rs::create_local_node`）都传 `--gw-id`（`ACOWORK_NODE_GATEWAY_ID`） | 拉起方已经知道它连的是哪台 Gateway |
| 节点去重 / 探测 | Desktop 只比 `node_id`，不再比 gateway key；`set_gateway_config` 用 `gw_id` 判断「是否换了 Gateway」 | 同 node_id + 换地址 = 还是自己 |
| 旧数据 | 首次带 id 启动时，把**当前拨号地址**那个 legacy bucket 认领进 `gw:{id}`（保留 `node_id` / `node_token` / 已装 bot） | 升级不丢节点与 bot |
| 模式旋钮 | **删掉**：`relayActive`、`STORAGE_KEY_RELAY_ACTIVE`、`setRelayGateway`、设置页的连接方式 radio 与独立 relay 输入框 | 用户只填一个地址 |
| mode 派生 | `deriveGatewayMode(url)`：loopback → `local`，`https` → `relay`，其余 → `remote` | `relay_mqtt_wss_url` 本来只接受 `https`，scheme 就是唯一诚实信号 |

## 3. 落点

| 层 | 文件 | 变更 |
|---|---|---|
| model（最内层） | `core/acowork-core/src/addr.rs` | `GW_ID_KEY_PREFIX` / `normalize_gateway_id` / `gateway_bucket_key` |
| model（Gateway） | `acowork-gateway/src/model/gateway_identity.rs` | 机器身份本身：`machine_gw_id()`（`OnceLock`，无条件生成）、`identity_path()`、`RelayIdentity`；`adapter/relay/identity.rs` 退化为再导出 |
| Gateway | `adapter/http/routes.rs` | `SystemStatusResponse.gw_id` |
| Node | `acowork-node/src/model/identity.rs`、`middleware/common/store/identity.rs` | `NodeIdentity.gateway_id`、`bucket_key()`、`load_or_create(…, gateway_id)` + legacy 认领、`load_for_or_only`；`load_for` 按地址查不到时回退到唯一一个 `gateway_addr` 相同的 `gw:{id}` 桶（无 id 的启动方：手工 CLI、supervisor 单元） |
| Node | `adapter/cli.rs` | `--gw-id` / `ACOWORK_NODE_GATEWAY_ID`、`NodeConfig.gw_id`、`identity_key()` |
| Desktop(Tauri) | `commands/gateway.rs`、`state.rs`、`gateway_client.rs` | `identity_keys()` / `current_identity_keys()`、`connected_gateway_id`、`set_gateway_config` 按 `gw_id` 判切换 |
| Desktop(前端) | `stores/settingsStore.ts`、`lib/gatewayUrl.ts`、`components/settings/SettingsPage.tsx` | 删 `relayActive` 与连接方式 radio / relay 输入框；保留 Gateway ID 行 |

## 4. 被否决的方案

| 方案 | 否决理由 |
|---|---|
| 再生成一个 `gateway_id` 与 `gw_id` 并存 | 同一台机器的两个身份，必然出现「哪个为准」的第三个 bug |
| 输入地址后同时尝试 direct 与 relay，谁通算谁 | relay 的 MQTT 需要账号 access token（`gateway_auth.current_access_token()`），不是纯机械探测；而 `mqtt_transport` 早已只看 scheme，两种模式的 transport 差异已不存在 |
| 保留 `relayActive` 只修 `switchGateway` 那一行 | 症状修好，地址仍是身份的一部分——换局域网地址照样生新节点 |

## 5. 已知上限（`ponytail:`）

迁移只认领「当前拨号地址」对应的那个 legacy bucket；同一 Gateway 的其它历史地址 bucket（本机上表里剩下的两个）**不会**被自动清理，
Gateway 侧仍会留着对应的离线节点记录，需要用户手动删节点。升级路径：Node 启动时拉一次 Gateway 的节点表，按 `node_id` 交集 + 已装 bot 数挑出真正那个 bucket 合并。

## 6. 回滚

删掉 `gw:` 前缀的 bucket key（`gateway_bucket_key` 恒返回地址 key）即可退回旧行为；`gateway_id` 字段带 `serde(default)`，旧文件继续可读。

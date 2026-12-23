# Gateway 分层重构 — 债务与坏味道清单（ADR-133）

**用途**：路径搬迁 / 薄 service 封装时**只记录、不顺手改业务**。  
**原则**：本文件不是设计稿；条目写清「现状 / 为何别扭 / 建议方向」。  
**状态**：**G-001 / G-002 / G-003 本轮已收口**（见「已消化」）。  
**性价比**：dual-wire 全拆 / Lifecycle 整包 trait **明确不做**（触发条件见 [gateway-layering-followups.md](gateway-layering-followups.md)）。

---

## 记录约定

- 发现时机：S1 路径改名、S2 薄封装、S3 物理迁 domain 时随手追加
- 不在重构 PR 里修这里的业务问题（除非阻断编译或红线）
- 条目 ID：`G-NNN`，只增不改号

---

## 搁置（不做，除非触发）

### G-017 — AppState 黑板 dual-wire

- **现状**：裸字段与 `Arc<dyn …>` 同 Arc 双线（Intent plane / MQTT dispatch / NodeCleanup）
- **为何搁置**：无产品收益；拆线成本高
- **触发**：plane/dispatch **本身**要改接线时再顺手拆

## 已消化

### G-019 — 节点数据面收进 service 接缝（ADR-134 §5.6）

- 策略（plane 判定、下发 URL 塑形、body 上限与超时预算）→ `middleware/domain/mqtt_control/node_transport.rs`；入口 → `service/node_transport.rs::NodeTransportService`（`plane` / `tunnel_open` / `call` / `package_download_url`）+ `AppState.node_transport`，`adapter/http/server.rs` 在隧道注册表就绪后接线。
- `adapter/http/node_http.rs` 删除；`adapter/node_tunnel/routing.rs` 只注入隧道事实并产出 `/api/nodes` 的 link-mode 标签。
- 流式面（agent 反代 / shell WS / LSP WS）继续自己泵字节，只向接缝问 `plane()` / `tunnel_open()`——接缝的边界是 buffered 控制面调用，写进模块文档以免被当成万能入口。
- 剩余旁路（本次不收口）：`adapter/http/lsp_proxy.rs:236` 的 WS `relay_ws_url`；`adapter/http/chat_blocks.rs:710`、`adapter/http/intent/project.rs:715/889/935` 用 `resolve_node_token` 直拨 agent 端点（agent 面，非节点控制面）。

### G-018 — embedding provider 的 HTTP 面迁出 common

- `/api/embedding-providers/*` 的 views 与 6 条写路径 handler 从 `middleware/common/embedding_providers.rs` 迁到 `adapter/http/embedding_providers.rs`；common 只留 catalog / 选择记录 / 仲裁器。
- 云端生效后释放本地 ONNX session 的动作（`release_local_embed_model_if_cloud` + `unload_embed_model`）随 handler 上移到 adapter，common 不再吃 `crate::lifecycle::embed`。

### G-001 — Intent / Lifecycle / Probe 抽 trait

- Intent：`IntentDeliveryService` + `AppState.intent_delivery`（`wake_and_deliver`；plane late-bind）
- Lifecycle（窄写路径）：`AgentAutostartService` + `AppState.agent_autostart`（非整包 supervisor）
- Probe：`ProbeService` + `AppState.probe`；domain 不再吃 `AppState` / `ApiError`

### G-002 — `AppState` 控制面 DI 族

- Relay / Operations / RuntimeEndpoints / Ownership / NodeLifecycle / NodeTopology / AgentPresence / MqttSignal
- HTTP 经 trait；MQTT / Intent plane 侧 dual-wire 见 G-017

### G-003 — `handlers/` SharedState 与死面清理

- `SharedState` 迁 `startup::state`；红线禁止 domain → handlers
- 无调用方的 `handle_*` / `resolve_llm_config_for_agent` **已删除**（HTTP/MQTT 走 `service::*`）

### G-004 — MQTT 控制面迁出 adapter

- enrollment / node_control / agent_registry / node_registry / acl → `middleware/domain/mqtt_control`，经 `service::mqtt_control` 再由 `adapter/mqtt` re-export

### G-005 — module-design `03-gateway.md` 按 ADR-133 重写

### G-006 — Hosted-app `AppFrameworkService` trait + `AppState.app_framework`；domain 在 `middleware/domain/hosted_app`

### G-010 — S1：`http`/`mqtt`/`cli`/`handlers`/`relay` → `adapter/`

### G-011 — S3：intent/lifecycle/vault/… → `middleware/domain`；util/stores → `common`；config/error → `model`；`gateway` → `startup`

### G-012 — S0：ADR-133 + `run_gateway_layer_redline` + debt 清单

### G-013 — S2：adapter 业务 import 改经 `crate::service::*`；红线禁止 domain 直调

### G-014 — VaultService / CronService trait + AppState 槽位；HTTP vault/cron 经 DI

### G-015 — hosted-app registry/supervisor/install → `middleware/domain/hosted_app`

### G-016 — BootstrapReadinessService + AppState.bootstrap；HTTP bootstrap/nodes/agents 经 DI

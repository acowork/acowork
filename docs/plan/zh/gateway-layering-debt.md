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

### G-018 — embedding 选择记录改由网关仲裁，common 新吃 `crate::lifecycle::embed`

- **现状**：`middleware/common/embedding_providers.rs` 的 `republish_embedding_resources`（embedding 选择 6 条写路径的唯一收口）在云端生效时调 `crate::lifecycle::embed::unload_embed_model` 释放本地 ONNX session。红线放行（`crate::lifecycle` 属过渡根别名），但 direction 上是 common → domain。
- **为何搁置**：真正的修法是把这 6 个写路径 handler 从 `middleware/common` 迁到 `adapter/http`（它们本来就该在 adapter），再把 sidecar 释放放到 adapter service 边界；那是一整块搬迁，和「embedding 谁生效」这个修复不是一件事。
- **触发**：`adapter/http/embedding_api.rs` 与 `embedding_providers.rs` 的 provider 路由合并迁移时一起做。

---

## 已消化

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

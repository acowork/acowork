# Gateway 分层重构 — 债务与坏味道清单（ADR-133）

**用途**：路径搬迁 / 薄 service 封装时**只记录、不顺手改业务**。  
**原则**：本文件不是设计稿；条目写清「现状 / 为何别扭 / 建议方向」。  
**状态**：S0–S3 路径 + S2 adapter→service 门面已落地；下方为仍开放项。

---

## 记录约定

- 发现时机：S1 路径改名、S2 薄封装、S3 物理迁 domain 时随手追加
- 不在重构 PR 里修这里的业务问题（除非阻断编译或红线）
- 条目 ID：`G-NNN`，只增不改号

---

## 仍开放

### G-001 — Service 仍是门面 re-export，非 trait + DI

- **现状**：`service::*` 以 `pub use domain::*` 门面挡住 adapter 直调；尚无普遍的 `async_trait` + `AppState` 槽位
- **为何别扭**：终态更接近 runtime 的 trait 注入，便于单测假实现
- **建议方向**：按热点（Intent / Vault / Bootstrap / Lifecycle）逐个抽 trait，不改行为

### G-002 — `AppState` / `GatewayState` 黑板

- **现状**：HTTP `AppState` 与 `startup` 状态聚合仍持有 vault/budget/cron/MQTT 句柄等
- **为何别扭**：handler 锁字段直取
- **建议方向**：随 G-001 trait 化改为 `Arc<dyn …>` 槽位

### G-003 — `handlers/` 非独立 service

- **现状**：仍在 `adapter/handlers`，经 `service` 碰 vault/budget 等，但 DTO 偏协议形
- **建议方向**：并入对应 service 或拆薄壳

### G-006 — `adapter/app` 仍混 domain（hosted-app）

- **现状**：ADR-116 `app/` 整包在 `adapter/`（registry/supervisor + axum）
- **建议方向**：HTTP 留 adapter；registry/supervisor/install → domain + AppFrameworkService

---

## 已消化

### G-004 — MQTT 控制面迁出 adapter

- enrollment / node_control / agent_registry / node_registry / acl → `middleware/domain/mqtt_control`，经 `service::mqtt_control` 再由 `adapter/mqtt` re-export

### G-005 — module-design `03-gateway.md` 按 ADR-133 重写

### G-010 — S1：`http`/`mqtt`/`cli`/`handlers`/`relay` → `adapter/`

### G-011 — S3：intent/lifecycle/vault/… → `middleware/domain`；util/stores → `common`；config/error → `model`；`gateway` → `startup`

### G-012 — S0：ADR-133 + `run_gateway_layer_redline` + debt 清单

### G-013 — S2：adapter 业务 import 改经 `crate::service::*`；红线禁止 domain 直调

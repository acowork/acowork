# Gateway 分层重构 — 债务与坏味道清单（ADR-133）

**用途**：路径搬迁 / 薄 service 封装时**只记录、不顺手改业务**。  
**原则**：本文件不是设计稿；条目写清「现状 / 为何别扭 / 建议方向」。  
**状态**：**ADR-133 结构债已收口**（S0–S3 + 门面 + Vault/Cron/Bootstrap/AppFramework DI）。  
下方「仍开放」迁出本重构范围，说明与下手顺序见 [gateway-layering-followups.md](gateway-layering-followups.md)。

---

## 记录约定

- 发现时机：S1 路径改名、S2 薄封装、S3 物理迁 domain 时随手追加
- 不在重构 PR 里修这里的业务问题（除非阻断编译或红线）
- 条目 ID：`G-NNN`，只增不改号

---

## 仍开放（业务形残余，非路径债）

### G-001 — Intent / Lifecycle / Probe 未再抽 trait

- **现状**：HTTP 已经 `service::*` 门面；Vault / Cron / BootstrapReadiness / AppFramework 有 trait + `AppState` 槽
- **为何别扭**：Intent 投递面过宽（accept/delivery/gate/chat_*），Lifecycle 是多监督进程，Probe 入口已吃 `AppState` — 再包一层无清晰 CRUD 边界
- **建议方向**：有独立可测写路径时再按 vault/cron 模式抽；不阻塞分层收口

### G-002 — `AppState` 其余黑板字段

- **现状**：vault / cron / bootstrap / app_framework 已 `Arc<dyn …>`；MQTT client / ownership / node_* 仍是直接句柄
- **为何别扭**：handler 仍锁黑板取控制面句柄
- **建议方向**：随具体写路径出现再迁，勿为 DI 而 DI

### G-003 — `handlers/` 非独立 service

- **现状**：仍在 `adapter/handlers`，经 `service` 碰 vault/budget 等，但 DTO 偏协议形
- **建议方向**：并入对应 service 或拆薄壳（行为变更另开）

---

## 已消化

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

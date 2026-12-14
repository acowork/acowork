# Gateway 分层重构 — 债务与坏味道清单（ADR-133）

**用途**：路径搬迁 / 薄 service 封装时**只记录、不顺手改业务**。  
**原则**：本文件不是设计稿；条目写清「现状 / 为何别扭 / 建议方向」。  
**状态**：S0 起记；路径债随阶段消化。

---

## 记录约定

- 发现时机：S1 路径改名、S2 薄封装、S3 物理迁 domain 时随手追加
- 不在重构 PR 里修这里的业务问题（除非阻断编译或红线）
- 条目 ID：`G-NNN`，只增不改号

---

## 仍开放

### G-001 — Adapter 直调 domain（S2 主债）

- **现状**：`adapter/http` / `adapter/mqtt` 经 crate 根 re-export 仍可 `crate::intent` / `lifecycle` / `vault` 等
- **为何别扭**：终态要求只经 `service`
- **建议方向**：按能力补 trait，逐路由改接线；红线逐步去掉 legacy allow

### G-002 — `AppState` / `GatewayState` 黑板

- **现状**：HTTP `AppState` 与 `startup` 状态聚合持有 vault/budget/cron/MQTT 句柄等
- **为何别扭**：handler 锁字段直取，无法按能力注入
- **建议方向**：S2 起改为 `Arc<dyn …>` 槽位；聚合只留接线

### G-003 — `handlers/` 非 service

- **现状**：原 transport-agnostic handler 仍碰 state 字段，DTO 偏协议形
- **为何别扭**：不是 trait 边界
- **建议方向**：拆成 service + adapter 薄壳，或并入对应 service 模块

### G-004 — MQTT 模块内 adapter/domain 残留耦合

- **现状**：broker/client 与 enrollment / node_control / registries 同树迁入 `adapter/mqtt` 后，domain 向控制面仍可能混在一起
- **为何别扭**：协议边与控制业务同目录
- **建议方向**：S3 后把 enrollment/node_control/registries 再迁 `middleware/domain/mqtt_control`

### G-005 — module-design `03-gateway.md` 过时

- **现状**：仍写 `package_manager/` / gRPC `ipc/` 等
- **建议方向**：S4 按 ADR-133 目标树重写

### G-006 — `adapter/app` 仍混 domain（hosted-app）

- **现状**：ADR-116 `app/` 整包在 `adapter/`（含 registry/supervisor），因 api/proxy 带 axum，S3 不能进 domain
- **为何别扭**：监督/安装本属 domain
- **建议方向**：S2 拆：HTTP 留 adapter，registry/supervisor/install → domain + AppFrameworkService

---

## 已消化

### G-010 — S1：`http`/`mqtt`/`cli`/`handlers`/`relay` → `adapter/`

### G-011 — S3：intent/lifecycle/vault/… → `middleware/domain`；util/stores → `common`；config/error → `model`；`gateway` → `startup`

### G-012 — S0：ADR-133 + `run_gateway_layer_redline` + debt 清单 + module-design 分层 stub

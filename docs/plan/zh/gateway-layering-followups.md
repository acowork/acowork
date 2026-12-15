# Gateway 分层 — 后续备忘（ADR-133 收口后）

**状态**：ADR-133 **路径 / 门面 / 清晰 DI 热点**已在 `refactor/gateway` 收口。  
本文只记**刻意未做**的残余，供以后单独开 PR；**不要**在分层重构里顺手改行为。

对照清单仍以 [gateway-layering-debt.md](gateway-layering-debt.md) 的 G-NNN 为准；这里写「为何搁置 / 下次从哪下手」。

---

## 已收口（本轮不再动）

| 项 | 落点 |
|----|------|
| S0–S3 路径 + 红线 | `adapter` / `service` / `middleware/{domain,common}` / `model` / `startup` |
| S2 门面 | adapter 经 `crate::service::*`；禁止 domain 直调 |
| Vault / Cron DI | `VaultService` / `CronService` + `AppState` 槽 |
| Bootstrap 读侧 DI | `BootstrapReadinessService` + `AppState.bootstrap` |
| Hosted-app | domain → `middleware/domain/hosted_app`；`AppFrameworkService` + `AppState.app_framework` |
| MQTT 控制面 | `middleware/domain/mqtt_control` + service 门面 |

---

## 后续单独处理

### 1. Intent / Lifecycle / Probe 再抽 trait（G-001）

- **现状**：HTTP 已走 `service::*` 门面；无 `Arc<dyn …>` 槽。
- **搁置原因**：
  - Intent：`accept` / `delivery` / `gate` / `chat_*` 面宽，handler 里编排重，没有 vault/cron 那种窄 CRUD。
  - Lifecycle：多监督进程 + 启动拼装，trait 易变成「把 startup 再包一层」。
  - Probe：`probe_one` / `run_save_time_probes` 已吃 `AppState`，再包易循环依赖。
- **下次入口**：先选一条**可单测的写路径**（例如仅 `wake_and_deliver` 或仅 cron 以外的 budget 写），按 Vault 模式加 trait + 槽；禁止一次抽整包 Intent。

### 2. `AppState` 其余黑板（G-002）

- **现状**：MQTT client、ownership、`node_*`、operation_store、relay 等仍是直接句柄。
- **搁置原因**：为 DI 而 DI 会拖垮 boot 接线；Runtime 也是「有写路径再迁槽」。
- **下次入口**：某个 handler 家族开始要 mock 控制面时，再把该族字段换成 `Arc<dyn …>`（例如 NodeControl 读侧），一次一族。

### 3. `adapter/handlers`（G-003）

- **现状**：[handlers/server.rs](../../../core/acowork-gateway/src/adapter/handlers/server.rs) 仍是运输无关的 `GatewayResponse` 函数面（key/budget/cron/capability…），多处用它的 `SharedState` 别名。
- **搁置原因**：DTO 偏协议形；并入 service 或拆薄壳会碰响应形状，属行为/契约变更。
- **下次入口**：
  1. 把 `SharedState` 类型别名挪到 `startup` 或 `service`，去掉 domain → `handlers` 的反向指称；
  2. 再按能力把 `handle_*` 迁到已有 trait（cron 已有 `CronService` 可先对齐 MQTT/handler 双入口）。

---

## 不在范围

- 业务坏味道、协议变更、Desktop 联调
- 为「全量 trait 覆盖」而重写 Intent HTTP
- 在未确认计划前改 boot 顺序或 MQTT dispatch 写路径

# acowork-gateway — Gateway

**定位**：常驻系统级进程，管理 Bot 生命周期、Intent 路由、密钥分发、预算协调。**不代理 Bot 业务逻辑**。

## 分层（ADR-133，对齐 node / runtime）

```text
core/acowork-gateway/src/
  adapter/          # http · mqtt · cli · relay · app(hosted)
  service/          # 能力门面 + DI trait（adapter 只经此层碰业务）
  middleware/
    domain/         # intent · lifecycle · vault · mqtt_control · …
    common/         # util · rate · resource_cache · stores
  model/            # config · error
  startup/          # 组合根（crate 根 `gateway` = `startup` 别名）
```

依赖只向内：`adapter → service ← domain → common → model`。

- Adapter **禁止** `crate::intent` / `lifecycle` / … 与 `middleware::domain` 直调；经 `crate::service::*`。
- Domain **禁止** `crate::http` 回指（Intent 政策在 `domain/intent/policy`）。
- Crate 根仍 `pub use adapter::http` / `mqtt` 等，供外部测试与二进制 import。
- CI：`run_gateway_layer_redline`；另有 ADR-009 fs / auth scope。
- 债务：[gateway-layering-debt.md](../../plan/zh/gateway-layering-debt.md)；后续备忘：[gateway-layering-followups.md](../../plan/zh/gateway-layering-followups.md)

## 主要能力落点

| 能力 | service 门面 | domain |
|------|-------------|--------|
| Intent 投递 / mailbox / grant 政策 | `IntentDeliveryService` + `service::intent` | `middleware/domain/intent`（含 `policy`） |
| Agent autostart | `AgentAutostartService` | `lifecycle/agent_autostart` |
| 子进程监督 | `service::lifecycle`（门面） | `middleware/domain/lifecycle` |
| Vault unlock | `VaultService` trait + DI | `GatewayVaultService` |
| Bootstrap 就绪 | `BootstrapReadinessService` trait + DI | `GatewayBootstrapReadiness` |
| Cron | `CronService` trait + DI | `GatewayCronService` |
| MQTT 控制面 | `service::mqtt_control` + G-002 DI 族 | `middleware/domain/mqtt_control` |
| Provider probe | `ProbeService` trait + DI | `middleware/domain/probe` |
| Hosted app | `AppFrameworkService` trait + DI | `GatewayAppFrameworkService` |

# acowork-gateway — Gateway

**Role**: long-running system process — Bot lifecycle, Intent routing, key distribution, budget coordination. **Does not proxy Bot business logic**.

## Layering (ADR-133, aligned with node / runtime)

```text
core/acowork-gateway/src/
  adapter/          # http · mqtt · cli · handlers · relay · app(hosted)
  service/          # capability façades (adapters reach business only here)
  middleware/
    domain/         # intent · lifecycle · vault · mqtt_control · …
    common/         # util · rate · resource_cache · stores
  model/            # config · error
  startup/          # composition root (crate-root `gateway` aliases `startup`)
```

Dependencies point inward: `adapter → service ← domain → common → model`.

- Adapters **must not** call `crate::intent` / `lifecycle` / … or `middleware::domain` directly; use `crate::service::*`.
- Crate root still `pub use adapter::http` / `mqtt` etc. for external tests and the binary.
- CI: `run_gateway_layer_redline`; also ADR-009 fs / auth scope.
- Debt: [gateway-layering-debt.md](../../plan/zh/gateway-layering-debt.md) (structural closed); follow-ups: [gateway-layering-followups.md](../../plan/zh/gateway-layering-followups.md)

## Capability map

| Capability | service façade | domain |
|------------|----------------|--------|
| Intent delivery / mailbox | `service::intent` (façade) | `middleware/domain/intent` |
| Process supervision | `service::lifecycle` (façade) | `middleware/domain/lifecycle` |
| Vault unlock | `VaultService` trait + DI | `GatewayVaultService` |
| Bootstrap readiness | `BootstrapReadinessService` trait + DI | `GatewayBootstrapReadiness` |
| Cron | `CronService` trait + DI | `GatewayCronService` |
| MQTT control plane | `service::mqtt_control` | `middleware/domain/mqtt_control` |
| Provider probe | `service::probe` (façade) | `middleware/domain/probe` |
| Hosted app | `AppFrameworkService` trait + DI | `GatewayAppFrameworkService` |

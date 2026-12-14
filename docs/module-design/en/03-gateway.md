# acowork-gateway — Gateway

**Role**: long-running system process — Bot lifecycle, Intent routing, key distribution, budget coordination. **Does not proxy Bot business logic**.

## Layering (ADR-133, aligned with node / runtime)

```text
adapter/     # http · mqtt · cli · handlers · relay · app(hosted, transitional)
service/     # trait + DTO + Error (filled capability-by-capability in S2)
middleware/
  domain/    # intent · lifecycle · vault · bootstrap · …
  common/    # util · rate · resource_cache · stores
model/       # config · error
startup/     # former gateway/ composition root (crate root still `pub use startup as gateway`)
```

Dependencies point inward. Path debt and smells: [gateway-layering-debt.md](../../plan/zh/gateway-layering-debt.md). CI: `run_gateway_layer_redline` (also `run_gateway_fs_redline` / auth scope).

> Older trees (`package_manager/` / gRPC `ipc/` etc.) are obsolete; trust this section and `src/`. Full module notes rewrite in S4.

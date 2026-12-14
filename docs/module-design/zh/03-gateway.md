# acowork-gateway — Gateway

**定位**：常驻系统级进程，管理 Bot 生命周期、Intent 路由、密钥分发、预算协调。**不代理 Bot 业务逻辑**。

## 分层（ADR-133，对齐 node / runtime）

```text
adapter/     # http · mqtt · cli · handlers · relay · app(hosted, 过渡)
service/     # trait + DTO + Error（S2 起逐能力补齐）
middleware/
  domain/    # intent · lifecycle · vault · bootstrap · …
  common/    # util · rate · resource_cache · stores
model/       # config · error
startup/     # 原 gateway/ 组合根（crate 根仍 `pub use startup as gateway`）
```

依赖只向内。路径债与业务坏味道见 [gateway-layering-debt.md](../../plan/zh/gateway-layering-debt.md)。CI：`run_gateway_layer_redline`（另：`run_gateway_fs_redline` / auth scope）。

> 下文旧树（`package_manager/` / gRPC `ipc/` 等）已过时；以本页分层与 `src/` 为准。完整模块说明随 S4 重写。

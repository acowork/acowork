# ADR-132：Runtime 严格分层对齐 acowork-node

**状态**：Accepted（2026-12-12）
**日期**：2026-12-12
**决策者**：Nicholas
**前置**：
- [ADR-040](./ADR-040-runtime-adapter-use-case-layer.md)（Runtime Adapter / UseCase trait 层 —— 本 ADR **吸收其意图并 supersede 命名与目录**）
- acowork-node 四层落地（`adapter` / `service` / `middleware/{domain,common}` / `model`）与 `run_node_layer_redline`

---

## 1. 决策摘要

**一句话**：`acowork-runtime` 采用与 `acowork-node` **同名同规则**的分层；对外入口只经 `service`，禁止 CLI/HTTP/MQTT adapter 直调底层业务模块。

目标树：

```text
core/acowork-runtime/src/
  adapter/          # cli · http · mqtt
  service/          # trait + DTO + Error（原 usecases 的抽象面）
  middleware/
    domain/         # 按能力拆的原子实现
    common/         # 业务无关共用能力
  model/            # 纯数据 + 不变量
  startup/          # 过渡期 composition root（对齐 node 的 state/control）
```

依赖只向内：`adapter → service ← domain → common → model`。

---

## 2. 与 ADR-040 的关系

| ADR-040 | 本 ADR |
|---------|--------|
| `usecases/` trait 层 | 改名为 **`service/`**，与 node 统一 |
| adapter 依赖 trait、不直调底层 | **保留并强制**（CI `run_runtime_layer_redline`） |
| `SessionControlService` shelved | **必须落地**；HTTP 生命周期走 SessionControl；聊天入队走 SessionAction；MQTT Intent 走 InboundDispatch（分轨，非单 trait 硬共用） |
| Phase 3 clippy lint（规划） | 用 **ci.sh grep 红线**落地（同 node） |

ADR-040 的「UseCase」概念并入本分层的 `service`；**禁止再新增 `usecases/` 路径**。既有文档提到 usecase 时读作 service。

---

## 3. 各层职责

### 3.1 `adapter/`

协议转换：把 HTTP/MQTT/CLI 请求变成 `service` 调用，把 typed error 变成协议响应。可在 composition 处 `new` domain impl 并注入 `Arc<dyn Trait>`。**不得**在 handler 里写业务规则或直调 `agent` / `conversation` / `package` 等 domain 内部。

### 3.2 `service/`

每个能力一个模块：trait + 跨边界 DTO + Error。只依赖 `model` / 同层 `service`。无 axum、无 MQTT、无文件系统。

### 3.3 `middleware/domain/`

实现 service trait；读写 model、调用 `middleware/common`。不见协议类型。

### 3.4 `middleware/common/`

业务无关机制（path guard、传输辅助、无业务 store 适配等）。只依赖 `model`。

### 3.5 `model/`

纯数据与不变量。不 import 其它 crate-internal 模块（无 I/O、无协议）。

### 3.6 `startup/`（过渡）

进程相位编排与依赖注入。业务分发迁入 service 后只留接线；红线随阶段收紧对它的放行。

---

## 4. 红线

`dev/ci.sh` 的 `run_runtime_layer_redline`（挂入 `run_all_redlines`）与 node 同构：

| 层 | 允许的 `crate::` |
|----|------------------|
| `model/` + `middleware/common/` | 仅 `model` |
| `service/` | `model`、`service`、`middleware`、`adapter`、`startup`（过渡；`config`/`error` 已在 `model`，根路径不再放行） |
| `middleware/domain/` | `model`、`middleware`、`service`、`startup`、`adapter`（过渡） |
| `adapter/` | `adapter`、`service`、`model`、`middleware`、`startup` |
| 上述非 adapter 层 | 不得出现 `axum::` / `tower::`（`#[cfg(test)]` 后豁免） |

---

## 5. 迁移阶段（摘要）

| 阶段 | 内容 |
|------|------|
| S0 | 本 ADR + 空骨架 + 红线扫新目录 |
| S1 | `http/mqtt/cli`→`adapter`；`usecases`→`service` + impl→`domain` |
| S2 | 补齐 SessionControl 等缺失 service；清 adapter 直调；MQTT catalog 经 service |
| S3 | 顶层业务模块迁 domain；抽 common；纯类型进 model；收紧红线 |
| S4 | 删过渡 re-export；standalone 经 service；更新 AGENTS / module-design |

每阶段可独立 merge；红线只收紧不放宽。

---

## 6. 明确不做

- 不改 Desktop。Gateway 分层见 [ADR-133](./ADR-133-gateway-layering-align-node.md)（本 ADR 原「不改 Gateway」已由 133 承接）。
- 不引入新 crate、不 CQRS。
- 不改 MQTT/HTTP 对外协议语义。
- S2 以「adapter 不再直调」为完成标准；S3 再完成物理目录搬迁。

---

## 7. 验证

- `./dev/ci.sh redlines` 含 runtime 分层红线且通过。
- `SessionControlService` / `SessionActionService` / `InboundDispatchService` 有生产 impl；HTTP 生命周期、聊天入队、MQTT Intent 分轨接线。
- S3/S4 路径债收口：`config`/`error` 在 `model/`；standalone CLI 经 `StandaloneChatService`。
- `cargo clippy -p acowork-runtime --all-targets -- -D warnings` 与既有 runtime 测试通过。

# ADR-133：Runtime / Gateway 严格分层对齐 acowork-node

**状态**：已接受（2026-12-14；2026-12-16 合并原 ADR-132）
**日期**：2026-12-14
**决策者**：Nicholas
**前置**：
- [ADR-040](./ADR-040-runtime-adapter-use-case-layer.md)（Runtime Adapter / UseCase trait 层 —— 本 ADR **吸收其意图并 supersede 命名与目录**）
- [ADR-009](./ADR-009-gateway-workspace-isolation.md)（Gateway 进程/fs 边界 —— **正交**，本 ADR 不改其语义）
- acowork-node 四层落地（`adapter` / `service` / `middleware/{domain,common}` / `model`）与 `run_node_layer_redline`

> **合并说明**：原 ADR-132（Runtime，2026-12-12）与原 ADR-133（Gateway，2026-12-14）是同一条分层规则落到两个 crate；编号 **132 作废**，正文并入本文。
> 中文文档为 source of truth，英文对照同 commit 维护。

---

## 1. 决策摘要

**一句话**：`acowork-runtime` 与 `acowork-gateway` 采用与 `acowork-node` **同名同规则**的分层；对外入口（CLI / HTTP / MQTT / relay）**只经 `service`**，禁止 adapter 直调底层业务模块、domain 内部或 `GatewayState` 字段。

目标树：

```text
core/acowork-runtime/src/            core/acowork-gateway/src/
  adapter/    # cli · http · mqtt      adapter/    # http · mqtt · cli · handlers · relay
  service/    # trait + DTO + Error    service/    # trait + DTO + Error
  middleware/                          middleware/
    domain/   # 按能力拆的原子实现        domain/   # intent · lifecycle · app · vault · …
    common/   # 业务无关共用能力          common/   # util · rate · caches · stores
  model/      # 纯数据 + 不变量          model/      # config · error · 纯类型
  startup/    # 过渡 composition root   startup/    # 原 gateway/ 组合根
```

依赖只向内：`adapter → service ← domain → common → model`。

---

## 2. 与既有 ADR 的关系

| 既有 ADR | 本 ADR |
|---------|--------|
| ADR-040 `usecases/` trait 层 | 改名为 **`service/`**，与 node 统一 |
| ADR-040「adapter 依赖 trait、不直调底层」 | **保留并强制**（CI `run_runtime_layer_redline`） |
| ADR-040 `SessionControlService` shelved | **必须落地**；HTTP 生命周期走 SessionControl；聊天入队走 SessionAction；MQTT Intent 走 InboundDispatch（分轨，非单 trait 硬共用） |
| ADR-040 Phase 3 clippy lint（规划） | 用 **ci.sh grep 红线**落地（同 node） |
| ADR-009 fs / 鉴权范围红线 | **继续独立强制**，分层红线不替代它 |

ADR-040 的 "UseCase" 概念并入本层 `service`。**不得新增 `usecases/` 路径**；既有文档中的 usecase 即 service。

---

## 3. 各层职责

### 3.1 `adapter/`

协议转换：把 HTTP / MQTT / CLI（Gateway 另含 `handlers` / `relay`）请求变成 `service` 调用，把 typed error 变成协议响应。可在 composition 处 `new` domain impl 并注入 `Arc<dyn Trait>`。**不得**在 handler 里写业务规则或直调 domain 内部（runtime：`agent` / `conversation` / `package`；gateway：`intent` / `lifecycle` / `vault`；终态），过渡期红线只收紧不放宽。

### 3.2 `service/`

每个能力一个模块：trait + 跨边界 DTO + Error。只依赖 `model` / 同层 `service`。无 axum、无 MQTT 帧类型、无文件系统（除非 DTO 携带已判定路径）。

### 3.3 `middleware/domain/`

实现 service trait；读写 model、调用 `middleware/common`。不见协议类型。

### 3.4 `middleware/common/`

业务无关机制（path guard、传输辅助、Gateway 自有 store / cache 适配等）。只依赖 `model`（终态）。

### 3.5 `model/`

纯数据与不变量（含原 `config` / `error`）。不 import 其它 crate-internal 模块（无 I/O、无协议）。

### 3.6 `startup/`（过渡）

进程相位编排与依赖注入（Gateway 原 `gateway/`）。业务分发迁入 service 后只留接线；红线随阶段收紧对它的放行。

---

## 4. 红线

两个函数同构，均挂入 `run_all_redlines`；过渡 allow **只减不增**。

`run_runtime_layer_redline`（`dev/ci.sh`）：

| 层 | 允许的 `crate::` |
|----|------------------|
| `model/` + `middleware/common/` | 仅 `model` |
| `service/` | `model`、`service`、`middleware`、`adapter`、`startup`（过渡；`config`/`error` 已在 `model`，根路径不再放行） |
| `middleware/domain/` | `model`、`middleware`、`service`、`startup`、`adapter`（过渡） |
| `adapter/` | `adapter`、`service`、`model`、`middleware`、`startup` |
| 上述非 adapter 层 | 不得出现 `axum::` / `tower::`（`#[cfg(test)]` 后豁免） |

`run_gateway_layer_redline`（`dev/ci.sh`）：规则同构 node / runtime；过渡 allow（legacy crate-root 名 + startup 聚合）只减不增，清单见 [gateway-layering-debt.md](../../plan/zh/gateway-layering-debt.md) G-001。

---

## 5. 迁移阶段

Runtime：

| 阶段 | 内容 |
|------|------|
| S0 | 本 ADR + 空骨架 + 红线扫新目录 |
| S1 | `http/mqtt/cli`→`adapter`；`usecases`→`service` + impl→`domain` |
| S2 | 补齐 SessionControl 等缺失 service；清 adapter 直调；MQTT catalog 经 service |
| S3 | 顶层业务模块迁 domain；抽 common；纯类型进 model；收紧红线 |
| S4 | 删过渡 re-export；standalone 经 service；更新 AGENTS / module-design |

Gateway：

| 阶段 | 内容 |
|------|------|
| S0 | 本 ADR + 空骨架 + 红线扫新目录 + debt 清单 |
| S1 | `http`/`mqtt`/`cli`/`handlers`/`relay`→`adapter`；crate 根 re-export |
| S2 | 补齐 service；清 adapter 直调（完成标准） |
| S3 | 顶层业务模块迁 `middleware/domain`；util/stores→`common`；config/error→`model`；`gateway`→`startup` |
| S4 | 删过渡 re-export（对外 API 评估后）；收紧红线；更新 module-design / AGENTS |

每阶段可独立 merge；红线只收紧不放宽；**只调整结构，不改业务语义与对外协议**。

---

## 6. 明确不做

- 不改 Desktop；不引入新 crate；不 CQRS。
- 不改 MQTT / HTTP 对外协议语义。
- 不放宽 ADR-009 fs 边界。
- S2 以「adapter 不再直调」为完成标准；S3 再完成物理目录搬迁。
- 重构 PR 不顺手改业务坏味道（runtime 记入 [runtime-layering-debt.md](../../plan/zh/runtime-layering-debt.md)，gateway 记入 [gateway-layering-debt.md](../../plan/zh/gateway-layering-debt.md)）。

---

## 7. 验证

- `./dev/ci.sh redlines` 含 runtime 与 gateway 两条分层红线且通过。
- Runtime：`SessionControlService` / `SessionActionService` / `InboundDispatchService` 有生产 impl；HTTP 生命周期、聊天入队、MQTT Intent 分轨接线；S3/S4 路径债收口（`config`/`error` 在 `model/`；standalone CLI 经 `StandaloneChatService`）。
- Gateway：既有 gateway / runtime e2e 依赖 `acowork_gateway::http` / `::mqtt` 等路径在过渡期仍可编译（根 re-export）。
- `cargo clippy -p acowork-runtime --all-targets -- -D warnings` 与 `cargo clippy -p acowork-gateway --all-targets -- -D warnings` 及既有测试通过。

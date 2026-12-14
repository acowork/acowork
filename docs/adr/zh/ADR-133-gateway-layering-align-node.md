# ADR-133：Gateway 严格分层对齐 acowork-node / runtime

**状态**：Accepted（2026-12-14）
**日期**：2026-12-14
**决策者**：Nicholas
**前置**：
- [ADR-132](./ADR-132-runtime-layering-align-node.md)（Runtime 同构分层）
- acowork-node 四层落地与 `run_node_layer_redline`
- [ADR-009](./ADR-009-gateway-workspace-isolation.md)（Gateway 进程/fs 边界 — **正交**，本 ADR 不改其语义）

---

## 1. 决策摘要

**一句话**：`acowork-gateway` 采用与 `acowork-node` / `acowork-runtime` **同名同规则**的分层；HTTP / MQTT / CLI adapter **只经 `service`**，禁止直调 domain / store / `GatewayState` 字段。

目标树：

```text
core/acowork-gateway/src/
  adapter/          # http · mqtt · cli · handlers · relay
  service/          # trait + DTO + Error
  middleware/
    domain/         # intent · lifecycle · app · vault · …
    common/         # util · rate · caches · stores
  model/            # config · error · 纯类型
  startup/          # 原 gateway/ 组合根（过渡名可保留 crate 根 `gateway` re-export）
```

依赖只向内：`adapter → service ← domain → common → model`。

---

## 2. 与 ADR-132 的关系

| ADR-132 | 本 ADR |
|---------|--------|
| Runtime 分层 | **同构**落到 Gateway |
| §6「不改 Gateway」 | **本 ADR 授权** Gateway 迁移 |
| `run_runtime_layer_redline` | 新增 `run_gateway_layer_redline` |

ADR-009 fs 红线、auth scope 红线 **继续独立强制**；分层红线不替代它们。

---

## 3. 各层职责

### 3.1 `adapter/`

协议转换：HTTP / MQTT / CLI / relay 边。可在 composition 处注入 `Arc<dyn Trait>`。**不得**在 handler 里写业务规则或直调 `intent` / `lifecycle` / `vault` 等 domain 内部（终态）；过渡期红线逐步收紧。

### 3.2 `service/`

每个能力一个模块：trait + 跨边界 DTO + Error。无 axum、无 MQTT 帧类型、无直接文件系统（除非 DTO 携带已判定路径）。

### 3.3 `middleware/domain/`

实现 service trait。不见协议类型。

### 3.4 `middleware/common/`

业务无关机制与 Gateway 自有 store/cache。只依赖 `model`（终态）。

### 3.5 `model/`

纯数据与不变量（含原 `config` / `error`）。

### 3.6 `startup/`

进程相位与依赖注入（原 `gateway/`）。业务分发迁入 service 后只留接线。

---

## 4. 红线

`dev/ci.sh` 的 `run_gateway_layer_redline`（挂入 `run_all_redlines`），规则同构 node/runtime；过渡 allow 只减不增。

---

## 5. 迁移阶段

| 阶段 | 内容 |
|------|------|
| S0 | 本 ADR + 空骨架 + 红线扫新目录 + debt 清单 |
| S1 | `http`/`mqtt`/`cli`/`handlers`/`relay`→`adapter`；crate 根 re-export |
| S2 | 补齐 service；清 adapter 直调（完成标准） |
| S3 | 顶层业务模块迁 `middleware/domain`；util/stores→`common`；config/error→`model`；`gateway`→`startup` |
| S4 | 删过渡 re-export（对外 API 评估后）；收紧红线；更新 module-design / AGENTS |

每阶段可独立 merge；**只调整结构，不改业务语义与对外协议**。

---

## 6. 明确不做

- 不改 Desktop；不引入新 crate；不 CQRS。
- 不改 MQTT/HTTP 对外协议语义。
- 不放宽 ADR-009 fs 边界。
- 重构 PR 不顺手改业务坏味道（记入 [gateway-layering-debt.md](../../plan/zh/gateway-layering-debt.md)）。

---

## 7. 验证

- `./dev/ci.sh redlines` 含 gateway 分层红线且通过。
- 既有 gateway / runtime e2e 依赖 `acowork_gateway::http` / `::mqtt` 等路径在过渡期仍可编译（根 re-export）。
- `cargo clippy -p acowork-gateway --all-targets -- -D warnings` 与既有测试通过。

# Gateway 分层 — 后续备忘（ADR-133 收口后）

**状态**：ADR-133 路径 / 门面 / G-001–G-003 DI 热点已收口。  
性价比裁定：**不做** dual-wire 全拆与 Lifecycle 整包 trait；死 `handle_*` 已删。

对照清单仍以 [gateway-layering-debt.md](gateway-layering-debt.md) 的 G-NNN 为准。

---

## 已收口（本轮不再动）

| 项 | 落点 |
|----|------|
| S0–S3 + G-001–G-003 | 见 debt 清单「已消化」 |
| handlers 死面 | 整个 `adapter/handlers` **已删除**；测试改指 `startup::state::SharedState` |
| Domain→HTTP 反转 | `chat_grant` / `aware_users_seed` → `domain/intent/policy`；sweeper 用 `SweeperHandles`；advertise_watchdog 用 `SharedState`；红线禁 domain→`http` |

---

## 明确不做（除非触发条件）

### G-017 — AppState dual-wire 全拆

- **不做原因**：HTTP 已走 trait；裸字段与 trait 同 Arc，产品行为无差。拆线要动 Intent plane / MQTT dispatch / `NodeCleanup` / `node_token_for`（broker-auth SoT），风险高、收益只是字段更少。
- **唯一触发**：Intent plane 或 MQTT dispatch **本身**要改接线 / 要 mock 控制面时，顺手吃 escape hatch 再删镜像字段。不为「干净」单独开 PR。

### Lifecycle 整包 supervisor trait

- **不做原因**：pm/doc/user/memory/embed 是启动期进程监督；再包一层 = 把 startup 套 trait，无可测写路径。
- **唯一触发**：某个 supervisor 出现独立可单测的写 API（Vault 模式）。

### Budget / Rate / Capability 再抽 trait

- **不做原因**：原 handlers 已删；HTTP 若需要这些能力，届时直接从现有 domain + 新入口抽，不为死面复活。

---

## 不在范围

- 业务坏味道、协议变更、Desktop 联调
- 为美学重写 MQTT dispatch / Intent plane 附件形状

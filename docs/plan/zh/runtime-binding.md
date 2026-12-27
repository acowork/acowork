# Runtime Binding — Bot 身份与执行引擎解耦

> 状态：本分支切片已完成 · 配套 design 40  
> 目标：同一角色 bot（产品经理 / 研发）可在 **builtin** 与 **external（DSH/Codex/…）** 间冷切换；引擎不进入 `agent_id` / 角色定义。

## 结论（已定）

1. **builtin 与 external 对等**，均可作为实例级绑定目标。
2. Binding 挂在 **agent instance**（整 bot 进程），不是 per-session。
3. **禁止热切换**：stop → 写 binding → 按新 track 选二进制 spawn。
4. **有 in-flight turn 时拒绝切换**，UI 提示「有会话正在执行，结束后再切换」。
5. External 仍支持 Host **多 session**；busy = 该实例任意进行中 turn。

## 模型

| 层 | 内容 |
|---|---|
| Bot `.bot` | 角色、prompts、skills、avatar；**不焊死**单一引擎 |
| `RuntimeBinding` | `{ track: builtin\|external, profile_id?: string }` |
| Engine Profiles | 平台侧 `acowork-external-runtime/engines/*` |
| 兼容 | 旧 `package_kind` / 包内 `engines/` → **默认 binding**；实例覆盖优先 |

类型：[`core/acowork-core/src/runtime_binding.rs`](../../core/acowork-core/src/runtime_binding.rs)。

## 切换流程

```text
Desktop Bot Setup → PUT binding
  → Gateway/Node: turns_in_flight > 0 ? 409 Busy : ok
  → stop instance
  → persist binding (agent_config / instance meta)
  → spawn: track=builtin → acowork-runtime
           track=external → acowork-external-runtime --profile <id>
  → MQTT meta 刷新 track / engine_kind / capabilities
```

## 切片

| # | 交付 | 状态 |
|---|---|---|
| 0 | Codex/Pi/Claude Bugbot 修复 | 本分支 |
| 1 | `RuntimeBinding` + resolve | 本分支 |
| 2 | SessionShell `turns_in_flight` | 本分支 |
| 3 | 持久化 `{work_dir}/config/runtime_binding.json` | 本分支 |
| 4 | Node spawn 读 binding；`--profile` | 本分支 |
| 5 | Gateway/Node HTTP：读/写 binding + busy 门闩 | 本分支 |
| 6 | Desktop 选择器 + busy 文案 | 本分支 |
| 7 | 样例 bot 迁移（角色包 ≠ `external.dsh`） | 本分支 |
| 8 | design 40 正文补丁（zh+en） | 本分支 |

持久化路径：`{work_dir}/config/runtime_binding.json`（实例侧；停进程后 Node 仍可读）。

## Busy 定义

`turns_in_flight`：该 external/builtin 实例上已 `tokio::spawn` 且未结束的 vendor/Host turn 数。多 session 并行时任一 > 0 即不可切 runtime。

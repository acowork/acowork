# External Runtime 可上市开发计划

> 状态：Wave 0–2 闭环 · Wave 3 进行中（ship 门控 + P1 Beta）· 配套 [design 40](../../design/zh/40-external-runtime-protocol.md)  
> 参照：Orca Structured ACP（`E:\projects\github\orca`）会话生命周期  
> **已定范围（本计划默认）**：首发 **DSH 成品可用**；Codex / Claude 为第二波；其余 ACP Profile 第三波。不追求与 builtin 功能齐平，但必须达到「多轮可聊、会话不断、能力诚实」。

## 1. 上市定义（Done = 可卖）

首发（Wave 0 / DSH）同时满足：

| # | 标准 | 反例（现状） |
|---|---|---|
| S1 | Host chat session ↔ ACP `sessionId` **1:1**；同会话多轮复用同一 vendor session | 每轮 `session/new` → dispose/kill |
| S2 | 进程在会话存活期内常驻；关 Host session / 冷切 binding 才释放 | turn 结束即 kill |
| S3 | 重启 / reopen 走 `session/resume`（DSH `resumePreference`）；失败可降级 `session/new` 并明确提示 | 能力位 `session_resume=true` 未接线 |
| S4 | 权限请求进 Host UI，可批准/拒绝；不得静默丢弃 | `PermissionRequest => {}` |
| S5 | capabilities 与真行为一致；未实现则改 false / 藏 UI | 谎报 resume / model_list |
| S6 | 登录态可测、可提示；Desktop 与 ACP profile 凭证路径说清 | ACP 读不到 Desktop Models key |
| S7 | 验证卡全绿 + 多轮回归（记忆跨 turn、tool、cancel、权限） | 仅单轮 live 卡 |
| S8 | 上下文用量反映 **当前 ACP session**；断链/重建对用户可见 | UI 假历史 + 用量断崖 |

非首发承诺（明确不做进 Wave 0）：

- 与 builtin 齐平的 Host LLM / ParamDef / compaction Host 侧执行
- 全量 §4.4 引擎「点开就能用」
- Profile Hub 分发、Pi 生产、TUI 引擎

## 2. 目标架构（对照 Orca）

```mermaid
sequenceDiagram
  participant Desk as Desktop
  participant Ext as external_runtime
  participant ACP as Vendor_ACP

  Desk->>Ext: open Host session
  Ext->>ACP: spawn once
  Ext->>ACP: session/new OR session/resume
  Note over Ext: persist providerSessionId on Host sid
  loop each user turn
    Desk->>Ext: POST messages
    Ext->>ACP: session/prompt same sessionId
  end
  Desk->>Ext: close Host session OR cold binding switch
  Ext->>ACP: dispose / kill
```

落盘（建议，贴近 Orca `providerHandleChain`）：

| 字段 | 位置 | 用途 |
|---|---|---|
| `provider_session_id` | Host session meta（external track） | ACP `sessionId` / DSH nativeId |
| `provider_transport` | 同上 | `acp` / … |
| `provider_profile_id` | 同上 | 冷切后失效判定 |

关键改动面：

- [`core/acowork-external-runtime/src/session/supervisor.rs`](../../../core/acowork-external-runtime/src/session/supervisor.rs) — 去掉 per-turn acquire/dispose；改为 session-scoped lane
- [`core/acowork-external-runtime/src/driver/acp_stdio.rs`](../../../core/acowork-external-runtime/src/driver/acp_stdio.rs) — `session/resume` / `session/load`；复用 peer
- [`core/acowork-external-runtime/src/platform/session_shell.rs`](../../../core/acowork-external-runtime/src/platform/session_shell.rs) — open/close 绑定 lane；权限事件上行；禁止空吞 `PermissionRequest`
- Session meta / MQTT retained — 携带 `provider_session_id`
- Desktop — 断链提示；能力诚实门控（已部分有 `externalUi`）

Orca 对照（实现时只抄契约，不抄 TS）：

- `resumePreference: 'resume'` + `keepsEverySession: true`（[`dsh-acp-launch-spec.ts`](E:/projects/github/orca/src/main/dsh/dsh-acp-launch-spec.ts)）
- Handshake：`session/new` | `session/load` | `session/resume`（`acp-session-setup.ts` / `acp-structured-handshake.ts`）
- 持久化：`providerHandleChain.nativeId`

## 3. 分期与交付

### Wave 0 — DSH 可上市（硬门槛）

工期量级：先会话，再权限/诚实，再验收关单。

| 切片 | 交付 | 验收 |
|---|---|---|
| **W0.1 Session lane** | 每 Host sid 一条 ACP lane：首次 `session/new`，后续 turn 只 `session/prompt`；close/delete 才 `dispose` | ✅ `SessionLaneTable` + `fake_acp_lane_reuses_vendor_session_across_turns` |
| **W0.2 Persist + resume** | `{sid}.provider.json`；reopen → `session/resume`；失败 → `SessionNotice` system 行 | ✅ sidecar + resume + Host-visible notice |
| **W0.3 Permissions** | ACP `request_permission` → MQTT `tool_approval_needed` → `POST …/approval` → allow/reject；CLI 无 Host sid 仍 allow-once | ✅ `PermissionGate` + `/sessions/{sid}/approval` |
| **W0.4 Caps honesty** | DSH：`session_resume` 与 lane/resume 对齐；`model_list=false`；Status 藏 Host LLM 残留 | ✅ 与能力声明一致（模型 discovery **不是** DSH Wave 0 门槛，见 W2.1） |
| **W0.5 Login path** | 验证卡写清 Desktop Models ≠ ACP/`DSH_HOME` | ✅ 文档；UX 仍靠登录卡 |
| **W0.6 Validation gate** | 多轮 lane conformance + DSH live multiturn | ✅ `fake_acp_lane_*` / `fake_acp_resume_fallback_*` / `dsh_live_multi_turn_lane_when_ready` |

**Wave 0 退出 = DSH 可上市**（可开功能开关默认给用户）。  
曾误列的两处「尾巴」：① Host 权限 UI 是真缺口（S4），已收进 W0.3；② 模型 discovery 在 DSH `model_list=false` 下本就不是上市 blocker，挪回 Wave 2。

### Wave 1 — Codex / Claude 同生命周期

| 切片 | 交付 | 验收 |
|---|---|---|
| **W1.1** | Codex `thread/resume` + `provider_session_id`；Claude `--resume` + `provider_session_id`；失败 → `SessionNotice` | ✅ `fake_codex_lane_*` / `fake_claude_lane_*` + resume_fallback |
| **W1.2** | 验证卡：detect、多轮、tool、cancel、未登录 UX | ✅ fake detect/lane/tool/cancel；login i18n；`*_live_{detect,one_turn,cancel}_when_ready` |
| **W1.3** | 模型只读展示（Q3：`model_list` + set unsupported）；Status 可显示厂商当前模型 | ✅ Claude/Codex `current_model` → session_config；picker 关；Status vendor 行 |

### Wave 2 — 体验补齐（仍以已上市引擎为限）

| 切片 | 交付 | 验收 |
|---|---|---|
| **W2.1** | 模型 discovery 接线：`VendorSession::available_models` + Codex `model/list`；`GET /model` 读 live lane | ✅ fake lane models；Codex fake `model/list`；DSH 仍 `discovery=none` |
| **W2.2** | MCP 桥：`config/mcp_servers.json` / Host `agent_mcp` → ACP `mcpServers`（`caps.mcp` 门控）；shell_approval 沿用 W0.3 | ✅ `fake_acp_mcp_servers_injected_from_config` |
| **W2.3** | 厂商 compact/截断 → `SessionNotice` system 行 | ✅ `fake_acp_compact_prompt_emits_session_notice` + ACP/Codex map |
| **W2.4** | Relay：`profiles` 进 permission classify；远程 origin 允许 binding/profiles | ✅ classify + `remote_origin_policy` 断言 |

### Wave 3 — Profile 矩阵扩容

| 切片 | 交付 | 验收 |
|---|---|---|
| **W3.0 Ship gate** | `platform.ship` = `verified` \| `beta` \| `catalog`；Desktop picker 只露 verified+beta；Pi 回 catalog；全 Profile `show_model_picker=false`（set 未通） | ✅ conformance `ship_gate_*` + RuntimeBindingCard |
| **W3.1 P1 Beta** | opencode / opencode2 / cursor / gemini / grok → `ship=beta`；login i18n；detect when_ready；验证卡 🟡 | ✅ `p1_beta_profiles_detect_path` + live detect stubs |
| **W3.2 live stubs** | P1 `*_live_one_turn_when_ready` + resume 引擎 `*_live_multi_turn_lane_when_ready`；`discovery` 诚实（未接线的 initialize/command 不得 `model_list`） | ✅ 本机无 P1 CLI → skip；`ACOWORK_EXT_LIVE=1` 时硬失败 |
| **W3.2b install UX** | `InstallState` 上 `/profiles`；Missing ≠ 登录卡；`POST /vendor-cli/ensure|repair-path`；Desktop 安装条；根目录 `D:\acowork-vendor-cli`（或 `ACOWORK_VENDOR_CLI_DIR`）；Windows 优先 `.cmd/.exe` | ✅ Desktop 安装卡 + resolve/PATH 单测；本机 npm CLI 已落盘 |
| **W3.2c login UX** | `login` guide 上 `/profiles`；`POST /vendor-cli/login`；本机一键拉起 CLI；远程可复制命令 +「我已登录」回检；Gemini `env_key` | ✅ ExternalLoginCard 本机/远程分支（同 Install 条 chrome） |
| **W3.3 promote** | 某引擎 live 一轮+lane 全绿 → `ship=verified` 进 picker「可用」；P2 同流程 | ✅ **opencode / opencode2** verified；cursor detect 绿（turn 待登录）；gemini 待 API key；**grok** 官方安装被 Cloudflare 拦，需本机浏览器手工装 |

- **规则**：零 runtime 重编只加 Profile；缺 dialect/resume 钩子先补 Schema/Driver，禁止 silent 半残  
- 每引擎一张验证卡；未过卡不得在 UI 标「可用」（仅 Beta / 目录）

## 4. 明确砍掉 / 延后

| 项 | 处理 |
|---|---|
| 设计 40「v0 不要求跨引擎 resume」 | **否决为上市标准**；改为 Wave 0 硬门槛（至少 DSH） |
| Host 侧替 external 做 compaction | 延后；优先厂商 resume + 可见断链 |
| 25 个 Profile 配置壳假装可用 | Wave 3 前 UI 仅暴露已过卡引擎（或标 Beta） |
| Hermes live | 保持 skip，不挡 DSH 上市 |
| Pi 生产 | 枚举保留，不进上市范围 |

## 5. 工程约束

- 不把平台 MQTT/Gateway token 注入厂商进程（design 40 §8）
- Binding 仍冷切换；busy = 实例任意 in-flight turn（[runtime-binding.md](./runtime-binding.md)）
- Desktop 差异只走 `ui_profile` + capabilities，禁止新的 `if (engine === "dsh")` 交互分叉
- 回归：`live_vendor_turn` + 新增多轮/resume 用例；e2e 二进制用 `CARGO_TARGET_DIR=target-e2e`
- 改 design 40：把 `sessionHistory` / resume 从「🟡 v1」提升为 **Wave 0 必达**，避免文档继续合法化半残

## 6. 建议顺序（执行看板）

```text
W0.1 Session lane
  → W0.2 Persist + resume
  → W0.4 Caps honesty（可与 W0.2 并行）
  → W0.3 Permissions
  → W0.5 Login path
  → W0.6 Validation gate  →  DSH 上市开关
W1 Codex/Claude
W2 体验（model/MCP/compact可见/relay）
W3 矩阵扩引擎
```

## 7. 风险

| 风险 | 缓解 |
|---|---|
| DSH `session/resume` 行为与 Orca 假设不一致 | 先用 Orca 同参数探针；失败路径必须用户可见 |
| 长驻进程泄漏 / 多 session 内存 | lane 表按 Host sid；close + idle TTL；绑定冷切全清 |
| 权限 UI 与 builtin 审批卡分叉 | 复用现有 shell/approval 交互壳，只换数据源 |
| 远程 Relay 旧 Gateway 无 binding 路由 | Wave 2；Wave 0 先保证本机 / 新 Gateway |

## 8. 变更记录

| 版本 | 变更 |
|---|---|
| 2026-12-27 | 首版：以 DSH 会话 1:1 为上市硬门槛；三波引擎扩展 |
| 2026-12-27 | W3.2b：CLI 检测/安装/PATH 修复；本机 vendor root + DSH PATH；live soft-skip 未登录 |
| 2026-12-27 | W3.2c：本机拉起厂商登录 / 远程引导复制命令；opencode → verified |

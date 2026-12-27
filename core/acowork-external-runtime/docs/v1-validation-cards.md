# External runtime — v1 engine validation cards

Per [design 40 §7.2](../../../docs/design/zh/40-external-runtime-protocol.md) and
[ship plan](../../../docs/plan/zh/external-runtime-ship-plan.md).

Automated probe: `cargo test -p acowork-external-runtime --test live_vendor_turn`.  
Force fail-on-skip: `ACOWORK_EXT_LIVE=1`.  
Lane / multi-turn: `cargo test -p acowork-external-runtime --test conformance_v0 fake_acp_lane`.
Codex / Claude lane: `cargo test -p acowork-external-runtime --test codex_stdio_spawn` / `--test claude_stdio_spawn`.

CLI helpers:

```bash
cargo run -p acowork-external-runtime -- detect --profile hermes
cargo run -p acowork-external-runtime -- run-turn --profile hermes --message "Reply with exactly: pong"
```

---

## hermes (ACP)

**Skipped (2026-12-25):** 本机不做 Hermes 验证；Profile / detect 路径保留，live turn 不强制。

| Item | Status | Notes |
|---|---|---|
| detect + version gate | ✅ | 保留；不阻断 CI |
| acquire / open / one text turn | ⏭️ skipped | 团队决定不验证 |
| tool_call / cancel / caps | ⏭️ skipped | |

---

## dsh (ACP) — Wave 0 上市门槛

| Item | Status | Notes |
|---|---|---|
| detect + version gate | ✅ | Desktop `InstallLocation` → `resources\runtime\cli\bin\dsh.cmd` |
| login_detect | 🟡 | `$DSH_HOME/.credentials.yaml`；Desktop Models key **不会**自动进 ACP profile — 见下方 Login |
| acquire / open / one text turn | ✅ | live `text_delta` + usage + turn_end |
| **Host↔ACP session 1:1 (lane)** | ✅ | HTTP turns reuse lane; no dispose after turn (`SessionLaneTable`) |
| **session/resume after reopen** | ✅ | `{sid}.provider.json` + ACP `session/resume`；失败 → `SessionNotice` system 行 |
| resume fallback notice | ✅ | `fake_acp_resume_fallback_emits_session_notice` |
| tool_call projection | ✅ | live tool begin/end |
| cancel | ✅ | live cancel; stop → `lanes.cancel` |
| capabilities honest | 🟡 | turn_stream/tool_calls/cancel/session_resume match; `model_list=false` honest |
| permission | ✅ | Host-mediated `PermissionGate` + `POST …/approval` (W0.3); CLI without Host sid = allow-once |
| unauthenticated UX | ✅ | `external_vendor_auth` + `external.dsh.login` |
| zero rebuild | ✅ | |
| multi-turn memory (same Host sid) | ✅ | `fake_acp_lane_*` + `dsh_live_multi_turn_lane_when_ready` |

### Login path (W0.5)

Desktop「Models」里的 key 写在 **Electron `desktop` profile**，**不会**注入 `dsh --profile acp`。

ACP / ACowork external 使用：

- `DSH_HOME`（默认 `{home}/.dsh`）下的 `.credentials.yaml` / 官方登录态
- 或本机测一轮时在 shell 注入 `DEEPSEEK_API_KEY`（仅当前终端）

未登录时 Desktop 应出登录卡（`show_login_card` + `login_detect`）。

### How to test (this machine)

```powershell
cd E:\projects\tranxon\ACoworkDev\core

cargo run -p acowork-external-runtime -- detect --profile dsh

# Multi-turn memory: use Desktop same session, or serve + two POSTs to /sessions/{sid}/messages
cargo test -p acowork-external-runtime --test conformance_v0 fake_acp_lane -- --nocapture

cargo test -p acowork-external-runtime --test live_vendor_turn dsh_ -- --nocapture
```

---

## Codex (`codex_app_server`) — Wave 1

| 卡 | 状态 | 证据 |
|---|---|---|
| Host↔thread lane | ✅ | `fake_codex_lane_reuses_thread_across_turns` |
| `thread/resume` + sidecar | ✅ | provider json + resume; fail → `resume_fallback` |
| one-shot text | ✅ | `spawn_fake_codex_stdio_server_and_run_turn` |
| tool projection | ✅ | `fake_codex_tool_call_projects` |
| cancel | ✅ | `fake_codex_cancel_after_bounds_stream` + `codex_live_cancel_when_ready` |
| detect | ✅ | `fake_codex_detect_reports_found` + `codex_live_detect_when_ready` |
| login UX copy | ✅ | `external.codex.login` i18n (en/zh/ja/ko) |
| model set | ✅ | `show_model_picker=false` (unsupported) |
| Status vendor model | ✅ | `thread.model` → `vendor_model` → session_config |
| `model/list` → GET /model | ✅ | fake `model/list`; lane `available_models` (W2.1) |
| live turn | ✅ | `codex_live_one_turn_when_ready`（无 CLI 则 skip） |

## Wave 2 — experience slices

| 卡 | 状态 | 证据 |
|---|---|---|
| compact → SessionNotice | ✅ | `fake_acp_compact_prompt_emits_session_notice` |
| mcpServers injection | ✅ | `fake_acp_mcp_servers_injected_from_config` (`caps.mcp`) |
| session-sourced GET /model | ✅ | `fake_acp_lane_reports_available_models` |
| Relay profiles classify | ✅ | Gateway `classify(GET, profiles)=View` + remote allow |

## Claude (`claude_stream_json`) — Wave 1

| 卡 | 状态 | 证据 |
|---|---|---|
| Host↔session lane | ✅ | `fake_claude_lane_reuses_session_across_turns` |
| `--resume` + sidecar | ✅ | fail-* → new id + `resume_fallback` notice |
| one-shot text + tool | ✅ | `spawn_fake_claude_stdio_server_and_run_turn` |
| cancel | ✅ | `fake_claude_cancel_after_bounds_stream` + `claude_live_cancel_when_ready` |
| detect | ✅ | `fake_claude_detect_reports_found` + `claude_live_detect_when_ready` |
| login UX copy | ✅ | `external.claude.login` i18n |
| model set | ✅ | `show_model_picker=false` |
| Status vendor model | ✅ | `system/init` model → `vendor_model` → session_config / Status |
| live turn | ✅ | `claude_live_one_turn_when_ready`（无 CLI 则 skip） |

## Wave 3 — P1 矩阵（beta → verified）

| Profile | ship | detect | login i18n | model_list / discovery | 一轮 live | lane multiturn | Notes |
|---|---|---|---|---|---|---|---|
| opencode | **verified** | ✅ Found | ✅ | true / `session` | ✅ live text | ✅ lane multiturn | W3.3 promote；CLI 于 `D:\acowork-vendor-cli` |
| opencode2 | **verified** | ✅ Found | ✅ | true / `session` | ✅ live text | 🟡 | W3.3：`@opencode-ai/cli` → `D:\acowork-vendor-cli`；multiturn 待补绿 |
| cursor | beta | ✅ | ✅ | **false** / `none` | 🟡 | n/a (`session_resume=false`) | dialect / initialize catalog 未迁 |
| gemini | beta | ✅ | ✅ | false / `none` | 🟡 | 🟡 | `gemini --acp` |
| grok | beta | ✅ | ✅ | **false** / `none` | 🟡 | 🟡 | dialect / initialize 未迁 |
| pi | **catalog** | — | — | off | ❌ | ❌ | 不进上市；UI 不标可用 |

升 `verified`（W3.3）门槛：`detect=Found` + 一轮 text TurnEnd +（若 `session_resume`）lane 跨 turn 记忆 + 验证卡改绿。  
强制：`ACOWORK_EXT_LIVE=1 cargo test -p acowork-external-runtime --test live_vendor_turn`.

Install / login UX（W3.2b/c）：`GET /profiles` 带 `install` + `login`；本机可 `POST /vendor-cli/{ensure,repair-path,login}`；远程 Node 文案引导到宿主机操作，不在 Desktop 本机假弹浏览器。

## Template (copy for next engine)

```text
引擎 id / transport / 登录方式
[ ] detect + version gate
[ ] Host↔vendor session lane (multi-turn)
[ ] session/resume or engine-equivalent
[ ] acquire / open / 一轮 text
[ ] tool_call 投影
[ ] cancel
[ ] capabilities 与真实行为一致
[ ] 未登录 UX
[ ] 零 runtime 重编（仅 Profile）；若破例 → 记录是否应升 Driver
```

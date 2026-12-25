# External runtime — v1 engine validation cards

Per [design 40 §7.2](../../../docs/design/zh/40-external-runtime-protocol.md).  
Automated probe: `cargo test -p acowork-external-runtime --test live_vendor_turn`.  
Force fail-on-skip: `ACOWORK_EXT_LIVE=1`.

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

## dsh (ACP)

| Item | Status | Notes |
|---|---|---|
| detect + version gate | ✅ | Desktop `InstallLocation` → `resources\runtime\cli\bin\dsh.cmd` (0.3.0-rc.2) |
| login_detect | 🟡 | Profile `login_detect` empty; Desktop `desktop` profile key ≠ ACP — use `$env:DEEPSEEK_API_KEY` for CLI |
| acquire / open / one text turn | ✅ | `text_delta: pong` + `usage` + `turn_end` |
| tool_call projection | ✅ | live: 6 events incl. tool_call begin/end (read `marker.txt`) |
| cancel | ✅ | live: cancel after 800ms → bounded stream (1 event) |
| capabilities honest | 🟡 | turn_stream/tool_calls/cancel match observed; model_list not probed |
| unauthenticated UX | ✅ | `external_vendor_auth` + `external.dsh.login` |
| zero rebuild | ✅ | |

### How to test (this machine)

```powershell
cd E:\projects\tranxon\ACoworkDev\core

# 1) install + version
cargo run -p acowork-external-runtime -- detect --profile dsh

# 2) one ACP turn (workspace auto-created)
cargo run -p acowork-external-runtime -- run-turn --profile dsh --message "Reply with exactly: pong"

# 3) optional live test harness
cargo test -p acowork-external-runtime --test live_vendor_turn dsh_ -- --nocapture
```

If step 2 ends with `no API key for provider route "deepseek-official"`:

Desktop 的 Models key 写在 **`desktop` profile**（CLI 报：`profile "desktop" is managed exclusively by the Electron application`），**不会**自动给到我们拉起的 `dsh --profile acp`。

本机测一轮请在当前 shell 注入（只影响本终端）：

```powershell
$env:DEEPSEEK_API_KEY = "sk-..."   # 与 Desktop 里同一个 key
cargo run -p acowork-external-runtime -- run-turn --profile dsh --message "Reply with exactly: pong"
```

或用官方 Web/CLI 的 credentials 通路给 **acp/shared** 写 key（不是只写在 Desktop UI）。

---

## Template (copy for next engine)

```text
引擎 id / transport / 登录方式
[ ] detect + version gate
[ ] acquire / open / 一轮 text
[ ] tool_call 投影
[ ] cancel
[ ] capabilities 与真实行为一致
[ ] 未登录 UX
[ ] 零 runtime 重编（仅 Profile）；若破例 → 记录是否应升 Driver
```

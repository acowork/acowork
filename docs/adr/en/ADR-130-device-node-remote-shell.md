# ADR-130: Device-Node Remote Shell — owner ∨ admin, Explicitly Allowed Through the Relay

**Status**: Accepted (2026-12-07; user rulings: admin may open a shell; the relay path stays open; `portable-pty` approved)
**Date**: 2026-12-07
**Decision maker**: Nicholas

**Related**:
- [ADR-055](./ADR-055-node-service-architecture.md) (Node Service — one daemon per machine, hosting every Runtime)
- [ADR-087](./ADR-087-unified-ownership-and-permission.md) (unified ownership and permission model; the `can_manage` / `can_view` tiers)
- [ADR-089](./ADR-089-lsp-relay.md) (LSP relay — the existing precedent for a Gateway→Node WS proxy)
- [ADR-091](./ADR-091-lsp-registry-sidecar.md) (the node-side sidecar shape this feature would fall back to)
- [ADR-126](./ADR-126-shell-soft-yield-background-jobs.md) ("shell" in its other meaning inside this repo: an agent's execution session, unrelated to this human terminal)
- Detailed design: `设备节点远程Shell-详细设计` in the PM doc library (outside this repository)

> The Chinese document is the source of truth; this translation is maintained in the same commit.

---

## 1. Decision summary

### 1.1 One sentence

**A shell icon on the sidebar's node banner opens a real interactive TTY on the machine that node runs on**; authorization is `owner ∨ admin` (decided in exactly one place, the Gateway), and it is allowed through the relay tunnel as well — this is the only path that exposes a machine shell to the public internet, and that is intentional.

### 1.2 Decision table

| # | Decision | Conclusion |
|---|---|---|
| D1 | Authorization | `can_shell` = **admin ∨ node owner**. Today it evaluates identically to `can_manage`, but it lives in its **own function**: a future widening of the manage tier (e.g. guests gaining manage) must not silently hand out the whole machine's shell |
| D2 | Where it is decided | **Gateway only**. The Node takes no part in authorization (it holds no caller identity); `X-ACowork-Subject` is for audit and the session list only |
| D3 | The field that is published | `GET /api/nodes` publishes a server-computed `shell_access` enum (`granted` / `denied` / `node_offline` / `node_unsupported` / `gateway_disabled`); the client never re-derives it, and `None` means an old Gateway → render nothing |
| D4 | The Gateway stays stateless | The Gateway does not track "who opened how many shells"; the per-node concurrency ceiling lives on the **Node** (the resource owner). A Gateway restart or a second instance does not disturb open sessions |
| D5 | Protocol evolution | The Gateway does **not parse** frames. Control messages are text-frame JSON; byte streams are binary frames moved verbatim in both directions. A new message is a pure addition; changing byte semantics requires bumping `ready.proto` |
| D6 | Relay is allowed | `remote_origin_policy` returns `Allow` for `/api/nodes/{id}/shell*`, and that is **pinned by a unit test** so a future switch of the guard to an allowlist cannot silently drop it |
| D7 | Emergency off | Gateway `[shell].enabled` (overridable by `ACOWORK_SHELL_ENABLED`) → route 404 plus `gateway_disabled` on every node; Node `--no-shell` → the capability bit is not announced (single machine, no Gateway restart) |
| D8 | Not programmable | It exposes no MCP tool, no builtin tool and no Intent action. `dev/ci.sh` red line: outside a named whitelist, any concatenation of `/api/nodes/` with `/shell` fails the build |
| D9 | Presentation | A shell is **a file tab in the editor pane** — the same strip that holds open workspace files, sitting between the chat pane and the right-hand workspace panel — **not** a window of its own. A floating non-modal window covers the whole UI, so the most common combination ("chat while a shell runs") is the one thing it makes impossible; as a tab it sits beside files and chat, and the tab's lifetime *is* the session's lifetime |

### 1.3 Invariants (red lines)

1. **One WS connection = one PTY child process.** No shared session, no tmux semantics; **closing the tab kills the session** (presentation is D9: a shell is a tab in the editor pane, not a floating window).
2. **No unbounded queue.** Both directions are bounded (32 frames); the PTY reader blocks when WS sends fall behind, and the child process blocks in turn — `yes` cannot exhaust memory.
3. **Frame contents never reach a log.** Audit records `node_id` / `session_id` / `subject` / byte counts / duration / exit reason only.
4. **Environment allowlist.** The child's environment is built from an allowlist, and **every `ACOWORK_*` variable is stripped** (the child must not be able to read the node token or an enrollment token).
5. **Capability and route read the same switch.** The capability broadcast and the `/shell` route must read the same config field; the decision and the published field must go through the same `caller_can_shell` and the same kill-switch reader.

### 1.4 Explicitly out of scope

- No command recording/replay, no file transfer (workspace / fs_browse already cover that).
- No session restoration across a Desktop restart (pure in-memory; a relay tunnel drop is not a session recovery, so the Desktop must render `transport_lost` differently from `shell_exited`).
- No mobile (the sidebar and node banner are desktop-only).
- No cross-node per-user quota (the owner ∨ admin gate is narrow enough; if it is ever widened to guests, a Gateway-side quota becomes mandatory).
- No runtime write API to toggle the feature: `--no-shell` on the node is the faster emergency lever, and a global soft switch can wait for a real incident.

---

## 2. Background (facts)

- A node is already "one daemon per machine" (ADR-055) and owns everything local. To work on a remote machine today you need SSH, or you drive an agent's tools.
- The Desktop already has a working WS-proxy precedent: the LSP relay (ADR-089) is exactly `ws_handshake_request` Gateway→Node plus a bidirectional `split`, and `/mqtt` already does `ws.on_upgrade` on the remote listener. **"Desktop → Gateway → Node over WS" is not new in this repo.**
- The relay's device domain is a **pure byte pipe** (it parses neither HTTP nor yaml): `entry.rs` claims the domain by SNI and runs `copy_bidirectional` into a yamux stream; the Gateway side runs `copy_bidirectional` into loopback TCP; the listener at the far end is the full `build_router(state)` (auth middleware included). ⇒ `wss://{gw-id}.{domain}/api/nodes/{id}/shell` needs no relay-side change at all.
- The relay's `PIPE_IDLE_TIMEOUT = 60 s` is a **true idle** timer (reset by a byte in either direction). The node sends a WS Ping every 20 s, so no session goes anywhere near 60 s without a byte; that cadence inequality is pinned on the node side by a compile-time assertion (`2 × PING_INTERVAL + PONG_TIMEOUT < 60`).
- **Whether the peer answered a Ping is a separate question**: a peer counts as gone only when a Ping really left the socket and no Pong has come back since, **and** nothing has moved in either direction for `PONG_PATIENCE` (60 s). A Pong is not a byte in either direction, so without the first fact every quiet-but-healthy session would be reclaimed; without the second, a session still moving bytes would be. One late Pong — a flood or a busy client queueing the answer behind its own work — must never kill a session that is still moving bytes; a 20 000-line flood was measured delaying a single Pong by more than ten seconds.
- `remote_origin_policy` is a **deny** table of six entries; anything not listed is reachable remotely ⇒ the shell would be exposed to the public internet **by default**. That default is the reason this ADR must record the decision: it is allow-by-default, not deny-by-default.

---

## 3. Decision details

### 3.1 Why owner ∨ admin, in its own function

`can_manage` happens to equal admin ∨ owner today, but it means "administer this machine's resources" (rename, visibility, transfer, delete, install). A shell means "run arbitrary commands on this machine" — the strongest capability the machine has. The two verdicts coincide today while their **semantics and evolution differ**: the manage tier may gain guests for product reasons (read config, install an agent), whereas a shell riding along would be a silent privilege escalation. Hence two functions, so that whoever widens manage has to face `can_shell` deliberately.

An ownerless row (no entry in `node_owners.json`) is admin-only, matching the fail-closed stance of `can_manage`.

### 3.2 Why the decision lives in the Gateway only

The Node's `authorize()` only checks "are you the Gateway" (node token); it cannot see "who is the user". Passing the user identity down for a second authorization would give two processes half the truth each — precisely the drift between `shell_access` and click behaviour that ADR-087 §7 already recorded. The Gateway is the only place that sees both the user and the machine's ownership, so it is the sole enforcement point; `X-ACowork-Subject` is an **audit** field, not an authorization field.

### 3.3 Why the relay path is allowed

In relay mode the owner *is* the remote person. Denying it would cripple the feature by topology, and the relay already terminates TLS and can see every bearer token — a shell adds no new trust assumption. **The cost and the boundary must be stated plainly**: this is the only path that exposes a machine shell to the public internet, and its safety rests entirely on the two-tier narrow gate of D1. Should a security review later reverse this, the cost is one deny-table row plus a `remote_disabled` variant of `ShellAccess`.

### 3.4 Rejection shapes (no existence leak)

| Verdict | Status | Meaning |
|---|---|---|
| Not visible (absent / not owner / not admin / private) | 404 | No existence leak, same stance as the LSP proxy |
| Gateway kill switch off | 404 | Same 404 as "absent" — no probing surface |
| Visible but unauthorized (guest) | 403 | Its existence is no secret to a guest (the machine is in their list); 403 is easier to diagnose |
| Node offline / no `http_endpoint` | 503 | Retryable |
| Node does not announce `shell` | 409 | Old node, or `--no-shell` |
| Concurrency ceiling | 429 | With `Retry-After` |

### 3.5 Boundary rollback

The only reference to `portable-pty` is `shell/pty.rs`: if the dependency is flagged, dropping it drops the feature while the route and the frame protocol stay put. In the worst case (PTY dragging the Node down) `pty.rs` moves into a sidecar following ADR-091 and `mod.rs` forwards to its port — **same interfaces, same protocol**.

---

## 4. Consequences

**Upside**: a channel with local-terminal semantics (prompt, line editing, `vim`, `Ctrl-C`, size adaptation) on a remote machine, with no SSH, no extra port and no relay change; sessions are enumerable and an owner can kill any of them; there are three off switches (node `--no-shell`, the Gateway kill switch, per-session DELETE).

**Cost**: one new long-lived connection type (2 threads per session, 4 sessions per node); on Windows it needs ConPTY (Win10 1809+), so older systems can only report `shell_spawn_failed`; when a node is SIGKILLed, children that `nohup`ed away survive — the same semantics existing Runtime processes already have, and not handled specially.

**Not covered**: a cross-node per-user quota; session recovery (no mosh); any platform commitment beyond Linux/macOS.

---

## 5. Three facts discovered while building this, now pinned

They surfaced only during implementation, and all are **contract-level** rather than implementation detail — which is why they are recorded here and not left in a PR description.

**5.1 On Windows, ConPTY requires the client to answer DSR (`ESC[6n`)**

When ConPTY opens a session it asks the *terminal* for its cursor position and paints nothing until it gets an answer. A client that merely forwards bytes therefore shows a permanently blank screen on Windows while the shell is alive and well. xterm.js answers this by itself (it writes its own row/column back as input), so the Desktop needs no extra code; any client that is **not** xterm (`wscat`, a script, a future mobile surface) must answer `ESC[<row>;<col>R` on its own.

Two tests pin this: `pty_round_trip` in `shell/pty.rs` and `a_real_shell_round_trips_over_the_node_socket` in `shell/e2e_channel.rs` (the latter is a real socket plus a real PTY, with the test client hand-writing the DSR reply). The Node deliberately does **not** answer on the client's behalf: only the terminal knows where the cursor is, and a fabricated answer would desynchronise the PTY from the real screen.

**5.2 The PTY read half does *not* report EOF on Windows — the child's own status is the authority**

On Unix a shell that exits makes the PTY read end return 0 (or EIO), so "EOF means the session is over" holds. Windows ConPTY is **not** like that: `exit` echoes `exit`, the process really is gone (`try_wait` immediately reports code 0), and yet the read pipe stays open — `read()` never returns data and never returns 0.

The first implementation watched only the read end, and the consequence was that typing `exit` in the window did nothing visible: the session lingered until the 20-minute idle timeout, holding a slot and answering pings. So `run_session`'s `select!` grew a 250 ms "is the child still alive" arm (`PtySession::try_exit_code` → `Child::try_wait`) that produces `shell_exited` with the **real exit code**; the reader-EOF arm stays, because on Unix it is the faster path.

Pinned by `shell/e2e_lifecycle.rs::a_shell_that_exits_reports_its_real_exit_code` (real socket, real PTY, asserts `reason=shell_exited, code=0` and that the slot came back).

**5.3 The bridge's three contracts have their own end-to-end case**

`http/shell_proxy_bridge_e2e.rs` (`#[cfg(test)]`, real upstream plus real client, both tungstenite) covers: bytes and text frames crossing both hops, a **128 KiB frame closed locally with 1009 and never forwarded**, and an upstream that accepts TCP but never answers the handshake closing the client with **1011 within 5 s**. The bridge is the only code that touches every byte of every session, and per-branch unit tests are not enough to conclude that.

## 6. Session lifecycle and concurrency (the state machine is a contract, not an implementation detail)

**Several client sessions can coexist on one node** (`MAX_SESSIONS_PER_NODE = 4`, a server-side safety ceiling rather than a quota) and they are fully independent: their own PTY, task, slot guard, state and timeouts. One Desktop **can hold sessions on several nodes at once** (the store is keyed by `nodeId`: `sessions`, `connections` and the tab each have one entry per node), but it opens **one** session per node — a second one is a second Desktop or a second person on the same account, which is exactly what the limit of four is for. The Gateway authorizes every request independently (`caller_can_shell`); an unauthorized caller never reaches the node.

The invariants under concurrency are guaranteed by an **explicit state machine**, not by the ordering of a few booleans:

```
   acquire                ready frame sent            kill / shell exited
     │                          │                            │
     ▼                          ▼                            ▼
 Spawning ───────────────► Ready ───────────────────► Draining ──► Closed
     │                                                              ▲
     └─────────────── kill (also enters Draining) ──────────────────┘
```

- **Forward only**: the transition table lives in one place (`SessionState::may_follow`) and `advance()` performs it with a CAS. An illegal transition is logged and **not applied** — never "best effort".
- **Entering `Draining` is idempotent**: `kill()` and the session task's own teardown both call `begin_drain()`, and whichever lands first is fine — two writers cannot say two different things.
- **A kill is never swallowed**: `request_stop` stores the exit reason first, then marks `Draining` and wakes the waiter, so a session killed while still `Spawning` carries its reason and cannot linger in the table pretending to be alive.
- **`Draining` accepts no input**: `accepts_input()` reads the state, not a time delta — a PTY about to be killed must not receive keystrokes.
- **The slot and the PTY live and die together**: `SessionGuard`'s `Drop` removes the row, and the `spawn_blocking` reap is bounded by `SHUTDOWN_GRACE`. A `Draining` session still **holds** its slot, because its PTY is still there.
- **The state is observable**: `SessionView.state` lets the owner tell a stuck `Spawning` (the PTY never came up) from a live session.

Events are neither dropped nor compensated for by waiting: every `sink.send` on the node is bounded by `SEND_TIMEOUT`, because a bare `send().await` parks the select loop **inside itself** and takes the heartbeat, the child poll and the idle watchdog down with it — exactly when they are needed. On the Desktop, three clocks (overall connect deadline, `ready` deadline, app-level heartbeat silence) cover the fact that a browser reports a dead peer only through `close`, which a half-open connection never sends. Frames across a reconnect belong to the attempt that opened the socket, so a stale frame cannot rewrite the new session.

Pinned by: the transition table, kill-during-`Spawning`, idempotent drain, per-session isolation under the shared ceiling, `shutdown_all`, and an 8-thread convergence test in `shell/session.rs`; the connect deadline and stale-connection isolation in `shellStore.test.ts`; the three clocks and handler isolation in `shellConnection.test.ts`.

## 7. Client contract (Desktop side)

Sections 1-6 settle who may open a shell, how it opens, and when it closes. This section settles three contracts **between client and node, and inside the client** — none of them implementation details: each decides what the user sees, and each will be copied by a second platform (Android).

### 7.1 Handshake query parameters: `cols` / `rows` / `cwd`

The `GET /shell` query string is **part of the wire protocol**: the Gateway forwards it verbatim (`shell_proxy::shell_ws_url` only appends `?{query}` and parses nothing), so parsing and judgement live on the node, and a client must not expect any intermediate layer to normalise it.

- **`cols` / `rows`** — initial geometry, clamped to `[20,500]×[5,200]` when absent or malformed (`protocol::parse_size_query`).
- **`cwd`** — the directory the client wants its prompt to start in. The value is **percent-decoded first**, under URL semantics (`protocol::parse_cwd_query`: `%XX` and `+`), because a browser's `URLSearchParams` sends `C:\work
epo` as `C%3A%5Cwork%5Crepo`. Empty is equivalent to absent: "no request".
- **Unknown keys are ignored** — which is why `cwd` could be added as a pure increment without moving `PROTO_VERSION`: an older node still opens in `$HOME`, so a new Desktop against it loses a convenience, not correctness.

`cwd` is judged on the node only (`shell_cwd`): it must be an **absolute path on this machine that is a directory**, otherwise the session is refused with `shell_spawn_failed` and a stated reason — never silently replaced by `$HOME`. The reasoning matches "the shell itself is resolved, not guessed": a terminal that quietly opens elsewhere, leaving the user with neither the directory nor an explanation, is worse than a sentence of refusal. A relative path is refused outright — it means nothing on the node.

Reach does not widen: the node has no workspace concept and cannot verify that a path belongs to one, and does not need to — the same caller could `cd` there in the shell it just opened. The Desktop's only call site is the workspace panel's shell icon, and it passes the file tree's own root (`workspaceRootKey`), so "the directory the panel shows" and "the directory the shell starts in" have one source.

Pinned by: percent-decoding, coexistence with `cols`/`rows`, and malformed escapes staying literal in `shell/protocol.rs`; "the request wins over the default", "not a directory is refused rather than substituted", and "a relative path is refused" in `shell/mod.rs`; Windows drive-letter/space encoding and an empty `cwd` being omitted in `shellConnection.test.ts`; cwd pass-through and "an existing session is focused, not reopened" in `shellTabs.test.ts`.

### 7.2 The five verdicts and their wording (`shell_access`)

The Gateway returns one of five verdicts per node: `granted` / `denied` / `node_offline` / `node_unsupported` / `gateway_disabled` (an absent field means the Gateway predates the feature — "no such capability", **not** `denied`). The client does not re-derive the verdict, it only picks words:

- `granted` — the icon works and opens a session.
- `node_offline` / `node_unsupported` / `gateway_disabled` — the icon is **greyed rather than hidden**, each with its own reason: the fix differs (wait for the machine / upgrade the node / turn the switch back on), and one generic "unavailable" sends the user after the wrong one.
- `denied` / absent field — **render nothing**. A grey icon is itself the statement "this machine has a shell you may not use", about a machine the caller may not be entitled to know exists.

Exactly one mapping exists (the Desktop's `lib/shellAccess`), shared by the sidebar's node banner and the workspace panel's toolbar, so the same verdict cannot appear in two shapes. The same holds when an upgrade is refused: the close reason is the only surviving diagnostic (the client already holds a socket, so no HTTP status is left to read) and must not be dropped.

### 7.3 A shell is a tab: the session lifecycle is bound to the tab

A shell **is a tab in the editor area**, not a floating window. The tab id is `shell:<nodeId>`, so "one session per node per Desktop" follows from tab uniqueness: a second click (sidebar icon or workspace panel icon) only focuses the existing tab and never spawns a second PTY; closing the tab closes the session (socket closed, node reaps the child) instead of leaving a slot held until the 20-minute idle timeout.

`cwd` therefore applies to a **new** session only: an existing one is focused, not reopened — a running shell does not teleport, and killing it to honour a directory would throw away the scrollback and its children. A reconnect (lost transport, or the session restarted) still uses the same tab's `cwd`, because that is "the same session coming back".

Pinned by: `shellTabs.test.ts` (open / focus / reuse, tab close ends the session), `shellSurfaces.test.ts` (a tab, not a window), `shellStore.test.ts` (connect deadline, stale-connection isolation).

## 8. The ConPTY startup handshake: the terminal's answer cannot be outsourced to the client

This section is **measured**, not reasoned: the previous `Ready` was not honest, and its consequences look like "the node is dead".

### 8.1 Facts (measured 2026-12-08 on a Windows node)

- **A ConPTY child does not execute a single instruction until the terminal answers its opening `ESC[6n` (cursor-position query).** Evidence: the `pwsh.exe`/`cmd.exe` child existed with one thread and **0 ms** of CPU (an exact `GetProcessTimes` reading of zero, while this process itself read 31 ms — so the measurement is sound) and only `ntdll`/`kernel32`/`kernelbase` mapped; the 4 bytes of `ESC[6n` still arrived on the PTY. Writing `ESC[1;1R` back to the PTY made the child's CPU jump to 15.6 ms in the same instant, and it printed its banner and prompt at once.
- So "bytes came out of the PTY" is **not** evidence that "the shell started": those 4 bytes come from conhost, not from the shell.
- The consequence chain (field): the node sent `Ready` the moment `CreateProcess` returned; the `ESC[6n` was forwarded verbatim to the client; the `TerminalPane` instance that received it was destroyed and remounted by a `sessionKey` change (connecting→open), and the answer went with it; the shell froze. The node's own session snapshot read `bytes_in=66, bytes_out=4` — the user's `echo hi` reached the PTY in full and not one byte came back; the client showed an empty screen and "I typed, nothing happened".
- A cold first open after a restart hits this window most often: that is when mount/remount takes longest.
- **A residual that is not attributed yet (do not record it as solved)**: even with the query answered, this machine occasionally hands back a child that has not executed one tick after **30 s or more** (more likely with three sessions starting at once; measured at 0 ms of CPU for 30 s). It is unrelated to the handshake and the node cannot fix it from inside the process (candidate: a security product holding the new process). What the startup gate buys is that this turns from "a blank screen for 20 minutes" into "the real reason within 2 s" — not that it stops happening.

### 8.2 Decision

1. **The node answers the opening query itself, and no longer forwards it to the client.** Two reasons: whether a shell starts must not depend on who happens to hold the socket (several clients, a remount, a reconnect and a cold start are the same problem wearing different faces); and if both answered, the client's answer would land at the prompt as **ordinary input**, showing `ESC[1;1R` on screen. Filtering happens inside the **startup window only** (`pty::StartupFilter`) — an `ESC[6n` after the shell runs belongs to a full-screen program and must reach the terminal unchanged.
2. **Startup output is held by the node and delivered as the session's first data frame.** Otherwise the client gets an empty screen and needs the next keystroke before it can repaint. Holding it also covers the query being split across two reads: a tail that could still be the query's prefix must be kept back, neither forwarded nor dropped.
3. **`Ready` now means "the child is really executing".** Within the startup window the CPU reading must have been non-zero (`STARTUP_LIVENESS`, 2 s); otherwise kill → retry once (`SPAWN_ATTEMPTS`) → still failing means `shell_spawn_failed` with a real reason. A platform that cannot measure (`cpu_time() = None`, i.e. every Unix) is **not judged**: treating "cannot tell" as "did not start" would kill healthy shells.
4. The retry happens **inside the same session slot**: it takes no extra `MAX_SESSIONS_PER_NODE` place, and concurrent sessions start independently (own PTY, own filter, own held bytes) — one session's remount cannot affect another's startup.

**Alternatives rejected**: making "a client must answer" part of the client contract — that makes a shell's start depend on UI mount timing, which is exactly this failure; and "send a resize on attach to force a repaint" — a repaint is not a start, and a frozen child does not run because the window was resized.

### 8.3 Pinned by

`shell/pty.rs`: the filter's three cases (query / no query / split across reads), answered exactly once, later queries passed through, held-back bytes never lost.
`shell/startup_gate.rs`: a real shell starts and hands over its banner and prompt with **no client answering at all**; three sessions start concurrently and independently; an unrunnable program fails at once instead of retrying until the deadline.
`shell/limits.rs`: `STARTUP_LIVENESS × SPAWN_ATTEMPTS` must fall inside the client's 20 s connect deadline — otherwise the user sees the client's generic timeout instead of the real reason.

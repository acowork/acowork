# ADR-126: Shell Soft-Yield & Background Jobs — Sync / Async + Completion Wake

**Status**: Accepted (2026-12-03; revised same day: primary path = async + completion wake; Desktop Pending Jobs; ephemeral log; **`shell_await` removed**; shell-jobs folded under `{work_dir}/logs`)
**Date**: 2026-12-03
**Deciders**: Nicholas

**Related**: ADR-023, ADR-045, ADR-044, ADR-043 (`SessionState.background_shell_jobs`), ADR-119 (Deliverables; Pending Jobs renders above them), ADR-123 (Runtime `logs` includes `shell-jobs/`)

> Chinese doc is source of truth; this English counterpart updates in the same commit.

---

## 1. Summary

### 1.1 One line

**Two ways to get shell results: sync wait (`block_until_ms > 0`) or async (`= 0`) then completion-notice wake. Active polling is forbidden by default; mid-flight user-nudge may `file_read(output_path)`. The completion notice **is** the async tool result. No `shell_await` tool.**

### 1.2 Decisions

| # | Decision | Conclusion |
|---|---|---|
| D1 | Sync / async | One param: `> 0` blocks; `= 0` yields immediately with `job_id` / `output_path` / `pid` |
| D2 | Sync window expiry | Still running, not a launch error → **soft-yield to async**, MUST NOT kill |
| D3 | Hard-kill | Reuse `tool_timeout_ms` (default 600_000) as job lifetime ceiling |
| D4 | Capture | Process-level tee to runtime-managed `output_path` (mid-flight only) |
| D5 | PTY | Goal default PTY; Phase 1 may ship pipe + `pty=false` |
| D6 | Tools | Shell family only (`shell` / `bash` / `powershell`); **no** wait/query tool — **`shell_await` removed** |
| D7 | Query | Completion notice (summary) **is** the async result; active query only under harsh mid-flight conditions (e.g. user nudge) via `file_read`. MUST NOT `file_read` the log after the notice |
| D8 | LLM notice | On end, inject into conversation (history + JSONL). **Busy**: inject at next iteration. **Idle**: inject and **wake a new turn**. Both cases notify — idle-only is not enough |
| D9 | Stop | Cancel in-flight sync toolcall → kill that process group (ForegroundKillGuard). **Stop turn MUST NOT** kill already soft-yielded background jobs (completion notice finishes them). Session teardown / hard-kill → `cancel_session`. No `shell_stop` |
| D10 | Self-help cmds | Descriptions forbid `timeout N` wrappers and stdout redirect for persistence |
| D11 | Desktop UI | `SessionState.background_shell_jobs`; turn-end Pending Jobs (terminal icon + count) **above** Deliverables — not above the composer |
| D12 | Scope | Shell family only |
| D13 | Log lifecycle | Runtime `{work_dir}/logs/shell-jobs/{session}/{job}.log` is **mid-flight ephemeral** (folded into ADR-123 Runtime `logs`): no file on sync complete; create only on soft-yield/async. MUST delete after notice inject; session cancel/teardown MUST `remove_dir_all(.../shell-jobs/{session}/)`. Orphans are swept by the cache card's Runtime-logs TTL. Log MUST NOT become a durable toolresult |

### 1.3 Invariants

1. Soft-yield MUST NOT kill on foreground window expiry.
2. Async jobs MUST have stable `job_id` + runtime `output_path` (readable mid-flight only).
3. Completion notice is the async result path; polling is the exception; notice summary is the result.
4. Idle + unconsumed completion → MUST wake the model.
5. `background_shell_jobs` matches actually running jobs.
6. Runtime shell-jobs logs MUST NOT remain after notice consumption / session teardown.

---

## 2. Supersedes

- First draft of this ADR that centered short `shell_await` polling slices.
- Later draft that kept a de-emphasized `shell_await` — the tool is gone from the registry, `BUILTIN_TOOLS`, and the protected-tools list.
- First draft “no Desktop MQTT side channel” — UI list rides retained `SessionState` instead.

---

## 3. Semantics (short)

- `block_until_ms > 0`: block until exit or window → soft-yield.
- `= 0`: immediate soft-yield.
- Completion rows into conversation (no post-notice `file_read` guidance); idle wake required; delete ephemeral log on notice consume.
- Desktop: Pending Jobs then Deliverables at turn end.
- No `shell_await` tool.

## 4. Defaults

| Key | Default | Meaning |
|---|---|---|
| `block_until_ms` | 30_000 | Sync window; 0 = async |
| `tool_timeout_ms` | 600_000 | Hard-kill |
| Output watermark | 64 MiB | Body + on-disk |

## 5. Falsifiability

1. Yield keeps process alive; job appears in `background_shell_jobs`.
2. On end, job leaves the list; idle session wakes with completion row.
3. Turn end order: Pending Jobs → Deliverables.
4. Short sync commands never enter the background list.
5. Watermark caps file and memory body.
6. After `take_completions`, the corresponding `.log` is gone; after `cancel_session`, `{work_dir}/logs/shell-jobs/{session}/` is gone; Settings "Runtime logs" includes that tree.
7. LLM tool list / `BUILTIN_TOOLS` / protected names do not include `shell_await`.

## 6. Settled open questions

1. Sync expiry → async, no kill.
2. Query: completion notice primary; mid-flight nudge `file_read` only; no await tool.
3. UI: turn-end Pending Jobs → Deliverables.
4. Hard-kill stays 10 min (tune in a later ADR if needed).
5. PTY phased: pipe first, then PTY.
6. Log purpose: ephemeral mid-flight only; notice is the result; wipe on session close; folded into Runtime logs cache.
7. `shell_await`: removed (sleep via short shell; status via notice / `file_read`).

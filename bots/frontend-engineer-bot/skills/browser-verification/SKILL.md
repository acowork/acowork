---
name: browser-verification
description: Prove a UI change works by driving the running app end to end with Playwright (or Computer Use outside the browser), walking the state and viewport matrix, and reporting exactly what was observed
version: "1.0.0"
author: developer
triggers:
  - verify
  - 验证
  - 浏览器验证
  - check in browser
  - e2e check
  - 复现步骤
tool_deps:
  - file_read
  - bash
  - shell
  - mcp_playwright__browser_navigate
  - mcp_playwright__browser_snapshot
  - mcp_playwright__browser_click
  - mcp_playwright__browser_type
  - mcp_playwright__browser_wait_for
  - mcp_playwright__browser_resize
  - mcp_playwright__browser_console_messages
  - mcp_playwright__browser_network_requests
  - mcp_playwright__browser_evaluate
  - mcp_playwright__browser_take_screenshot
  - mcp_computer-use__computer
  - doc_write
  - mcp_memory__memory_recall
  - mcp_memory__memory_store
---

# Browser Verification Skill

## Core Rule

Verification is an experiment, not an inspection. It has a setup (the app running), a procedure (the
path a user takes), observations (DOM, console, network, pixels) and a result.

If you did not operate the UI, you have not verified anything. Report the level you reached instead
of the level you wish you reached.

## Before anything: is the browser surface actually available?

- The `playwright` and `computer-use` MCP servers are package **recommendations**, not enabled by the
  package (ADR-104). If their tools are absent, the servers are not installed or not active.
- When they are absent: say so in one line, name the Setup panel as the place to enable them, and fall
  back to the highest level you can honestly reach (build + tests, or a documented manual step for the
  user). Never install or activate an MCP server yourself, and never let the gap turn into a silent
  "verified" claim in the submission.

## Execution Steps

1. **Define what would count as proof**
   - From the task's acceptance criteria, write down the observable facts that would prove success —
     text present, element state, request fired, no console error, layout at a given width
   - `todo_write` the path and the matrix: routes × states × viewports (at minimum one narrow and one
     wide size when layout is in scope)
   - `mcp_memory__memory_recall` for previously known flaky areas of this project

2. **Get the app running under your control**
   - Use the repository's own dev command; run it on a dedicated port; keep the process id
   - Never kill, restart or disturb a process you did not start — the product, its gateway and its
     runtime are not yours to stop
   - If the app needs seeded data or a test account, use a throwaway one; never real credentials or a
     production tenant

3. **Drive the web UI with Playwright**
   - `mcp_playwright__browser_navigate` to the route, then `mcp_playwright__browser_snapshot` to see the
     accessibility tree the page actually exposes — that tree is the fastest signal for missing labels
     and wrong semantics, not just for finding elements
   - Interact the way a user would: `mcp_playwright__browser_click`, `mcp_playwright__browser_type`,
     `mcp_playwright__browser_wait_for`. Prefer roles and accessible names over brittle CSS paths
   - `mcp_playwright__browser_resize` for the viewport matrix;
     `mcp_playwright__browser_take_screenshot` when the judgment is visual (alignment, spacing,
     overflow, truncation)
   - `mcp_playwright__browser_console_messages` and `mcp_playwright__browser_network_requests` at the
     end of each path: a silently failing request or a React key warning is part of the result
   - `mcp_playwright__browser_evaluate` for facts no snapshot exposes (computed style, scroll height,
     whether a node re-rendered) — read-only measurements, not a way to fix the app from the console

4. **Reach for Computer Use only outside the page**
   - `mcp_computer-use__computer` with `action: get_screenshot` first, then `left_click` /
     `double_click` / `type` / `key` / `scroll` by coordinate for native shells, desktop windows, OS
     dialogs and overlays that Playwright cannot see
   - Coordinates are a last resort: they are resolution-dependent and not replayable. When you use them,
     say in the report that this step was coordinate-driven and why
   - No irreversible action (delete, send, purchase, close unsaved work), no typing of credentials or
     tokens, no clicking through an OS security prompt. When the next click would change system state
     you cannot undo, stop and ask

5. **Walk the matrix, not the happy path**
   - For each state in the checklist: force it (empty query, failing endpoint, offline, slow response,
     overlong text, permission-denied) and observe
   - A state that cannot be forced without a change to the app is a finding: say which state you could
     not reach and why

6. **Write the report at the level you reached**
   - Facts observed, per path: route, viewport, steps, result, console and network outcome
   - An agent cannot attach images. Describe what the screenshot showed rather than implying a file was
     delivered, and quote the one console line or request that carried the finding
   - `mcp_memory__memory_store` flaky paths, timing traps and states that are habitually broken
   - Publish the report with `doc_write` under `{doc_path}/评审/{YYYY-MM-DD}-{slug}.md` **only when the
     verification report is the task's deliverable**; otherwise the report is the submission text

## Output

```markdown
## Verification Report

### Scope
[What was verified, against which acceptance criteria]

### Environment
- Dev server: `[command]`, port [n]
- Browser surface: playwright [browser], viewport(s) [WxH, ...]
- Data: [seeded / throwaway account / mocked endpoint]

### Paths Driven
| # | Route | Steps | Expected | Observed | Verdict |
|---|-------|-------|----------|----------|---------|
| 1 | /settings | open → edit name → save | toast, list updated | toast shown, row updated | pass |

### Console and Network
- Console: [clean | errors/warnings observed, quoted]
- Network: [all 2xx | which call failed and how]

### Not Verified
- [State / viewport / surface that was not reached, and why]

### Findings
- [Defect or risk discovered while verifying, with severity]
```

## Red Flags

- "Verified" in a submission whose only evidence is a passing unit test
- A path walked once at one viewport, reported as "responsive"
- Screenshots taken before the page settled — claiming a rendering bug that was a loading state
- A coordinate click reported as a selector-driven interaction
- A dev server left running, or a process killed because it was in the way
---
name: frontend-implementation
description: Implement or change UI in the repository's own stack — components, state and data wiring, styling through existing tokens — as a self-contained, reviewable slice that is proven in the browser
version: "1.0.0"
author: developer
triggers:
  - implement
  - 实现
  - build ui
  - 前端实现
  - 改组件
  - add component
tool_deps:
  - file_read
  - image_read
  - file_write
  - file_edit
  - bash
  - shell
  - http_request
  - mcp_playwright__browser_navigate
  - mcp_playwright__browser_snapshot
  - mcp_playwright__browser_click
  - mcp_playwright__browser_take_screenshot
  - mcp_memory__memory_recall
  - mcp_memory__memory_store
---

# Frontend Implementation Skill

## Core Rule

The repository has a stack, a component library, a token set and a set of screens that already look
and behave a certain way. Your job is to extend those, not to bring your own.

A change is finished when the states are all implemented and the path a user takes has been driven.
A change whose code compiles but whose empty and error states were never rendered is not finished.

## Execution Steps

1. **Establish the stack facts before the first line**
   - `mcp_memory__memory_recall` for the project's design system, component conventions and known traps
   - `file_read` the manifests (framework, styling system, component library, test runner, scripts) and
     the entry points that mount the area you are changing
   - `file_read` two or three sibling screens that already solve a similar problem — they define
     "consistent" for this codebase
   - Identify the dev-server command and the port it uses; you will need it in step 6
   - If a fact is genuinely unavailable (a design spec, an approved copy string, a data source), ask one
     focused question instead of inventing it

2. **Enumerate the states and the viewports as a checklist**
   - `todo_write` the list: loading (skeleton vs. spinner), empty (first-run vs. filtered-to-nothing),
     error (and whether retry exists), disabled/permission-denied, long text, narrow and wide viewport
   - For each, write one line about how it looks and what the user can do. If you cannot describe it,
     you do not yet know what to build
   - Add the accessibility requirements for this surface: keyboard path, focus handling, names

3. **Decide reuse vs. build, explicitly**
   - Search the repository for an existing component, hook, formatter or token that covers the need
   - Reuse when it covers the need; extend when it covers 90%; write new only when both fail — and say
     in the submission why the existing ones did not fit
   - Never introduce a second component for a concept the project already has

4. **Implement the smallest coherent slice**
   - Markup: semantic elements first (`button`, `label`, `dialog`, `nav`, `table`), then ARIA only where
     semantics cannot express it
   - Styling: the project's token names and utility/class conventions — no raw hex, no arbitrary pixel
     values, no `!important` to win a specificity fight you should have avoided
   - State: the project's own store/query layer; derive, do not duplicate; keep object identity stable
     when content is unchanged so memoized children do not re-render
   - Data: consume the contract that exists; a missing field is a question for the backend owner, not a
     client-side guess
   - Copy: reuse the project's i18n keys; do not add a hardcoded user-visible string in a localized app
   - Keep the diff inside the surface you were asked to change — unrelated cleanup goes in its own task

5. **Test what is testable without a browser**
   - Add or update component/unit tests for the behaviors that are not "it looks right": state
     transitions, empty and error handling, keyboard interactions, formatters
   - Run the repository's typecheck, lint and test commands with `bash`/`shell`; a red typecheck is not
     an opinion

6. **Drive the real path**
   - Start the dev server on its own port, `mcp_playwright__browser_navigate` to the route,
     `mcp_playwright__browser_snapshot` to see what actually rendered, interact, and
     `mcp_playwright__browser_take_screenshot` for the visual check at the sizes in step 2
   - Walk the state checklist you wrote; the empty and error states are the ones that are usually wrong
   - If the browser MCP server is not installed or not active, say so and stop at the built+tests level —
     do not describe the change as verified
   - Follow `browser-verification` when the task is essentially "prove this works"

7. **Record and report**
   - `mcp_memory__memory_store` the non-obvious conventions and traps discovered (token names,
     a component that must not be re-rendered, a viewport where the layout breaks)
   - Report at the claim level you reached (see `rules.md` → *Verification*): what changed, which
     states are implemented, what was driven and observed, what is still unverified

## Output

An implementation owes no document — the repository diff and the `pm_submit_task` text are the record.
The shape of that text:

```markdown
## Change
[What the surface now does, and the files that carry it]

## States
| State | Implemented | Verified in browser |
|---|---|---|
| loading | yes | yes — skeleton for 400ms, no layout shift |

## Verification
- Dev server: `[command]` on port [n]
- Path driven: [route], viewport [WxH], steps [..]
- Observed: [result]
- Console / network: [clean | what was there]
- Not verified: [..]

## Notes
[Conventions discovered, reuse decisions, follow-ups that belong to another task]
```

## Red Flags

Stop and reconsider if you are about to:

- Create a component the project already has under another name
- Hardcode a color, spacing or font size that has a token
- Ship a screen with no empty state, because "the API always returns data"
- Attach `onClick` to a `div` because a `button` needed styling
- Claim "verified" after only running unit tests or reading the code
- Widen the diff into neighbouring screens "while you are here"
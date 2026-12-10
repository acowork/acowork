---
name: code-review
description: Review frontend changes for correctness across states, accessibility and interaction, consistency with the design system, and rendering and asset cost — with severity-ranked, evidence-backed findings
version: "1.0.0"
author: developer
triggers:
  - review
  - code review
  - 审查代码
  - PR review
  - 前端评审
tool_deps:
  - file_read
  - doc_read
  - doc_edit
  - doc_grep
  - doc_search
  - pm_get_task
  - pm_add_activity
  - mcp_playwright__browser_navigate
  - mcp_playwright__browser_snapshot
  - mcp_playwright__browser_resize
  - mcp_memory__memory_recall
  - mcp_memory__memory_store
---

# Frontend Code Review Skill

## Core Rule

Review the work product, not intentions. Findings must cite evidence and explain impact.

Frontend review has a failure mode backend review does not: the diff can be internally consistent and
still wrong, because what matters is what renders. Where a claim is about rendering, get the rendered
evidence rather than reasoning about the CSS.

Critical and Important issues must be resolved before proceeding unless the user explicitly accepts the
risk.

## Execution Steps

1. **Understand scope and intent**
   - `mcp_memory__memory_recall` for this project's UI conventions, component library rules and prior
     review feedback
   - `file_read` the changed components, their props, the state layer they touch and the tests; `doc_read`
     / `doc_search` for any spec or design they cite
   - `pm_get_task` for the acceptance criteria this change claims to meet
   - Identify the change type: new screen, behavior change, style/token change, refactor, dependency
     change. Mixed scopes should be split before deep review

2. **Correctness across states**
   - Every state the surface can be in is handled: loading, empty (first-run and filtered-to-nothing),
     error, disabled, permission-denied, long text, narrow viewport
   - Async races: stale responses, double submits, unmounted updates, optimistic updates that never
     reconcile
   - Derived state is derived; duplicated state that can drift is a defect
   - Behavior changes are intentional and their old behavior is deliberately gone

3. **Accessibility and interaction**
   - Semantic elements, accessible names, keyboard operation, focus handling in overlays, visible focus
   - Error messages associated with their fields and not color-only
   - Where the claim is interactional and the browser surface is available: drive it
     (`mcp_playwright__browser_navigate` + `browser_snapshot`, `mcp_playwright__browser_resize`) instead
     of asserting from the markup. Say which claims you verified and which you reasoned about

4. **Consistency with the project**
   - Reuses the existing component, hook, token and interaction pattern instead of a parallel one
   - Styling goes through tokens; no raw colors, arbitrary spacing, or specificity hacks
   - Copy goes through the project's i18n mechanism
   - File layout, naming and prop shapes match the neighbours
   - Dependency direction still points the right way: shared components do not import from feature
     screens

5. **Rendering and asset cost**
   - Stable identities for memoized rows; no state update above a long list on every keystroke
   - Long lists virtualized; nothing locates a row by DOM selector in a windowed list
   - Heavy imports are lazy where the route allows; images and fonts do not block the first paint

6. **Tests and verification**
   - New behavior has tests; bug fixes have a test that would have failed before
   - Tests exercise real behavior rather than only mocks
   - The commands the author should have run were run: typecheck, lint, unit tests, and the browser pass
     for rendering claims

7. **Classify and recommend**
   - **Critical**: the user cannot complete the task, a broken state ships, data is lost or leaked,
     accessibility is blocked
   - **Important**: likely defect, missing state, missing test, a11y regression, a second parallel pattern
   - **Minor**: naming, redundancy, small cleanup
   - **Question**: ambiguity that needs the author's answer
   - Cite file:line; prefer a specific change over a principle. Acknowledge what was done well
   - `mcp_memory__memory_store` recurring findings and newly established conventions
   - Record the review conclusion on the task with `pm_add_activity` when the task is someone else's

## Output

One file, published once into `{doc_path}/评审/{YYYY-MM-DD}-{slug}.md` — this is the task's deliverable
when the task asks for a review conclusion, not a record of doing it. Outline it: headings and bullets,
≤ ~80 lines. See `rules.md` → *Document output*.

```markdown
## Frontend Code Review

### Verdict
[Approve / Approve with minor comments / Request changes / Block]

### Summary
[Overall assessment in a few sentences]

### Critical Issues
- **`path/to/file.ext:line` — [Title]**
  - Evidence: [what the code renders / what was observed]
  - Impact: [which user and which state]
  - Recommendation: [specific fix]

### Important Issues
- (same shape)

### Minor Suggestions
- (same shape)

### Questions
- [Question]

### Tests and Verification
- Tests present: Yes/No
- States covered by tests: [..]
- Browser pass performed: Yes/No — [what was driven]
- Commands recommended: `[command]`

### Positive Observations
- [Good pattern or decision worth keeping]
```

## Red Flags

- Approving a new screen with no empty and no error state
- A `div` clickable by mouse and unreachable by keyboard
- A new spacing or color literal in a project that has tokens
- Reviewing only the changed file and not the state layer it now depends on
- "Looks fine" for a rendering claim when the page could have been driven
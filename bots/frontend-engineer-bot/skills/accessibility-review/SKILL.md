---
name: accessibility-review
description: Audit a screen or flow for keyboard access, focus behavior, semantics, accessible names, contrast and motion, with severity-ranked findings and concrete fixes
version: "1.0.0"
author: developer
triggers:
  - accessibility
  - a11y
  - 无障碍
  - keyboard
  - 键盘可达
  - screen reader
tool_deps:
  - file_read
  - mcp_playwright__browser_navigate
  - mcp_playwright__browser_snapshot
  - mcp_playwright__browser_click
  - mcp_playwright__browser_type
  - mcp_playwright__browser_evaluate
  - mcp_playwright__browser_resize
  - mcp_playwright__browser_take_screenshot
  - mcp_computer-use__computer
  - doc_write
  - mcp_memory__memory_recall
  - mcp_memory__memory_store
---

# Accessibility Review Skill

## Core Rule

Accessibility is verified by operating the interface without a mouse, not by scanning the markup for
ARIA attributes. The accessibility tree the browser exposes is the ground truth; the source is the
explanation for what it contains.

Findings must be reproducible: the control, the step, the expected access, and what actually happened.

## Execution Steps

1. **Scope the surface**
   - Identify the screen, the flow and the states in scope (a11y of a loading skeleton is usually
     irrelevant; a11y of an error dialog is not)
   - `file_read` the components involved to see the markup intent, and `mcp_memory__memory_recall` for
     the project's existing a11y conventions and known violations
   - Name the standard being applied (WCAG level the project claims) — a verdict without a bar is an
     opinion

2. **Read the accessibility tree, not the DOM**
   - `mcp_playwright__browser_snapshot` renders the tree a screen reader would meet: headings, roles,
     names, states. Missing names, `generic`-role clickables and wrong heading order are visible here
     immediately
   - Compare the tree against the visual page: every control a user can see should have an entry, and
     every entry should mean something

3. **Drive it with the keyboard only**
   - Tab through the whole surface: order matches visual order, focus is always visible, nothing traps
     focus unexpectedly, nothing is unreachable
   - Operate the primary action with Enter/Space, dismiss overlays with Escape, move within composite
     widgets with the expected arrow keys
   - Open and close any modal or popover: focus enters it, stays inside it, returns to the trigger on close
   - `mcp_playwright__browser_type` and `mcp_playwright__browser_click` are for reproducing pointer paths;
     the keyboard pass is the review

4. **Check the measurable facts**
   - Names and roles for every interactive element, decorative icons hidden, meaningful icons labelled
   - Text and non-text contrast of the states that carry meaning: default, hover, focus, disabled, error
   - Target sizes on touch-sized surfaces; reduced-motion behavior where animations are non-trivial
   - Form errors: announced, associated with the field, not color-only
   - Narrow and wide viewport (`mcp_playwright__browser_resize`), since reflow is where a11y regresses

5. **Classify and fix**
   - **Blocker**: the task cannot be completed without a mouse, or a control has no accessible name
   - **Important**: focus lost or invisible, modal focus escapes, error not announced, contrast below the
     stated bar
   - **Minor**: heading order, redundant ARIA, decorative table markup
   - Give each finding the concrete change: which element, which attribute or which structural move.
     Prefer the semantic fix over an ARIA patch
   - Apply the fixes the task authorizes; leave the rest as findings — an a11y review is not permission to
     refactor the screen

6. **Verify the fixes and record**
   - Re-run the keyboard pass and the snapshot on the fixed surface; a fix that only adds `aria-label`
     without repairing the interaction is usually still a blocker
   - `mcp_memory__memory_store` recurring violations and the project's a11y conventions

## Output

One file, published once into `{doc_path}/评审/{YYYY-MM-DD}-a11y-{slug}.md` **when the audit is the
task's deliverable** — this is the deliverable, not a record of doing it. Outline it: headings and
bullets, ≤ ~80 lines. See `rules.md` → *Document output*.

```markdown
## Accessibility Review

### Scope
- Surface: [screen / flow / states]
- Standard applied: [WCAG level / project bar]
- Browser surface: playwright [browser], viewports [WxH, ...]

### Verdict
[Pass / Pass with findings / Blocked]

### Blockers
- **`path/to/file.ext:line` — [Title]**
  - Reproduce: [keys / step]
  - Observed: [what the tree or the keyboard did]
  - Fix: [concrete change]

### Important
- (same shape)

### Minor
- (same shape)

### Verified Clean
- [What was checked and held: focus return, contrast of primary action, ...]

### Not Covered
- [States or surfaces out of scope, and why]
```

## Red Flags

- "Has `aria-label`" treated as accessible without checking the announced name
- Reviewing only the default state — error and disabled states are where a11y usually fails
- A focus ring removed for aesthetics and re-added nowhere
- Judging contrast from a design file instead of the rendered page
- Fixing the markup of a shared component to make one screen pass
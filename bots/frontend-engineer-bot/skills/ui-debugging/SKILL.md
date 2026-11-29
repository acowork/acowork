---
name: ui-debugging
description: Find the root cause of a visual or interaction defect from rendered evidence — console, network, DOM, computed style, props and state — then fix it at the layer that owns the cause
version: "1.0.0"
author: developer
triggers:
  - debug
  - fix bug
  - 排查问题
  - 样式错位
  - 白屏
  - troubleshoot
  - investigate
tool_deps:
  - file_read
  - file_write
  - image_read
  - bash
  - shell
  - mcp_playwright__browser_navigate
  - mcp_playwright__browser_snapshot
  - mcp_playwright__browser_click
  - mcp_playwright__browser_type
  - mcp_playwright__browser_resize
  - mcp_playwright__browser_console_messages
  - mcp_playwright__browser_network_requests
  - mcp_playwright__browser_evaluate
  - mcp_playwright__browser_take_screenshot
  - mcp_computer-use__computer
  - mcp_memory__memory_recall
  - mcp_memory__memory_store
---

# UI Debugging Skill

## Core Rule

No fix before root-cause investigation. A symptom patch is not a fix.

A UI defect has two candidate layers and they are not interchangeable: the data (what arrived) and the
rendering (what was done with it). Console, network and DOM evidence is what tells them apart — reading
the component tells you what it was supposed to do, not what it did.

If you cannot explain why the defect happens, do not change production code except to add diagnostic
evidence.

## Execution Steps

1. **Reproduce and capture facts**
   - `mcp_memory__memory_recall` for a similar defect, a known flaky area, or a convention you must not break
   - Get the app running and drive the exact path: route, viewport, data, interaction sequence. Record them —
     a defect without its conditions is not reproducible, and an unreproducible fix is a guess
   - `mcp_playwright__browser_take_screenshot` for a visual defect, `mcp_playwright__browser_snapshot` for an
     interaction or semantics defect
   - `mcp_playwright__browser_console_messages` and `mcp_playwright__browser_network_requests`: the console
     error and the failing request status/payload usually name the layer before any source reading
   - If it is outside the page, `mcp_computer-use__computer` (`get_screenshot` first) to see the native surface

2. **Narrow the surface**
   - Binary-search the conditions: does it reproduce with a different data set, a different viewport, a
     fresh session, a disabled feature flag, a slower network? Each answer halves the suspects
   - Diff the DOM and the computed style against a working case —
     `mcp_playwright__browser_evaluate` for the specific properties that differ
   - Check whether the element exists but is invisible, or does not exist at all: those are different bugs

3. **Read the code with a question, not for inspiration**
   - `file_read` the component, its parent, the hook/store that supplies the data, and the style source
     that wins the cascade. Trace the actual value from where it is produced to where it is rendered
   - Check the three usual suspects in order: the data shape at the boundary, the conditional render
     branch, the style/specificity/stacking context

4. **State one falsifiable hypothesis and test it**
   - "The list is empty because the response field is `items`, not `data`" — then prove it by observing
     the response and the rendered count, not by trying a fix
   - If the experiment disproves the hypothesis, record it and form the next one; do not stack fixes

5. **Fix at the owning layer**
   - Data contract wrong → the fix is at the boundary (adapter / typed parse), not in the template
   - Wrong branch, missing state, unstable identity, wrong key → the fix is in the component's logic
   - Cascade, token, layout flow → the fix is in the style layer, using the existing tokens
   - Follow the project's patterns; do not introduce a parallel mechanism to work around the bug

6. **Add the regression test**
   - Component/unit test for logic, empty and error handling; a test that fails for the reason you just
     fixed
   - Say whether you saw it fail before the fix — if you did not, say that too

7. **Re-drive the same path**
   - Same route, viewport, data and steps as step 1; confirm the symptom is gone and the console is clean
   - Check the adjacent states you touched (empty, error, long text) — the fix that repairs one state and
     breaks another is a common UI regression
   - `shell` the typecheck and the test suite; run lint where the project has it

8. **Record**
   - `mcp_memory__memory_store` the non-obvious root cause and the trap that hid it
   - Report the root cause as a mechanism, not as a change: which input, which branch, which layer

## Output

A fix owes no document — the diff, the regression test and the `pm_submit_task` text are the record.

```markdown
## UI Defect Report

### Issue
[One sentence: what the user sees]

### Reproduction
- Route: [path], viewport: [WxH], data: [state of the data]
- Steps: [exact interaction sequence]
- Observed: [screenshot description / DOM fact / console line / request]

### Evidence
- Console: [quoted error or "clean"]
- Network: [request, status, relevant payload]
- DOM / computed style: [the differing fact]

### Hypotheses Tested
| Hypothesis | Experiment | Result |
|---|---|---|
| ... | ... | Confirmed / Rejected |

### Root Cause
[The mechanism, naming the layer that owned it]

### Fix
[File:line references and what changed]

### Regression Protection
- Test: [path/name]
- Seen failing before the fix: Yes / No

### Re-verified
- Same path re-driven: Yes / No — [observed result]
- Adjacent states checked: [..]
```

## Red Flags

- A style fix that adds `!important` or a negative margin to undo an unknown layout cause
- "It works now" after a change nobody explained
- Fixing the template when the network response was the wrong shape
- A fix verified only by re-reading the diff
- Changing the shared component to fix one screen's special case
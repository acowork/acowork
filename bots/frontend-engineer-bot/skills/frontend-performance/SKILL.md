---
name: frontend-performance
description: Measure and reduce UI cost — render and re-render work, list virtualization, bundle and asset weight, blocking work on the interaction path — with numbers before and after
version: "1.0.0"
author: developer
triggers:
  - performance
  - 性能
  - 卡顿
  - jank
  - 慢
  - bundle size
  - re-render
tool_deps:
  - file_read
  - file_write
  - bash
  - shell
  - mcp_playwright__browser_navigate
  - mcp_playwright__browser_click
  - mcp_playwright__browser_type
  - mcp_playwright__browser_evaluate
  - mcp_playwright__browser_network_requests
  - mcp_playwright__browser_take_screenshot
  - doc_write
  - mcp_memory__memory_recall
  - mcp_memory__memory_store
---

# Frontend Performance Skill

## Core Rule

Measure first. A performance change without a number before and a number after is a preference, and
the most expensive UI rewrites are the ones no measurement asked for.

Optimize the path the user is on. A fast first paint that janks on every keystroke has fixed the wrong
half.

## Execution Steps

1. **Define the symptom in user terms and in numbers**
   - "Typing in the search box drops frames", "opening a 500-row list takes ~1.2s", "the bundle ships
     a 900KB chart library for one sparkline"
   - Pick the metric that matches: time to interactive, interaction latency, render count per
     interaction, list DOM node count, bundle bytes, image bytes
   - `mcp_memory__memory_recall` for known hot paths and past optimizations that were reverted, so you
     do not re-litigate them

2. **Establish the baseline on the running app**
   - Drive the path with `mcp_playwright__browser_navigate` + `mcp_playwright__browser_click` /
     `mcp_playwright__browser_type`, and record the timing with
     `mcp_playwright__browser_evaluate` (e.g. performance marks, long task entries, DOM node counts)
   - `mcp_playwright__browser_network_requests` for payload weight and request count
   - Read the code only after the profile says where to look: `file_read` the component and the state
     layer on the hot path

3. **Find the actual cost, ranked**
   - Re-render storms: state updates above the list, unstable object identities, inline callbacks
     defeating memoization, context values recreated every render
   - Unbounded DOM: long lists rendered in full, tables with no windowing, hidden-but-mounted panels
   - Data work on the interaction path: sorting/filtering a large array per keystroke without debounce,
     parsing on every render
   - Asset weight: eager imports of heavy libraries, unoptimized images, fonts blocking the first paint,
     duplicated dependencies

4. **Fix the dominant cost only**
   - Keep object identity stable when content is unchanged; memoize what the profile named, not
     everything
   - Prefer structural fixes (move state down, virtualize, split the route) over scattergun `useMemo`
   - Keep the fix inside the existing architecture: no second data layer, no ad-hoc global cache

5. **Prove it with the same measurement**
   - Re-run step 2 exactly: same path, same data, same viewport. Report before → after per metric
   - Check that nothing else regressed (the interaction still works, the empty state still renders)
   - `shell` the typecheck and tests

6. **Record**
   - `mcp_memory__memory_store` the hot path and the number, so a later change that reintroduces it is
     visible

## Output

One file, published once into `{doc_path}/评审/{YYYY-MM-DD}-perf-{slug}.md` **when the report is the
task's deliverable**; otherwise the report is the `pm_submit_task` text. Outline: headings and bullets,
≤ ~80 lines. See `rules.md` → *Document output*.

```markdown
## Frontend Performance Report

### Symptom
[User-visible complaint, and where it happens]

### Measurement Setup
- Path: [route + interaction], data volume: [n rows], viewport: [WxH]
- Tool: [Playwright + performance marks / network log / bundle report]

### Baseline
| Metric | Before |
|---|---|
| ... | ... |

### Causes (ranked)
1. [Mechanism, file:line]

### Changes
- [What changed and why it addresses the dominant cost]

### Result
| Metric | Before | After |
|---|---|---|
| ... | ... | ... |

### Not Addressed
- [Costs observed but deliberately left, with the reason]

### Regression Risk
- [Behavior surface touched, what to watch]
```

## Red Flags

- Memoizing every component because "re-renders are bad"
- An optimization with no baseline number
- Virtualizing a 40-row list (a new failure mode for no gain)
- A bundle win that ships a different behavior
- Optimizing a path no user complaint or metric pointed at
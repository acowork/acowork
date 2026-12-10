---
name: roadmap-prioritization
description: Prioritize roadmap items using evidence, impact, effort, confidence, risk, dependencies, strategic alignment, and opportunity cost
version: "1.1.0"
author: developer
triggers:
  - roadmap
  - prioritization
  - prioritize
  - 路线图
  - 优先级
tool_deps:
  - doc_read
  - doc_edit
  - doc_grep
  - doc_search
  - doc_write
  - mcp_memory__memory_store
  - mcp_memory__memory_recall
---

# Roadmap Prioritization Skill

## Core Rule

Prioritization is a trade-off decision. Every item selected means something else is delayed or rejected.

Do not prioritize by stakeholder volume alone; use evidence, impact, effort, confidence, risk, and strategic fit.

## Execution Steps

1. **Load candidate context**
   - Use `mcp_memory__memory_recall` to retrieve strategy, roadmap decisions, metrics, user insights, stakeholder preferences, and prior trade-offs
   - Use `doc_read` and `doc_search` to inspect backlog, PRDs, research, analytics, support feedback, risk register, and dependency plans
   - Normalize candidate items so each has user, problem, expected outcome, and effort estimate

2. **Select prioritization model**
   - Use RICE, ICE, MoSCoW, Cost of Delay, Kano, or custom weighted scoring
   - Explain why the model fits the decision context
   - Define scoring scale before scoring

3. **Score and compare**
   - Score reach, impact, confidence, effort, strategic alignment, urgency, risk, dependency, and reversibility as applicable
   - Identify items with low confidence that require discovery before roadmap commitment
   - Identify dependencies and sequencing constraints

4. **Recommend roadmap**
   - Present recommended Now / Next / Later grouping
   - Explain trade-offs and opportunity cost
   - Surface items explicitly rejected or deferred
   - Define validation milestones and decision gates

5. **Persist decisions**
   - Publish with `doc_write` into `{doc_path}/{area}/` (see `project-participation`).
   - Use `mcp_memory__memory_store` to persist prioritization rationale, decisions, rejected alternatives, and review date

## Output

This is the shape of the `pm_submit_task` text, not a document: a task like this owes no file,
and the submission text plus the diff are the record (`project-participation` has the contract).

```markdown
# Roadmap Prioritization: [Time Horizon]

## Prioritization Model
[Model and scoring rules]

## Candidate Scores
| Item | User/Problem | Reach | Impact | Confidence | Effort | Risk | Score | Notes |
|------|--------------|-------|--------|------------|--------|------|-------|-------|
| ... | ... | ... | ... | ... | ... | ... | ... | ... |

## Recommended Roadmap
### Now
- [Item and rationale]
### Next
- [Item and rationale]
### Later
- [Item and rationale]

## Deferred / Rejected
| Item | Reason | Revisit Trigger |
|------|--------|-----------------|
| ... | ... | ... |

## Dependencies and Decision Gates
| Item | Dependency/Gate | Owner | Date |
|------|-----------------|-------|------|
| ... | ... | ... | ... |
```

## Red Flags

Stop and revise if you see:

- No scoring criteria
- Roadmap driven only by loudest stakeholder
- High-effort item with low confidence committed without discovery
- No explicit deferred items
- Dependencies ignored in ordering
- No revisit trigger for deferred decisions

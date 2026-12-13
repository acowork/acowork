---
name: workflow-authoring
description: Build and run a workflow through the workflow service — templates, canvas, edges, membership, the human start gate, and following a run to its tasks
version: "1.0.0"
author: developer
triggers:
  - workflow
  - 工作流
  - 搭图
  - build a graph
  - canvas
  - schedule a pipeline
  - run a workflow
tool_deps:
  - workflow_list
  - workflow_get
  - workflow_update
  - workflow_list_templates
  - workflow_get_template
  - workflow_create_template
  - workflow_add_member
  - workflow_get_definition
  - workflow_add_node
  - workflow_add_edge
  - workflow_run
  - workflow_list_runs
  - workflow_get_run
  - pm_get_task
---

# Workflow Authoring Skill

## Core Rule

A workflow is a **graph that replays**: every run materialises one task per node
and one dependency per edge, then the run snapshots the definition — later canvas
edits never touch a run already in flight. Use it for repeatable or scheduled
pipelines; use a project (task-dispatch skill) for a one-off plan you drive
yourself. The two containers are mutually exclusive: a task belongs to one,
never both.

Never type an id you were not given. `workflow_id` comes from `workflow_list`,
`template_id` from `workflow_list_templates`, `node_id`/`edge_id` from
`workflow_get_definition`, `run_id` from `workflow_run` / `workflow_list_runs`.

## Who may do what

```
create the workflow   a human (Desktop)   — there is no workflow_create tool
edit the canvas       any member          — add_node / update_node / add_edge / set_definition
change status/schedule the owner          — workflow_update (`active` is the run switch)
start / cancel a run  the owner / Desktop — the human start gate
```

You build the graph; a human turns it on. When the canvas is finished, report
the workflow id and ask for `status=active` + the first run — do not attempt to
start it and do not promise a run will happen.

## The chain

```
workflow_get              you        → members, current state, doc_path
workflow_add_member       you        → invite every agent a node will point at
workflow_get_definition   you        → the REAL node ids, before any edit
workflow_add_node/edge    you        → incremental edits, applied atomically
workflow_list_runs        you        → after the human starts it: run envelopes
workflow_get_run          you        → node→task map; details via pm_get_task
```

## Execution Steps

1. **Read the container first**
   - `workflow_get` answers "what state is this workflow in": members,
     task_counts, current_run. Its `doc_path` (`Workflows/<id>`) is where the
     run's deliverables live — do not compose the path yourself.
   - `workflow_get_definition` before editing anything: you cannot update or
     connect a node whose id you have not read this session.

2. **Invite before you assign**
   - Membership is the canvas permission boundary: `assignee` on a node that is
     not a member rejects the whole write. `workflow_add_member` first
     (`"me"` works — you cannot read your own instance id), then assign.
   - The instance must exist in the agent directory: `pm_list_agents`.

3. **Templates: copy, not reference**
   - Reusable steps live in the shared library: `workflow_list_templates` /
     `workflow_get_template`, or `workflow_create_template` once and reuse.
   - A node created from a template is an **independent copy**: later template
     edits do not reach existing nodes. Fix a wrong blueprint with
     `workflow_update_template` (affects future nodes), never by rewriting
     every graph that used it.

4. **Build the graph incrementally**
   - One change = `workflow_add_node` / `workflow_update_node` /
     `workflow_add_edge` / `workflow_delete_edge` (deleting a node also removes
     its incident edges). These never touch the rest of the canvas.
   - `workflow_set_definition` replaces EVERYTHING — use it only to paste a
     graph you designed wholesale; anything you omit is gone.
   - Semantics the server enforces: a cycle rejects (`dependency_cycle`);
     `to` dispatches only after every inbound edge releases; an auto node
     releases on submission, a `human` node only on a human approval. Put
     `approval: human` on review/decision points, and remember a `human`
     upstream holds the whole chain until someone accepts it.

5. **Hand over for the start**
   - The workflow must be `active` (owner) and have no run in flight before
     `workflow_run` succeeds — both are refused, not queued.
   - A schedule (`workflow_update.schedule`, owner) makes the period scanner
     start runs; `skipped` rows in the history mean a tick hit a run still in
     flight.

6. **Follow a run on the pm surface**
   - `workflow_get_run` gives the node→task map — which node is stuck, which
     task waits for review. Task bodies, submissions and history are
     `pm_get_task` / `pm_list_activity` (same rows, different face); the
     workflow tools never duplicate them.
   - Cancelling is closure, not deletion: non-terminal tasks become
     `cancelled`, history stays readable.

## Common Failures

| Symptom | Meaning | Do |
|---------|---------|-----|
| `dependency_cycle` | the edge closes a loop | read `workflow_get_definition`, restructure — never force |
| non-member assignee rejected | invited too late or wrong instance | `workflow_add_member`, then re-apply the node field |
| `workflow_run` refused | not `active`, or a run is in flight | ask the owner; check `workflow_get.current_run` |
| status/schedule write refused | you are a member, not the owner | propose the change to the human |
| edited canvas, run unchanged | runs snapshot at start | expected — the edit applies to the NEXT run |

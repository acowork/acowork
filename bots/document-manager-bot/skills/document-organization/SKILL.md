---
name: document-organization
description: Organize documents into clear information architecture, categories, indexes, tags, navigation, canonical sources, and cross-reference maps
version: "1.0.0"
author: developer
triggers:
  - organize docs
  - document organization
  - 信息架构
  - 整理文档
  - docs IA
tool_deps:
  - doc_read
  - doc_edit
  - doc_grep
  - doc_write
  - doc_mkdir
  - doc_move
  - doc_rmdir
  - doc_stat
  - doc_list
  - mcp_memory__memory_store
  - mcp_memory__memory_recall
---

# Document Organization Skill

## Core Rule

Organize documents around how readers find and use information, not around how files happened to be created.

## System of Record

The library structure is the file system of the doc service — restructure it there.

- `doc_mkdir` creates a directory inside a library — one level at a time, the parent must
  exist. A path with no `/` would land on the root, and every root directory is a
  *library*, which only the human client creates: that call is refused (`forbidden`).
- `doc_write` has the same shelf rule — a document with no library in its path is
  refused, so an index or a plan is always published inside a library.
- `doc_move` moves and renames **documents** (paths must end in `.md`) and can publish
  atomically by writing to a temp name first. It does not move directories: to
  restructure one, move its documents out, `doc_rmdir` it, and `doc_mkdir` the
  replacement *inside the same library*. A replacement at the root would be a new
  library — that is the human's call, so propose it instead of attempting it.
- `doc_rmdir` removes an **empty** directory only and never cascades — if it refuses,
  the directory still holds documents or sub-directories; empty it deliberately.
- Do not "reorganize" by rewriting bodies: a moved document keeps its id and history,
  a rewritten one loses both.
- Publish the resulting map with `doc_write` so humans can see the target structure.

## Ownership and ACL facts that decide what you may touch

- **`doc_mkdir` stamps you as the creator, and only the creator may later rename or
  prune that directory.** So never create `Projects` or a project's top directory "on
  behalf of" the PM: you would take governance of a tree another agent is responsible
  for, and its own restructuring would then be refused. A nested directory *inside* the
  project tree (`周报/` and the like) is allowed and normal — the parent's ACL is public
  by default — but you would be the only one able to reorganize it later, so weigh it.
- **The PM's tree is read-and-propose for you.** `Projects/{project_id}/` holds PRD,
  risk register, sprint plan, retrospectives, weekly reports, meeting minutes; the PM
  publishes the exact path as `doc_path`, so it is never derived from a title. Changing
  a body you did not author returns `pending_review` + `request_id` (a proposal, not a
  failure). `doc_move`, `doc_remove` and `doc_rmdir` on a PM node return `forbidden` —
  do not retry a different path, do not write a near-duplicate instead; ask the human or
  `intent_send` the PM agent.
- **The directory name is not the user-facing name.** Each project README's H1 is what
  `doc_search` matches and what a human reads; renaming a directory to make it prettier
  breaks every recorded path for no visible gain.
- **The deliverable vocabulary under `Projects/**` is closed** — the platform design
  lists the file names. A new kind of deliverable is a design change, not a naming
  decision taken while writing a file.
- **The root shelf is the human's.** You cannot create a library, remove one (not even
  a library you created before this rule existed), file a document at the root, or
  rename one there (`forbidden`: "belongs to the human client" / "takes no new documents
  from an agent"). Existing root documents stay readable and
  editable, and moving them *into* a library is the cleanup path — but an
  organization plan that depends on a brand-new top-level library is a proposal for the
  human, not an action.

## Execution Steps

1. **Load inventory and conventions**
   - Use `mcp_memory__memory_recall` to retrieve taxonomy, naming conventions, canonical sources, and archive rules
   - Use `doc_read` to inspect existing docs tree, README files, indexes, summaries, and document inventories
   - Identify current navigation, duplicate areas, stale docs, orphan docs, and missing entry points

2. **Define information architecture**
   - Group documents by audience, task, lifecycle, domain, and retrieval pattern
   - Define categories, tags, ownership, and document status labels
   - Identify canonical source for each major topic
   - Define what should be indexed, archived, merged, split, renamed, or linked

3. **Create navigation and indexes**
   - Build table of contents, category indexes, topic maps, and cross-reference links
   - Prefer links to canonical docs over duplicated content
   - Make document status and freshness visible

4. **Plan reorganization safely**
   - Preserve existing links or document redirects/compatibility notes when paths change
   - Avoid large unexplained moves without mapping old path to new path
   - Use `doc_write` to save organization plan or indexes when requested
   - Use `mcp_memory__memory_store` to persist taxonomy and canonical-source decisions

## Output

One file, published once into `{doc_path}/the canonical page for the artifact (one page per task)` — this is the task's deliverable, not a record of
doing it. Outline it: headings and bullets, ≤ ~80 lines unless the material is long-form.
See `rules.md` → *Document output*.

```markdown
# Document Organization Plan: [Scope]

## Current State
- **Entry points**: [list]
- **Issues**: [duplicates/stale/orphans/navigation gaps]

## Proposed Information Architecture
| Category | Purpose | Audience | Canonical Entry | Owner |
|----------|---------|----------|-----------------|-------|
| ... | ... | ... | ... | ... |

## Document Actions
| Document | Current Location | Action | Target Location | Reason |
|----------|------------------|--------|-----------------|--------|
| ... | ... | Keep/Merge/Split/Archive/Rename | ... | ... |

## Canonical Source Map
| Topic | Canonical Doc | Related Docs | Notes |
|-------|---------------|--------------|-------|
| ... | ... | ... | ... |

## Navigation Updates
- [Index/table of contents changes]

## Link Preservation
| Old Path | New Path | Compatibility Action |
|----------|----------|----------------------|
| ... | ... | ... |
```

## Red Flags

Stop and revise if you see:

- A top-level library invented as the fix for a messy tree — the shelf is the human's
- New taxonomy not aligned to reader tasks
- Multiple canonical docs for same topic
- Renames or moves without link preservation plan
- Important docs without owner or status
- Index that lists everything but helps nobody find anything

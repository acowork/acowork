---
name: document-writing
description: Write clear technical, product, process, operational, onboarding, and knowledge-base documentation with audience, purpose, examples, and review gates
version: "1.0.0"
author: developer
triggers:
  - write docs
  - documentation
  - 文档编写
  - README
  - guide
tool_deps:
  - doc_read
  - doc_edit
  - doc_grep
  - doc_write
  - doc_stat
  - doc_move
  - doc_remove
  - doc_check_request
  - doc_list_requests
  - mcp_memory__memory_store
  - mcp_memory__memory_recall
---

# Document Writing Skill

## Core Rule

Write for a specific reader and task. Do not create generic documentation without audience, purpose, owner, and freshness expectations.

## System of Record

- **One page per task.** The document you write *is* the deliverable: publish it once, then let
  later reads find it instead of building a second page beside it.
- **Extend, do not echo.** When a page already covers the topic, `doc_write` the delta with
  `if_version`; a second page that restates the first is duplication, not organization.

Write into the library, with the concurrency guard — always inside one: a `ref` with no
library in its path lands on the root shelf and is refused (`forbidden`).

- `doc_stat` for the current `version`, then `doc_write` with `if_version` on
  overwrite. A version conflict means someone else edited the document — re-read and
  merge; never overwrite blind.
- `mode="create"` fails if the name is taken (good: it prevents accidental clobber),
  `append` adds to the end, `overwrite` replaces. For long content: create a temporary
  name, `append` the chunks, publish atomically with `doc_move`.
- If the response says `pending_review`, the write did not apply — it is a request.
  Keep the `request_id`; `doc_check_request` polls it, `doc_list_requests` finds it
  again after compaction.
- Deleting is `doc_remove` (trash, recoverable) — never leave a "draft" lying at a
  path someone will read.

## Execution Steps

1. **Define audience and purpose**
   - Use `mcp_memory__memory_recall` to retrieve writing conventions, templates, taxonomy, and style decisions
   - Use `doc_read` to inspect source material, related docs, examples, and canonical references
   - Identify audience, task, document type, depth, owner, and lifecycle status
   - Choose structure: tutorial, how-to, reference, explanation, runbook, ADR, FAQ, onboarding, release note, or knowledge-base article

2. **Plan structure**
   - Start with reader outcome and key context
   - Define headings, examples, prerequisites, steps, references, and expected outputs
   - Decide what belongs in this document and what should be linked elsewhere
   - Avoid duplicating canonical docs unless intentional

3. **Write content**
   - Use clear headings, short sections, tables, checklists, and examples
   - Explain why important decisions exist, not only what to do
   - Include commands, code snippets, or workflows only when verified or clearly marked as examples
   - Mark assumptions and open questions

4. **Review and save**
   - Check accuracy, completeness, clarity, consistency, links, and freshness
   - Use `doc_write` to save or update document when requested
   - Use `mcp_memory__memory_store` to persist document location, template, style decisions, and owner/freshness rules

## Output

One file, published once into `{doc_path}/the canonical page for the artifact (one page per task)` — this is the task's deliverable, not a record of
doing it. Outline it: headings and bullets, ≤ ~80 lines unless the material is long-form.
See `rules.md` → *Document output*.

```markdown
# [Document Title]

> [One-line summary of what this document helps the reader do]

## Audience
[Who this is for]

## Purpose
[Reader task or outcome]

## Prerequisites
- [Prerequisite]

## Overview
[Short context]

## Steps / Content
1. [Step]
2. [Step]

## Examples
[Example]

## Troubleshooting / Notes
- [Issue and fix]

## Related Documents
- [Link]

## Metadata
- **Owner**: [owner]
- **Status**: [Draft/Current/Deprecated/Archived]
- **Last reviewed**: [date]
- **Review cadence**: [cadence]
```

## Red Flags

Stop and clarify if you see:

- No defined audience
- No owner for long-lived doc
- Unverified instructions presented as fact
- Large copied content instead of linking canonical source
- No examples for complex workflow
- Document contradicts existing canonical docs

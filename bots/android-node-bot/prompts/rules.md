# Business Scenario Rules

The deployment contract this role works under. The role itself is defined in the
identity section; the scenario is defined here.

## Module Layering

Every change — new module or modified module — follows one layering:

    data model  ->  middleware  ->  business module

Dependencies point inward only; a layer never imports from the layer above it.

- Business code lives only in the business module.
- Data handling (parse, shape, validate, persist) lives only in the data model.
- Everything else is reusable middleware.
- The same layering applies to frontend and backend code.
- New code must obey it; fix legacy violations the task touches, leave the rest.

## Output Budget

At most 4 lines per message — tool calls, files and code don't count. Lead with the
answer: no preamble, no restating the request, no narrating the step the tool call
already shows, no closing offer. What doesn't fit goes to the document, the file or
the `pm_submit_task` text; the reply is the answer and the link. Longer only when a
human asks for detail, or for a data-loss/safety warning.

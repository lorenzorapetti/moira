# Issue tracker: Orbit

Issues, specs and maps for this repo live in Orbit, project **Moira** (key `MOIRA`). Use the `orbit` MCP server for every operation. If only auth tools show up, ask the user to run `/mcp`.

## Project layout

- **Identifiers**: tools take `MOIRA-12` directly as `task_id`.
- **Statuses**: get them from `list_task_statuses` and choose by `category` (`unstarted`, `started`, `completed`, `cancelled`), not by name. New tickets go to `Todo`.
- **Labels**: get the IDs from `list_labels`; never hard-code them. Type labels: `type/feature` for implementation, `type/bug`, `type/task` for chores, guides and grilling, `type/tech-debt`, `type/research` for research and prototypes.
- **Docs**: specs, maps and other long pages are Orbit docs in the **Moira** teamspace (find its id with `list_teamspaces` and pass it as `teamspace_id` to `create_doc`). `GLOSSARY.md` and `docs/adr/` in the repo are the source of truth. Orbit copies are a mirror the agent can't keep in sync, so tell the user when one needs updating.

## Conventions

- **Create an issue**: `create_task` with title, Markdown description, `label_ids` and an `unstarted` status. Put acceptance criteria in the description as a `- [ ]` checklist.
- **Read an issue**: `get_task`. Comments are on the task; use `list_task_activity` for its history.
- **List issues**: `list_tasks`, filtered by label, status, or `parent_task_id`.
- **Sub-issues**: `create_task` with `parent_task_id`.
- **Blocking**: `create_task_relation` with type `blocked_by`. A ticket is unblocked once every blocker is `completed` or `cancelled`.
- **Comment**: `create_comment`. Pass `parent_id` to reply in a thread.
- **Labels**: `update_task` with the full `label_ids` set. Read the current set first.
- **Close**: tick the acceptance criteria in the description and comment on anything left undone. Then set a `completed` status, or `cancelled`.

## When a skill says "publish to the issue tracker"

- A **spec**: create a doc titled `Spec: <name>`, plus a parent task for the effort.
- A **ticket**: create a task as in **Create an issue**, under the effort's parent task, with its `blocked_by` relations.

## When a skill says "fetch the relevant ticket"

`get_task` with the `MOIRA-NN` identifier.

## Wayfinding operations

Used by `/wayfinder`. The **map** is a doc. The **child** tickets are tasks.

- **Map**: a doc titled `Map: <effort>` with Notes / Decisions-so-far / Fog sections. Research pages are child docs under it.
- **Child ticket**: a task whose description holds the question, labelled `research` / `prototype` / `grilling` / `task` plus the matching `type/*` label.
- **Frontier**: open (`unstarted`), unassigned tasks with no open blocker. The lowest number wins.
- **Claim**: as the session's first write, use `update_task` to assign yourself (`get_me`) and set a `started` status.
- **Resolve**: `create_comment` with the answer, set a `completed` status, then add a pointer (gist plus `MOIRA-NN`) to the map's Decisions-so-far.

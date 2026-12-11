# Feature concept: an agent host abstraction for work-graph (Orca, herdr, and more)

* **Author:** the owner
* **Date:** 2026-12-10
* **Status:** anchored hypothesis, before the Goldfish brainstorm review

## Context

work-graph is a public repository. It has the native CLI `wg` (Rust, `cli/`), the `work-graph` skill
(`skills/work-graph/`), a hosted page and its API (`src/`, `server/`), a Python reference oracle for the CLI
(`tests/cli-parity/reference/wg.py`), and an Orca plugin (`orca-plugin/`). A coordinator agent runs an effort
(a Linear project of dependent issues). It reads `wg next`, starts worker agents in git worktrees, and handles
their questions and results.

Today the whole flow requires Orca, a multi-agent IDE with a CLI (`orca`). `inventory.md` in this folder lists
every dependency. In short: worktree list/create/rename/remove, `orchestration worker-start`, mail
(`send`, `inbox`, `reply`, `worker_done`, questions, escalations) with retry request ids, Orca waking the
coordinator's terminal when mail arrives, `agent list` (state, last message), `terminal list/read` before a
page reply, `automations create/show/edit/remove` (cron with a precheck command; used by `wg autostart` and
`wg health`), an Orca plugin that keeps a `wg agents` sender running in an Orca terminal (Orca accepts reply
mail only from an Orca terminal), `ORCA_AGENT_SESSION_ID`/`ORCA_TERMINAL_HANDLE` to tell that the caller is in
Orca, and skill text that tells the coordinator to run about 40 `orca` commands (recovery, run-use,
worker-stop).

herdr (docs https://herdr.dev/docs, Apache-2.0, 0.9.x, a Rust
terminal workspace manager for coding agents; read from its docs, not installed on the target machines yet)
has: `worktree create/list/remove` (git worktrees, grouped under the repo workspace, no parent nesting),
workspaces/tabs/panes, `pane run/send-text/read/wait-output`, `agent start <name> --kind <kind> --pane <id>`,
`agent prompt <target> <text> [--wait]`, `agent read/wait/get/list` with states `idle`, `working`, `blocked`,
`done`, `unknown` (screen detection or hooks), a local socket API with `events.subscribe`
(`pane.agent_status_changed`), plugins (`herdr-plugin.toml`: actions, event commands, startup commands),
SSH machines (`herdr machine add`, `--machine <label>` routes commands), and env `HERDR_ENV=1`,
`HERDR_PANE_ID`, `HERDR_SOCKET_PATH` in its panes. It has no mailbox, no ask/reply, no `worker_done`, no
coordinator wake, no retry or idempotency ids (a timed-out `agent prompt` may still have sent input), no cron,
and no "last assistant message" field.

## Owner decisions already made

1. Support both hosts long term. Orca stays the priority; herdr is an addition.
2. The first herdr release matches Orca in full: the core loop (dispatch, ask, reply, worker done, review,
   merge, recovery), `wg autostart` and `wg health` automations, page replies through `wg agents`, and remote
   workers.
3. Where the host has no protocol, `wg` carries asks, replies, and `worker_done` itself. Hard rule: the Orca
   path must not get worse. Orca keeps its native mailbox, automations, and dispatch state, with no extra
   layer, extra call, or lost feature.
4. A third host (plain git worktrees + tmux) is a paper example only, to prove the interface. It is not built.
5. The host is auto-detected. One effort never mixes hosts.
6. Only the owner runs herdr for now, on two macOS machines.
7. For Orca users, command names, skill wording, and the run rows saved in `keymap.json` keep working.

## Anchored hypothesis

`wg` talks to the agent host only through one Rust interface in `cli/src/host/`, split into capabilities:
workspaces, workers, mailbox, coordinator wake, agent observation, safe reply, schedules, background sender,
remote machines. Each adapter declares which capabilities its host has natively. For each missing one, `wg`
uses its own fill-in component: a file mailbox under `.wg/` with `wg` commands for ask, reply, and
`worker_done`; a wake prompt typed into the coordinator pane; a launchd scheduler; a launchd sender. So the
herdr adapter gets full Orca parity, and the Orca adapter declares everything native and runs the same Orca
calls, JSON, and run rows as today (no fill-in runs under Orca).

The host is auto-detected from the terminal env (`ORCA_*` or `HERDR_ENV`) and pinned in the effort at
`wg load`, so commands outside a terminal (automations, `wg agents`) use the effort's host. A git-worktree +
tmux adapter appears only on paper, to prove that a third host is one adapter file plus one registry line.

## Known open points

- Remote workers under herdr: a worker on another machine writes its mailbox files there, not in the
  coordinator's plan directory. How does its mail reach the coordinator (ssh, herdr metadata, the page link,
  Linear comments)?
- Can the pinned host go stale, for example an effort loaded in Orca and later run from herdr?
- Does the Orca path run any extra code or calls compared with today?
- How the skill text, which names `orca` commands, becomes host-neutral while Orca wording keeps working.
- Where adapters live (in-tree Rust module or an external executable protocol), and the cost of mirroring
  each change in the Python oracle.
- The release verifier accepts only `wg`, `skills/work-graph/...`, and `orca-plugin/...`; a herdr plugin
  folder would need a bridge release. A parallel design ("plan-review mode", `docs/designs/plan-review-mode/`
  on another branch) also changes `wg doctor`, `wg agents --install`, and the release contents.

# Agent host abstraction for work-graph (Orca, herdr, and a third host)

* **Author:** the owner
* **Date:** 2026-12-10
* **Inputs:** `feature_concept.md`, `inventory.md` (this folder), seven Goldfish brainstorm reports

## Overview

work-graph runs a multi-PR effort with a coordinator agent and worker agents. Today every step that starts,
reads, or messages an agent goes through Orca. This concept puts those steps behind one Rust interface in
`cli/src/host/`, with two adapters: Orca (the priority host, unchanged behavior) and herdr (an addition that
must match Orca in full). A third host (git worktrees + tmux) is shown on paper to prove that a new host is
one adapter.

The target user is the owner on two macOS machines (herdr), and every current Orca user (no change).

## Review status

| Reviewer (lens) | Agent | Status |
|---|---|---|
| Design critic | Claude | completed (1 Blocker, 9 Major, 3 Nit) |
| Codebase details | Codex | completed (1 Blocker, 4 Major, 1 Nit) |
| Skeptical architect (zoom out) | Claude | completed (8 Major, 2 Nit) |
| Comprehension | Claude | completed (2 Blocker, 8 Major, 3 Nit) |
| Implementation readiness | Codex | completed (3 Blocker, 3 Major) |
| Structural | Codex | completed (1 Blocker, 4 Major, 1 Nit) |
| Inventive catalyst | Claude | completed (1 Blocker, 6 Major, 3 Nit) |

The reports are kept next to this brief in `reviews/brainstorm/`.

## Analysis

### 1. The host pinned at `wg load` goes stale (all seven reviewers; Blocker)

The owner asked whether the pin can go stale. It can, in five ways:

1. **A second coordinator.** The `wg autostart` precheck (`cli/src/automation/precheck.rs:23-73`) asks only
   Orca whether a coordinator runs in the core worktree. Load in Orca, turn on autostart, then open the
   coordinator in herdr: every 5 minutes the Orca automation finds no Orca agent and starts a second
   coordinator. Two coordinators dispatch the same node. The machine limit of 2 coordinators counts one host
   only.
2. **Orphaned workers and mail.** The run rows hold Orca ids (`dispatch`, `task`, `run_id`, `worktree`,
   `retry_request`). `wg next` reads asks by `run_id` from Orca (`notices.rs:145`). If the effort moves to
   herdr while Orca workers run, their asks and `worker_done` go to a mailbox nobody reads, and a replayed
   `retry_request` goes to the wrong host.
3. **Machine-wide processes.** `wg agents` and `wg tick` serve every effort in `tick_roots`. One effort-level
   pin does not say which sender serves which effort. With both hosts on one Mac, two senders can deliver the
   same page reply.
4. **Collaborators.** `wg join` copies the shared plan to another person's machine. A pin in shared data
   forces herdr on an Orca user. A local pin is not created at all, because `join` does not call `load`.
5. **Nested terminals.** herdr started from an Orca terminal inherits `ORCA_*`, so its panes carry both sets
   of variables. Today `caller()` (`jobs/launch.rs:51`) and the sender (`sender.rs:322`) accept any `ORCA_*`.

**Synthesis.** The host is a property of each piece of host state, not of the effort:

- Write `host` (and for herdr, the session and machine) into each run row when a job starts, and into each
  schedule record. A row with no `host` reads as `orca`, so every existing `keymap.json` keeps working.
- Each command that uses a row's ids picks the adapter from that row.
- The current host comes from the caller: the environment in a terminal, and an explicit `--host` that the
  installed schedule or sender puts on its own command line outside a terminal (Orca automations already do
  this with `ORCA_CLI_COMMAND` in the precheck, `manage.rs:32`).
- Rule for nested terminals: `HERDR_ENV=1` with a `HERDR_PANE_ID` wins over inherited `ORCA_*`. Detection
  reads only the environment and starts no process.
- "One effort never mixes hosts" becomes a check: `wg next`, `wg dispatch`, and `wg claim` refuse when the
  caller's host differs from the host of any open run row or installed schedule, and print the steps to finish
  or stop the old jobs. When nothing is open, the effort can run on the other host.
- The autostart liveness check must see a coordinator on any host that is present on the machine (open
  decision D2).

### 2. The Orca path must not get worse (all seven reviewers; Major)

The owner asked whether the Orca path runs extra code or calls. It needs no extra external call. The risk is in
the refactor:

- The four Orca helpers differ (`machine.rs:27-117`: 30 s limit and an app-bundle fallback;
  `jobs/worktree.rs:141`: no limit, `result` must be an object; `cleanup.rs:22`: no limit, no `ok` check;
  `collaboration.rs:71`: inline). One shared helper with a 30 s limit can kill `worktree create --setup run`
  or `worker-start` mid-way, which turns a slow success into a lost reply and a retry.
- Printed commands (`wg dispatch` without `--run`) and the skill wording are part of the Orca contract.
- A host-neutral loop that also looks for mailbox files, launchd jobs, or a herdr socket "in case" adds I/O.
- A herdr protocol preamble must never reach an Orca worker spec.

**Synthesis.** The Orca adapter moves today's call code without changing it: same binary lookup, time limit,
JSON check, and error classification per call. The new work on the Orca path is one environment read and one
field read from data already in memory. The proof is a golden test: for each command family (dispatch and its
replay, claim --send, next with page asks and a page reply, agents over several efforts, wake, health, cleanup,
load, join, autostart), the fake `orca` set through `ORCA_CLI_COMMAND` records its argv and stdin, and the
test compares them with a golden file made from `main` before the refactor. Printed command text gets its own
golden test. On an Orca-only machine, `wg doctor` output stays the same.

### 3. herdr needs a durable message protocol (6 reviewers; Blocker for remote, Major locally)

herdr has no mailbox and no idempotency ids; a timed-out `agent prompt` may still have typed its text.

**Synthesis.**

- **The mailbox file is the only place for content.** Every ask, reply, follow-up job, page reply, and
  `worker_done` is a file with a unique id, written by atomic rename. The text that `wg` types into a pane is a
  fixed nudge with no content (for example "wg: new mail, run `wg next`"). A duplicate nudge costs one short
  turn; a lost nudge is repaired at the next wake, because the mail stays unread.
- **Coalesced wakes.** At most one nudge waits per coordinator. It is typed only when `herdr agent get` says
  `idle`. Without coalescing, 10 workers that finish together cost 10 coordinator turns (about 2M input tokens
  at a 200k context).
- **Exactly-once handling.** `wg next` drains the mailbox itself and keeps a set of handled ids, so a
  coordinator woken by hand sees all mail, and a repeated message does nothing.
- **Worker start without retry ids.** The herdr agent name is the dispatch id. Before a retry, `wg` lists the
  agents of the bound session: if the name exists, the start happened. An unknown result stays pending until
  that check proves the outcome. This replaces Orca's `retry_request` for herdr rows only.
- **Worker protocol.** Orca adds its own preamble to each worker. Under herdr, `wg` writes its own preamble
  (plan directory, dispatch id, the `wg` mail commands) into the spec. `wg usage` recognizes both preambles.
- **Safe page reply.** herdr refuses a prompt to an agent it sees as `blocked`. The adapter also requires
  `idle` or `done` and the expected agent name in the expected pane before it types. `unknown` counts as alive
  for liveness and as not idle for replies.

### 4. Remote herdr workers need a chosen transport (5 reviewers; Blocker)

A worker on machine B writes its mail on B; the coordinator's plan directory is on A. herdr routes commands
only from A to B (`herdr --machine <label>`), and herdr ids are valid only on one server.

**Synthesis.** Pull over the SSH route that herdr already needs. The remote worker writes to an outbox in its
own worktree. The sender on A reads the outboxes of the remote machines on each tick (one SSH round trip per
machine), and acknowledges by moving the file; replies go the other way into the worker's inbox. Message ids
make a repeated pull harmless. Remote is a path plus a machine in the mailbox, not a separate capability.
Rejected transports: Linear comments (rate limits shared with `wg next`, noise in issue history) and the page
(hosting stays off by default, AGENTS.md). A CLI protocol version check runs before the first remote dispatch.

### 5. Schedules and the sender under herdr (5 reviewers; Major)

- `wg tick --install` already writes and loads a launchd job (`automation/scheduled.rs:113-225`) that scans
  `tick_roots`. Under herdr, `wg autostart` and `wg health` become due times that `wg tick` checks; the session
  starts with `herdr agent start` in a new pane. No second scheduler.
- The herdr page-reply sender runs from the same launchd code with its own lock and state, separate from the
  Orca plugin's lock and state. Each sender handles only the rows of its own host.
- No herdr plugin in the first release: herdr accepts CLI and socket calls from any process, so the reason
  for the Orca plugin does not exist. This keeps the release archive layout, so no bridge release is needed
  (the verifier accepts only `wg`, `skills/work-graph/...`, `orca-plugin/...`). If a spike shows that a
  launchd process cannot reach the right herdr server, the fallback is a plugin file embedded in the `wg`
  binary and written by `wg agents --install`, still with no new archive folder.
- The herdr sender writes a heartbeat. `wg next` and `wg doctor` report a stale heartbeat, under herdr only.
  A schedule that fires while the herdr server is down reports `skip: herdr is not running`.

### 6. Workspaces and cleanup on a flat host (Structural; Major)

herdr groups worktrees under the repo workspace but has no parent nesting. Today dispatch checks the Orca
lane and child parents, and cleanup keeps a lane that still has child worktrees. **Synthesis:** the lane and
child relations come from the run rows and branch records for every host; Orca's native nesting checks stay
for Orca. An adapter must tell "the worktree is gone" from "the list is incomplete or the server did not
answer" before cleanup records a removal.

### 7. Skill text (6 reviewers; Major)

About 40 `orca` commands are in the skill references, and the coordinator loads Orca's `orchestration` and
`orca-cli` skills. **Synthesis:** leave the Orca text as it is. Add one `references/host-herdr.md` with the
herdr form of each step, and one line in `SKILL.md`: "`wg doctor` and `wg next` print the host; under herdr,
read host-herdr.md in place of the `orca` steps". New `wg` verbs exist only for what herdr does not have
(`wg ask`, `wg reply`, `wg done` for workers, `wg inbox`, a recovery listing); only herdr sessions run them.
The alternative (wrap every Orca verb in a `wg` command that prints host recipes) changes the Orca wording and
was rejected for v1.

### 8. Interface shape (zoom out; Major)

A runtime capability registry pays for host combinations that do not exist: Orca is all native, and herdr and
the paper tmux host take the same fill-ins. **Synthesis:** one `Host` trait whose methods are named by
capability (workspaces, workers, mail, wake, observe, reply, schedule, sender), two in-tree implementations,
and a `match` on the host name. The herdr adapter calls the fill-in modules (`host/fill/mailbox.rs` and
similar) directly. The capability table stays in the design and in `wg doctor` output, so the gaps of each
host are visible. In-tree Rust adapters, not an external executable protocol: there is one author and two
hosts.

### 9. Smaller points

- `wg doctor` checks the hosts that are present (executable on `PATH`), fully for the host of the caller or
  of the open rows; for others it prints one line and makes no call.
- `health_agent must be an Orca agent id` (`state/config.rs:205`) names the host instead; each adapter maps the
  shared agent ids (`claude`, `codex`) to its own kinds.
- The page keeps its contract: the herdr agent name goes into the same opaque agent id field; the "last
  message" preview is optional (herdr has no such field; the adapter may fill it from `agent read`).
- The plan-review design (other branch) changes `wg doctor`, `wg agents --install`, and the release contents.
  This concept adds no archive folder and only host-scoped doctor lines, so the two touch at `wg doctor` and
  at the reviewer worker start (which goes through `Host::start_worker`).

### Ideal final result

The Orca path is byte-for-byte the same calls as today, proved by a golden test. herdr reaches full parity
with four `wg`-owned pieces (mailbox, nudge, tick duties, sender) that only herdr rows use. No piece of host
state can be read by the wrong host, because each row names its host. A third host is one new file plus one
`match` arm, and it reuses the same four pieces.

## Goals vs. Non-Goals

* **In-scope goals:**
  - A `Host` interface in `cli/src/host/` with an Orca adapter (no behavior change) and a herdr adapter (full
    parity: core loop, recovery, autostart, health, page replies, remote workers).
  - Per-row and per-schedule host, caller-derived current host, mismatch refusal.
  - The herdr fill-ins: mailbox with ids, coalesced nudge, tick duties, sender with heartbeat, remote pull.
  - Skill: `references/host-herdr.md`, a host line in `SKILL.md`; worker commands for herdr.
  - Golden argv tests for Orca; a fake `herdr` through `HERDR_CLI_COMMAND`; a contract test suite that each
    adapter passes.
  - The git-worktree + tmux adapter on paper only.
* **Out-of-scope non-goals:**
  - Building a third host.
  - Mixed hosts in one effort, or an in-place move of an effort with open jobs.
  - Changing Orca's wording, printed commands, run rows, or calls.
  - A herdr plugin in the release archive, or any new archive folder.
  - Running herdr for users other than the owner (it works for them, but only the owner's two machines are
    tested).

## Alternatives Weighed

- **Effort-level host pin set at `wg load`.** Rejected by all seven reviewers: it goes stale in five ways
  (section 1).
- **Machine-local effort pin plus `wg host set`.** Raised by comprehension and inventive catalyst. Rejected by
  the owner (D1): a stored pin is a second copy of what the caller and the open rows already say.
- **Refuse autostart on one host while the other host is present.** Rejected by the owner (D2) in favor of one
  herdr read on machines that have herdr.
- **Fewer remote workers in v1.** Rejected by the owner (D3).
- **One merged Orca helper.** Rejected: it changes time limits and error handling on the Orca path.
- **Linear comments or the page as the remote mail transport.** Rejected: rate limits and noise; hosting is
  off by default.
- **A second launchd scheduler that copies Orca automations.** Rejected: `wg tick` already does this.
- **A herdr plugin folder in the release.** Rejected for v1: it needs a bridge release, and herdr does not
  need a plugin for the sender.
- **Wrap every Orca verb in a host-neutral `wg` command.** Rejected for v1: it changes the Orca wording.
- **Runtime capability registry, or adapters as external executables.** Rejected: no host needs a mix of
  native and fill-in capabilities, and there is one author.
- **Mirror the herdr adapter in the Python oracle.** Rejected by the owner (D4).

## Key Decisions & Staging for Next Steps

Decided by the owner (carried forward): both hosts long term, Orca first; full herdr parity in the first
release; `wg` carries the protocol where the host has none; Orca keeps its native mailbox, automations, and
dispatch state with no extra layer or call; tmux host on paper only; auto-detected host, no mixed hosts;
Orca command names, skill wording, and run rows keep working.

Owner decisions after the Goldfish review (2026-12-10):

- **D1. No stored host pin.** The host comes from the caller and from the open run rows and schedules. An
  effort with nothing open can run on either host. Each run row and schedule records its host; a row with no
  host is `orca`.
- **D2. Liveness across hosts.** On a machine where herdr is installed, the Orca autostart precheck makes one
  herdr read to see a coordinator on herdr. On an Orca-only machine (no `herdr` executable) it makes no extra
  read. The same rule holds in the other direction for the herdr tick duty.
- **D3. Remote mail.** Pull over the SSH route that herdr already uses. Remote workers stay in v1 in full.
- **D4. Python oracle scope.** The oracle covers host-neutral logic and the Orca adapter. The herdr adapter and
  the fill-ins are tested in Rust only, with a fake `herdr` through `HERDR_CLI_COMMAND`.
- **D5. Spike.** Run on machine B (below). The machine A result is not tested; nothing in the result needs a different
  path on machine A.

### Spike result (machine B, macOS 26.6.2, herdr 0.9.5 from Homebrew, 2026-12-10)

A one-shot launchd agent ran a script with launchd's own environment (`PATH=/usr/bin:/bin:/usr/sbin:/sbin`,
no `HERDR_*`, parent pid 1) against a headless herdr server in a named session `wgspike`. Scripts and logs:
`reviews/brainstorm/spike/`.

1. **A launchd process reaches herdr.** With `--session wgspike` it listed workspaces, created a workspace
   with a root pane in a given folder (no TUI client attached), started Claude with
   `agent start --kind claude --pane`, waited for `idle`, sent `agent prompt --wait` (result `agent_prompted`,
   `completion_seq` 9 to 11, the terminal title changed to the reply topic), read the screen, sent keys, and
   closed the workspace. No herdr plugin is needed for the sender or the tick duties.
2. **The session must be named.** Without `--session`, the launchd process used the default session, which was
   not running (`status: not running`). The binding of each herdr run row and schedule must store the session
   name (or socket path), and every background call passes it. A schedule that finds its session down reports
   `skip: herdr session <name> is not running`.
3. **Panes inherit the server's environment, including Orca's.** The server was started from an Orca terminal.
   A pane created by the launchd caller had `HERDR_ENV=1`, `HERDR_PANE_ID`, `HERDR_SESSION`,
   `HERDR_SOCKET_PATH`, and also `ORCA_AGENT_SESSION_ID`, `ORCA_TERMINAL_HANDLE`, and `ORCA_CLI_COMMAND`
   from that Orca terminal. Today's `ORCA_*` checks (`jobs/launch.rs:51`, `sender.rs:322`,
   `collaboration.rs:55`) would take such a pane for an Orca terminal. The detection rule "`HERDR_ENV=1` with a
   `HERDR_PANE_ID` wins" is required, not optional. The herdr adapter should also start its server, or tell
   the user to start it, from a shell without `ORCA_*`.
4. **A new worktree stops Claude at its folder-trust dialog.** `agent start` returned `agent_not_ready`
   (state `blocked`) at "Is this a project you created or one you trust?". In a scratch folder, `send-keys down`
   and `enter` accepted it and the agent became `idle`. Every worker worktree is a new folder, so the herdr
   worker start must handle this: the adapter refuses to type into an unknown dialog, so `wg` must accept the
   trust for the worker worktree before `agent start` (through the agent's own settings, for Claude and Codex),
   or report the start as blocked and name the step. This is new design work for the draft. (The spike
   accepted trust only for `/tmp/herdr-spike/trustme`.)
5. **A prompt without `--wait` proves admission only.** A second, short prompt without `--wait` returned
   `agent_prompted`; the 6-line screen tail 15 seconds later did not show its reply, and the spike did not read
   `completion_seq` again. So a nudge must be checked by `completion_seq` or `--wait`, and the mailbox stays the
   source of truth (section 3).
6. **Not tested:** remote machines (`--machine`), `events.subscribe`, Codex as the agent kind, machine A.

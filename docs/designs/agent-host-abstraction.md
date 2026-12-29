# Agent host abstraction: Orca, herdr, and one-adapter hosts

*   **Author:** the owner
*   **Status:** Proposed (awaiting owner approval)
*   **Date:** 2026-12-10
*   **Predecessors:** [concepts_brief.md](agent-host-abstraction/concepts_brief.md), [inventory.md](agent-host-abstraction/inventory.md),
    [feature_concept.md](agent-host-abstraction/feature_concept.md), Goldfish reports in [reviews/brainstorm/](agent-host-abstraction/reviews/brainstorm/)

--------------------------------------------------------------------------------

## Overview

work-graph runs a large multi-PR effort as a graph of Linear issues. A coordinator agent reads `wg next`,
starts one worker agent per issue in its own git worktree, answers the workers' questions, and moves each
issue as its work lands. Every step that creates a worktree, starts an agent, sends it a message, reads its
state, or schedules a coordinator goes through one program today: the Orca IDE and its `orca` CLI.

This design puts those steps behind one Rust interface, `Host`, in `cli/src/host/`. There are two adapters:

*   **Orca**, the host that must not change. Its adapter is a thin layer that calls today's Orca functions where
    they are, with no change in calls, time limits, JSON, printed text, or saved state.
*   **herdr**, an open-source terminal workspace manager for coding agents. herdr has worktrees, panes, agent
    start, prompt, read, and state, but no mailbox, no question and answer protocol, no "worker done" signal,
    no coordinator wake, no retry ids, and no scheduler. `wg` fills those gaps with the fill parts in
    `host/fill/` (Terms), which any host without native support can use.

A third host is one new adapter file, one entry in the `HOSTS` table, and one skill reference file. The design
shows this on paper with plain git worktrees and tmux; it is not built.

## Terms

These are terms of the current work-graph system that this design changes or depends on, and the new terms
of this design.

*   **Owner.** The person who approves this design and runs efforts on two macOS machines (machine A runs the
    coordinator; machine B can run workers). "A user" is anyone else who installs work-graph.
*   **Plan directory, state folder.** The plan directory is the `<slug>-core` coordinator worktree (its root).
    Its state folder is `<plan directory>/.wg/`. Every `wg` command that takes `<plan-dir>` takes the plan
    directory and appends `.wg/` itself (`cli/src/state/mod.rs:126-165`).
*   **Fill parts.** The modules in `cli/src/host/fill/` (`mailbox.rs`, `nudge.rs`, `duties.rs`, `remote.rs`,
    `trust.rs`) that give a host without native mail, wake, schedules, or trust what Orca has natively. A
    "default method" of the `Host` trait is a method whose body calls the fill parts.
*   **Row binding.** The host ids saved in a run row of a non-Orca host (for herdr: session, machine, agent name,
    pane, workspace).
*   **Worker file.** `.wg/worker.json` in a worker worktree: the effort, the dispatch id, and the coordinator
    machine, so that `wg mail` commands in that worktree know where they belong.
*   **`wg tick` run, sender pass.** A `wg tick` run is one run of the existing `wg tick` launchd job (every 15
    minutes). A sender pass is one loop of a sender (`wg agents --wait`, every 10 seconds).

*   **Effort, keymap.** An effort is one Linear project run by `wg`. Its state folder holds `plan.json` (the
    graph) and `keymap.json` (the map from plan nodes to Linear issues, plus local run state). `km` in code is the
    loaded keymap.
*   **Run row.** The local record of one node's current job in `keymap.json` (`run.nodes.<key>`): its branch, its
    worktree, its host ids (for Orca: `dispatch`, `task`, `run_id`, `worktree`), its `state`, and the `step` of a
    job that is starting (`claim`, `status`, `parent`, `child`, `track`, `spec`, `start`, `send`, `receipt`), so that
    a crash can be resumed (`skills/work-graph/references/recovery.md`). Non-Orca rows add the steps `stage`,
    `trust`, `agent`, and `wake` (section 6). `retry_request` is Orca's id for replaying a
    request whose reply was lost.
*   **Lane, lane parent, child worktree.** Nodes of one stack form a lane. Each lane has a parent worktree under
    the `<slug>-core` plan directory, and each node has a child worktree under its lane parent
    (`skills/work-graph/references/ordering.md`). The `health` worktree is a separate worktree for the status
    check.
*   **Printed mode and `--run`.** `wg dispatch` without `--run` prints the host commands for the coordinator to run
    and then `wg started`; with `--run`, `wg` runs them itself.
*   **Code done.** A worker's job is finished (`worker_done` received and recorded with `wg done`).
*   **Claim label.** The Linear label `agent:<kind>` that marks a node as having a running job.
*   **Page, page reply, `agent_replies`.** The page is the optional hosted web view of an effort. With the config
    switch `agent_replies` on, the owner can type a reply to an idle agent on the page.
*   **Sender.** `wg agents`, a long-running process on the owner's machine that publishes the agents of each effort
    to the page and delivers page replies. Under Orca, the Orca plugin in `orca-plugin/` keeps it running.
*   **Precheck, autostart, health.** `wg autostart` installs a schedule that runs every 5 minutes; its precheck
    (`wg wake`) decides whether to start a coordinator: not when one already runs in the worktree, not when two
    coordinators already run on the machine (the machine limit), and at most three starts per hour. `wg health`
    installs an hourly read-only status check with the precheck `wg health --due`.
*   **`wg tick`.** An existing launchd job that runs every 15 minutes over every effort under the config
    `tick_roots` (`cli/src/automation/scheduled.rs:46-54,187-196`).
*   **Update generations.** `wg update` keeps releases in versioned folders and two links: `current` (the active
    release) and `previous`. Each release has a signed manifest with its version. `wg update rollback` switches
    `current` back to `previous`.
*   **Release verifier, bridge release.** An installed `wg` checks each new release archive and accepts only the
    files `wg`, `skills/work-graph/...`, and `orca-plugin/...`. A release that adds another top-level folder needs a
    bridge release first, one that teaches installed binaries to accept it.
*   **EGM and Goldfish review.** The design method used here: fresh-context reviewers (Goldfish), each with one
    lens, review the concept and the document independently of the author.
*   **Orca error branches.** `--retry-request` replays a request with the id that Orca returned when a reply was lost;
    `ok == false` is Orca's JSON refusal; `stop_unknown` is Orca's answer when it cannot confirm that a worker
    stopped; "the 30 s helper" is `automation::machine::orca`, the only Orca helper with a time limit.

## Owner decisions

The owner made these decisions during the brainstorm and the review. Every other choice in this document,
including every rejected alternative without a label, is the author's and is approved with the document.

*   **D1.** No stored host pin. The host comes from the caller and from the open rows and schedules.
*   **D2.** On a machine where another host is in use (the marker file lists it), a precheck reads that host too.
    The marker is written by every `wg` command run from herdr and by each herdr setup step (`wg doctor`,
    `wg agents --install`, `wg autostart --install`, `wg health --install` from herdr). Known limit: a coordinator
    opened by hand in herdr on a machine where no `wg` command or setup step has ever run from herdr is not seen
    by an Orca precheck until its first `wg` command.
*   **D3.** Remote herdr mail goes over SSH; remote workers stay in the first release.
*   **D4.** The Python oracle covers host-neutral logic and the Orca adapter; herdr is tested in Rust.
*   **D5.** A launchd spike on one machine before the interface is fixed (results below).
*   **R1.** The Orca path may add one `stat` of a marker file per command and one trait call, and nothing else on a
    machine without another host.

## Evidence: the launchd spike

Run on the second machine (machine B), macOS 26.6.2, herdr 0.9.5. A one-shot launchd job with launchd's own
environment (no `HERDR_*` variables) drove a headless herdr server in a named session. Logs are in
[reviews/brainstorm/spike/](agent-host-abstraction/reviews/brainstorm/spike/).

1.  A launchd process reaches herdr through a named session and can create a workspace, start Claude, prompt it,
    read it, and close it. No herdr plugin is needed.
2.  Without the session name, the process looks for the default session, which was not running. Background jobs
    must store and pass the session.
3.  herdr panes inherit the server's environment: a server started in an Orca terminal gives its panes `ORCA_*`
    variables as well as `HERDR_*`.
4.  Claude stops at its folder-trust dialog in a new worktree (`agent_not_ready`).
5.  A prompt without `--wait` proves only that herdr queued it.

Not tested: the coordinator's machine (machine A), remote machines, Codex, and herdr's event stream.

## The Problem

*   **work-graph cannot run without Orca.** About 20 Orca CLI calls sit in four places in the native `wg`, each
    with its own way to find and run `orca` ([inventory.md](agent-host-abstraction/inventory.md), section 1). The skill tells the
    coordinator to run about 40 more `orca` commands ([inventory.md](agent-host-abstraction/inventory.md),
    section 3). A user who prefers another agent host, or
    who works where Orca does not run, cannot use work-graph.
*   **The owner wants herdr as a second host, at full parity.** The first herdr release must run the whole
    loop (dispatch, questions, answers, worker done, review, merge, recovery), `wg autostart`, `wg health`,
    page replies through `wg agents`, and workers on a second machine.
*   **Orca must not pay for this.** Orca stays the priority. Its native mailbox, automations, and dispatch
    state stay in use with no extra layer, call, or lost feature, and its command names, skill wording, and the
    run rows already saved in `keymap.json` keep working.
*   **A host pinned per effort goes stale.** The first concept pinned one host per effort at `wg load`. The Goldfish
    review found five ways that pin goes stale; the worst starts a second coordinator every five minutes
    ([concepts_brief.md](agent-host-abstraction/concepts_brief.md) section 1). Host state is per job and per schedule, not per effort.

**Proposed solution in short.** Orca rows stay as they are; each row and schedule of another host is saved
apart, in `run.hosted.<host>`, with the ids that host issued. The current host comes from the caller's
environment, or from an explicit `--host` that a background job puts on its own command line. A command refuses
when its host differs from the host of any open row or schedule. The Orca adapter calls today's code where it
is, and a golden test proves that the Orca path adds only one `stat` and the trait call. The
herdr adapter uses herdr for workspaces, agents, and screens, and `wg`'s own mailbox, nudge, duties, and
sender for the rest.

## Goals

1.  **No Orca regression, proved.** Orca does not get worse in features, reliability, or speed. For every
    command family on an Orca-only machine, the Orca argv, stdin, call count, call order, time limits, error
    handling, output, saved run rows, files written, and processes started equal those of `main` at a pinned
    commit. The only new work is one `stat` of a marker file per command and one call through the `Host` trait
    (Technical Plan, section 5). A golden test with the existing fake `orca` (`ORCA_CLI_COMMAND`) proves that cost
    and nothing more.
2.  **herdr parity.** On herdr, the owner can run an effort end to end: load, dispatch, worker questions and
    answers, worker done, follow-up jobs (review fix, CI fix, restack), review, merge, cleanup, recovery after a
    lost reply or a restart, `wg autostart`, `wg health`, page replies to an idle agent, and workers on a second
    machine.
3.  **No stale host.** No command acts on a row's ids through a host other than the one that issued them. No
    schedule of one host starts a coordinator while a coordinator of the effort runs on another host on the
    same machine.
4.  **A third host is one adapter.** Adding a host means one file in `cli/src/host/`, one entry in the `HOSTS`
    table, one `references/host-<name>.md`, and a pass of the shared adapter contract tests. No change in
    `jobs/`, `automation/`, `workflow/`, or `host/fill/`. A test-only host proves it in the test suite; the tmux
    adapter shows it on paper.
5.  **Each message is saved before it is signalled, and each recorded effect happens once.** Under a host without
    native mail, a question, answer, follow-up job, page reply, or worker done is saved in a mailbox before any
    nudge, survives a crash of the sender or the coordinator, and each effect that `wg` records (run rows, the
    handled set, Linear moves) happens once. Actions that the coordinator takes outside `wg` are not covered
    (section 8).

## Non-Goals

1.  Building a third host (tmux or other). It stays on paper.
2.  Mixed hosts in one effort, or moving an effort to the other host while it has open jobs or schedules.
3.  Changing Orca's wording, printed commands, run row format, or calls, including merging the four Orca call
    helpers into one.
4.  A herdr plugin in the release archive, or any new top-level folder in the release.
5.  Mirroring the herdr adapter or the fill parts in the Python oracle (owner decision D4).
6.  Testing herdr for users other than the owner. Only the owner's two macOS machines are tested.
7.  Linux or Windows support for the herdr schedules and sender. They use launchd, like `wg tick` today.

## Open Questions

*   **Spike result on machine A.** The launchd spike ran on machine B only. Machine A is assumed to behave the
    same (same macOS and herdr version); the first herdr dispatch there confirms it.
*   **Codex under herdr.** The spike started Claude only. Codex has its own trust prompt and startup screens;
    the herdr adapter's contract tests and the first herdr effort must cover it.
*   **Remote machine forwarding.** `herdr --machine` was not tested. The remote mail uses plain `ssh` with the
    machine's SSH config, so it does not depend on herdr forwarding, but remote worker start does.

Resolved questions: the worker trust dialog (section 7: trust the exact worktree path in the agent's config, as
Orca does); the exact Orca-path cost (R1: the marker gate, one `stat` per command plus the trait call). The
release criteria for the untested items are in Risks and Mitigations.

## Critical User Journeys (CUJs)

### CUJ 1: An Orca user upgrades `wg` and notices nothing

*   **Given**: an effort loaded and running in Orca with run rows that have no `host` field, autostart and
    health installed, and the Orca plugin running `wg agents`.
*   **When**: the user installs the release with this change and runs `wg next`, `wg dispatch --run`,
    `wg claim --send`, `wg move ... Merged`, a page reply, and lets autostart fire.
*   **Then**: each command makes the same Orca calls with the same arguments as before, prints the same text,
    and writes the same run rows (no field is added to Orca rows). `wg doctor` prints the same lines. The only new
    access is one `stat` of `~/.local/state/work-graph/hosts.json`, which does not exist. No `.wg/mail/` folder,
    launchd job, or herdr call appears.

### CUJ 2: The owner runs a new effort on herdr

*   **Given**: herdr in the tested range (Risks and Mitigations) runs a named session; the coordinator is an agent in a herdr pane in the
    `<slug>-core` worktree; `wg doctor` reports the host `herdr` and its session.
*   **When**: the coordinator runs `wg load`, `wg next`, and `wg dispatch <key> --run`.
*   **Then**: `wg` creates the lane and child worktrees with `herdr worktree create`, opens a pane in each, starts
    the worker agent with the dispatch id as its agent name, and nudges it to read its job. The run row is saved
    in `run.hosted.herdr` with the session, the agent name, the pane, and the workspace. The worker accepts the
    job with `wg mail read`, asks a question with `wg mail ask`; the coordinator gets one nudge, reads the question
    in `wg next`, and answers with `wg mail reply`. The worker finishes with `wg mail done`; `wg next` shows the
    `worker_done` line, and the coordinator records it with `wg done`, which makes the node code done.

### CUJ 3: An effort loaded in Orca is opened from herdr

*   **Given**: an Orca effort with a running worker and an installed Orca autostart, on a machine where `wg` has
    already run from herdr once (so the marker file lists herdr and its session).
*   **When**: the owner opens the plan directory in a herdr pane and runs `wg next` or `wg dispatch`.
*   **Then**: `wg` refuses before any write to the effort or host call (it may update the machine marker file), names the open Orca rows and the Orca autostart, and
    prints the steps: finish or stop the Orca jobs, run `wg autostart --uninstall` from Orca, then continue in
    herdr. Meanwhile the Orca autostart precheck sees the herdr coordinator (one herdr read, because the marker
    file lists herdr on this machine) and skips.

### CUJ 4: A herdr worker on a second machine asks a question during a network break

*   **Given**: a worker on machine B started through `herdr --machine B`; its outbox is in its worktree on B.
*   **When**: the worker runs `wg mail ask` while machine A cannot reach B, and the network comes back later.
*   **Then**: the question stays in B's outbox. The sender on A pulls it at the first tick after the network
    returns, saves it under its message id, and moves the remote file to `sent/`. A second pull of the same file
    is ignored by id. The coordinator gets one nudge. The answer goes to B's inbox the same way.

### CUJ 5: The page sends a reply to an idle herdr agent

*   **Given**: `agent_replies` is on; the herdr sender runs from launchd; a worker is idle in herdr.
*   **When**: the owner writes a reply on the page.
*   **Then**: the herdr sender (and only it, because the row's host is herdr) checks that the expected agent is in
    the expected pane and ready for input. If it is, it writes the reply into the worker's mailbox, types one
    nudge, and reports `delivered` with the message id. If it is not (`blocked`, `unknown`, or another agent in
    the pane), it writes nothing and reports `refused` with "answer this agent in herdr", the same outcomes as
    Orca's page reply today. The worker reads the reply with its next `wg mail read`.

### CUJ 6: A developer adds a third host

*   **Given**: the `Host` trait, the fill parts, and the adapter contract tests.
*   **When**: the developer writes `cli/src/host/tmux.rs`, adds one entry to `HOSTS` (name, caller rule,
    constructor, binding codec, reference path), and writes `skills/work-graph/references/host-tmux.md`.
*   **Then**: the contract tests pass against a fake `tmux`; no file in `jobs/`, `automation/`, `workflow/`, or
    `host/fill/` changes. A new worker gets its first turn from the start prompt (section 6). `wg doctor` lists
    the two degraded capabilities (no page replies, no nudge).


## Technical Plan (Architecture)

### 1. Shape

```text
                 wg commands (dispatch, claim, next, move, cleanup, load, join,
                 agents, wake, health, autostart, tick, doctor, mail, host)
                                   |
             host::for_caller()   host::for_row(row)   host::installed()
                                   |
                         +---------+----------+
                         |   trait Host       |   cli/src/host/mod.rs
                         |   HOSTS table      |   (one entry per host)
                         +---------+----------+
          +------------------------+-------------------------+
          |                                                  |
   host/orca.rs (thin Orca adapter)                host/herdr.rs (herdr adapter)
   calls today's Orca functions where             herdr CLI calls (--session, --machine)
   they are; they get no diff                              |
          |                                       fill parts, called through the trait:
   jobs/worktree.rs, automation/machine.rs,       host/fill/mailbox.rs  (files, ids, acceptance, handled set)
   workflow/cleanup.rs, providers/collaboration   host/fill/nudge.rs    (one content-free line, Host::prompt)
          |                                       host/fill/duties.rs   (autostart, health in the sender)
        `orca` CLI                                host/fill/remote.rs   (ssh mail for a remote worker)
                                                  host/fill/trust.rs    (agent folder trust, per machine)
                                                           |
                                                 `herdr` CLI, `ssh`, launchd (through scheduled.rs)
```

`Host` is one Rust trait. Its methods are named by capability, not by Orca verb. A static table `HOSTS` in
`host/mod.rs` has one entry per host: its name, its caller rule, its constructor, the codec of its row binding,
and the path of its skill reference. There is no runtime capability negotiation: Orca is native for every
capability that it uses (it does not use the agent methods, because Orca starts workers itself), and herdr uses
the fill parts for every gap. The fill parts never call a host CLI; they call the trait. The capability table below is also printed by `wg doctor` and repeated in each
`references/host-<name>.md`, so the gaps of each host are visible.

### 2. The `Host` trait (capabilities)

Pseudocode signatures. `Outcome<T>` is a new type: `Done(T)`, `Refused(reason)` (the host proved that nothing
happened), `Unconfirmed(reason, retry_key)` (something may have happened; `retry_key` is Orca's `retry_request`, or for
herdr the dispatch id or message id that recovery reads first), or `Unavailable(reason)` (the host did not
answer a read). A transport failure on a call that changes state is always `Unconfirmed`, never
`Unavailable`. An answer that `wg` cannot parse, or a state name it does not know, is `Unavailable`, never an
empty list. Today these classes exist only as JSON strings and branches in `jobs/launch.rs` and
`automation/sender.rs`; the Orca adapter maps today's results into `Outcome` at its boundary, and the golden test
(section 5) proves that the printed text and the saved rows do not change.

| Capability | Methods | Orca | herdr | tmux (paper) |
|---|---|---|---|---|
| Workspaces | `list_workspaces() -> Inventory{complete, items}`, `workspace_for(path)`, `create_workspace(name, branch, base, parent, setup)`, `name_workspace(id, display)`, `remove_workspace(id)` | native: `worktree list/show/create/set/rm` | native: `worktree create/list/remove`, `workspace rename`; parents come from run rows | `git worktree add/list/remove`; names in run rows |
| Agents in a workspace | `start_agent(workspace, name, kind, args, first_prompt, binding) -> Outcome<AgentRef>` (the adapter owns its pane, readiness wait, and startup recovery), `agent_name(role, seed) -> String`, `agent_state(agent)`, `prompt(agent, line) -> Outcome<()>`, `stop_agent(agent)`, `ensure_running(binding) -> Outcome<()>` | not used: Orca starts workers itself | `tab create` + `agent start` with its waits and trust retry, `wg-`/`wgc-`/`wgs-` names, `agent get`, `agent prompt`, `send-keys`, starts a missing session | `tmux new-window` (window name = agent name), state `unknown`, `send-keys`, `kill-window`, starts a missing tmux server |
| Workers | `start_worker(job) -> Outcome<WorkerRef>`, `follow_up(worker, subject, body)`, `stop_worker`, `worker_state` | native: `orchestration worker-start`, `send --to dispatch:`, `worker-stop`, `worker-show` | default method: mailbox job + `start_agent` + nudge (section 6) | the same default method |
| Mail | `open_asks(effort)`, `reply(ask, body)`, `deliver_page_reply(agent, body)` | native: `orchestration inbox/reply/send` | default method: `fill/mailbox.rs` | default method |
| Wake | `wake(agent)` | native: does nothing (Orca wakes the terminal) | default method: `fill/nudge.rs` through `prompt` | default method, only if `ready_for_input` |
| Observe | `agents(scope) -> Inventory<AgentRow>`, `live_coordinators() -> Inventory<Path>` | native: `agent list` | `agent list` (+ `agent read` tail for `said`) | `tmux list-windows`; a window named for the coordinator |
| Safe input | `ready_for_input(agent) -> bool` | native: `terminal list/read` + choice-menu check | `agent get`: expected name in expected pane, `idle` or `done` | always false |
| Schedules | `install_schedule(kind, effort)`, `show_schedule`, `remove_schedule` | native: `automations create/show/edit/remove` | default method: `fill/duties.rs` in the sender | default method |
| Sender | `sender_status()`, `install_sender()` | the Orca plugin (`orca-plugin/`), unchanged | default method: a launchd job from `scheduled.rs`, labelled per host | default method |
| Remote | `resolve_machine(label) -> Outcome<Machine>` (SSH alias, repo path), a `machine` in the binding | native: `--environment` | `herdr --machine <label>` and `herdr_machines`; mail through `fill/remote.rs` | not in this release |
| Caller | `detect(env) -> Option<Binding>` | `ORCA_AGENT_SESSION_ID` or `ORCA_TERMINAL_HANDLE` | `HERDR_ENV=1` and `HERDR_PANE_ID` | `TMUX`, with no `HERDR_ENV` and no `ORCA_*` |
| Printed commands | `printed_dispatch(...)`, `printed_follow_up(...)` | today's text, byte for byte | `wg` lines (`wg dispatch ... --run` is the only path) | same as herdr |

"Default method" means the trait gives a body that uses the host-neutral parts and the host's own
`start_agent`, `agent_state`, `prompt`, and `ready_for_input`. Orca overrides each of them that it uses with
its native calls.

### 3. Which host acts (owner decision D1: no stored pin)

*   **Orca rows stay where they are; other hosts' rows live apart.** Orca run rows stay in `run.nodes.<key>`,
    written exactly as today. A row of any other host lives in `run.hosted.<host>.nodes.<key>`, with the same
    fields as an Orca row plus its row binding. A shared reader, `host::rows(km)`, yields both, each tagged with
    its host. An older `wg` does not read `run.hosted` (it keeps the key when it saves, because the keymap is an
    untyped JSON value: `cli/src/state/mod.rs:274-290,333`). Schedules follow the same rule:
    `run.effort.autostart` and `run.effort.health_automation` keep the Orca automation id as today; another host's
    schedule lives in `run.hosted.<host>.effort`.
*   **The journal.** Today the journal records `run.nodes` and `run.effort` changes and, when it rotates at its
    size limit, writes a baseline of those two (`cli/src/local/journal.rs:301-332`); `wg run rebuild` starts from
    the latest baseline (`cli/src/local/rows.rs:279-362`). Non-Orca state uses a new record kind, `hosted`, that
    an older reader skips: one record per change of a `run.hosted.<host>` row or schedule, and one `hosted`
    baseline record next to each rotation baseline. `wg run rebuild` restores `run.hosted` from them. Orca journal
    records and baselines do not change. An older `wg run rebuild --apply` replaces the whole `run` object and so
    erases `run.hosted`; this is in the downgrade limits (Non-Functional Requirements).
*   **The binding is saved before the first host action.** `wg dispatch` writes the row into
    `run.hosted.<host>` with its row binding and `step=claim` under the existing job lock, before any host call.
    A crash at any later step leaves a row whose host is known.
*   **The caller's host.** Each `HOSTS` entry has a caller rule that reads only the environment. The rules are
    checked in table order, herdr before Orca: a herdr server started in an Orca terminal passes `ORCA_*` into
    every pane (spike finding 3), and Orca does not run inside herdr. Background jobs put `--host <name>` (and,
    for herdr, `--session <name>`) on their own command line. The Orca automation prechecks keep today's command
    line (no `--host`): with no flag and no detected host, a precheck acts for Orca, as today.
*   **The effective host of a command.** A command's effective host is the caller's host if it has one. A plain
    shell (no caller host) has the effective host Orca, as today; printed mode and every other plain-shell use
    keep today's behavior for Orca efforts.
*   **One admission rule.** Before any write to the effort or any host call, `dispatch`, `claim`, `next`,
    `move`, `cleanup`, `autostart`, and `health` read the set of hosts of the open rows and installed schedules
    from the keymap they already loaded (`run.nodes` gives Orca when it has an open row or an Orca schedule exists;
    each `run.hosted.<host>` with an open row or schedule gives that host). If the set holds a host other than
    the effective host, the command refuses with one message that names the rows and schedules and the steps to
    finish or remove them. A plain shell is refused in the same way when the effort has open non-Orca rows. When
    the set is empty, the effective host can act. `claim` and `dispatch` read the set under the existing job lock,
    so two commands cannot both find an empty set and start on different hosts. The refusal writes nothing to the
    effort; it may write the machine marker file below.
*   **The marker gate (owner decision R1).** `wg` writes `~/.local/state/work-graph/hosts.json` when a non-Orca
    caller runs it, and when it loads a keymap that has a `run.hosted` key (an in-memory key lookup on the keymap
    it already read). The file lists the non-Orca hosts, their sessions, and the plan directories that have
    non-Orca rows or schedules. The machine-wide checks (section 4), the non-Orca doctor lines, and the rollback
    guards run only when this file exists. The per-effort admission rule above needs no file: it runs on the
    keymap in memory. On an Orca-only machine whose keymaps have no `run.hosted` key, the whole new cost is one
    `stat` of the marker file per command plus the trait call (section 5).

### 4. Liveness and start admission across hosts (owner decision D2)

A schedule of one host must not start a coordinator while one runs, or is starting, on another host.

*   **What counts as a coordinator.** For every host, an agent whose working directory, canonicalized, is a
    plan directory (it holds `.wg/plan.json` and `.wg/keymap.json`), whatever its name. This is today's
    Orca rule (`automation/precheck.rs:51-71`) applied to every host, so a coordinator that the owner opened by
    hand in herdr counts.
*   **Reads.** When the marker file lists another host, a precheck asks `live_coordinators()` of every host in
    the file and of Orca (Orca: its existing `agent list`; herdr: `agent list` for each session in the file that
    `herdr session list` shows as running). A session is added to the file by every `wg` call that uses it and
    removed when `herdr session list` has not shown it for 24 hours. If any listed host cannot be read, the
    precheck answers `skip: <host> cannot be read`: an unreadable host is never proof that no coordinator runs.
*   **Admission.** Every precheck of every host decides under one machine lock (the existing `state_lock` helper,
    `cli/src/automation/machine.rs:174-198`, on `wake.json`), from the current lists and the outstanding
    reservations. A `start` decision writes a `starting` reservation for its plan directory in the same step.
    A reservation is settled only by evidence: the coordinator appears in a host's list; or 20 minutes pass in
    which every host in the marker file answered each check and no coordinator appeared, which proves that the
    start failed (an agent that started is listed within seconds); or the owner runs
    `wg wake <plan-dir> --clear`. While any host is unreadable, the reservation stays and every precheck skips
    with `start pending since <time>: <host> cannot be read`.
*   **Machine limit.** The limit of two coordinators counts listed coordinators and outstanding reservations of
    every effort, under the same lock, so two efforts cannot pass it at once.
*   **Known limit.** A coordinator opened by hand is seen at the next read, and, on a machine where herdr was
    never used with `wg`, only after its first `wg` command (D2).
*   On an Orca-only machine none of this runs: the precheck is today's code (marker gate).

### 5. The Orca adapter

`host/orca.rs` is a thin `impl Host for Orca`. Today's Orca functions stay in their current files. **The rule
for them:** their bodies do not change; their visibility can widen to `pub(crate)`; the one piece of inline Orca
code, the `worktree create` call inside `providers::collaboration`, is moved into a function in the same file
with an identical body. The functions are: the four helpers (`automation::machine::orca` with its 30 s time
limit and its lookup of `ORCA_CLI_COMMAND`, then `PATH`, then the app bundle; `jobs::worktree::request` with no
time limit; `workflow::cleanup::orca`; the `worktree create` of `providers::collaboration`), `jobs::worktree::create`,
`machine::agents`, `sender::terminal_ready`, the plugin code in `activity.rs`, and the automation code in
`manage.rs`. Each trait method calls one of them with the same arguments, in the same
order, and maps the result into `Outcome`. Printed commands come from `printed_dispatch` and
`printed_follow_up`, which return today's `println!` text.

**The Orca-path cost contract (owner decision R1).** On a machine without the marker file:

| Unit | Added work | Not added |
|---|---|---|
| Each `wg` command that can see another host's state (`dispatch`, `claim`, `next`, `move`, `cleanup`, `autostart`, `health`, `wake`, `agents`, `doctor`, `update rollback`) | one `stat` of `~/.local/state/work-graph/hosts.json`; in memory: environment lookups for the caller rules, a lookup of the `run.hosted` key in the keymap already loaded, and the admission set of section 3 | any other file read or write, any process, any change to an Orca call |
| Each Orca call site | one dynamic call through the `Host` trait and one conversion of the result into `Outcome` | a change of arguments, order, time limit, lookup, or error handling |
| Each pass of the long-lived `wg agents --wait` | one `stat` of the marker file (so a sender sees a marker written later) | the herdr sender's work |

The cheap gate (the `stat`) runs first; the in-memory checks run only on the keymap that the command loads
anyway. On a machine with the marker file, the Orca path may also make these reads, and no others: the marker
file; under the wake-state lock, `wake.json`; `herdr session list` once and `herdr agent list` once per running
session in the autostart precheck; the `--version` probes of rollback guard 3 in `wg doctor`.

**Golden proof.** The first PR of the implementation (Detailed Implementation Plan) records, on `main` at a
pinned commit, for each command family: every Orca call (argv, stdin, time-limit class), the stdout and stderr,
every file written under the plan directory and `~/.local/state/work-graph/`, and the run rows, including the
error branches of each helper (a lost reply with `--retry-request` replay, a refusal with an error code, a
time-out of the 30 s helper, `ok == false`, `stop_unknown`). A fixture with an old row that has unusual keys
proves that the admission check cannot refuse an Orca effort. On the Linux CI runners the same runs go under
`strace -f -e trace=%file,%process`, which shows every path read or tested and every program started, also
programs started by full path such as the Orca app bundle. Every later PR must show no difference on a machine
without the marker file. Under `strace`, the one allowed new event is the `stat` of `hosts.json`; the
comparison has an allow-list with exactly that path. The macOS runners check everything except the `strace`
part, and a Rust unit test checks the marker call count on every runner (Detailed Implementation Plan,
decision 17 and F3).

### 6. The herdr adapter

*   **Binary and row binding.** `HERDR_CLI_COMMAND`, else `herdr` on `PATH`. Every call passes `--session <s>`
    from the row binding, or `--machine <label>` for a remote worker (herdr forbids both).
*   **Names.** herdr accepts an agent name only if it matches `[a-z][a-z0-9_-]{0,31}` and is unique among the live
    agents of one server. `wg` makes every herdr dispatch id itself as `wg-` plus 12 random lowercase hex
    characters, and uses it as the agent name. Scheduled agents get `wgc-` (coordinator) or `wgs-` (status check)
    plus the first 10 hex characters of a hash of the plan directory path, never the effort slug. A
    contract test checks every generated name against the rule.
*   **Workspaces.** `herdr worktree create` makes each lane parent and child at the path that
    `jobs/worktree.rs::names` computes today. Lane and child relations come from the run rows, not from host
    nesting; the Orca adapter keeps its own `parentWorktreeId` checks. `list_workspaces` returns
    `complete: false` when herdr did not answer, and cleanup records a removal only after a complete list that
    lacks the worktree, or after `remove_workspace` returns `Done`.
*   **Worker start: job first, agent second.** The default `start_worker` (shared by every host without native
    workers) does, recording `step` before each:
    1.  `stage`: write the worker file and the spec file into the worker worktree, and put a `job` message (id =
        dispatch id) in the worker's inbox. On a remote machine this is one `wg mail import` there (section 9).
    2.  `trust`: trust the worktree for the agent on the machine that runs it (section 7).
    3.  `agent`: `Host::start_agent` with the first prompt `wg: new job (work-graph worker protocol). Run wg mail
        read.`, passed as the agent's initial prompt argument, so the first turn needs no nudge on any host. The
        herdr adapter first runs the repository's setup script in the new worktree (step `setup`, Detailed
        Implementation Plan, decision 11), then `herdr tab create` in the worktree's workspace with the dispatch
        id as the tab label (one tab per worker), a wait of up to 30 s for the shell (a pane without a shell in the
        foreground is `Refused`), then
        `herdr agent start <name> --kind <agent> --pane <pane> -- <model and effort args> "<first prompt>"`.
    4.  `wake`: only when the agent kind has no initial prompt argument, one nudge (section 8).
    The worker's first act is `wg mail read`, which shows the job and records an `accepted` message keyed by the
    dispatch id. Recovery after a lost reply reads facts before it acts:
    *   after a lost `tab create`: list the workspace's tabs and reuse the tab whose label is the dispatch id;
    *   after a lost `agent start`: `agent get <dispatch-id>`; if no agent has the name, read the pane before any
        new `agent start`; a pane with a live agent under another name is reported, not reused;
    *   agent exists and job accepted: the start is complete; agent exists, no acceptance: nudge after the retry
        delay; never start a second agent.
    Inside the herdr adapter: a startup that stops at an unknown dialog (`agent_not_ready`) is reported with the
    screen tail and the step, never answered; if the screen shows the trust dialog, the adapter sets the trust
    entry again once (section 7) and retries the start once.
    For a coordinator, herdr stops an idle or done anonymous Claude only when it matches the coordinator's
    recorded launch, then starts it once more under its name.
*   **Observe.** `herdr agent list` gives name, pane, cwd, state, and title. `said` comes from an `agent read`
    tail, else empty (the page treats it as optional). States: `working` and `blocked` as today; `idle` and
    `done` ready only together with `interactive_ready: true` and the expected name in the expected pane;
    `unknown` alive for liveness and not ready for input.
*   **Stop.** Send `ctrl+c`, read `agent get`, and repeat up to four times with a 2 s pause, until the agent has
    left the pane. Only then is a stop that still shows the agent `stop_unknown`, like Orca's.

### 7. Folder trust for a herdr worker (author decision)

The spike showed Claude stopping at its folder-trust dialog in a new worktree. Orca solves this today by trusting
each specific worktree path in the agent's own config before the start (found in the Orca app bundle): for
Claude it sets `projects["<path>"].hasTrustDialogAccepted = true` in the active Claude config file, leaves the
file unchanged when the path is already trusted, and refuses when `projects` is not an object; for Codex it
passes `-c projects={"<path>"={trust_level=...}}` on the command line.

`host/fill/trust.rs` scopes trust to the canonical worktree path for every worker that `wg` starts on a non-Orca host.
If local canonicalization fails, it uses the given path. For a remote Claude worker, the trust entry uses the path
resolved on the worker's machine. For a remote Codex worker, the caller must supply the canonical remote path
because the trust key uses the request path as given.

*   **Claude:** find the config file (`$CLAUDE_CONFIG_DIR/.claude.json`, else `~/.claude.json`) on the machine
    that runs the worker. Under an exclusive lock on a sibling lock file, read it, set
    `hasTrustDialogAccepted: true` for the exact worktree path only, and write it back through a temporary file
    and rename. Refuse when the file is not valid JSON or `projects` is not an object. Never touch another key.
    For a remote worker, the same code runs on that machine as `ssh <alias> wg host trust --agent claude
    --path <path>`.
*   **Codex:** pass `-c projects={"<path>"={trust_level="trusted"}}` as agent arguments for this start only.
    Pass `-c check_for_update_on_startup=false` to skip the startup update prompt.
    Without an approval-free `agent_args.codex` setting, a herdr Codex worker stops at the first Git commit in a
    linked worktree.
*   **Other kinds:** refuse the start with "no trust rule for agent <kind>" until a rule exists.
*   **No global bypass.** `wg` never passes a flag that skips trust or permission checks for all folders.
    This rule applies to the flags `wg` selects on its own. The human's `agent_args` may contain such a flag.
    For every non-Orca start, append the configured arguments for the agent kind after the arguments that
    `wg` selects, before the first prompt.

*   **The lock covers `wg` only.** Running Claude processes rewrite their config without the lock, and can write
    an older copy over the new entry. Orca has the same race. `wg` reads the file again just before
    `agent start` to confirm the entry, and section 6 sets it once more when the start stops at the trust dialog.

Reason: this is what Orca already does for the same worktrees, it trusts only the folder that `wg` created for
the job, and it keeps the agent's own prompt for every other folder. The rejected options are in Alternatives
Considered.

### 8. Mail, nudge, and the worker protocol (hosts without native mail)

*   **Paths.** All mail paths are in one place: `<worktree>/.wg/mail/in/` (inbox), `<worktree>/.wg/mail/out/`
    (outbox), `<worktree>/.wg/mail/sent/`, and `<worktree>/.wg/mail/handled.json`, where `<worktree>` is the
    agent's own worktree: the plan directory for the coordinator, the child worktree for a worker. The
    worker file is `<worker worktree>/.wg/worker.json`. Every agent writes only to its own outbox and reads only
    from its own inbox. A message holds `id` (random, 12 hex), `type` (`job`, `accepted`, `question`,
    `escalation`, `worker_done`, `reply`, `follow_up`, `page_reply`), `from`, `to`, `dispatch`, `in_reply_to`,
    `created_at`, and `body`. Files are written to a temporary name and renamed.
*   **Kept out of git.** `wg` creates a worker's `.wg/` folder and adds `.wg/` to the clone's shared exclude file
    before it writes the first file there, on whichever machine holds the worktree, with the existing helper that
    worker settings use (`cli/src/workflow/settings.rs:55-103`): it finds the exclude file with
    `git rev-parse --git-path info/exclude`, locks it, and refuses when a `.gitignore` rule overrides it. It never edits a worker worktree's `.gitignore`. (Today `wg` adds `.wg/` to the
    `.gitignore` of the plan directory, `cli/src/state/mod.rs:223-272`; that behavior does not change.) A
    test checks that `git status --porcelain` in a worker worktree is empty after a herdr dispatch.
*   **Worker file, not environment.** Worker commands find the effort, the dispatch, and their own worktree from
    the worker file (walking up from the working directory), so a root pane, a new tab, and a remote machine
    behave the same.
*   **Delivery.** `deliver_pending(effort)` copies each new outbox file into its recipient's inbox (through
    `fill/remote.rs` for a remote worker) and then moves the source to `sent/`. A message id already in the
    recipient's inbox, `sent/`, or handled set is not copied again, and `wg mail import` on the receiving machine
    applies the same rule. `wg next` and the sender pass both call it for local worktrees, under one per-effort
    mail lock (the `state_lock` helper on `<state folder>/mail/`), so two drivers never deliver the same file at
    once; local mail still moves while the sender is down. Remote mail moves only in the sender (section 9).
*   **Who records what.**

    | Transition | Done by | Key |
    |---|---|---|
    | message saved in an outbox | the writer (`wg mail ask`, `escalate`, `done`, `reply`, `send`, the sender for a page reply) | message id |
    | message copied to an inbox | `deliver_pending` | message id |
    | message shown to an agent | `wg mail read` (worker) or `wg next` (coordinator); both write a `read` receipt for each `job`, `follow_up`, `reply`, `page_reply`, `question`, and `escalation` they show (never for `read`, `accepted`, or `worker_done`; decision 13), which the nudge rule uses | message id |
    | a worker took a job or a follow-up | `wg mail read`, which writes an `accepted` message | dispatch id + job or follow-up id |
    | a reply to a question | `wg mail reply` (refuses a second reply to the same question unless `--again`) | `in_reply_to` |
    | a worker finished a job | `wg mail done` (a second one for the same job is shown as a duplicate and changes nothing) | dispatch id + job id |
    | the coordinator acted on a message | `wg done`, `wg move`, `wg claim`, `wg mail reply`: `handled.json` gets `acting` before the effect and `done` after it | message id |

    A worker that stops after `wg mail read` showed it a follow-up has an `accepted` message and no
    `worker_done`; that is a lost worker, handled by today's recovery (`recovery.md`, "Worker lost"), as for Orca.
    On a coordinator restart, an `acting` entry is shown again with a note to check its effect; the keys above make
    a repeat harmless where the effect has a stable key and a result that `wg` can check: a claim (the run row and
    the label), a move (the Linear status), a reply (`in_reply_to`), a finish (the job id). A Linear comment that
    `wg` writes as part of an effect carries the marker `<!-- wg:msg:<id> -->`, and the replay looks for it before
    it writes the comment again. An `acting` entry whose effect cannot be checked stays visible in `wg next` until
    the coordinator resolves it. Exactly once holds for these effects. It does not hold for an action
    the coordinator takes outside `wg` (for example a manual GitHub comment); `host-herdr.md` says so.
*   **Nudge.** `fill/nudge.rs` sends one fixed, content-free line through `Host::prompt`: for the coordinator
    `wg: new mail. Run wg next <plan-dir>.`, for a worker `wg: new mail. Run wg mail read.` It sends only when the
    target has unread mail and `ready_for_input` is true, and records `nudged_at`. If the mail is still unread
    after the retry delay (default 120 s) and the target is ready again, it sends the same line again, whatever the
    target did in between: unread mail is the only test. A duplicate nudge costs one short turn and no state
    change. A wave of finishes causes one nudge per retry delay, not one per message. herdr's `agent_prompted`
    answer proves only that herdr queued the line; the `accepted` message or the handled set proves that the mail
    was read. A host whose `ready_for_input` is always false (tmux) sends no nudge: its agents check mail at the
    end of each turn, as the worker protocol says, and its coordinator waits with `wg next --wait`.
*   **Commands.** Workers: `wg mail read`, `wg mail ask "<question>"`, `wg mail escalate "<reason>"`,
    `wg mail done "<summary>"`. Coordinator: `wg mail reply <plan-dir> <msg-id> --body-file <f> [--again]` and
    `wg mail send <plan-dir> <key> --subject <s> --body-file <f>` (follow-up jobs; `wg claim --send` calls it for a
    non-Orca row). For an Orca effort `wg mail` refuses: "this effort uses Orca mail".
*   **Worker protocol text.** `skills/work-graph/references/worker-protocol.md` holds the instructions that Orca's
    preamble gives an Orca worker (read the job, ask, escalate, finish once, no subagents), plus "run
    `wg mail read` at the end of each turn" for hosts without a nudge. The adapter puts it at the top of the spec
    file with the marker line `work-graph worker protocol`, which `wg usage` recognizes. An Orca spec never
    contains it.

### 9. Remote workers (owner decision D3)

*   **Placement.** A worker runs on a herdr machine when the node or the plan sets
    `agents.worker.machine = "<label>"` or `wg dispatch --machine <label>`. `<label>` is the herdr machine profile
    (`herdr machine list`). The installation config adds what herdr does not know:
    `herdr_machines.<label> = { ssh = "<ssh host alias>", repo = "<path of the clone on that machine>" }`. Paths on
    the two machines can differ; the worker file holds the worker's own path. `wg doctor` checks that
    `herdr machine status <label> --json` and `ssh <alias> hostname` name the same machine.
*   **Version.** `wg mail version` prints the number of the work between two machines. Before `wg` prepares a
    worker, `ssh <alias> wg mail version` must print the same number; else the dispatch refuses. The bodies of the
    mail have their own number, so mail of a worker that runs during an update continues.
*   **SSH commands.** `wg` runs only these on a remote machine: `wg mail version`, `wg mail export` (read),
    `wg mail ack`, `wg mail import`, `wg host prepare-worker`, `wg host trust` (these four change state), and
    `hostname` (doctor). Every SSH call has `ConnectTimeout=10` and a 30 s overall limit. `wg next` makes no SSH
    call; it shows remote state from the sender's state file.
*   **Start.** One `wg host prepare-worker` on the remote machine does the `stage`, `setup`, and `trust` steps and
    the git and stax steps (Detailed Implementation Plan, decision 14); then `herdr --machine <label>` creates the
    workspace and starts the agent.
*   **Mail, batched per machine.** On each sender pass, for each remote machine with open rows: one
    `wg mail export --worktree <p1> --worktree <p2> ...` (prints the new outbox files of every listed worker
    worktree as JSON lines, moves nothing), the coordinator's machine saves each message by id, then one
    `wg mail ack <ids>` (moves them to `sent/`), and, when there is mail for that machine, one `wg mail import`
    with all of it. So a pass makes at most three remote commands per machine, over one shared SSH connection
    (OpenSSH connection sharing with a control socket under `~/.local/state/work-graph/ssh/`). A crash between
    export and ack repeats the export, and the ids make it harmless. The worst-case delay of a remote question is
    one sender pass plus the SSH time, when the machine answers.
*   **Pass budget.** Each sender pass does local mail and due duties first, then remote machines, with a remote
    budget of 20 s per pass. A machine whose calls do not finish in the budget is carried to the next pass, and
    the next pass starts with the machines that waited longest. The 10 s pass and the 5-minute duty cadence are
    targets: a pass with remote work can take up to about 30 s, so a duty can start up to one pass late.
*   **Failure.** A failed read (`export`, `agent read`) is `Unavailable`, never "no mail". A failed call that
    changes state (`worktree create`, `tab create`, `agent start`, `ack`, `import`, `host trust`) is
    `Unconfirmed`; recovery reads the remote state first (`worktree list`, `tab list`, `agent get`, the inbox ids)
    before any retry. `wg next` prints the machine, the failed stage, and the age of the last good contact. An
    unreachable machine does not delay the other machines or the local work of the pass beyond its time limit.
*   **Ship point.** Remote workers land in their own PR after single-machine herdr works (Detailed Implementation
    Plan), so herdr on one machine can be used before they land.

### 10. Schedules and the sender for hosts without them

*   **One sender per host per machine.** `wg agents --install` from a non-Orca caller writes a launchd job through
    `scheduled.rs`: `wg agents --host <name> --wait` in a loop, with `KeepAlive`, a per-host label, lock file, and
    state file (`agents-<host>.json`), separate from the Orca plugin's. It serves every session that the marker
    file lists for its host, and every effort under `tick_roots`; it serves only rows whose host equals its own
    (a row in `run.nodes` is Orca). The Orca sender keeps one `orca agent list` per scan, as today.
*   **One publisher per effort.** The page keeps one agent snapshot and one reply sender per effort and account
    (`server/link.ts:948-976`). So each effort has one publishing host, its effective host: the host of its open
    rows and schedules; else the host of its live coordinator; else Orca. A sender publishes snapshots, also empty
    ones, and takes page replies only for efforts whose publishing host is its own; for other efforts it does
    nothing. At a handover (the last row of one host closes and a row of the other opens), the old host's sender
    stops on its next pass because the rule no longer names it, and the page's existing sender-id check rejects a
    late publish from it. A test runs both senders on one machine with the last Orca row removed while the herdr
    sender is active.
*   **Duties run in the sender.** `wg autostart --install` and `wg health --install` from a non-Orca caller record
    the schedule in `run.hosted.<host>.effort` and make sure the sender is installed. Every 5 minutes (the same
    cadence as Orca's autostart automation), a sender pass runs `fill/duties.rs`: the existing `wg wake` and
    `wg health --due` prechecks (section 4 included) for each such schedule. On `start`, it calls
    `Host::start_agent` in the core (or health) worktree's workspace, creating the workspace first when there is
    none, with the name of section 6 and today's prompt text (`automation/manage.rs::autostart_prompt`,
    `health_prompt`) as the first prompt. On herdr, a Claude coordinator starts without that prompt, and the adapter
    sends it with `herdr agent prompt` after `agent start` reports readiness: herdr binds the requested name only at
    readiness, and a long first prompt keeps Claude working past the start limit. Only the agent that the same start
    launched gets the prompt. If the send fails and no turn started, the adapter stops that coordinator and reports
    it, so the next sender pass starts it again with the prompt; wg never sends a first prompt twice. `wg autostart --install` and
    `wg health --install` refuse for an effort that is not under `tick_roots`, because no sender pass would see it.
*   **The host server.** A duty or a sender pass calls `Host::ensure_running(binding)` first. For herdr, a session
    that is not running is started headless (`herdr --session <s> server`, detached, the way the spike started
    it), and the sender logs that it did. If the start
    fails, the duty answers `skip: herdr session <s> is not running and could not be started`, and `wg next` and
    `wg doctor` report `fail`. So autostart recovers after a reboot, as Orca's does once the Orca app runs.
*   **Heartbeat.** A non-Orca sender writes its time to its state file on each pass. For a non-Orca effort only,
    `wg next` prints `warn sender: <host> sender last ran <age> ago` when it is older than 2 minutes, and
    `wg doctor` reports it.
*   **No herdr plugin.** The spike on machine B showed that a launchd process reaches the named session and can
    start agents (spike finding 1), so the release archive does not change.

### 11. Skill, doctor, page

*   **Skill.** The Orca text stays. `SKILL.md` gets one line: "`wg doctor` and `wg next` print the host. Under a
    host other than Orca, read `references/host-<name>.md` in place of each `orca` command." `host-herdr.md` lists,
    per section of `jobs.md`, `recovery.md`, `review-and-merge.md`, `ordering.md`, `setup.md`, `health.md`,
    `page.md`, and `collab.md`, the command that replaces each Orca command. Two new `wg` verbs exist because only
    `wg` knows which agent, session, and machine belong to a dispatch: `wg host workers <plan-dir>` (the recovery
    listing) and `wg host stop <plan-dir> <key>`. The full list of new verbs and flags: `wg mail read|ask|escalate|
    done|reply|send|export|ack|import|version`, `wg host workers|stop|start-reviewer|trust|prepare-worker` (the last
    two are internal), `--host` and `--session` on `wg agents`, `wg wake`, and `wg health`, `--clear` on `wg wake`,
    `--machine` on `wg dispatch`, and `--mail` on `wg done`, `wg move`, `wg claim`, and `wg mail reply`.
    `wg next --wait` already exists.
*   **Doctor.** Without the marker file, `wg doctor` prints today's lines. With it, doctor adds for each host in the
    file: its tool version against the tested range (Risks and Mitigations), each session running, sender
    heartbeat, a trust rule for each configured worker agent, and each configured remote machine's
    `wg mail version` and identity (section 9; 10 s limit; an unreachable machine is a warning, not a failure).
    The rollback check of Non-Functional Requirements also runs here.
*   **Page.** The agent rows of `/api/link` get an optional `agent_host` field, sent only for non-Orca rows (the
    sender hello already has a `host` field for the machine name). The page shows "answer this agent in <host>"
    with Orca as the default text, so Orca rows render as today. Page reply outcomes stay `delivered`, `refused`,
    and `unconfirmed`, with today's meanings (CUJ 5). This is an additive, optional contract change
    (`wg contract --write`).

### 12. The third host on paper: git worktrees + tmux

A tmux host is: `host/tmux.rs` with `impl Host for Tmux` (`git worktree add/list/remove`;
`tmux new-window -d -c <path> -n <dispatch-id> '<agent> <args>'` with the window name as the idempotency key;
`tmux capture-pane -p` for `said`; `agent_state` always `unknown`; `ready_for_input` always false; `prompt` through
`tmux send-keys`; `live_coordinators` from window names), one entry in `HOSTS` (name `tmux`, caller rule `TMUX`
set and no `HERDR_ENV` or `ORCA_*`, constructor, binding codec for the tmux socket and session), and
`skills/work-graph/references/host-tmux.md`. Its `start_agent` passes the first prompt as the agent's initial
prompt argument, so a new worker gets its first turn without a nudge. It inherits the default methods for workers,
mail, wake, schedules, and sender, and the per-host rules of sections 3, 4, 10, and 11, which loop over `HOSTS`.
Remote workers are herdr-only in this release (`resolve_machine` returns `Refused` for tmux). No file in
`jobs/`, `automation/`, `workflow/`, or `host/fill/` changes. Two capabilities degrade, and `wg doctor` says so:
page replies are refused (no ready signal), and there is no nudge: agents check mail at the end of each turn, the
coordinator waits with `wg next --wait`, and a follow-up job for an idle tmux worker waits until someone starts a
turn in its window (`wg next` prints that line).

**Proof.** The contract tests (`cli/tests/host_contract.rs`) include a test-only host, `host/testhost.rs`, compiled only for tests. It
registers one `HOSTS` entry with a row binding that has no herdr fields, and runs the real default paths:
`start_worker`, the sender pass with page publishing, a duty start with `ensure_running`, a restart from a saved
row, and a nudge, with no edit outside its own file and its entry. A second test-only entry with no ready signal proves the first turn
of a worker without a nudge. This is the executable form of Goal 4.

### 13. Where this design touches the plan-review design

The plan-review design (`docs/designs/plan-review-mode/` on its own branch) starts reviewer workers, changes
`wg doctor`, and changes `wg agents --install` and the release contents. Here: its reviewer start goes through
`Host::start_worker`, so it works on both hosts; its doctor checks for Orca's own skills (`orca-cli`,
`orchestration`) run only when the Orca host is present; this design adds no release folder, so the two do not
compete for the release verifier's bridge. The two designs must agree on the order of the `wg doctor` sections.

## Alternatives Considered

The author rejected each option below with the reason given; a label such as (D1) marks a rejection that follows
an owner decision.

### Alternative A: one host pinned per effort at `wg load`

*   **Pros**: one value to read; simple for background jobs.
*   **Cons**: goes stale in five ways: a second coordinator from an old Orca autostart, orphaned Orca mail and
    retry ids, two senders that serve the same effort, a pin copied to collaborators by `wg join`, and a wrong pin
    from inherited `ORCA_*` in herdr panes.
*   **Reason for Rejection**: the host is a property of each job and schedule, and a second
    copy of it at the effort level is the source of every stale case.

### Alternative B: a machine-local effort pin plus `wg host set`

*   **Pros**: the host is visible in one place; an explicit switch command.
*   **Cons**: still a second copy of what the open rows say; needs its own refusal and migration rules.
*   **Reason for Rejection** (D1): derive the host from the caller and the open rows instead.

### Alternative C: refuse autostart on one host while the other host is present

*   **Pros**: no herdr read in the Orca precheck.
*   **Cons**: the owner uses both hosts on the same machines, so autostart would be off for the owner.
*   **Reason for Rejection** (D2): accept one herdr read per known session, only where the
    marker file lists herdr.

### Alternative D: merge the four Orca call helpers into one

*   **Pros**: less code.
*   **Cons**: a 30 s limit on `worktree create --setup run` or `worker-start` can kill a slow success and turn it
    into a retry; removing the limit lets a hung `agent list` block a precheck.
*   **Reason for Rejection**: it changes Orca behavior. A later refactor can merge them only with
    the golden test green.

### Alternative E: send message text through herdr prompts

*   **Pros**: no mailbox files.
*   **Cons**: herdr has no idempotency ids and a timed-out prompt may still have typed; a retry duplicates a reply, a
    loss drops it, and a burst of finishes costs one coordinator turn each.
*   **Reason for Rejection**: content goes through files with ids, and the prompt is a fixed,
    coalesced nudge.

### Alternative F: Linear comments or the page as the remote mail transport

*   **Pros**: both machines already reach Linear; the page has a live link.
*   **Cons**: Linear rate limits are shared with `wg next` and the page, and agent mail adds noise to issue history.
    The page is off by default (AGENTS.md "Hosting") and cannot be a required path.
*   **Reason for Rejection** (D3): pull over SSH, which herdr machines already need.

### Alternative G: a second launchd scheduler that copies Orca automations, and a herdr plugin

*   **Pros**: a one-to-one copy of Orca's automation and plugin model.
*   **Cons**: `wg tick` already installs a launchd job that scans every effort; a plugin folder in the release needs a
    bridge release, because the verifier accepts only `wg`, `skills/work-graph/...`, and `orca-plugin/...`.
*   **Reason for Rejection**: duties in the sender's launchd job do the work, and the spike on machine B
    showed that launchd reaches herdr.

### Alternative H: wrap every Orca command of the skill in a host-neutral `wg` command

*   **Pros**: one skill text for every host.
*   **Cons**: changes the wording and the commands that Orca users run today; adds a layer on the Orca path.
*   **Reason for Rejection**: keep the Orca text, add `references/host-herdr.md`, and add `wg`
    verbs only for what herdr lacks.

### Alternative I: a runtime capability registry, or adapters as external executables

*   **Pros**: a host could mix native and filled capabilities; a third party could ship an adapter without a
    release.
*   **Cons**: no host needs a mix; an external protocol adds a JSON boundary and versioning to the Orca path; only
    this repository writes adapters, so a plugin boundary would have no user.
*   **Reason for Rejection**: one trait, in-tree adapters, one static `HOSTS` table.

### Alternative J: folder trust by a global flag, or by answering the dialog

*   **Pros**: a global flag (skip permission or trust checks) needs no config write; answering the dialog with
    `send-keys` needs no knowledge of the agent's config.
*   **Cons**: a global flag trusts every folder the agent opens, not only the job's worktree. Typing into a dialog
    relies on screen text that changes between agent versions, and can select the wrong choice.
*   **Reason for Rejection**: trust the exact worktree path in the agent's own config, as Orca
    does.

### Alternative K: mirror the herdr adapter in the Python oracle

*   **Pros**: one more independent check of herdr behavior.
*   **Cons**: doubles the work of each herdr change; the external process is faked in both suites anyway.
*   **Reason for Rejection** (D4): the oracle covers host-neutral logic and the Orca adapter.

### Alternative L: literal zero new work on the Orca path

*   **Pros**: not even a `stat` on an Orca-only machine.
*   **Cons**: Orca commands could never check for another host's rows, so an Orca command run in a herdr effort
    would not refuse (CUJ 3 protected from one side only), and every gated command would need a second, herdr-only
    code path.
*   **Reason for Rejection** (R1): one `stat` per command and in-memory checks do
    not make Orca worse in features, reliability, or speed.

### Alternative M: move today's Orca functions into `host/orca.rs`

*   **Pros**: all Orca code in one file.
*   **Cons**: about 20 call sites and four helpers move at once; the diff of the priority host's code is large and
    hard to review, and the golden test only covers the branches it has fixtures for.
*   **Reason for Rejection**: a thin adapter calls the functions where they are; their bodies do
    not change (Technical Plan, section 5, "the rule for them").

### Alternative N: keep non-Orca rows in `run.nodes` with a `host` field

*   **Pros**: one place for every row.
*   **Cons**: an older `wg` reads such a row as an Orca row; its cleanup can match the worktree by path or branch
    and remove it, or mark it gone, without using the dispatch id.
*   **Reason for Rejection**: non-Orca rows live in `run.hosted.<host>`, which an older `wg` does
    not read (Rollback guard 1).

--------------------------------------------------------------------------------

## Non-Functional Requirements

*   **Security and privacy.**
    *   `fill/trust.rs` writes into the user's Claude config. It changes one key for one path, under a lock that
        covers `wg` writers only, through a rename, and refuses on a malformed file. It never removes trust and
        never trusts a parent folder.
    *   Remote calls use the user's own SSH config and keys. `wg` passes no secrets over SSH and runs only the
        commands listed in section 9.
    *   Mail files can hold questions and replies about the code. They stay in each worktree's `.wg/` folder, which
        the clone's shared exclude file keeps out of git (section 8), and are not logged.
*   **Performance and tokens.**
    *   Orca, on a machine without the marker file: one `stat` per command and one trait call; no new Orca call,
        file, or process (Goal 1, R1). With the marker file: the checks of sections 3 and 4.
    *   herdr: one `agent list` per sender pass per session; per remote machine, at most one SSH connection setup
        and three remote commands per sender pass; at most one nudge per agent per retry delay while it has unread
        mail.
*   **Rollout.** No release layout change and no bridge release. Non-Orca support is off until a non-Orca caller
    runs `wg`; Orca users see no new file, job, or output.
*   **Rollback.** An older `wg` does not know other hosts. Guards, in the order they act:
    1.  **Storage boundary.** Non-Orca rows and schedules live in `run.hosted.<host>` and their journal entries use
        keys that an older `wg` skips (section 3). This protects the paths that read run rows: for an older
        binary, a herdr node has no run row, so its `wg dispatch` refuses on the Linear status and the claim label
        ("node already claimed"), and its node cleanup finds nothing to remove. `wg next` may print
        `In Progress with no run row`, a visible line that changes nothing by itself. It does **not** protect two
        other paths: lane cleanup, which finds lane worktrees by branch name and Linear status
        (`cli/src/workflow/cleanup.rs:203-225`), and an Orca autostart, whose older precheck reads only Orca and
        can start a second coordinator while a herdr coordinator runs. Guards 2 and 3 cover them for downgrades
        made through `wg`.
    2.  **`wg update rollback` refuses** (it runs in the new binary). Before it switches `current` to `previous`
        (`cli/src/update/mod.rs:509-521`), it reads the version of the `previous` generation from its manifest. If
        that version is older than the first release with host support, and the marker file lists a coordinator
        worktree with an open non-Orca row, a non-Orca schedule, or a live non-Orca coordinator, it refuses and
        names them. The prerequisites it prints: finish or stop the non-Orca jobs, stop the non-Orca coordinators,
        remove the non-Orca sender and schedules, and remove any Orca autostart of those efforts. Without the
        marker file the check is the one `stat`.
    3.  **`wg doctor` refuses** (prints `fail` and exits non-zero) when the marker file lists open non-Orca rows or
        schedules and it finds an older `wg` where that work runs: the binary named in a non-Orca sender's or
        `wg tick`'s launchd plist, or a different `wg` earlier on `PATH` than the running one. It runs `--version`
        of each of these. A configured remote machine with an older `wg` is a failure when it answers and a warning
        when it does not answer within 10 s.
    **What `wg doctor` cannot detect:** a downgrade made outside `wg` (running an older `install.sh`, copying an
    older binary over the managed one, or `WG_UPDATE_PIN` set to an older version and applied by the next
    background check before any doctor run), an older `wg` started by its full path from a shell, and a machine
    that `wg` has never contacted. In those cases the current binary is no longer the one that runs, so it cannot
    refuse; guard 1 still keeps the older binary away from herdr run rows, but not from lane cleanup, an Orca
    autostart, or an older `wg run rebuild --apply`, which erases `run.hosted` (section 3, "The journal"). The README states the prerequisites of guard 2 for any downgrade below the host release. Orca
    efforts are not affected: their rows do not change.

## Risks and Mitigations

| Risk | Effect | Mitigation |
|---|---|---|
| herdr is pre-1.0 (0.9.x); a release renames a JSON field or a state | `live_coordinators()` could return an empty list, and a precheck could start a second coordinator | Tested range: herdr 0.9.5 up to the next minor version. An answer `wg` cannot parse, or an unknown state name, is `Unavailable`, never an empty list (section 2). `wg doctor` warns outside the tested range. The contract tests run against JSON recorded from 0.9.5. |
| The herdr server is not running (reboot, logout, crash) | Duties and the sender cannot act | The sender starts the named session headless and reports when it cannot (section 10). |
| A running Claude process overwrites the trust entry | The worker stops at the trust dialog | Re-read before `agent start`; set once more and retry once on the dialog (sections 6 and 7). |
| A remote machine is slow or unreachable | Its workers' mail waits | Per-call limits (section 9); the machine's state is `Unavailable` and does not delay other machines; `wg next` shows the age of the last good contact. |
| Mailboxes grow | Disk use and slower scans | `sent/` and `handled.json` entries older than 14 days whose dispatch is settled are removed by the sender; a worker worktree's mail goes with the worktree at cleanup. |
| A launchd environment cannot reach herdr on machine A or start Codex | herdr parity fails on that machine or agent | Release gate below. |

**Release gate for the untested items.** The herdr release is not offered to users (README, `wg doctor` range)
until E2E steps 1 to 4 of the Verification Plan pass on the owner's machines: the launchd spike on machine A and a
Codex worker start (step 4), a worker on machine B through `herdr --machine` (step 2), and the single-machine run
(step 1).

## Additional Resources

*   [inventory.md](agent-host-abstraction/inventory.md): every Orca dependency, with call sites.
*   [concepts_brief.md](agent-host-abstraction/concepts_brief.md): the Goldfish brainstorm synthesis, owner decisions D1 to D5, and the
    spike result.
*   herdr docs: https://herdr.dev/docs (socket API, agents, CLI reference), and `herdr --skill`.

## Future Improvements

*   Use herdr's `events.subscribe` (`pane.agent_status_changed`) in the sender instead of polling `agent list`.
*   Merge the Orca transports behind one function with an explicit per-call time limit, once the golden test exists.
*   A Linux sender and tick (systemd user units) for herdr.

--------------------------------------------------------------------------------

## Detailed Implementation Plan

The work lands as a stack of PRs in this order. Each PR keeps every suite green. From PR 2 on, the Orca golden
test (F2) shows no difference; the marker `stat` is not in the trace and is checked by a Rust unit test (F3).

1.  **PR 1, golden Orca traces** (tests and CI only).
2.  **PR 2, the trait and the thin Orca adapter.** `cli/src/host/`, the `HOSTS` table, the marker gate, the Orca
    adapter, module visibility; call sites go through the trait. Orca function bodies do not change (section 5).
3.  **PR 3, storage and admission.** `run.hosted`, the merged row view, the journal records, caller rules, the
    admission rule at every entry point, the rollback guards. The marker file is read but never written in this PR.
4.  **PR 4, herdr transport and cross-host liveness.** The herdr adapter's own calls (workspaces, `start_agent`
    with its waits and recovery, names, stop, observe, `ensure_running`), worker setup, and trust; and, with the
    first working herdr reads, marker writing, cross-host liveness, and reservations (section 4, decision 8),
    so no binary writes a marker before it can read herdr.
5.  **PR 5, job-first start and mail.** `start_worker`, the mailbox, receipts, acceptance, the nudge, the worker
    protocol, `wg mail`, `wg host`, the mail binding of `wg done`, `wg move`, and `wg claim`, and every skill
    reference a herdr coordinator needs on one machine.
6.  **PR 6, sender, duties, page.** The herdr sender with publishing and page replies, duties, the herdr server
    start, doctor, and the page and server changes for herdr agent rows. PR 5 and PR 6 together are the
    single-machine ship point, checked by E2E step 1.
7.  **PR 7, remote workers** (its own ship point, E2E step 2).
8.  **PR 8, README and AGENTS.md.**

### Implementation decisions

These settle the choices that the design sections leave to implementation. Each names the PR that applies it.

1.  **Trait shape (PR 2).** Object-safe, in `host/mod.rs`:

    ```text
    trait Host {
      fn name(&self) -> &'static str;
      // workspaces
      fn list_workspaces(&self, repo: &Path) -> Outcome<Inventory<Workspace>>;
      fn workspace_for(&self, path: &Path) -> Outcome<Option<Workspace>>;
      fn create_workspace(&self, req: &WorkspaceRequest) -> Outcome<Workspace>;   // name, branch, base, parent, setup
      fn name_workspace(&self, id: &str, display: &str) -> Outcome<()>;
      fn remove_workspace(&self, id: &str) -> Outcome<()>;
      // workers (Orca: native; others: default bodies in host/fill)
      fn start_worker(&self, ctx: &Context, key: &str, req: &StartRequest) -> Result<u8, String>;
      fn follow_up(&self, ctx: &Context, key: &str, req: &FollowUp) -> Result<u8, String>;
      fn stop_worker(&self, row: &Value) -> Outcome<()>;
      fn printed_dispatch(&self, ...) -> String; fn printed_follow_up(&self, ...) -> String;
      // agents (Orca: not used)
      fn start_agent(&self, req: &AgentRequest) -> Outcome<AgentRef>;
      fn agent_name(&self, role: Role, seed: &str) -> String;
      fn agent_state(&self, agent: &AgentRef) -> Outcome<AgentState>;
      fn prompt(&self, agent: &AgentRef, line: &str) -> Outcome<()>;
      fn ensure_running(&self, binding: &Value) -> Outcome<()>;
      // observe and replies
      fn agents(&self, scope: Scope) -> Outcome<Inventory<AgentRow>>;
      fn live_coordinators(&self) -> Outcome<Inventory<PathBuf>>;
      fn ready_for_input(&self, agent: &AgentRef) -> bool;
      fn open_asks(&self, effort: &Effort) -> Outcome<Vec<Ask>>;
      fn reply(&self, ask: &Ask, body: &str) -> Outcome<MsgRef>;
      fn deliver_page_reply(&self, effort: &Effort, reply: &Value) -> Value;      // today's JSON outcome
      // schedules and sender
      fn install_schedule(&self, kind: ScheduleKind, effort: &EffortRef) -> Result<String, String>;
      fn show_schedule(&self, kind: ScheduleKind, effort: &EffortRef) -> Result<String, String>;
      fn remove_schedule(&self, kind: ScheduleKind, effort: &EffortRef) -> Result<String, String>;
      fn sender_status(&self) -> Lines; fn install_sender(&self, approve: Option<&str>) -> Result<String, String>;
      fn resolve_machine(&self, label: &str) -> Outcome<Machine>;
    }
    ```

    `start_worker` and `follow_up` return today's exit code and print today's lines, because for Orca they are the
    existing `jobs::launch::launch` path; the trait boundary for Orca workers is the call of `launch`, not the
    `orca` subprocess inside it. Methods that a host does not use return `Refused("not used by <host>")`.
2.  **Orca call-site map (PR 2).** Each current Orca entry point and the trait method that calls it:

    | Today | Trait method |
    |---|---|
    | `jobs::worktree::{request, create}` (list, create, set) | `list_workspaces`, `create_workspace`, `name_workspace` |
    | `jobs::launch::launch` with `start_args` (worker-start) | `start_worker` |
    | `jobs::launch::launch` with the `orchestration send` args | `follow_up` |
    | `jobs::launch::print_worker_commands`, the dispatch `println!` block | `printed_dispatch`, `printed_follow_up` |
    | `workflow::cleanup::orca` (list, rm) | `list_workspaces`, `remove_workspace` |
    | `workflow::settings` rename | `name_workspace` |
    | `providers::collaboration` inline `worktree create` (moved into `create_core_worktree`, same body) | `create_workspace` |
    | `automation::machine::{orca, agents}` | `agents`, `live_coordinators` |
    | `automation::notices::asks` inbox | `open_asks` |
    | `automation::live_loop` reply | `reply` |
    | `automation::sender::deliver` with `idle`, `terminal_ready` | `deliver_page_reply`, `ready_for_input` |
    | `automation::manage` automations, `installed` | `install_schedule`, `show_schedule`, `remove_schedule` |
    | `automation::activity` plugin code, `diagnostics::services` plugin lines | `install_sender`, `sender_status` |
    | `diagnostics::tools` `orca --version` line | `sender_status` is not used here; the tools line stays as it is |

    Visibility edits (PR 2): `lib.rs` adds `pub mod host;`; `automation/mod.rs` makes `machine`, `sender`,
    `notices`, `live_loop`, `manage`, `activity` `pub(crate)`; `jobs/mod.rs` makes `worktree` and `launch`
    `pub(crate)`; `workflow/mod.rs` makes `cleanup` and `settings` `pub(crate)`; the listed functions become
    `pub(crate)`. No body changes.
3.  **Merged row view (PR 3).** `host::view(km) -> Value` returns a copy of the keymap whose `run.nodes` holds
    the Orca rows plus each `run.hosted.<host>.nodes` row with a `host` field added. Every existing decision
    reader takes the view: `jobs/worktree.rs::names` (lower branch and parent), `jobs/lifecycle.rs` (`done`,
    `receipt`, `record`, `started`), `workflow/transition.rs` (PR and milestone guards), `workflow/levels.rs`,
    `workflow/cleanup.rs`, `automation/actions.rs`, `automation/notices.rs`. Every write goes through
    `host::write_row(km, key, row)`, which writes to `run.nodes` when the row has no `host` and to
    `run.hosted.<host>.nodes` otherwise, and strips the added field. On a keymap without `run.hosted` the view is
    the keymap itself, so Orca readers see the same value as today.
4.  **Admission entry points (PR 3).** `host::check_caller` runs at the top of each command, before any refresh,
    write, or host call, under the lock that the command already takes for its first write: `jobs::execute`
    (before `page::refresh_workflow` at `jobs/mod.rs:107`), `workflow` `move` and `cleanup` entry points, the
    `next` entry in `automation/live_loop.rs`, and `manage::autostart`, `manage::health_schedule`. A refused
    command writes nothing to the effort.
5.  **Journal records (PR 3).**
    *   change of a hosted row: `{"kind":"hosted","host":"herdr","key":"<node>","row":{...}}`; deletion:
        `"row":null`;
    *   change of a hosted schedule: the same with `"key":"@effort"`;
    *   baseline: `{"kind":"hosted-baseline","host":"herdr","nodes":{...},"effort":{...}}`.
    The rotation procedure in `journal.rs` writes one `hosted-baseline` per host right after the existing
    baseline, on every rotation, whatever the append that caused it, whenever `run.hosted` exists. `wg run rebuild`
    replays the latest legacy baseline, then the `hosted-baseline` records of the same rotation, then all records
    in order. Rows are redacted by today's rules. An older reader skips both kinds
    (`local/rows.rs:287-319`).
6.  **Marker and row binding schemas (PR 2 and PR 3).** `hosts.json`:
    `{"version":1,"hosts":{"herdr":{"sessions":{"<name>":{"seen":"<time>"}},"plans":["<plan dir>"]}}}`, written
    through `machine::save_state` under `machine::state_lock`; an unreadable file makes every gated check act as if
    the file lists every host, and `wg doctor` reports it. herdr row binding:
    `{"host":"herdr","herdr_session":"<name>","herdr_machine":"<label>"|null,"agent_name":"wg-<hex>",
    "tab":"<tab id>","pane":"<pane id>","workspace":"<workspace id>"}`. The session comes from `HERDR_SESSION`,
    else from the session folder in `HERDR_SOCKET_PATH`, else `default`.
7.  **Release floor (PR 3).** `host::HOST_SUPPORT_SINCE` is the version of the release that ships PR 3. A
    `previous` generation whose manifest version is lower, or cannot be parsed, counts as older. Fixtures use the
    release `wg` that precedes PR 3, recorded by version in the fixture.
8.  **Reservations (PR 3).** A new file `~/.local/state/work-graph/wake-reservations.json`,
    `{"<plan dir>":{"host":"orca"|"herdr","at":"<time>"}}`, under the existing state lock; `wake.json` and its
    timestamp arrays do not change. A reservation is settled when a coordinator appears in any host's list; when
    20 minutes pass, every host in the marker file was readable on each check, and no coordinator appeared (the
    start failed; it still counts toward the three starts per hour); or by `wg wake <plan-dir> --clear`, which
    removes the reservation and not the hourly count. Orca counts as absent when `ORCA_CLI_COMMAND` is unset,
    `machine::executable("orca")` finds nothing, and the app-bundle path does not exist (the three sources of
    `machine::orca_path`, checked without its final fallback); an installed Orca that errors is unreadable. The
    reservation is written before `wake.json` gets its start time, so a crash between the two leaves a reservation,
    which the 20-minute rule settles. Neither host reports a start refusal back: Orca starts the agent after
    `wg wake` exits, and the herdr duty's `start_agent` outcome is not a refusal of the coordinator; so the list
    and the 20-minute rule are the only evidence. When the marker file
    first appears, a start that the Orca precheck allowed in the last 20 minutes (from `wake.json`) counts as a
    reservation.
9.  **herdr commands and fields (PR 4).** The adapter calls herdr 0.9.5 with these commands and reads these
    fields; PR 4 records each answer from a real herdr 0.9.5 into `tests/fakes/herdr/0.9.5/` for the fake:
    `session list --json` (`.sessions[].name`, `.status`); `worktree create --cwd <repo> --branch <b> --base <ref>
    --path <p> --no-focus` (`.result.workspace.workspace_id`); `worktree list`; `worktree remove --workspace <id>`;
    `workspace create --cwd <p> --label <l> --no-focus` (`.result.workspace`, `.result.root_pane.pane_id`);
    `tab create --workspace <id> --cwd <p> --label <dispatch-id> --no-focus` (`.result.tab.tab_id`,
    `.result.root_pane.pane_id`); `tab list --workspace <id>`; `pane process-info --pane <id>` (foreground
    process);
    `agent start <name> --kind <k> --pane <pane> --timeout 60000 -- <args>`; `agent get <name>`
    (`.result.agent.agent_status`, `.pane_id`, `.interactive_ready`); `agent list` (`.result.agents[]`);
    `agent read <name> --source detection|recent-unwrapped --lines <n>` (plain text on stdout, as in the spike);
    `agent prompt <name> <line>`; `agent send-keys`. The 0.9.5 captures, not this list, are the reference for the
    fake; a field that the captures do not show is not used.
    Errors: `.error.code` (`agent_not_ready`, `agent_blocked`, `agent_prompt_stalled`, `timeout`, others) on
    stderr with exit 1. Each worker gets its own tab, labelled with its dispatch id; the root pane is never used.
    Shell readiness: `pane process-info` shows a shell in the foreground, checked every second for up to 30 s.
10. **Trust retry (PR 4).** When `agent start` returns `agent_not_ready`, the adapter reads
    `agent read --source detection`. If the text contains the trust question of the agent kind (Claude:
    `Is this a project you created or one you trust`; Codex: `Do you trust the contents of this directory`), it
    sends `esc` (the dialog's cancel, which exits the agent), waits up to 10 s for `pane process-info` to show the
    shell, sets the trust entry again, and runs the same `agent start` with the same name in the same pane once.
    If the shell does not come back, or the text is anything else, the start is `Refused` with the screen tail;
    the row keeps `step=agent`, and the next `wg dispatch --run` resumes there.
11. **Worker setup (PR 4).** Orca runs the repository's setup script in a new child worktree (`--setup run`).
    The herdr adapter runs the same script, read from the repository's `orca.yaml` `scripts.setup` (the file Orca
    reads), in the new worktree before `start_agent`, as step `setup`, with a 15-minute limit. A failure is
    `Refused` with the log path. A repository without that file runs no setup, as under Orca.
12. **Job payload, first prompt, usage marker (PR 5).** The `job` message body is
    `{"protocol":1,"job":"<id>","dispatch":"<id>","spec":"<worker-local path of the spec file>"}`. The first
    prompt is `wg: new job (work-graph worker protocol). Run wg mail read.`; `wg usage` matches
    `work-graph worker protocol` in the first user message, next to today's Orca preamble. `wg mail read` prints
    the spec path and the instruction to read it, then any other unread mail. The spec template
    (`skills/work-graph/references/worker-spec.md`) gets a host line: "Ask and finish with the commands of your
    worker protocol"; the herdr spec puts `worker-protocol.md` in place of the Orca ask and `worker_done` lines.
13. **Mail-effect binding (PR 5).** `wg done`, `wg move`, `wg claim`, and `wg mail reply` take an optional
    `--mail <msg-id>`; `wg next` prints each herdr line with it. Without `--mail` they behave as today. With it,
    under the existing job lock: `handled.json` gets `{"<id>":{"effect":"done|move|claim|reply","state":"acting"}}`,
    the effect runs, then `"state":"done"`. Replay predicates: `done` settles only when the message's `job` equals
    the run row's current `job` (so a late `worker_done` of an earlier job cannot settle a later one) and is a no-op
    when the row is already settled for that job; `move` skips the status change when Linear already has the
    target status, and before each comment looks for `<!-- wg:msg:<id> -->` in the issue's comments (one Linear
    read); `claim --send` records the follow-up message id in the row and does not send a second one; `reply`
    checks `in_reply_to`. `jobs/lifecycle.rs` comments carry the marker when `--mail` is given. Receipts: a
    `read` message (`"type":"read","in_reply_to":"<id>"`, its own id derived as `r-` plus the shown message's id,
    so a repeat creates no second receipt) goes into the reader's outbox for each `job`, `follow_up`, `reply`,
    `page_reply`, `question`, and `escalation` it shows; never for `read`, `accepted`, or `worker_done`.
14. **Remote preparation (PR 7).** One remote command does what the local `stage`, `setup`, `trust`, and stax
    steps do: `wg host prepare-worker`, which reads one JSON envelope on stdin:
    `{"repo":...,"branch":...,"base":...,"parent":...,"path":...,"agent":...,"origin":"<host>/<owner>/<repo>",
    "spec":"<spec text>","job":{...}}`, where `origin` is the credential-free identity of the coordinator's origin
    (no user, token, or scheme). It checks that the identity of the clone's own `origin` equals it, and fetches
    with the clone's own authentication,
    runs `git fetch origin`, refuses when `origin/<lower>` is missing (a lower node must be pushed before an upper
    node is placed on another machine), creates the worktree, runs `st branch track`, runs the setup script, writes
    the worker file, spec, and job message, trusts the path, and prints a receipt
    `{"path":...,"head":...,"setup":"ok|none"}`. It is idempotent by path and branch. The coordinator then runs
    `herdr --machine <label> workspace create --cwd <path>` and `start_agent` there. `ack` takes
    `<worktree>:<id>` pairs; `import` takes JSON lines `{"worktree":...,"message":{...}}` and saves each message by
    id atomically. The allowed SSH commands are: `wg mail version`, `wg mail export`, `wg mail ack`,
    `wg mail import`, `wg host prepare-worker`, `wg host trust`, `hostname`. `wg next` makes no SSH call; it shows
    remote state from the sender's state file. Placement: `--machine` on `wg dispatch` wins, then the node's
    `agents.worker.machine`, then the plan's; `state/config.rs` and `jobs/mod.rs` accept the field.
15. **Page and server (PR 6).** Agent rows of non-Orca hosts get `agent_host` (`"herdr"`), `ready` (true when the
    adapter's `ready_for_input` holds), and the id `herdr:<machine>:<session>:<agent name>`. The non-Orca sender's
    id adds the host to today's hash (`sender.rs:44-50`), so it differs from the Orca sender's on the same machine;
    the Orca sender id does not change. Every frame of a non-Orca sender carries a snapshot-level `agent_host`
    (also an empty snapshot); an Orca frame carries none, as today. The server keeps the effort's `agentHost`
    (default Orca). Ownership moves only on explicit evidence: a non-Orca sender adds `takeover: true` to its frame
    when its host is the effort's publishing host by the rule of section 10 (the host of the open rows and
    schedules; else the host of the live coordinator), and the server then sets `agentHost` to that host; an Orca frame is accepted while `agentHost` is Orca, and takes ownership back
    only after the non-Orca sender has sent a frame with `release: true` (it does when the effort has no open row
    or schedule of its host) or has sent nothing for 2 minutes. A frame of a host that does not own the effort
    changes neither the snapshot nor the reply route; a reply queued for the old sender expires by today's rule
    and is reported `unconfirmed`. Each ownership change increments an `ownerEpoch` per effort; a sender learns
    the current epoch from the server's answer to its frames and sends it back, and the server ignores any frame
    (takeover, release, or snapshot) that carries an older epoch, so a delayed frame from an earlier ownership
    period cannot reclaim the page in either direction. An Orca frame carries no epoch and counts as the current
    one only while Orca owns the effort. The reply check accepts `state === "done"`
    (Orca, unchanged) or `ready === true`, and the id pattern accepts the `herdr:` form. Files:
    `cli/src/local/contract.rs` (the contract source), `skills/work-graph/contract.json` (`wg contract --write`),
    `cli/src/automation/activity.rs` (emits the fields), `src/lib/link.ts`, `src/lib/reply.ts`,
    `src/components/Overview.tsx`, `src/components/Panel.tsx`, `server/link.ts`, `server/linkstate.ts`, and their
    tests (`src/lib/link.test.ts`, `src/lib/reply.test.ts`, `server/link.test.ts`).
16. **CLI help and parity (PR 5 and PR 6).** `wg mail` and `wg host` are native-only verbs: `tests/cli-parity/
    suite.py` adds them to its native-only exception list next to `update`, and `cli/src/integration/help/root.txt`
    lists them. The new flags (`--host`, `--session`, `--clear`, `--machine`, `--mail`) are public; the help
    snapshots in `tests/cli-parity/expected.json` are updated in the PR that adds each flag.
17. **Golden gate (PR 1).** Baseline: the `main` commit that PR 1 branches from, written to
    `tests/cli-parity/golden/orca/BASE`. Each case is a command plus a scenario stub taken from `jobs.py` or
    `automation.py` (named per case in `golden/orca/cases.json`). Normalization: temporary paths to `<TMP>`,
    home to `<HOME>`, ISO times to `<TIME>`, Orca and `wg` generated ids to `<ID>`, stdin to its SHA-256 after the
    same replacement. The time-out case runs with an outer limit of 45 s. The cases are: dispatch (with a lost reply
    and `--retry-request` replay, a refusal with an error code, `ok == false`), claim --send, next with page asks
    and a page reply, agents over three efforts with a terminal reply, wake (with an `agent list` time-out), health
    install and status, autostart install and status, cleanup, move Merged, load with a rename, join, doctor,
    update rollback. CI: `.github/workflows/cli-parity.yml` (Ubuntu) runs
    `python3 tests/cli-parity/orca_trace.py --binary <wg> --strace`; `.github/workflows/rust-ci.yml` (its four
    runners: two Ubuntu, two macOS) runs the same without `--strace`. Normalization keeps distinct ids distinct
    (`<ID1>`, `<ID2>`, in order of first use).
18. **Test host (PR 2, used from PR 5).** `host/testhost.rs` is compiled under the Cargo feature `testhost`
    (`cli/Cargo.toml`), registers one `HOSTS` entry, and is used by `cli/tests/host_contract.rs`, run with
    `cargo test --locked --features testhost --test host_contract` in `rust-ci.yml`.

### Target Files to Create/Modify

#### F1. `tests/cli-parity/golden/orca/` (Create, PR 1)

*   **Type / Scope**: test data.
*   **Proposed Changes**: `BASE`, `cases.json`, and one JSON trace per case (decision 17): the ordered Orca calls
    (`argv`, `stdin_sha256`, `timeout_class`), stdout, stderr, the files written under the plan directory and
    `~/.local/state/work-graph/`, the processes started, the run rows, and on Linux the normalized `strace` file and
    process events. One case has an old run row with unusual keys.

#### F2. `tests/cli-parity/orca_trace.py`, `.github/workflows/cli-parity.yml` (Create and Modify, PR 1)

*   **Type / Scope**: test driver and CI.
*   **Proposed Changes**: a recording fake `orca` (through `ORCA_CLI_COMMAND`) that answers from the scenario stubs,
    file and process tracing (a temporary `HOME`, recording wrappers on `PATH`, file lists before and after,
    `strace -f -e trace=%file,%process` on Linux), the normalization of decision 17, and the comparison.
    `--update` rewrites the golden files and is used only in PR 1.

#### F3. `cli/src/host/mod.rs`, `cli/src/lib.rs` (Create and Modify, PR 2 and PR 3)

*   **Type / Scope**: Rust module.
*   **Proposed Changes**: PR 2: the trait (decision 1), `Outcome`, `Inventory`, `HostEntry`, `HOSTS` (herdr before
    Orca), `for_caller`, `for_row`, `installed`, the marker read (decision 6; writing starts in PR 4), the shared agent ids
    (`claude`, `codex`) and each entry's kind mapping, `pub mod host;` in `lib.rs`, and a unit test that counts one
    marker check per command and no other state read. PR 3: `view`, `write_row` (decision 3), `open_hosts`,
    `check_caller`, `HOST_SUPPORT_SINCE` (decision 7).

#### F4. `cli/src/host/orca.rs` (Create, PR 2)

*   **Type / Scope**: Rust module (thin adapter).
*   **Proposed Changes**: `impl Host for Orca` per the call-site map (decision 2); `printed_dispatch` and
    `printed_follow_up` return today's text.

#### F5. `cli/src/host/herdr.rs` (Create, PR 4)

*   **Type / Scope**: Rust module.
*   **Proposed Changes**: `impl Host for Herdr` (section 6, decisions 9 to 11): binary lookup, `--session` or
    `--machine`, per-command parsing, `Outcome` mapping, names, `start_agent` with its waits, trust retry, and
    setup, `stop_agent`, `agent_state`, `prompt`, `ensure_running`, `live_coordinators`, `agents`,
    `ready_for_input`, `resolve_machine`; its `HOSTS` entry and row-binding codec.

#### F6. `cli/src/host/fill/` (Create): `trust.rs` (PR 4), `mailbox.rs`, `nudge.rs` (PR 5), `duties.rs` (PR 6), `remote.rs` (PR 7)

*   **Type / Scope**: Rust modules used through the trait's default methods; no host CLI calls.
*   **Proposed Changes**: as in sections 6 to 10 and decisions 12 to 14. `mailbox.rs` uses the exclude helper of
    `workflow/settings.rs` for each worker `.wg/`.

#### F7. `cli/src/host/testhost.rs`, `cli/Cargo.toml`, `.github/workflows/rust-ci.yml` (Create and Modify, PR 2)

*   **Type / Scope**: test-only host behind the `testhost` feature (decision 18).

#### F8. `cli/src/jobs/` (Modify): `mod.rs` (PR 2: `pub(crate)` modules; PR 3: admission before refresh; PR 5: `--mail` on `claim` and `done`; PR 7: `--machine`), `launch.rs` (PR 2: calls through the trait; PR 5: non-Orca steps), `worktree.rs` (PR 2: trait calls; PR 3: the view in `names`), `lifecycle.rs` (PR 3: view and `write_row`; PR 5: `--mail` on `done`, the comment marker)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: as listed per PR. For Orca the printed text, the exit codes, and the rows do not change.

#### F9. `cli/src/state/mod.rs`, `cli/src/state/config.rs`, `cli/src/local/journal.rs`, `cli/src/local/rows.rs` (Modify, PR 3; `config.rs` also PR 4 and PR 7)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: keymap load and save keep `run.hosted`; journal records and rebuild (decision 5); config:
    `herdr_machines` (PR 7), `agents.worker.machine` (PR 7), the `health_agent` message names the host (PR 4).

#### F10. `cli/src/workflow/` (Modify): `mod.rs` (PR 2: `pub(crate)` modules), `cleanup.rs`, `settings.rs` (PR 2: trait calls), `command.rs` (PR 3: admission before its refresh; PR 5: `--mail` on `move`), `transition.rs`, `levels.rs`, `cleanup.rs` (PR 3: view, admission), `transition.rs` (PR 5: the comment marker)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: as listed per PR; a removal is recorded only on `Done` or after a complete inventory
    without the worktree.

#### F11. `cli/src/providers/collaboration.rs` (Modify, PR 2)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: the inline `worktree create` moves into `create_core_worktree` with an identical body;
    `wg join` calls it through the trait.

#### F12. `cli/src/automation/` (Modify)

*   **Type / Scope**: Rust and help text.
*   **Proposed Changes**: PR 2: `mod.rs` visibility, trait calls in `machine.rs`, `notices.rs`, `live_loop.rs`,
    `sender.rs`, `manage.rs`, `activity.rs`. PR 3: `live_loop.rs` and `manage.rs` admission, `actions.rs` and `notices.rs` on the
    view, `mod.rs` routes `wg wake --clear`. PR 4: `precheck.rs` (coordinator rule for every host, cross-host
    reads, reservations, decision 8). PR 5: `notices.rs` and `live_loop.rs` read the herdr mailbox. PR 6:
    `sender.rs` (`--host`, `--session`, per-host lock and state, publishing rule, page replies, duties every 5
    minutes, `ensure_running`, mail pruning, pass budget), `activity.rs` (row fields of decision 15), `manage.rs`
    (non-Orca schedules as duty records, refuse outside `tick_roots`), `scheduled.rs` (per-host sender job with
    `KeepAlive`), `mod.rs` (routes `--host` and `--session` for `agents`, `wake`, `health`), `arguments.rs`,
    `help/*.txt`. Health under herdr keeps today's report path: `precheck.rs` `health_started` and
    `production.rs` `Effort::report` write to `run.effort` as today; only the schedule record is in
    `run.hosted.<host>.effort`.

#### F13. `cli/src/diagnostics/mod.rs`, `cli/src/diagnostics/services.rs` (Modify, PR 6)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: without the marker file, today's lines; with it, the per-host lines of section 11 and
    Rollback guard 3.

#### F14. `cli/src/update/mod.rs` (Modify, PR 3)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: `rollback` refuses per Rollback guard 2, before it writes the hold file or changes a link,
    using the `previous` manifest it already reads.

#### F15. `cli/src/mail/` (Create), `cli/src/main.rs`, `cli/src/local/mod.rs`, `cli/src/integration/help/root.txt` (Modify; PR 5, `export`/`ack`/`import`/`version`/`prepare-worker` in PR 7)

*   **Type / Scope**: Rust commands.
*   **Proposed Changes**: `wg mail read|ask|escalate|done|reply|send|export|ack|import|version`,
    `wg host workers|stop|trust|start-reviewer|prepare-worker`, registration, help. `wg host start-reviewer
    <plan-dir> --spec-file <f> --agent <kind>` starts a reviewer agent in a new tab of the plan directory with the
    worker protocol, for review-and-merge.md under herdr. For an Orca effort `wg mail` refuses.

#### F16. `cli/src/usage/mod.rs` (Modify, PR 5)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: recognizes `work-graph worker protocol` in the first user message (decision 12).

#### F17. `cli/tests/host_contract.rs`, `tests/fakes/herdr/` (Create; cases added per PR, see Verification Plan)

*   **Type / Scope**: Rust integration tests and a fake `herdr` that answers from recorded 0.9.5 captures.

#### F18. `tests/cli-parity/reference/wg.py`, `test_wg.py`, `suite.py`, `expected.json` (Modify, PR 3, PR 5, PR 6)

*   **Type / Scope**: Python oracle (D4) and parity harness.
*   **Proposed Changes**: the oracle mirrors the view, `write_row`, `open_hosts`, and the refusal text (PR 3); the
    harness lists `mail` and `host` as native-only and updates help snapshots (PR 5, PR 6).

#### F19. Skill files (PR 5 unless noted)

*   **Type / Scope**: skill text. Exact paths and edit type:
    *   `skills/work-graph/SKILL.md` (Modify): the host line.
    *   `skills/work-graph/references/host-herdr.md` (Create): the herdr form of each Orca step, by section of the
        references below, and the limit of exactly-once handling.
    *   `skills/work-graph/references/worker-protocol.md` (Create): the worker protocol.
    *   `skills/work-graph/references/worker-spec.md` (Modify): the host line of decision 12.
    *   `skills/work-graph/references/coordinator.md` (Modify): under herdr, mail wakes the coordinator with a nudge,
        `wg next` replaces `orca orchestration check`, there is no take-over by `run-use` (a new coordinator reads
        the same rows), and the Orca skills are not loaded.
    *   `skills/work-graph/references/jobs.md`, `recovery.md`, `review-and-merge.md` (`wg host start-reviewer`),
        `ordering.md`, `setup.md`, `collab.md` (Modify): one sentence each that points to `host-herdr.md` where the
        step differs.
    *   `skills/work-graph/references/health.md`, `page.md` (Modify, PR 6): the herdr duty and the herdr sender.
    Orca sentences stay as they are.

#### F20. Page contract and page (Modify, PR 6)

*   **Type / Scope**: contract, page, server; the files of decision 15.

#### F21. `README.md`, `AGENTS.md` (Modify, PR 8)

*   **Type / Scope**: docs.
*   **Proposed Changes**: README: "Orca or herdr" in the prerequisites; a "Use herdr" section (install, named
    session, sender, duties, remote machines, trust behavior, downgrade prerequisites). AGENTS.md: the oracle scope
    of D4, and the Orca golden trace in "Before each push".

### Residual review items for the phase 2 work specs

The one Stage 9 re-audit allowed by the review method left these items partly open. None changes the design;
each is a detail that the spec of its PR must settle before that PR's worker starts, and the review reports
(`reviews/design/report-stage9b-implementation_readiness.md`) give the evidence:

*   PR 2: the full argument lists of `printed_dispatch`, `printed_follow_up`, and the request types of
    `start_worker` and `follow_up`.
*   PR 3: the journal's rule for an incomplete baseline set after a crash during rotation (fall back to the
    previous complete generation), with a crash fixture; collision and deletion handling in the merged view;
    the lock held from the admission check to the first write in each entry point; an atomic union for concurrent
    marker updates; a fail-closed rollback when a listed plan or host cannot be read; the concrete fixture version
    for the release floor.
*   PR 4: the exact cancel, exit, and name-reuse sequence of the trust retry for Claude and Codex, from 0.9.5
    captures, and what a resume may do while the first agent is still blocked; the binding before pane ids exist.
*   PR 5: the worker file's current-job update and its schema; validation of a `--mail` message's type and node;
    recovery of an `acting` claim interrupted between the outbox write and the row update.
*   PR 6: the client and server table of allowed `state` and `ready` values with legacy defaults; an
    absent-field compatibility test; the reviewer's registration and reply route when it has no node row.
*   PR 7: one input envelope for `wg host prepare-worker` (spec, job, and coordinator origin in one JSON on stdin)
    and its step record for recovery; the export row format and partial-ack behavior; the point where the local
    mail lock is released before SSH; the paths that use the remote receipt in place of local checkout checks.
*   Help snapshots: the exact `expected.json` entries per flag and PR.

### Verification Plan

*   **Compilation/Build**: `cargo build --locked --manifest-path cli/Cargo.toml`; `pnpm build`.
*   **Unit and integration tests**: `cargo test --locked --manifest-path cli/Cargo.toml`;
    `cargo test --locked --manifest-path cli/Cargo.toml --features testhost --test host_contract`; `pnpm test`;
    `python3 -m unittest test_wg` in `tests/cli-parity/reference`.
*   **Orca parity gate**: `python3 tests/cli-parity/orca_trace.py --binary <wg>` (with `--strace` on Linux) shows no
    difference against `golden/orca/` on every PR from PR 2.
*   **Static analysis and linting**: `cargo fmt --check` and `cargo clippy --locked --all-targets -- -D warnings` in
    `cli/`; `pnpm build` runs `tsc --noEmit`.
*   **Cases per PR, with the expected result:**

    | PR | Case | Expected |
    |---|---|---|
    | 2 | every Orca golden case | no difference |
    | 2 | marker check count | one check per command, no other state read |
    | 3 | an Orca effort opened from a herdr pane (CUJ 3) | refused before any effort write; message names rows and schedules |
    | 3 | plain shell on an effort with open herdr rows | refused |
    | 3 | two `dispatch` runs on different hosts on an empty effort | one acts, the other is refused |
    | 4 | Orca autostart precheck with a live herdr coordinator | `skip` |
    | 4 | a herdr host that cannot be read | `skip: herdr cannot be read` |
    | 4 | reservation, no coordinator after 20 min, all hosts readable | expired, counted as a start |
    | 4 | two efforts racing for the machine limit | at most two pass |
    | 4 | marker appears after an Orca start | that start counts as a reservation |
    | 3 | journal: two rotations with an unchanged hosted row and schedule, then rebuild | both restored into `run.hosted` |
    | 3 | an older `wg` reads a journal with hosted records | skips them |
    | 3 | older `wg` `dispatch` and node cleanup on a keymap with `run.hosted` rows | dispatch refused on the claim; cleanup removes nothing |
    | 3 | `wg update rollback` to a release below the floor with open herdr rows | refused before the hold file or a link changes |
    | 4 | every generated herdr name | matches `[a-z][a-z0-9_-]{0,31}` |
    | 4 | lost reply of `tab create`, then of `agent start` | the tab and the agent are found and reused; no second agent |
    | 4 | start stops at the trust dialog | trust set again, one retry, agent ready |
    | 4 | start stops at another dialog | `Refused` with the screen tail; `step=agent` kept |
    | 4 | trust: malformed config / already trusted / remote path | refused / unchanged / written on that machine |
    | 4 | unparseable herdr answer, unknown state | `Unavailable` |
    | 4 | setup script fails | `Refused` with the log path |
    | 5 | a worker's first `wg mail read` | shows the spec path; `accepted` reaches the coordinator |
    | 5 | lost first prompt before and after acceptance | one nudge after the retry delay; no second agent |
    | 5 | duplicate `worker_done` | recorded once; the second is shown as a duplicate |
    | 5 | late `worker_done` of an earlier job | does not settle the current job |
    | 5 | second reply to one question | refused without `--again` |
    | 5 | crash after the Linear status change and before its comment; after the comment and before `done` | replay writes the missing comment once; no second comment |
    | 5 | two drivers delivering at once | each message delivered once |
    | 5 | ten finishes together | one coordinator nudge per retry delay |
    | 5 | a turn completed without a mail read | the nudge repeats after the retry delay |
    | 5 | `git status --porcelain` in a worker worktree after dispatch | empty; with a `.gitignore` that overrides the exclude file, the dispatch is refused |
    | 5 | test host: start, mail, nudge, restart from a saved row | passes with no edit outside its file |
    | 5 | test host with no ready signal | the worker's first turn comes from the start prompt |
    | 6 | page reply to a ready herdr agent; to a `blocked` one | `delivered`; `refused` with nothing written |
    | 6 | both senders on one machine, last Orca row removed while the herdr sender is active; a late Orca frame delivered last | the herdr snapshot stays; the queued reply goes to the herdr sender or expires `unconfirmed` |
    | 6 | a delayed herdr takeover frame that arrives after a herdr release and a new Orca snapshot | ignored by epoch; the Orca snapshot and reply route stay |
    | 6 | herdr session not running at a duty | started once, then the duty runs |
    | 6 | herdr health duty | reports, stays due on its cadence, takes no coordinator reservation |
    | 6 | slow remote machine while a local duty and another machine have work | the local duty runs in the same pass; the slow machine carries over |
    | 7 | remote clone at a different path; missing `origin/<lower>`; lost reply after `prepare-worker` succeeded | works; refused; retry finds the prepared worktree |
    | 7 | `import` interrupted after saving and before replying | the retry imports nothing twice |
    | 7 | remote export and ack crash | the next export repeats; ids make it harmless |

*   **E2E (release gate), each pass or fail:**
    1.  Machine A, one machine: an effort of three nodes with one question, one page reply, one review fix, one
        restack, autostart (including a herdr session that is not running), and health. Pass: every node reaches
        `Done`; the question and the page reply are answered once; autostart starts the session and exactly one
        coordinator; health reports without writing; `git status` is clean in every worker worktree.
    2.  A node placed on machine B with a network break during `wg mail ask` (CUJ 4). Pass: the question arrives
        once after the network returns, the reply reaches the worker once, and the node reaches `Done`.
    3.  A machine with both hosts: CUJ 3. Pass: the refusal before any effort write, and no second coordinator in
        30 minutes of Orca autostart.
    4.  The launchd spike script of Evidence on machine A, and a Codex worker started in a fresh worktree. Pass:
        both start with no dialog left open.

--------------------------------------------------------------------------------

*Drafted with EGM*

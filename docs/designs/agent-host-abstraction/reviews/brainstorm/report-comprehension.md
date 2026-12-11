# Comprehension Goldfish: BRAINSTORM report on the agent host abstraction

Reviewer: Comprehension Brainstormer (fresh context, read-only).
Inputs: `docs/designs/agent-host-abstraction/feature_concept.md`, `inventory.md`, and the code they name.
Lens: UX, developer ergonomics, and cognitive load for the human and for the coordinator agent.

## Summary

The capability split is a sound shape. But the concept treats "host" as an attribute of the **effort**.
In the code, the host is an attribute of the **machine and terminal that runs a command**. Several
machine-wide processes serve all efforts at once. That mismatch causes most of the findings below.

- Owner question (a), can the pin go stale: **yes, in at least five concrete ways** (findings 1 to 5).
  One of them starts a second coordinator for the same effort. This is a Blocker against decision 5
  ("one effort never mixes hosts") as written: the decision is fine, but a pin set only at `wg load`
  cannot enforce it.
- Owner question (b), does the Orca path run extra code or calls: **no extra Orca calls are needed**, but
  the concept as written has three places where the Orca path would change unless the design says so
  explicitly (findings 6 to 8). The largest risk is merging the four `orca` helpers into one adapter.

## Findings

### 1. Blocker: a stale pin can start a second coordinator (Orca pin, coordinator in herdr)

- **Evidence:** `cli/src/automation/precheck.rs:42-73`. The `wg wake` precheck of the autostart
  automation skips only if `live()` (Orca `agent list`) shows an agent whose path is this worktree. The
  autostart automation is an Orca automation whose id is saved in the keymap run row
  (`cli/src/automation/manage.rs:84-100`, `row["autostart"]`).
- **Usability friction:** load an effort in Orca, turn on autostart, later open the coordinator in herdr.
  The Orca automation still fires every 5 minutes, sees no Orca agent in the worktree, and starts a
  second coordinator in Orca. Two coordinators then dispatch and claim on the same Linear project. The
  machine limit of 2 coordinators (`precheck.rs:62-70`) counts only one host's agents, so it does not stop it.
  The reverse (herdr pin with a launchd scheduler, coordinator opened in Orca) has the same defect.
- **Ergonomic requirement:** the "is a coordinator alive here" check must ask every host that is
  installed on the machine, not only the pinned host. A host change must be an explicit command (see
  finding 9) that removes the old host's schedules before it installs the new ones.

### 2. Blocker: live workers and their mail are orphaned when the effective host changes mid-effort

- **Evidence:** keymap run rows hold Orca `dispatch`, `task`, `run_id`, `worktree`, `retry_request`
  (inventory section 1, "Other Orca-shaped data"). `wg next` reads asks with
  `orchestration inbox --run <id>` (`cli/src/automation/notices.rs:145`) and replies with
  `orchestration reply` (`automation/live_loop.rs:362`).
- **Usability friction:** if the effort switches to herdr while Orca workers run, their asks and
  `worker_done` go to the Orca mailbox. The herdr path reads only `.wg/` mail files, so it never sees
  them. The issue stays `In Progress` with no visible reason. The concept does not say which host
  owns an existing run row.
- **Ergonomic requirement:** record the host on **each run row** (absent = `orca`, so old rows keep
  working, decision 7). Route every read and reply for a row through that row's host, not the effort pin.
  A host switch must refuse while any row has a live job, and print the rows that block it.

### 3. Major: the pin travels to other machines through `wg join` and remote workers

- **Evidence:** `wg join` pulls the plan and the keymap (`skills/work-graph/references/collab.md:27-31`,
  `cli/src/providers/collaboration.rs:113`). Decision 6: the owner runs herdr on two machines; other
  users run Orca. The concept also keeps remote workers (decision 2) and lists cross-machine mail as open.
- **Usability friction:** if the pin is stored in `plan.json` or the shared part of `keymap.json`, a
  collaborator who joins a herdr-pinned effort from Orca gets the wrong host, or the owner's second
  machine gets a pin that names the first machine's host. The concept does not say where the pin is
  stored, or whether it is shared or machine-local.
- **Ergonomic requirement:** state the storage location. Recommend a machine-local field (the local
  `collab`-style section of the keymap, which is not shared), plus the per-row host of finding 2.
  "One effort never mixes hosts" then means "one effort never mixes hosts **on one machine**"; say so.

### 4. Major: machine-wide processes serve efforts with different pins

- **Evidence:** `wg agents` loops over every effort in `tick_roots` (`automation/sender.rs:242-252`) and
  calls `agents(local)` once for all of them (`automation/activity.rs:152-179`). It sends reply mail only
  when the process runs in an Orca terminal (`sender.rs:321-324`), which is why the Orca plugin exists.
  The wake limit "2 coordinators on this machine" is also machine-wide (`precheck.rs:62-70`).
- **Usability friction:** with one Orca effort and one herdr effort on the same machine, two senders
  run (the Orca plugin terminal and a launchd job). Each scans all roots. Without a filter, both try to
  reply to the same agent row, or each marks the other's rows as "no live agent". The user sees
  duplicate or missing page replies with no message that explains why.
- **Ergonomic requirement:** each sender handles only efforts (and rows) whose host it serves, and
  `wg doctor` reports "sender for host X: running / not running" per host that has a pinned effort.
  The coordinator limit counts agents from all installed hosts.

### 5. Major: detection from the environment is ambiguous in nested terminals

- **Evidence:** concept, "Anchored hypothesis": the host is detected from `ORCA_*` or `HERDR_ENV`.
  Today the presence test is `ORCA_AGENT_SESSION_ID` or `ORCA_TERMINAL_HANDLE`
  (`jobs/launch.rs:51-61`, `providers/collaboration.rs:55`, `automation/sender.rs:322`).
- **Usability friction:** herdr started from an Orca terminal inherits `ORCA_TERMINAL_HANDLE`, so its
  panes carry both sets. An Orca terminal opened from a herdr pane is the reverse. A first-match rule
  then pins the wrong host silently. `wg load` from a plain terminal (neither set) has no stated rule.
- **Ergonomic requirement:** define the rule: the innermost host wins (`HERDR_PANE_ID` +
  live `HERDR_SOCKET_PATH` socket beats inherited `ORCA_*`, and the reverse needs a similar liveness
  check); neither set means "no pin, default `orca`" for old behavior; both live and ambiguous means
  stop with a message that names a `--host` flag. Print the detected host in the `wg load` output,
  for example `host orca (from ORCA_TERMINAL_HANDLE)`.

### 6. Major (Orca path): merging the four `orca` helpers changes Orca behavior

- **Evidence:** the helpers differ today.
  - `automation/machine.rs:27-39`: `ORCA_CLI_COMMAND`, then `PATH`, then
    `/Applications/Orca.app/.../bin/orca`; 30 s time limit.
  - `jobs/worktree.rs:141-151`: bare `orca`, no time limit, requires `result` to be an object.
  - `workflow/cleanup.rs:22-35`: bare `orca`, no time limit, accepts any `result`.
  - `providers/collaboration.rs:71`: inline `Command`.
- **Usability friction:** one Orca adapter with one helper is the natural refactor. It would add a 30 s
  kill to `worktree create` and `worker-start` (a slow `--setup run` would be killed and then retried,
  which risks a duplicate worker), or remove it from `agent list` in the precheck. It could also pick a
  different binary. Each is "the Orca path gets worse" (decision 3).
- **Ergonomic requirement:** the design must say that the Orca adapter keeps each call's binary
  lookup, time limit, and result check exactly as today, or name each change and why. Add a parity
  test that runs the existing fake-`orca` suites (`tests/cli-parity/*.py`, `cli/tests/automation.rs`)
  against the adapter and compares the recorded argv lists before and after.

### 7. Major (Orca path): printed commands and skill text are part of the Orca contract

- **Evidence:** without `--run`, `wg dispatch` prints `orca orchestration worker-start ... --json` for
  the coordinator to run (`jobs/launch.rs:190-195`). The skill tells the coordinator to run about 40
  `orca` commands (inventory section 3) and to load the `orchestration` and `orca-cli` skills that ship
  with Orca (inventory section 7).
- **Usability friction:** the concept says the Orca path keeps "the same Orca calls, JSON, and run
  rows", but does not mention printed text. If the printed lines become host-neutral, Orca
  coordinators get different instructions. If they stay Orca-only, a herdr coordinator has no
  instructions. The open point "how the skill text becomes host-neutral" is the biggest cognitive-load
  item for the coordinator agent: it must know which host it is in before it reads any reference.
- **Ergonomic requirement:** keep Orca's printed lines byte-identical (add a golden test). For herdr,
  prefer `wg` verbs that the coordinator runs on every host (`wg worker start`, `wg worker stop`,
  `wg mail reply`), so that the skill can name one command; the Orca adapter maps them to the same
  `orca` calls. Put host-specific steps in one file per host (`references/host-orca.md`,
  `references/host-herdr.md`) and have `wg next` print the host and which file to read.

### 8. Nit (Orca path): pin reads and capability dispatch are cheap but must not add I/O

- **Evidence:** concept, "Anchored hypothesis" ("no fill-in runs under Orca").
- **Usability friction:** the only new work on the Orca path should be one env read at `wg load` and
  one field read from a keymap that is already loaded. A generic `wg next` that also polls `.wg/mail/`
  "in case", or a `wg doctor` that also checks launchd, would be extra work and extra findings for
  Orca users.
- **Ergonomic requirement:** state it as a testable rule: with host `orca`, no fill-in file under
  `.wg/` is created or read, no `launchctl` call runs, and `wg doctor` output for an Orca-only machine
  is unchanged.

### 9. Major: there is no stated way to see or change the host

- **Evidence:** the concept has detect-and-pin only.
- **Usability friction:** when the pin is wrong (findings 1 to 5), the user has no command to read it
  or fix it, and would hand-edit `keymap.json`, which `recovery.md` warns against.
- **Ergonomic requirement:** add `wg host <plan-dir>` (print the pinned host, the detected host, and
  any disagreement) and `wg host <plan-dir> --set herdr|orca` (refuses while live jobs exist; moves
  schedules and the sender; writes a journal line). Every command that finds the terminal host
  different from the pin stops with one actionable line, for example:
  `this effort runs on orca, but this terminal is herdr: run wg host <dir> --set herdr, or open the coordinator in Orca`.

### 10. Major: herdr workers need the protocol that Orca adds for them

- **Evidence:** inventory section 7: Orca adds the worker preamble with the `ask`/`worker_done`
  instructions; `wg` writes only the spec body. `usage/mod.rs:11` detects workers by that literal preamble.
  herdr `agent start` has no such protocol (concept, Context).
- **Usability friction:** a herdr worker runs in its own worktree. It does not know the coordinator's
  plan directory, its dispatch id, or the `wg` mail commands, unless `wg` writes them. `wg usage` would
  also stop telling workers from other sessions.
- **Ergonomic requirement:** the herdr adapter writes its own preamble (plan dir, dispatch id, the
  exact `wg ask` / `wg done` lines) into the spec, and `wg usage` recognizes both preambles. Worker
  commands must find the effort without a path argument (for example from an env var set at
  `agent start`, or a pointer file in the worker worktree).

### 11. Major: the wake prompt and replies typed into a pane can duplicate

- **Evidence:** concept, Context: a timed-out herdr `agent prompt` may still have sent input; herdr has
  no idempotency id. Orca's page reply first reads the terminal screen to prove a free prompt
  (`automation/sender.rs:79,107`).
- **Usability friction:** a retry after a timeout types the wake line or a page reply twice into the
  coordinator. The agent then acts twice (two dispatches) or the human sees a reply twice.
- **Ergonomic requirement:** typed text carries a short id (`[wg wake 7f3a]`), and the agent
  instructions say to ignore a repeated id. Before a retry, `wg` reads the pane (`pane read`) for that
  id. Require herdr state `idle` before typing, the same as the Orca free-prompt check.

### 12. Nit: agent ids and config wording name Orca

- **Evidence:** `state/config.rs:205` (`health_agent must be an Orca agent id`); `agent installed` is
  the source of valid agent kinds (`automation/manage.rs:38`). herdr uses `--kind`.
- **Ergonomic requirement:** define one agent id set (`claude`, `codex`, ...) that each adapter maps,
  and make the message name the host: `health_agent must be an agent that <host> can start`.

### 13. Nit: the concept uses terms that a new reader cannot resolve

- "Fill-in component", "safe reply", "background sender", "run rows", "page reply", "merge point",
  "Goldfish", and "bridge release" are not defined in the concept. `inventory.md` links to
  `../agent-host-abstraction.md`, which does not exist in this folder.
- **Recommendation:** add a short glossary, fix the link, and for each capability name one sentence
  that says what fails for the user if the capability is missing.

## Answers to the owner's two questions

**(a) Can the pin go stale?** Yes. It goes stale when the coordinator moves to the other host
(findings 1, 2), when the effort moves to another machine (finding 3), when two efforts with different
hosts share one machine (finding 4), and when detection picks the outer of two nested hosts
(finding 5). A pin is still useful for commands with no terminal, but it needs: a per-row host,
machine-local storage, an explicit switch command that refuses while jobs are live, an
env-versus-pin check on every terminal command, and liveness checks that ask all installed hosts.

**(b) Does the Orca path run extra code or calls?** Not necessarily. The design can keep it at one
env read and one keymap field read. But three changes are easy to make by accident: one shared
`orca` helper with different time limits and binary lookup (finding 6), changed printed commands or
skill wording (finding 7), and host-neutral loops that also touch fill-in files or launchd
(finding 8). Each needs a parity test that uses the existing fake-`orca` seam.

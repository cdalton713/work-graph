# Skeptical Architect (Zoom Out) — BRAINSTORM review of the agent host abstraction

Concept: `docs/designs/agent-host-abstraction/feature_concept.md` and `inventory.md`, branch `cd/agent-host-core`.
Lens: YAGNI, reuse, fewer moving parts. I challenge an owner decision only where it causes a concrete defect.

## Short answers to the owner's two questions

**(a) Can the host pinned at `wg load` go stale?** Yes. The effort is the wrong place for the pin. The host-specific
state is in each **run row** (Orca `dispatch`, `task`, `run_id`, `worktree`, `retry_request`; inventory §1
"Other Orca-shaped data"), and herdr ids are valid only on one server. If an effort is loaded in Orca and then
run from a herdr pane, every choice breaks something: follow the pin (the herdr session runs `orca` commands),
follow the environment (live Orca workers become invisible, and their `worker_done` goes to an Orca mailbox that
nobody reads), or refuse (no command exists to move the pin). See Finding 1 for a design that cannot go stale.

**(b) Does the Orca path run extra code or calls?** The concept *can* keep the rule, but it does not yet protect
it. Three risks: merging the four `orca` helpers changes time limits and error handling, a detection step that
starts a process adds a call to every command, and a shared "fill-in" wording in the skill would send Orca workers
through `wg`. See Finding 2. One cheap test proves the rule: record the argument list that the fake `orca` gets,
before and after the change.

---

## Findings

### 1. Major — Pin the host per run row, and take the current host from the caller, not from the effort
- **Dimension:** Contrarian / design correctness (staleness)
- **Evidence:**
  - The run rows in `keymap.json` hold Orca ids (inventory §1). Under herdr, ids and agent names "are scoped to one
    server" (herdr `skills/herdr/SKILL.md` line 91).
  - `wg agents` and `wg tick` are installation-wide. They scan `tick_roots` and serve all efforts on the machine
    (`cli/src/automation/sender.rs:242`, `cli/src/automation/production.rs:191`, `README.md:340`). The effort pin
    does not answer "which host does this sender serve".
  - `wg join` runs on another person's machine (`cli/src/providers/collaboration.rs:55`). An effort pinned to
    herdr forces the person who joins onto herdr. Decision 6 says only the owner runs herdr.
  - No command is named to change the pin.
- **Challenge:** An effort-level pin is a second copy of a fact that the caller and the run rows already have.
  Two copies go stale.
- **Recommendation:**
  1. Write `host` (and herdr `machine`) into each run row when the worker starts. A row with no `host` reads as
     `orca`. Old `keymap.json` files then keep working with no migration (decision 7).
  2. Take the current host from the caller. In a terminal, use the environment. Outside a terminal, the scheduler
     that the host installs puts the host on the command line. Orca automations already do this for the CLI path:
     the precheck is built as `env PATH=... ORCA_CLI_COMMAND=... <command>` (`cli/src/automation/manage.rs:32`).
     The herdr launchd plist can pass `--host herdr` the same way.
  3. Turn "one effort never mixes hosts" (decision 5) into a check, not stored state: `wg next`, `wg dispatch`,
     and `wg claim` refuse when the caller's host differs from the host of an open run row. The message names the
     recovery steps (stop or finish the old workers, then continue). After the last open row closes, the effort
     can move to the other host with no extra command.
  4. If the page or `wg doctor` needs the effort's host, derive it from the open run rows. Do not store it.
- **Detection precedence (also stale-prone):** if herdr is started from an Orca terminal, its server and every
  herdr pane can inherit `ORCA_AGENT_SESSION_ID`/`ORCA_TERMINAL_HANDLE`. Today `caller()` (`cli/src/jobs/launch.rs:51`)
  and `sender.rs:322` check only the `ORCA_*` names. Define the rule: `HERDR_ENV=1` wins when both are set, and
  test that case. Detect from the environment only. Do not start a process (`orca --version`, socket probe) to
  detect the host.

### 2. Major — Keep the Orca path call-for-call identical, and prove it with a golden argv test
- **Dimension:** Code minimization / regression risk
- **Evidence:** the four Orca helpers are not the same:
  - `automation/machine.rs:101` `orca()`: 30 s limit, `--json`, rejects `ok == false`, returns `result`.
  - `jobs/worktree.rs:141` `orca()`/`request()`: no time limit, requires `result` to be an object.
  - `workflow/cleanup.rs:22` `orca()`: no time limit, no `ok` check.
  - `providers/collaboration.rs:71`: inline call, reads `result.worktree.path`.
- **Challenge:** "One interface" invites one helper. With the 30 s limit applied to all calls, `worktree create
  --setup run` (runs `orca.yaml`, `pnpm install`) and `orchestration worker-start` can be killed mid-way. A
  killed `worker-start` is the "lost reply" case that `retry_request` handles today. That is a regression on the
  Orca path, which decision 3 forbids.
- **Recommendation:**
  - In the Orca adapter, keep the time limit and the error handling of each call as it is today. Merging the
    helpers is a separate refactor. Do it only if a test shows that no behavior changes.
  - Add one parity test per command family (dispatch, claim --send, next with page asks, agents, cleanup, load,
    join, autostart, health). It records the argv and stdin that the fake `orca` (set through `ORCA_CLI_COMMAND`,
    inventory §5) gets, and compares them with a golden file made from `main`. This is the objective proof for
    question (b), and the seam already exists.
  - Keep the printed command mode identical too: `wg dispatch` without `--run` prints `orca orchestration
    worker-start ...` and a `wg started ...` line (`cli/src/jobs/launch.rs:189-205`).
  - Under Orca, do not write mailbox files, do not start the fill-in sender, and do not change the worker preamble.

### 3. Major — Drop the runtime capability registry. Two plain adapters are enough
- **Dimension:** YAGNI
- **Evidence:** the concept has nine capabilities, and each adapter "declares which capabilities its host has
  natively", with a fill-in for each one that is missing. But Orca is all native. herdr always takes the same four
  fill-ins (mailbox, wake, schedules, sender). The tmux host is paper only (decision 4) and would take the same
  four as herdr. No host needs a mix.
- **Challenge:** a capability negotiation layer pays for combinations that do not exist. Every capability check
  is also code that runs on the Orca path.
- **Recommendation:** one `Host` trait with the operations that `wg` calls today (the inventory table has about
  twelve), and two implementations. The herdr implementation calls the fill-in modules (`host/fill/mailbox.rs`
  and similar) directly. Keep the capability names as section headings in the trait and the docs. "A third host
  is one adapter file plus one registry line" stays true with a `match` on the host name. No registry is needed.

### 4. Major — Reuse `wg tick` for herdr schedules. Do not build a second launchd scheduler
- **Dimension:** Codebase reuse
- **Evidence:** `wg tick --install` already writes and bootstraps a launchd job (`cli/src/automation/scheduled.rs:120`,
  `:225`; `README.md:340`). It already scans `tick_roots` for efforts and runs the agent CLI headless with
  read-only tools for hold checks (`README.md` "Put a project on hold", `hold_tools`).
- **Challenge:** a "launchd scheduler" fill-in that copies Orca's `automations create/show/edit/remove` is a
  second scheduler next to `tick`, with its own install, doctor, and uninstall code.
- **Recommendation:** under herdr, make `wg autostart` and `wg health` tick duties. They are a due time per effort
  that `wg tick` checks, and the session starts with `herdr agent start` in a new pane (a worker call, not a
  scheduler call). The page-reply sender (`wg agents --wait`) can run in the same job or in a second plist made
  by the same `scheduled.rs` code. Result: no new scheduler, and one place to diagnose.

### 5. Major — No herdr plugin in v1. That removes the release-manifest bridge problem
- **Dimension:** YAGNI / reuse
- **Evidence:** the Orca plugin exists only because "Orca accepts reply mail only from a process inside an Orca
  terminal" (inventory §2). herdr has no such limit: any process that reaches the socket can use the CLI and API
  (concept "Context"; herdr `SKILL.md` lines 13-18). The release verifier accepts only `wg`, `skills/work-graph/...`,
  and `orca-plugin/...` (inventory §1, `release::verify_manifest`).
- **Challenge:** a `herdr-plugin/` folder would need a bridge release for something that a launchd job (Finding 4)
  already does.
- **Recommendation:** state in the design that the herdr sender and wake run from the `wg tick`/launchd job, with
  no herdr plugin. Make one spike item: check that a launchd process (no `HERDR_ENV`) can reach the right herdr
  server, by `HERDR_SOCKET_PATH` or the default session, on both macOS machines. If it cannot, a herdr plugin
  startup command is the fallback, and only then is a bridge release needed.

### 6. Major — Remote herdr workers: the coordinator must pull the mail. Decide this before the interface is fixed
- **Dimension:** Open point that blocks decision 2
- **Evidence:** herdr routes only from the controller to a saved machine (`herdr --machine <label>`, `SKILL.md`
  lines 93-103). Ids are per server (line 91). "A connection failure does not prove a mutation was not applied"
  (line 103). The concept's file mailbox is under the coordinator's `.wg/`.
- **Challenge:** a remote worker cannot reach the coordinator's files, and herdr gives it no route back. Linear
  comments add noise and rate limits. The page is optional (AGENTS.md: "keep each new hosting feature off by
  default"), so it cannot be the transport.
- **Recommendation:** the remote worker's `wg ask`/`wg done` write files into its own worktree's `.wg/mail/`, with
  a message id in the file name. The coordinator's sender pulls them over the same SSH profile that herdr already
  needs, and acknowledges by moving the file. A message id makes a repeated pull harmless. Put "remote" into the
  mailbox adapter as a path plus a machine. Do not make it a separate "remote machines" capability. If this costs
  too much for v1, say so to the owner as a scope cost of decision 2. Do not let it come later as a surprise.

### 7. Major — herdr has no idempotency ids: send all content through files, and type only a fixed nudge
- **Dimension:** Simplicity / correctness
- **Evidence:** "A timeout or stalled response does not prove the prompt was never delivered; do not blindly
  submit it again" (`SKILL.md` line 171). Today the run rows keep `retry_request` for Orca (inventory §1).
- **Recommendation:** every ask, reply, follow-up job, and page reply is a mailbox file with an id. The text that
  `wg` types with `herdr agent prompt` is only a fixed line ("run `wg inbox`"). A double nudge does no harm. For
  worker start, use the herdr agent name as the key (for example, the dispatch id): before a retry, `agent list`
  shows whether the agent exists. Store that name in the run row in place of `retry_request`. Reuse herdr's
  `agent_blocked` refusal (`SKILL.md` line 145) as the "safe reply" gate. Do not port the Orca screen-read check
  (`automation/sender.rs:79,107`) to herdr.

### 8. Major — Skill text: add a herdr reference file. Do not wrap 40 `orca` verbs in `wg`
- **Dimension:** YAGNI / Orca no-regression (decisions 3 and 7)
- **Evidence:** about 40 `orca` commands across `references/coordinator.md`, `jobs.md`, `recovery.md`,
  `review-and-merge.md`, `ordering.md`, `setup.md`, `health.md`, `page.md`, `collab.md` (inventory §3).
- **Challenge:** wrapping each verb in a host-neutral `wg` command adds a layer that Orca users go through and
  changes their wording. That is the extra layer that decision 3 forbids.
- **Recommendation:** leave the Orca text as it is. Add `references/host-herdr.md` with the herdr form of each
  step. Add one line in `SKILL.md`: "`wg doctor` prints the host; under herdr, read host-herdr.md in place of the
  `orca` steps". Add new `wg` verbs only for what herdr does not have (`ask`, `reply`, `done`, `inbox`, a recovery
  listing). Only herdr sessions run them.

### 9. Nit — The Python oracle should not mirror the herdr adapter
- **Evidence:** `tests/cli-parity/reference/wg.py` has 211 Orca matches. AGENTS.md makes it the development oracle.
- **Recommendation:** keep the oracle on host-neutral logic plus the Orca path, as today. Test the herdr adapter
  in Rust with a fake `herdr` set through `HERDR_CLI_COMMAND`, the same seam as `ORCA_CLI_COMMAND`. This needs an
  owner decision, because it narrows the oracle's scope. Without it, every herdr change costs two copies.

### 10. Nit — Small Orca-shaped places that the design must name
- `cli/src/usage/mod.rs:11` matches the literal Orca worker preamble. Under herdr, `wg` writes the preamble, so it
  needs a stable marker of its own.
- `cli/src/state/config.rs:205` "health_agent must be an Orca agent id". herdr `--kind` names may differ. Check the
  name against the current host.
- The page and server use only words plus `orcaSessionId` as an opaque id (inventory §4). Map the herdr agent name
  into the same field. Do not add a second field.

## What is good and should stay
- The fake-host seam (`ORCA_CLI_COMMAND`) already exists in every test layer. Copy it for herdr.
- The `/api/link` contract does not name Orca. The page needs no contract change.
- Decision 4 (tmux on paper only) is the right YAGNI choice. Do not let it pull a registry or a plugin protocol
  into v1 (see Finding 3).
- Choose in-tree Rust adapters over an external executable protocol. With two hosts and no third-party authors,
  a process protocol is speculative and adds a JSON boundary and versioning to the Orca path.

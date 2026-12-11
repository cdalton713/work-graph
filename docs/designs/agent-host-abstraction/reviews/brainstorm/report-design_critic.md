# Design Critic Goldfish: agent host abstraction (BRAINSTORM)

Scope read: `feature_concept.md`, `inventory.md`, and the code at `cli/src/automation/{machine,precheck,sender,activity,manage,notices}.rs`,
`cli/src/jobs/{launch,worktree}.rs`, `cli/src/workflow/settings.rs`, `cli/src/state/mod.rs`, `skills/work-graph/references/collab.md`.
herdr facts come from the concept text only. I did not install or run herdr.

## Summary

- **(a) Can the pinned host go stale? Yes.** The concept gives no rule for the case where the pin and the caller's terminal
  disagree. Four places in today's code show that a stale pin causes real defects. The worst is a second coordinator
  started by `wg autostart` (finding 1). Orca ids that are kept in the run rows cannot be read by another host (finding 2).
  A pin in shared data would force one host on every collaborator (finding 3).
  Terminal detection can also choose the wrong host today (finding 4).
- **(b) Does the Orca path run extra code or calls? There are no extra external calls if the design is built with care,
  but there are three possible changes in behavior.** Merging the four `orca` helpers changes the time limits (finding 5).
  A herdr protocol preamble can leak into Orca specs (finding 6). The "no fill-in runs under Orca" rule needs
  a mechanical test, not a promise (finding 7).
- Decision 3 ("wg carries the protocol where the host has none") is accepted. It is the reason why most of the risk is
  in the herdr fill-ins: delivery without acknowledgement, the wake, and the scheduler (findings 8 to 11).
  I do not challenge any owner decision, except one small point in decision 5 (finding 3).

---

## Findings

### 1. Blocker: a stale or per-host pin lets `wg autostart` start a second coordinator

- **Dimension:** architectural bottleneck and single source of truth (liveness).
- **Evidence:** `cli/src/automation/precheck.rs:23-28` (`live()` calls `agents(false)`, which is `orca agent list` only),
  `precheck.rs:51-73` (the check "a coordinator runs in this worktree" and the limit of 2 coordinators on the machine use
  that one list). `machine.rs:120-136`.
- **Risk:** liveness comes from one host. After the hypothesis, it comes from "the effort's host". Here is the case.
  The effort is loaded in Orca, so the pin is Orca. the owner then opens the coordinator in herdr. The Orca automation's precheck
  asks Orca, finds no agent in the coordinator worktree, and starts a second coordinator. Two coordinators on one
  effort dispatch the same Ready node twice. Each dispatch costs a full worker run (tokens and a worktree), and both
  write to the run rows. The same gap makes the limit "2 coordinators per machine" count one host only. With Orca and herdr on the same
  Mac, the real limit becomes 4.
- **Mitigation requirement:** the precheck's liveness question ("is any agent running in path P", "how many
  coordinators on this machine") must ask **every host that is present on the machine**, not only the pinned host.
  This is a read-only call. Make it a separate machine-wide probe that does not depend on the effort's pin. On a machine
  without herdr (no `herdr` executable and no socket), the probe adds no call, so the Orca path stays the same.
  Add a parity test: a coordinator that is live in host B blocks the autostart of host A.

### 2. Major: the pin holds data that only one host can read. Switching hosts has no defined migration.

- **Dimension:** state management.
- **Evidence:** the run rows in `keymap.json` hold Orca `dispatch`, `task`, `run_id`, `worktree`, and `retry_request`
  (inventory §1). `notices.rs:133-175` reads `orchestration inbox --run <run_id>` for each run row.
  `manage.rs:258-290` keeps `run.effort.health_automation` (an Orca automation id) and calls `orca automations remove/show` on it.
  Autostart keeps its automation id in the same way (`manage.rs:84-140`).
- **Risk:** the concept says that the host is "pinned at `wg load`". It does not say whether a second `wg load` from herdr
  re-pins, refuses, or keeps the old pin. Each choice has a defect:
  - *Silent re-pin:* the run rows that are in flight keep Orca dispatch ids. The herdr adapter cannot read their asks, so
    page asks disappear without an error. `wg health --uninstall` sends an Orca automation id to launchd. Then the
    Orca automation stays and continues to fire on its cron, and it starts a coordinator in Orca (finding 1).
  - *Keep the old pin and ignore the terminal:* `wg dispatch --run` from a herdr pane starts an Orca worker that the
    herdr coordinator cannot observe or wake.
- **Mitigation requirement:**
  1. Store the host in **each persisted id** (for example `run.nodes.<k>.host`, `run.effort.health_host`), not only once for the effort.
     Then each id goes back to the adapter that made it. An old row without the field reads as `orca`. This keeps
     the decision 7 compatibility for free.
  2. Make a disagreement between the pin and the caller's terminal a hard error for commands that start work
     (`dispatch --run`, `claim --send`, `autostart --install`, `health --install`): "effort is on orca; this terminal is herdr;
     run `wg host <plan-dir> herdr`".
  3. Add an explicit switch command. It refuses while a run row has a live job. It removes the old host's schedules
     and installs the new host's schedules. It writes a journal line. Commands that only read (`wg next`, `wg agents`) continue to read
     through the adapter that is recorded on each row. So a switch during a run degrades to "old rows are read from the
     old host" and does not lose them.
  4. `wg load` sets the pin only when none exists. It never re-pins.

### 3. Major: where the pin lives. In shared data, it forces one host on all collaborators.

- **Dimension:** state management (collaboration).
- **Evidence:** `skills/work-graph/references/collab.md:59-63`: the shared keymap carries the project, milestones, ids,
  branches, and PRs. "The run rows ... stay local." `plan.json` is shared through the page.
- **Risk:** if the pin goes into `plan.json` or the shared part of `keymap.json`, an effort that the owner loads in herdr
  forces herdr on each Orca collaborator after `wg join`/`wg pull`. Their `wg` then refuses or uses a host that they do not have.
  Decision 5 ("one effort never mixes hosts") is in conflict with collaboration. Each runner of a shared effort
  runs a coordinator on their own machine. This is the only point where I challenge a decision. The concrete defect
  is the forced host on a collaborator's machine.
- **Mitigation requirement:** put the pin in the **local** run state (`run.effort.host`, beside the other local run rows).
  Never put it in `plan.json` or the synced keymap. Change decision 5 to "one effort never mixes hosts **on one
  machine / for one runner**".

### 4. Major: terminal detection can choose the wrong host because of an inherited environment

- **Dimension:** correctness of auto-detection (decision 5).
- **Evidence:** `jobs/launch.rs:51-62` (`caller()` accepts `ORCA_AGENT_SESSION_ID` or `ORCA_TERMINAL_HANDLE` when the value is not empty),
  `sender.rs:322-325` (the same test decides `local` replies), `providers/collaboration.rs:55`, `diagnostics/services.rs:208`.
- **Risk:** herdr is a terminal multiplexer. If the owner starts the herdr server from an Orca terminal, each herdr pane
  inherits `ORCA_TERMINAL_HANDLE` / `ORCA_AGENT_SESSION_ID` as well as `HERDR_ENV=1`. Today `wg dispatch --run` in that pane
  passes `caller()` and starts an **Orca** worker. The concept's rule (`ORCA_*` or `HERDR_ENV`) does not say which one wins.
  An Orca terminal that is started from a herdr shell has the opposite problem. A launchd job has no env and falls back to the pin.
- **Mitigation requirement:** define the precedence. The innermost multiplexer wins: `HERDR_PANE_ID` together with
  `HERDR_SOCKET_PATH` that answers is herdr, even when `ORCA_*` is present. Also confirm the Orca session id against
  `orca agent list` only on the commands that already make that call. Do not add a call to the Orca path for the
  common case where only `ORCA_*` is set. Add tests for "both set" and "only the inherited one set". When the
  detected host differs from the pin, use the rule in finding 2.

### 5. Major (affects decision 3, "the Orca path must not get worse"): merging the `orca` helpers changes time limits and errors

- **Dimension:** a regression in the Orca path.
- **Evidence:** four helpers with different behavior. `machine.rs:27-39` (`orca_path()` falls back to the app bundle) with
  `machine::orca()` (a 30 s time limit, `--json` unwrap), `jobs/worktree.rs:141-151` (`ORCA_CLI_COMMAND` or `orca`, **no time limit**,
  **no app-bundle fallback**), `workflow/cleanup.rs:22`, `providers/collaboration.rs:71` (inline).
- **Risk:** one Orca adapter needs one call function. If it takes the 30 s limit, a slow `worktree create --setup run`
  (the setup runs `pnpm install`, see `orca.yaml`) or `worker-start` now fails with a time-out. That is worse for `worker-start`:
  a time-out after Orca accepted the job goes into the lost-receipt `--retry-request` path, which is the recovery path and
  not the normal path. If it takes "no limit", a hung `orca agent list` now blocks the `wg agents` loop and the
  automation precheck forever. The app-bundle fallback also starts to apply to `wg dispatch`. That is a fix, but it is a
  change in behavior that the oracle must mirror.
- **Mitigation requirement:** keep the time limit for each call kind (observation calls 30 s, create/start calls without a limit,
  or as today) as an explicit argument of the adapter's call function. Change only the location of the code, in its own
  commit, before any herdr code. Gate that commit with finding 7's call-transcript test.

### 6. Major: the worker protocol preamble. Do not let herdr's preamble reach Orca workers.

- **Dimension:** a regression in the Orca path and token cost.
- **Evidence:** inventory §7: Orca adds the `ask`/`worker_done` preamble, and `wg` writes only the spec body. `usage/mod.rs:11`
  finds workers by the literal text of the Orca preamble.
- **Risk:** under herdr, `wg` must write its own protocol block ("use `wg ask`, `wg done`") into the spec. If that block
  is added at the spec-builder level and not inside the herdr adapter, Orca workers get two protocols that conflict.
  They then call `wg ask` (a file mailbox that nothing reads under Orca) and not `orca orchestration ask`. Under herdr,
  `wg usage` does not recognize workers because the marker is Orca-only, so usage reports count workers as
  coordinator sessions.
- **Mitigation requirement:** the protocol preamble belongs to the "mailbox" capability. The adapter that declares a native mailbox
  adds nothing. Make the worker marker a per-adapter constant, and match each known marker in `wg usage`.
  Add a test that the spec file that is given to `orca orchestration worker-start` is byte-identical before and after the change.

### 7. Major: "no fill-in runs under Orca" needs proof by test

- **Dimension:** a guard for the hard rule in decision 3.
- **Evidence:** inventory §5: every test already replaces `orca` through `ORCA_CLI_COMMAND`, and the Python oracle stubs Orca.
- **Risk:** capability flags are checked at run time. A later change can call a fill-in by accident, for example `wg next`
  that also polls `.wg/mailbox/`, or `wg doctor` that warns about a missing launchd sender or `herdr` under Orca. Each one adds
  a small cost. Some add visible noise ("warn: herdr not found") on each Orca run.
- **Mitigation requirement:** before the refactor, make the fake `orca` add each argv to a log file. Record the
  transcript for the existing parity scenarios. After the refactor, require **the same transcript** and **no access to
  `.wg/mailbox`, launchd, or `herdr`** (also make a fake `herdr` that fails when it is called). `wg doctor` must check only
  the tools of the hosts that are present or pinned. This answers question (b) mechanically. The answer then does not
  depend on review.

### 8. Major: the herdr wake has no acknowledgement and no coalescing. This costs tokens and can corrupt a turn.

- **Dimension:** token economics and reliability.
- **Evidence:** the concept says that herdr has no coordinator wake and no idempotency ids ("a timed-out `agent prompt` may
  still have sent input"). The hypothesis says "a wake prompt typed into the coordinator pane".
- **Risk:**
  - *Wake storm:* each `worker_done`, ask, and page reply types a prompt. A wave of N workers that finish
    together causes N coordinator turns. Each turn reads the full context, so the token cost per wake is about
    the coordinator's context size. With a 200k-token context, 10 wakes in a burst are about 2M input tokens, while one wake does the same work.
  - *Typing into a busy pane:* if the coordinator is `working` or `blocked` on a choice menu, the typed text goes into
    the agent's input or answers a menu. Today `sender.rs:78-120` (`terminal_ready`) protects page replies against this case.
    A herdr wake needs the same protection.
  - *Retry after a time-out* sends the wake twice. This causes an extra turn, not a failure.
- **Mitigation requirement:** a wake is a *hint* and the mailbox is the truth. The wake text is constant ("run `wg next`")
  and contains no content. Send it only when `herdr agent get` says `idle`. Coalesce it: at most one wake waits for each
  coordinator, and it is cleared when `wg next` drains the mailbox. Make each mailbox message carry a unique id. `wg next`
  handles each message exactly once and keeps a handled-set. Then a duplicate wake or a duplicate message costs nothing.

### 9. Major: the launchd sender is a single point of failure that Orca does not have

- **Dimension:** single point of failure.
- **Evidence:** the hypothesis's fill-ins: "a launchd scheduler; a launchd sender". Under Orca, Orca itself does mail delivery and wake.
  The `wg agents` loop is in a plugin terminal (`orca-plugin/`).
- **Risk:** under herdr, one launchd agent is responsible for each wake, page reply, and (with remote workers) each mail pull. If it dies,
  stops after an upgrade of `wg` (`~/.local/share/work-graph/current` changes; see `sender.rs:253-268`), or runs an old
  binary, then workers block on asks, and the coordinator sleeps without an error anywhere. A launchd schedule that fires while the
  herdr server is not running cannot start an agent (`herdr agent start` needs a pane).
- **Mitigation requirement:** the sender writes a heartbeat file. `wg next` and `wg doctor` report a stale heartbeat as an
  error, under herdr only. `wg next` must not depend on the sender: it drains the mailbox itself, so a coordinator that
  someone wakes by hand still sees all mail. The scheduler's precheck reports "herdr is not running" as a `Skip` with a reason,
  in the same way as `precheck.rs:29-39` does for Orca. Point the launchd plist at the stable launcher path, not at a versioned binary.
  Remove the plists of an effort when it closes (`wg cleanup`), otherwise old efforts continue to fire.

### 10. Major: mail from remote workers needs a defined transport before "full parity" can be true

- **Dimension:** architecture (open point 1).
- **Evidence:** the concept's first open point. herdr routes commands over SSH with `--machine`.
- **Risk:** decision 2 requires remote workers in the first release. A worker's `wg ask` on machine B writes to B's disk.
  The coordinator's plan directory is on machine A. A Linear-comment transport adds API calls for each message
  (Linear rate limits are shared with `wg next`, `wg move`, and the page) and puts agent chatter in the issue history.
  A page transport makes herdr depend on the hosted page, which is an optional feature ("each new service feature stays off").
- **Mitigation requirement:** use a pull model over the SSH channel that herdr already needs. Each worker writes only to its own
  outbox in its worktree (`.wg/outbox/<msg-id>.json`, written by an atomic rename, one writer). The sender on A pulls the outboxes of the
  remote machines on its tick (a single `ssh` with ControlMaster, or `herdr --machine B pane run` with `cat`). It acknowledges by moving the file.
  Replies go the opposite way. Do not use Linear or the page as the mail transport. Measure the cost: one SSH round trip per
  remote machine per tick (10 s today in `wg agents --wait`) is acceptable for 2 machines.

### 11. Nit: mapping of agent states

- **Evidence:** Orca states `working`/`blocked`/`waiting`/`done` (inventory §1). `precheck.rs:25-27` treats every state other than `done` as alive.
  herdr has `idle`/`working`/`blocked`/`done`/`unknown`.
- **Risk:** herdr `unknown` (detection failed) maps to "alive" when the code filters on `!= done`. That is the safe default for
  autostart, but it is not safe for page replies (`sender.rs` "idle" check). herdr has no "last assistant message". The page
  row's preview is then empty, and the page must not show it as an error.
- **Mitigation requirement:** an explicit mapping table in the adapter: `unknown` means alive for liveness and not idle for replies.
  Make the preview optional in the page contract test.

### 12. Nit: a herdr plugin folder in the release

- **Evidence:** `release::verify_manifest` accepts only `wg`, `skills/work-graph/...`, and `orca-plugin/...` with `deny_unknown_fields`
  (`release/mod.rs:15`, inventory §1).
- **Recommendation:** the hypothesis's herdr fill-ins are launchd items, so herdr may not need a plugin folder. If it needs one,
  let `wg` write `herdr-plugin.toml` from text that is embedded in the binary (`wg agents --install` under herdr). Then the release
  layout stays the same and no bridge release is needed. This also prevents a conflict with the plan-review design's changes to the release contents.

### 13. Nit: the cost of mirroring in the oracle

- **Recommendation:** keep the trait in the tree (one Rust module for each adapter). Mirror in the Python oracle only the Orca adapter and the
  **file formats** of the mailbox (the message schema and the handled-set), because the persisted contract is in these.
  Test the herdr adapter in Rust with a fake `herdr` executable (a `HERDR_CLI_COMMAND` hook, the same as `ORCA_CLI_COMMAND`). A full herdr mirror in the
  oracle doubles the work for each change. It also adds little protection, because the external process is faked in both suites.

---

## Direct answers to the owner's two questions

**(a) Can the pin go stale?** Yes. It goes stale when an effort is loaded in one host and run from the other, when the herdr server
is started from an Orca terminal (finding 4), and when a collaborator uses a different host (finding 3). To make it safe:
keep the pin local; record the host on each persisted id; let `wg load` pin only once; refuse commands that start work when the pin and the
terminal disagree; add an explicit `wg host` switch; and probe liveness on every host that is present (findings 1 to 4).

**(b) Does the Orca path run extra code or calls?** It runs no extra external calls if three conditions are true: the liveness probe of
other hosts runs only when that host is installed; the protocol preamble is added by the adapter; and doctor checks only the hosts that are present.
In-process dispatch through a trait and one extra field read from `keymap.json` cost nothing that can be measured.
The real risk to the Orca path is a change in behavior from merging the four `orca` helpers (time limits, binary path). It is not extra work.
Prove the answer with a test that compares the transcript of the fake `orca` and fails when `herdr` or the mailbox is touched (findings 5 to 7).

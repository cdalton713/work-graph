# Inventive Catalyst Goldfish: BRAINSTORM report on the agent host abstraction

Reviewed: `docs/designs/agent-host-abstraction/feature_concept.md` and `inventory.md`, and the code they name
(checkout `agent-host-core` at 64515df). I did not read the herdr docs live; herdr facts come from the concept.

The main structure is sound. Per-adapter capabilities with fill-ins resolve the main contradiction, "herdr
parity versus no change to Orca", without a compromise. The false compromises are in four places: the
effort-level pin, the payload a herdr wake or reply carries, how remote mail travels, and the skill text.

## Answers to the owner's two questions

**(a) Can the pin go stale? Yes, in three concrete ways.** See findings 1, 2, and 3. The short answer: one value
at `wg load` cannot be the source of truth, because the host-specific ids live in the run rows, and one
`wg agents` process serves many efforts.

**(b) Does the Orca path run extra code or calls? Not by design, but two places could add calls or change
behavior when the code is built.** See findings 4 and 5: the three `orca` helpers with different time limits,
and `wg doctor` / sender checks that could probe every host. Reading the pin from the plan files is local and
needs no external call.

---

## Finding 1: the effort-level pin does not match the host-specific data in the run rows

1. **Severity:** Blocker (for herdr; it also protects Orca efforts)
2. **Dimension:** Contradiction Elimination & Inventive Transforms
3. **Contradiction:** "A stable pin, so automations know the host" versus "the effort can move between hosts".
   An effort loaded in Orca and later run from herdr keeps Orca ids in its run rows: `dispatch`, `task`,
   `run_id`, `worktree`, and `retry_request` (`cli/src/jobs/launch.rs:283`, `cli/src/jobs/lifecycle.rs:229-243`,
   `km["run"]["effort"]["run_id"]`). `wg next` reads asks by `run_id` from Orca (`cli/src/automation/notices.rs:142-153`).
   `wg cleanup` removes worktrees by Orca id (`cli/src/workflow/cleanup.rs:51`). A replayed `retry_request`
   (`launch.rs:229-254`) is an Orca request id. If someone edits the pin, or `wg load` runs again in herdr and
   pins herdr, every running row then holds ids that the new adapter cannot use. Also, Orca's own database
   still lists the worktrees. If herdr or git removes them, Orca shows dangling entries. The concept has no
   rule for this case. It names the risk only as an open point.
4. **Inventive Resolution Pattern:**
   - *Self-describing data (Segmentation):* write the host into each run row at the receipt (`host = "orca"`),
     next to the ids it issued. The effort pin becomes a default for new jobs only. Each command that uses a
     row's ids picks the adapter from the row. Old rows with no `host` field read as `orca`. This keeps
     `keymap.json` compatible (owner decision 7).
   - *Reconciliation (Self-Service):* `wg load` and `wg next` compare the detected env host, the pin, and the
     hosts in the live rows. On a conflict, refuse with one clear message. Do not choose silently. Give one
     explicit `wg host set <host>` that is allowed only when no row is `starting`/`running` and no `retry_request` is open.
     It writes the new pin and leaves settled rows as they are.
5. **Secondary Operational Trade-offs:** one more field per row, mirrored in the Python oracle and the
   contract if the page shows it. A host change becomes a deliberate step and is not automatic.
6. **Ideal Final Result:** nothing has to remember which host an id came from. The id carries it, and a mixed
   state cannot happen silently.

## Finding 2: herdr panes started from an Orca terminal inherit `ORCA_*`; detection can pick the wrong host

1. **Severity:** Major
2. **Dimension:** Contradiction Elimination & Inventive Transforms
3. **Contradiction:** "Auto-detect from the env" versus "env inheritance tells you nothing about the innermost
   host". If the user starts the herdr TUI in an Orca terminal, its panes probably carry both
   `ORCA_TERMINAL_HANDLE`/`ORCA_AGENT_SESSION_ID` and `HERDR_ENV=1`. Check whether herdr clears the parent env.
   Today `caller()` (`cli/src/jobs/launch.rs:51-62`), `wg join` (`providers/collaboration.rs:55`), and the
   sender's `local` check (`automation/sender.rs:322-325`) accept any `ORCA_*` value. A herdr coordinator
   inside Orca would pass the Orca check and send `orchestration worker-start` from a pane that Orca's mail
   cannot reach. The reverse case is unlikely, because Orca is a GUI app and does not inherit a herdr shell.
4. **Inventive Resolution Pattern:**
   - *Most specific wins:* if `HERDR_ENV` is set, choose herdr, because herdr can be nested inside Orca and
     Orca cannot be nested inside herdr. Also confirm it: `HERDR_PANE_ID` must exist on `HERDR_SOCKET_PATH`.
   - Combine with Finding 1: if the detected host differs from the pin or the live rows, stop with an error.
5. **Secondary Operational Trade-offs:** one socket probe on the herdr path only. The Orca path does not run it.
6. **Ideal Final Result:** host detection gives one answer, even with nested terminals.

## Finding 3: one `wg agents` process serves many efforts, so a per-effort host means two senders scan the same efforts

1. **Severity:** Major
2. **Dimension:** Contradiction Elimination & Inventive Transforms
3. **Contradiction:** "Host pinned per effort" versus "the sender is per installation". `wg agents` loops over
   `tick_roots`, an installation-wide setting (`automation/sender.rs:242-252`, `:318-330`). On a Mac with both
   hosts, the Orca plugin sender and the herdr launchd sender would both scan every root. Each would try to
   deliver the same page reply. The result is a duplicate reply or an "unconfirmed" reply from the wrong host
   (`sender.rs` `deliver`). The pin is per effort, but the sender has no per-effort host filter.
4. **Inventive Resolution Pattern:**
   - *Segmentation by owner:* each sender takes only the efforts whose host (pin, or row host per Finding 1)
     is its own host. The Orca sender gets one in-memory comparison and no new call.
   - *Lease (Beforehand Cushioning):* the existing `agents.json` state file records the claimed reply id
     before the send. A second sender then skips that reply even if the filters overlap.
5. **Secondary Operational Trade-offs:** the filter must read the pin at each tick, which is a local file read.
   An effort with no pin must default to Orca so that today's behavior stays the same.
6. **Ideal Final Result:** each reply has exactly one sender that is allowed to deliver it.

## Finding 4: merging the three `orca` helpers into one adapter can change Orca time limits

1. **Severity:** Major (risk to the rule that the Orca path must not get worse)
2. **Dimension:** Contradiction Elimination & Inventive Transforms
3. **Contradiction:** "One interface" versus "identical Orca behavior". There are four call paths with different
   behavior today. `automation/machine.rs:101-104` sets a 30 s time limit and a fallback to
   `/Applications/Orca.app/...` (`:27-39`). `jobs/worktree.rs:141` and `workflow/cleanup.rs:22` have no time limit
   and no app fallback. `providers/collaboration.rs:71` calls `Command::new` inline. If the adapter applies
   one helper to all of them, a 30 s limit on `worker-start` or `worktree create --setup run` can cut off a slow
   but successful call. The job then goes into the `retry_request` path when it did not need to. The reverse
   change removes the time limit from the sender and the precheck, so a hung `orca agent list` blocks a
   scheduled precheck.
4. **Inventive Resolution Pattern:** *Extraction with a parameter:* one Orca transport function that takes an
   explicit time limit per call (`Some(30s)` or `None`) and an explicit path resolution. Keep today's value for
   each call site. Make a table test: for each capability, the fake `ORCA_CLI_COMMAND` records the argv. The
   test compares the argv and the time limit to a golden file taken from `main` before the refactor.
5. **Secondary Operational Trade-offs:** a golden file to maintain. It is also the proof the owner asked for:
   the same calls, the same JSON, and the same run rows.
6. **Ideal Final Result:** the refactor is proved to cause no change in behavior on Orca, not only argued to.

## Finding 5: `wg doctor` and setup checks could probe hosts that are not used

1. **Severity:** Nit
2. **Dimension:** Contradiction Elimination & Inventive Transforms
3. **Contradiction:** "Doctor shows everything" versus "no extra call on Orca". If `wg doctor`
   (`diagnostics/mod.rs:270`, `diagnostics/services.rs:71-210`) checks every registered adapter, an Orca-only
   machine runs `herdr --version` and reports a missing tool as a fault.
4. **Inventive Resolution Pattern:** *Dynamics:* doctor checks the detected or pinned host fully. For the other
   hosts, it prints one line "not checked" and makes no call. A `--host all` flag can check all hosts.
5. **Secondary Operational Trade-offs:** a fault in a second host is shown only when someone asks for it.
6. **Ideal Final Result:** an Orca user sees the same doctor output as today.

## Finding 6: under herdr, prompts can be lost or sent twice; the concept puts message data into those prompts

1. **Severity:** Major
2. **Dimension:** Contradiction Elimination & Inventive Transforms
3. **Contradiction:** "Deliver asks, replies, and wakes over herdr" versus "herdr has no idempotency (a
   `agent prompt` that times out may still have sent the text) and no mailbox". If the wake or the reply text is
   typed into the pane, a retry can send it twice, and a lost send loses data. A wake typed while the
   coordinator is mid-turn or at a choice menu can also be taken as the answer to the menu. Today the Orca
   sender protects against this with `terminal_ready` (`automation/sender.rs:79-125`).
4. **Inventive Resolution Pattern:**
   - *Blessing in Disguise / idempotent signal:* the file mailbox is the only place for data. A herdr prompt
     never carries a body. It carries a fixed line with no data, for example
     `wg mail: 2 new (run wg mail read)`. A duplicate prompt is then harmless. A lost prompt is repaired at the
     next wake, because the mail stays unread in the mailbox.
   - *Reuse the readiness gate:* send a prompt only when `herdr agent get` shows `idle` (or `blocked` for an ask
     reply) and a `pane read` tail passes the same choice-menu regex as `terminal_ready`. Move that regex
     into the shared fill-in code.
   - *Inversion:* subscribe to `pane.agent_status_changed` and send pending wakes when the coordinator becomes
     `idle`. Do not poll.
5. **Secondary Operational Trade-offs:** one more step for the agent (read the mailbox after a wake). The
   socket subscriber is one more long-running process; the launchd sender can host it.
6. **Ideal Final Result:** herdr's best-effort input can be lost or repeated, and no message is lost or
   duplicated.

## Finding 7: remote herdr workers can use a transport that every user already has

1. **Severity:** Major (owner decision 2 requires remote workers in the first release, and this point is still open)
2. **Dimension:** Contradiction Elimination & Inventive Transforms
3. **Contradiction:** "A local file mailbox (simple, no service)" versus "a worker on another machine".
   Options in the concept: ssh, herdr metadata, the page link, and Linear comments.
4. **Inventive Resolution Pattern** (in order of preference):
   - *Inversion (pull over the herdr route):* the coordinator's `wg` reads the remote mailbox through the same
     route that herdr already uses for `--machine <label>` (its SSH machine config). For example,
     `herdr --machine m pane run` runs `wg mail export --since <cursor>` in the worker's pane, or `wg` runs
     ssh directly with herdr's machine target. Replies go back the same way with `wg mail import`. The mailbox
     stays one file format. Remote means only a different read path.
   - *Intermediary (Linear):* every user already needs Linear. An ask or `worker_done` written as an issue
     comment with a machine marker is durable, works from both machines, and is visible to people. The
     coordinator reads it in `wg next`.
   - Do not use the page as the transport: hosting stays off by default (AGENTS.md "Hosting"), so it cannot be a
     required path.
5. **Secondary Operational Trade-offs:** the pull route adds latency at each tick and an SSH dependency, which
   herdr remote use needs anyway. The Linear route adds API calls and rate limits, makes comments on issues
   noisier, and makes the protocol depend on Linear being up.
6. **Ideal Final Result:** a remote worker uses the same `wg ask` / `wg done` commands. Only the transport
   under the mailbox changes.

## Finding 8: the skill text has to be both host-neutral and unchanged for Orca

1. **Severity:** Major
2. **Dimension:** Contradiction Elimination & Inventive Transforms
3. **Contradiction:** "Host-neutral skill" versus "Orca wording and commands keep working" (owner decision 7).
   About 40 `orca` commands are written in `skills/work-graph/references/*.md` (inventory section 3). Two copies
   of each recipe would drift. One neutral wording changes the Orca text.
4. **Inventive Resolution Pattern:** *Extraction:* move the host verbs out of the prose and into `wg` output.
   `wg dispatch` already prints the commands to run (`references/jobs.md`). Extend this to recovery, review,
   merge point, and worker-stop. For example, `wg host recipe recovery <key>` prints the exact
   `orca orchestration worker-show ...` lines on Orca, or the herdr / `wg mail` lines on herdr. The skill says
   "run the lines that `wg` prints". The Orca output is the same text as today's skill, so a golden test can
   prove it.
5. **Secondary Operational Trade-offs:** the skill cannot be read alone, and each recipe is a CLI change that
   the Python oracle must mirror. The coordinator makes one more `wg` call before an action.
6. **Ideal Final Result:** the skill describes intent only, and each host adapter owns its own command words.

## Finding 9: the release manifest blocks a herdr plugin folder; a bridge release is not required

1. **Severity:** Nit
2. **Dimension:** Contradiction Elimination & Inventive Transforms
3. **Contradiction:** "Ship a herdr plugin" versus "`release::verify_manifest` rejects any new top-level
   folder (`deny_unknown_fields`, schema 1)" (inventory section 1, `release/mod.rs`).
4. **Inventive Resolution Pattern:** *Preliminary Action:* embed the small `herdr-plugin.toml` and its
   startup command in the `wg` binary (`include_str!`). `wg agents --install` writes it on herdr. The plugin is
   a few lines that start `wg agents --wait`. No archive change and no bridge release are needed. The parallel
   plan-review design also changes the release contents, so this also removes a merge conflict between the two
   designs.
5. **Secondary Operational Trade-offs:** the plugin version is tied to the `wg` version, which is already true
   in practice. The plugin is not visible as a file in the release archive.
6. **Ideal Final Result:** a new host does not need a new release format.

## Finding 10: the cost of mirroring in the Python oracle

1. **Severity:** Nit
2. **Dimension:** Contradiction Elimination & Inventive Transforms
3. **Contradiction:** "Parity oracle for each CLI change" versus "a full herdr adapter and mailbox, duplicated
   in Python".
4. **Inventive Resolution Pattern:** *Segmentation of the oracle's scope:* the oracle mirrors the
   host-independent behavior (plan, keymap rows with the new `host` field, the contract) and the Orca adapter
   argv, using the existing `ORCA_CLI_COMMAND` fakes. The herdr adapter and the fill-ins are tested only in Rust,
   with a `HERDR_CLI_COMMAND` fake and the same golden-argv method as Finding 4. Write this down as a rule, so
   no one has to decide it again for each PR.
5. **Secondary Operational Trade-offs:** the herdr path has one oracle fewer. Rust tests must cover it.
6. **Ideal Final Result:** the oracle costs grow with the contract, not with the number of hosts.

---

## Points with no false compromise

- Per-adapter capabilities with fill-ins, and "no fill-in runs under Orca", is a correct resolution. There is
  no change to request.
- A tmux host on paper only (decision 4) is a correct way to test the interface without the cost of a third
  build.
- Owner decisions: none of them creates a defect by itself. Decision 5 ("one effort never mixes hosts") needs
  the enforcement in Finding 1. Without it, a mixed state can happen silently.

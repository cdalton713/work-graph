# Stage 7 review: Design Critic

Target: `docs/designs/agent-host-abstraction.md`, lines 1-719 (everything before "Detailed Implementation Plan").
Standard: Feature Specification Standard. Mode: REVIEW. Owner decisions D1-D5 and R1 were treated as fixed. No
finding below challenges one of them.

Summary: 0 Blocker, 8 Major, 6 Nit. The Orca path (Goal 1, sections 3 and 5) and the storage boundary are
sound. I checked that `keymap.json` is loaded and saved as an untyped `serde_json::Value`
(`cli/src/state/mod.rs:274-290`, `:333`), so an older `wg` keeps `run.hosted` when it writes. Most of the
defects are in the herdr half: herdr name rules, schedule cadence, the journal, the reply semantics, and a
false citation about how `.wg/` is ignored.

---

## Major

### M1. Herdr agent names: the dispatch id and `coordinator-<slug>` can break herdr's name rule

*   **Affected:** lines 189, 380-389 (section 6, "agent" step and recovery), 494-497 (section 10), 529.
*   **Problem:** herdr accepts an agent name only if it matches `[a-z][a-z0-9_-]{0,31}`. That is at most
    32 characters, lowercase, and it must begin with a letter. The name must also be unique among the live
    agents of one server (`herdr --skill`, "Understand layout"). The design uses the dispatch id as the
    worker's agent name, and `coordinator-<slug>` and `health-<slug>` for scheduled agents. It does not
    define the herdr dispatch id format. Orca generates the id today (`ctx_...`), so herdr needs a new id
    generator. `coordinator-` is 12 characters, so any effort slug longer than 20 characters fails. For
    example, `coordinator-agent-host-abstraction` has 34 characters. herdr then refuses the start, and every
    tick duty fails for that effort. Two repositories with the same effort slug in one herdr session also
    collide on `coordinator-<slug>`. Section 6 recovery depends on `agent get <dispatch-id>`, so a name that
    herdr rejects or truncates breaks recovery as well.
*   **Recommendation:** Define the herdr dispatch id format so that it always satisfies the regex, for
    example `wg-` plus 12 lowercase hex characters, and say that `wg` generates it. For scheduled agents,
    derive a fixed-length name from a hash of the plan directory, for example `wgc-<10 hex>` and
    `wgh-<10 hex>`. Do not use the raw slug. Add a contract test that validates every generated name against
    herdr's regex.

### M2. Tick duties run every 15 minutes, only for efforts in `tick_roots`, and can be skipped

*   **Affected:** Goal 2 (lines 130-133), section 10 "Tick duties" (lines 492-498), section 9 "Mail"
    (line 478, "on each tick"), section 4 admission window (lines 331-336).
*   **Problem:** In the code, the `wg tick` plist fires at minutes 0, 15, 30, and 45
    (`cli/src/automation/scheduled.rs:187-196`). It only visits plan directories under the configured
    roots (`tick()` → `plans(roots)`, `scheduled.rs:46-54`). It skips a whole run when the previous tick
    still holds the lock (`"skipped: a tick is already running"`). Orca's autostart precheck runs every
    5 minutes (line 55). As a result, the herdr autostart reacts three times more slowly than Orca's, which
    contradicts "parity" in Goal 2. An effort outside `tick_roots` gets no autostart or health at all, and
    nothing tells the user. A slow Linear refresh in one effort can delay the duties of every effort. Section 9
    says "on each tick" but does not say which tick. If it means `wg tick`, a remote worker's question can
    wait up to 15 minutes. If it means the sender loop, the sender needs SSH, and section 10 does not give the
    sender that role. The 10-minute `starting` window is also shorter than the 15-minute tick interval. The
    design does not say how these two intervals relate.
*   **Recommendation:** Choose one of these and state it: (a) run tick duties and remote mail from the
    herdr sender loop, which already runs continuously, at a stated 5-minute cadence for duties; or (b) give
    herdr duties their own 5-minute launchd job. In both cases, make `wg autostart --install` refuse, or
    `wg doctor` fail, when the effort is not under `tick_roots`. State the worst-case latency of remote mail as
    a number.

### M3. No one restarts the herdr server, so autostart cannot recover from the most common failure

*   **Affected:** section 10 (lines 492-507), CUJ 2 "Given" (line 185), Open Questions.
*   **Problem:** The main purpose of autostart is to bring a coordinator back after a crash, a logout, or a
    reboot. The spike used a headless herdr server that someone started by hand. herdr states that its
    forwarding "never installs, starts, or restarts a server". After a reboot the named session does not
    exist, every duty answers `skip: herdr <binding> is not reachable`, and the sender answers the same. The
    effort then stays down until a human starts herdr. The design does not say who starts the herdr server.
    It also does not say whether `wg` may start it. Section 4 then removes the session from the marker file
    because `herdr session list` no longer lists it (line 329), and the design does not say when the session
    is added back.
*   **Recommendation:** Add an explicit decision. One option: the herdr sender's launchd job starts the named
    headless session if it is missing, and the spike shows that this works from launchd. The other option:
    state it as a known limit of parity, and make `wg next` and `wg doctor` print `fail herdr session <s> is not
    running`. In both cases, define when a session is added back to the marker file, for example on any herdr
    call that `wg` makes with that session.

### M4. The journal does not cover `run.hosted`, so herdr rows are lost in "keymap.json lost" recovery

*   **Affected:** section 3 "Orca rows stay where they are" (lines 294-301), Goal 2 ("recovery after ... a
    restart"), Rollback guard 1.
*   **Problem:** The journal records only `run.nodes` and `run.effort` (`cli/src/local/journal.rs:224-255`,
    `:309`). `wg run rebuild` rebuilds rows only into `run.nodes` (`cli/src/local/rows.rs:300-345`).
    `recovery.md` depends on the journal when `keymap.json` is lost or damaged. The design never mentions the
    journal. This leaves two outcomes, and both are wrong. If herdr rows are not journaled, a lost keymap
    loses every herdr binding: `wg next` prints `reconcile` and Resume checks Orca. If herdr row changes are
    journaled with the plain node key, `run rebuild --apply` writes them into `run.nodes`, and the new and the
    older binaries both treat them as Orca rows. That is the exact failure that Alternative N rejects.
    `wg log` timing (`journal.rs:67-85`) also leaves herdr jobs out.
*   **Recommendation:** Specify a journal entry shape for hosted rows, for example `key: "@hosted:herdr:<node>"`,
    which an older `wg` ignores. Make `run rebuild` restore it into `run.hosted.<host>`. Add a golden case to
    show that the Orca journal bytes do not change. Add a recovery test: delete `keymap.json` during a herdr
    job, adopt, rebuild, and check that the row is back with its binding.

### M5. CUJ 5: a page reply reported as `refused` is still delivered later

*   **Affected:** CUJ 5 (lines 216-219), section 2 `Outcome::Refused` definition (lines 268-270), Goal 5.
*   **Problem:** The sender writes the reply into the mailbox before it checks readiness. When herdr reports
    `blocked` or `unknown`, the sender reports `refused` and tells the human to "answer this agent in herdr",
    but the reply stays in the mailbox and the worker reads it at its next `wg mail read`. `Refused` is defined
    as "the host proved that nothing happened", and here that is false. The human follows the instruction and
    answers in herdr. Later the worker also gets the stale page reply. The two answers can conflict, and the
    worker can act on both. Goal 5 is broken for page replies.
*   **Recommendation:** Check `ready_for_input` first. Write the mailbox file only after the check passes, then
    nudge. If the agent is not ready, write nothing and return `Refused`. If the owner wants page replies to
    wait in the mailbox, report a separate `queued` state and change the page text. Do not tell the human to
    answer in herdr in that case.

### M6. The `.wg/` folder is ignored through the tracked `.gitignore`, not the git exclude file

*   **Affected:** Non-Functional Requirements, Security and privacy, line 670; section 6 "stage" step
    (lines 380-382); section 8 (lines 426-433).
*   **Problem:** The document says that `wg` "already adds [`.wg/`] to the repository's git exclude file
    (`cli/src/state/mod.rs:238-262`; the exclude file is shared by all worktrees of a clone)". The cited code
    does something else. It appends `.wg/` to `<worktree root>/.gitignore` (`state/mod.rs:225-272`), and that
    file is tracked and belongs to each worktree. Under herdr, every worker worktree gets a new `.wg/`
    (`worker.json`, the spec, `mail/`). In a repository whose committed `.gitignore` has no `.wg/` line (this
    repository is one), each worker worktree gets a changed `.gitignore`. A worker can commit that change into
    its PR, or the change makes the tree look dirty to `wg` checks and the Dirty Worktree rules. The privacy
    statement depends on the false claim. If the line is not present, mail that holds code questions could be
    committed with `git add`.
*   **Recommendation:** Correct the sentence. For herdr worker worktrees, add `.wg/` to the shared
    `$(git rev-parse --git-common-dir)/info/exclude` and do not edit `.gitignore`. Alternatively, keep the
    worker's mail and binding outside the worktree, under the plan directory or `~/.local/state`. Add a test:
    after a herdr dispatch, `git status --porcelain` in the worker worktree is empty.

### M7. Remote `Unavailable` is used for mutations that may have been applied

*   **Affected:** section 9 "Failure" (line 485), section 9 "Start" (lines 476-477), section 2 `Outcome`.
*   **Problem:** herdr warns that over `--machine`, "a connection failure does not prove a mutation was not
    applied: inspect remote state before retrying". Section 9 maps every unreachable machine to `Unavailable`,
    which section 2 defines as "the host did not answer" and separates from `Unconfirmed` ("something may have
    happened"). That mapping is correct for reads (`export`, `agent read`). It is wrong for `worktree create`,
    `tab create`, `agent start`, `wg mail import`, and `ssh ... wg host trust`. A caller that treats
    `Unavailable` as "safe to retry" can create a second worktree or tab, or import a reply twice. Section 6
    recovery covers `agent start`, but it does not cover the workspace and tab steps or `import`.
*   **Recommendation:** Classify by verb. A transport failure on a mutating remote call is `Unconfirmed` with a
    retry key, and recovery reads the remote state first (`worktree list`, `tab list`, the inbox ids). Make
    `wg mail import` idempotent by message id on the receiving side, and say that it is.

### M8. The design has no Risks section, and herdr's pre-1.0 CLI has no version or contract check

*   **Affected:** the whole document, as a standard compliance gap. CUJ 2 "herdr 0.9.5 or later" (line 185),
    section 11 Doctor (line 518).
*   **Problem:** The standard requires a statement of failure modes, scalability limits, and mitigations. The
    Non-Functional Requirements cover security, performance, and rollback, but no section lists the risks of
    the herdr half. The largest risk is that herdr is at 0.9.x and every adapter call parses its JSON and
    state names (`idle`, `done`, `blocked`, `unknown`, `agent_not_ready`, `agent_blocked`). A herdr upgrade
    that renames a field or a state can make `live_coordinators()` return an empty list. Section 4 then reads
    that as "no coordinator runs" and starts a second one. Doctor prints the herdr version but does not check
    it against anything.
*   **Recommendation:** Add a "Risks and mitigations" section. List at least: herdr CLI drift, the unsupervised
    herdr server (M3), the trust-file race (N1), and SSH reachability. For drift: name a tested herdr version
    range. Make an unparseable or unexpected herdr answer `Unavailable` (so a precheck skips) and never an
    empty inventory. Make `wg doctor` warn outside the tested range. Run the adapter contract tests against
    recorded JSON from the tested version.

---

## Nit

### N1. The lock on the Claude trust file does not prevent writes from running Claude processes

*   **Affected:** section 7 (lines 410-415), NFR Security (lines 665-666).
*   **Problem:** The sibling lock serializes only `wg` writers. Running Claude processes, including the
    coordinator on the same machine, rewrite `~/.claude.json` without that lock. A running Claude process can
    overwrite the new trust entry with its older copy, and then the worker stops at the dialog
    (`agent_not_ready`). `wg` can also overwrite a change that Claude is making at the same time. Orca has the
    same race, so this is not a regression, but the text suggests that the lock makes the write safe.
*   **Recommendation:** Say that the lock covers `wg` only. Read the file again before `agent start` to
    confirm the entry. When a start returns `agent_not_ready` and the screen shows the trust dialog, set the
    trust entry again once and retry. Do not answer the dialog.

### N2. The design does not say how herdr identifies a live coordinator

*   **Affected:** section 4 "Reads" (lines 326-330), CUJ 3 (lines 198-202).
*   **Problem:** For Orca, a coordinator is any agent whose worktree path is the plan directory
    (`automation/precheck.rs:51-71`). For herdr the design says only "`agent list` for each session". CUJ 3
    expects a coordinator that the owner opened by hand in herdr to block the Orca autostart. That works only
    if `wg` matches by `cwd`, because such an agent does not have the name `coordinator-<slug>`.
*   **Recommendation:** State the rule: a herdr agent counts as a coordinator when its `cwd`, canonicalized, is
    a plan directory, whatever its name. Use the same rule for the machine limit.

### N3. `agent start` needs a shell at its prompt, and `tab create` returns before the shell is ready

*   **Affected:** section 6, worker start step 3 (lines 384-385), section 10 duties.
*   **Problem:** herdr requires "an available shell pane ... at its interactive prompt" for `agent start`. A
    newly created tab's root pane can still be loading the shell profile. The design also does not say what
    a tick duty does when the core worktree has no herdr workspace.
*   **Recommendation:** Wait for the prompt with a bounded wait before `agent start`. Treat "pane not
    available" as `Refused`. Say that the duty creates the workspace with `workspace_for` or
    `create_workspace` when the core worktree has none.

### N4. Two `ctrl+c` keys may not stop a working agent

*   **Affected:** section 6 "Stop" (lines 397-398).
*   **Problem:** In Claude Code, the first `ctrl+c` during a turn interrupts the turn, and the agent exits
    only after another two presses. Two keys can therefore leave the agent alive and give a
    `stop_unknown` that could have been avoided.
*   **Recommendation:** Loop: send the key, read the state with `agent get`, and send again up to a stated
    limit. Report `stop_unknown` only after the limit.

### N5. `wg --version` does not report a mail protocol version, and `herdr_machines` repeats herdr's profile

*   **Affected:** section 9 "Version" and "Placement" (lines 470-475).
*   **Problem:** `wg --version` prints the binary version, so "same mail protocol version" has no source.
    `herdr_machines.<label>.ssh` and herdr's own saved machine profile can point at different hosts, and
    nothing checks that they agree.
*   **Recommendation:** Add `wg mail version`, or put a protocol number in the `--version` output. In
    `wg doctor`, compare `herdr machine status <label> --json` with the result of `ssh <alias> hostname`.

### N6. New verbs that the design uses but does not list

*   **Affected:** section 8 (line 456), section 12 (line 537), section 11 (lines 514-516).
*   **Problem:** `wg next --wait` does not exist today. Only `wg agents` has `--wait`
    (`automation/mod.rs:139`). Section 11 lists the new verbs and does not include it, or
    `wg mail export|ack|import`, or `wg mail version`. `wg next` also calls `deliver_pending`, which runs SSH
    for remote workers, and the design gives no time limit for that call, so an unreachable machine can make
    `wg next` hang.
*   **Recommendation:** Add every new verb and flag to section 11. Give SSH calls from `wg next` an explicit
    `ConnectTimeout` (for example 10 s, the same as doctor) and an `Unavailable` line.

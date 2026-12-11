# Stage 7 structural review

Scope is lines 1–719 of `docs/designs/agent-host-abstraction.md`. Line numbers below refer to that file unless another file is named.

## Blocker

### The host check has an undefined path when the caller has no host

Lines 134–136, 195–202, and 294–320. The rule refuses a mismatch only when the caller has a host. The next bullet says that a plain shell can still use printed mode. Thus, the specification allows an Orca printed dispatch or claim from a plain shell even when the effort has open herdr rows. The rule also gates all checks on a machine-local marker, even though the keymap can already contain a hosted row. CUJ 3 requires refusal before a write and expects Orca's precheck to see the herdr session, while the marker description gives no way for a rejected invocation to register the session.

Specify one admission rule in section 3. Cover the effective host of printed mode, an existing hosted keymap on a machine that has no marker, and the order of marker registration and mismatch refusal. State whether the no-write guarantee includes the marker. Give CUJ 3 a starting state that explains how the herdr session became known. Apply the same rule under the existing lock when a command claims an empty effort.

## Major

### Goal 5 promises more than the mail protocol defines

Lines 141–143, 387–391, and 426–466. Goal 5 says each listed message is acted on exactly once after a crash. Section 8 explains deduplication for a coordinator reply and worker completion, then limits the guarantee to some `wg` and Linear changes. It gives no durable consumption rule for a worker reading a reply, follow-up, or page reply. If the worker process stops after `wg mail read` outputs a message, the document gives no way to tell whether the worker acted on it. CUJ 2 at lines 191–193 also says that `wg mail done` makes the node code done, while the Terms at line 49 require a separate `wg done` record.

Put the delivery, acknowledgment, and effect guarantees together in section 8. Specify who performs each transition and its retry key. Align Goal 5 and CUJ 2 with that contract. Give one restart case for a follow-up lost after reading and one for a repeated completion notice.

### A page reply can be refused and still reach the agent

Lines 212–219, 268–270, 279–282, and 449–456. CUJ 5 saves the reply before checking readiness, reports `refused` for a blocked or unknown agent, and leaves the reply for later consumption. Section 2 defines `Refused` as proof that nothing happened. The page tells the operator to answer in herdr after the message is already saved for the same agent. That can cause two replies. The readiness rule also treats `idle` and `done` as sufficient, while the supplied herdr 0.9.5 skill at lines 55–59 documents cases where those states do not establish foreground readiness.

Define page reply outcomes in one place. Give a saved but unread reply its own outcome if it can still reach the agent. Reserve a refusal and the manual fallback for a reply that the agent cannot later receive from the mailbox. State separately what proves that herdr accepted the nudge and what proves the reply was read. Use the live input check specified by the herdr adapter and document what it can establish.

### The coordinator mailbox uses two meanings of plan directory

Lines 35–37, 426–433, and 449–450. The Terms define the plan directory as the core worktree's `.wg/` folder. Section 8 calls the coordinator worktree the plan directory and puts its inbox at `<plan>/.wg/mail/in/`. These definitions can produce a second `.wg` component or cause the nudge, sender, and coordinator to use different paths. The current helper `cli/src/state/mod.rs:143–165` accepts the worktree path and appends the state directory.

Choose separate terms for the worktree root and its state folder. Put the canonical inbox, outbox, sent, worker binding, and handled-set paths in one place. Define which path is passed to each CLI command that takes `<plan-dir>`.

### The performance ceiling and the mail procedure use different units

Lines 478–486, 499–505, and 675–677. The mail procedure exports and acknowledges once per worker, while the requirement promises up to three remote commands per machine per tick. Sharing an SSH connection does not combine those commands. A machine with two workers can already require four commands before any import. The sender has one label and one binding per host, while the performance requirement also assumes multiple sessions without stating how that sender discovers and serves them.

Define batching and sender scope together. If the ceiling is per machine, specify a machine-level batch with a worker path for each record and say how all active session bindings are enumerated. Otherwise state the actual per-worker limit and what bounds the time and work of a scan.

### The SSH contract and the privacy requirement contradict the design

Lines 410–416, 474–481, and 664–670. Section 7 requires remote `wg host trust`, which the stated list of allowed SSH commands omits. The mail privacy text also says that current code puts `.wg/` in the clone-local Git exclude file. The cited helper at `cli/src/state/mod.rs:223–270` writes a repository `.gitignore`. The difference determines whether mail setup changes a tracked file and whether a sibling worktree gets the same rule.

List the permitted SSH commands in one place, including which calls may mutate remote state. Specify the actual ignore mechanism for new mail, including its scope and when it must be in place on each machine. Cite the correct code if the mechanism already exists.

### The storage boundary does not prove the rollback guarantee

Lines 652–658 and 680–703. Separating hosted rows blocks the old node-row cleanup path from reading them. It does not prove the stronger claim that old binaries cannot affect hosted work. The old lane cleanup scans worktrees by derived branch name and Linear status without a node row (`cli/src/workflow/cleanup.rs:203–225`). The old Orca autostart also checks only its own agent list (`cli/src/automation/precheck.rs:23–59`). The latter can still start a second coordinator after an outside downgrade if Orca autostart remains installed and a herdr coordinator is still open, as CUJ 3 permits.

Narrow the storage guarantee to the paths it actually protects. List what an older binary can still start or remove in shared worktrees, with a fixture that checks lane cleanup if it remains a safety claim. Include active coordinators and external automations in the rollback prerequisites or define an admission guard that still runs after the downgrade.

### The third-host example has no first-turn path

Lines 221–227, 379–387, 449–456, and 526–541. The default start puts a job in the inbox and wakes the new agent. The tmux example always refuses nudges and depends on agents checking mail at the end of a turn. A worker launched at an empty prompt can therefore wait forever before its first turn. The test host wakes a worker, so its proof misses this case.

State how an adapter without a nudge starts its first turn. For example, show how the adapter provides a startup prompt that asks the worker to read the mailbox. Use the same path in CUJ 6 and in the contract test for a host without a ready signal.

### Required risks and release checks have no single place to verify them

Lines 157–168 and 662–703. The specification includes security, rollout, and rollback details, but the feature standard also requires failure modes, scalability limits, and their mitigations to be explicit. The open questions list untested routes without saying which result would block the release. The performance bullets give claimed ceilings without a limit on retained mail or a response to a slow or growing remote backlog.

Add a top-level Risks and Mitigations section or expand Non-Functional Requirements with that heading. Link out to the existing rules and identify the remaining limits. Give a pass or fail criterion for the machine A startup, Codex startup, and remote herdr forwarding. State how mailbox growth and a slow or unreachable machine affect the sender's other work.

## Nit

### The overview describes an obsolete Orca adapter

Lines 19–26 and 115–120. Both summaries say the Orca code moves into the adapter. Section 5 at lines 342–351 and Alternative M at lines 644–650 require a thin adapter that calls functions in their existing modules. The overview also says only herdr uses the shared parts, while section 12 gives those parts to the paper adapter.

Align the two summaries with section 5 and describe the shared parts as defaults available to future hosts.

### Resources and future work appear under Non-Functional Requirements

Lines 662, 705, and 712. The two level-three headings make references and deferred features children of the requirements section. The problem statement at lines 101–104 also points to an unnamed section 3 for the skill inventory, and the proof at line 539 points to an unlinked file number in the implementation section.

Make Additional Resources and Future Improvements level-two headings. Use named Markdown links for the skill inventory and contract-test references so they remain usable when numbered sections move.

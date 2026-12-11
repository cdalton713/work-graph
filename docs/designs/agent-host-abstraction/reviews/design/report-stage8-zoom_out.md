# Stage 8 intermediate zoom-out review

Target: `docs/designs/agent-host-abstraction.md`, full file. Mode: REVIEW. Standard: Zoom Out Standard.

## Blocker

### B1. The start reservation cannot enforce Goal 3 with the host inventory this design uses

**Scope:** D2 and Goal 3 (95–102, 158–160), sections 3–4 (340–385), and section 10 (582–593).

**Problem.** The design counts a manually opened coordinator, but a new herdr session enters the registry only when a caller in that session runs `wg`. A manual coordinator can be live before that first call. Even after both hosts enroll, a fixed 20-minute timeout can expire while the first start still has an unknown outcome. This puts the same gap back into the protocol. The limit of two has a similar gap across efforts because it counts listed agents, with no requirement to count pending starts. The marker also changes D2 from the installed-host check recorded in the concepts brief (241–243) to an enrolled-host check. The document labels both versions as the same decision.

**Recommendation.** Confirm the enrollment boundary with the owner. For a marker-based design, require a session to enroll before it can coordinate and state the limit for manual starts outside that rule. Reuse the wake-state file and the state-lock helper in `cli/src/automation/machine.rs:174–198`. Make the admission decision under one machine lock using current inventory and outstanding reservations. Settle a reservation with observed start, confirmed refusal, or explicit recovery. Count pending starts toward a hard machine limit. Test a start that remains unconfirmed past the stated timeout and a race between two different efforts.

### B2. The exact Orca cost and the proposed proof disagree

**Scope:** R1 and Goal 1 (101–102, 148–153), sections 3 and 5 (340–363, 389–415), performance requirements (774–776), and file 2 (887–896).

**Problem.** The missing-marker path still evaluates caller rules, checks the loaded keymap for `run.hosted`, and applies per-effort admission. Sender filtering and open-row routing also appear in the implementation plan (977–979). Section 5 counts one trait call and an outcome conversion **per call site**, while the goal and performance requirement count one per command. An `agents --wait` invocation can run many passes, so the document must also specify whether and when it rechecks for marker creation. The dual-host allowance is incomplete. Even a one-session herdr precheck needs a session-list call plus the agent-list call in section 4. Doctor, rollback, and the sender also gain work with the marker, beyond the checks named in section 5. The golden driver sees wrapped processes and net file changes. It cannot see arbitrary reads, temporary writes, or commands that bypass `PATH`. Existing Orca lookup can go directly to the application bundle (`cli/src/automation/machine.rs`), and an isolated home directory does not observe the absence of reads. A count of calls to the marker helper does not close those gaps.

**Recommendation.** Write one cost contract for commands, call sites, and long-lived sender passes. Put the cheap gate before the shared checks where possible. Keep the existing hosted-keymap check where a missing marker cannot establish safety. Obtain approval for any remaining in-memory cost if R1 is literal. Name the permitted reads and process calls on a machine with the marker, including session enumeration. Use the golden fixtures for argv, output, and visible state. For the exact no-extra-I/O claim, add an observation method that can see the added reads and direct launches, or narrow what the test claims to prove.

## Major

### M1. The paper adapter still needs herdr-specific data and behavior outside the adapter

**Scope:** Goal 4 and CUJ 6 (161–164, 248–255), sections 2, 4, 6, and 9–12 (305–322, 373–377, 431–451, 544–639), and file 12 (974–984).

**Problem.** The table and row codec address registration and saved bindings. They do not remove the herdr-specific parts of the common path. The default worker start still specifies a herdr tab, pane readiness, and a trust-dialog retry. Scheduled names come from the herdr section. The sender plan explicitly starts a missing herdr session from `sender.rs`. Remote defaults read `herdr_machines`, while section 12 claims that tmux inherits them. The test-only host proves routing, but its script skips these dependencies. The first-prompt fix gets a tmux worker through its first turn. It gives an idle worker no way to receive a later follow-up unless someone starts another turn.

**Recommendation.** Keep the static table. Share the job and mail steps and the existing sender loop. Put session availability, launch and recovery, and machine resolution behind the adapter where shared code needs them. If only herdr uses remote support in this release, mark it as herdr-specific and remove the inheritance claim. List manual delivery for idle tmux workers as a capability limit. Have one fake host exercise the actual default start, sender, and duty paths with a binding that has no herdr fields.

### M2. Row filtering allows two senders to replace each other's page state

**Scope:** CUJ 5 (238–246), sections 10–11 (575–620), and implementation files 12 and 20 (974–984, 1043–1047).

**Problem.** Section 10 filters rows inside each sender. The page link stores one agent snapshot and one reply sender per effort and account (`server/link.ts:948–976`). The current Orca sender can publish an empty snapshot when rows disappear (`cli/src/automation/activity.rs:152–178,203–210`). After a host handover, that empty snapshot can replace the new host's list or sender ID. An observed coordinator without a worker row can produce the same overlap. The optional `agent_host` field alone does not establish who can publish.

**Recommendation.** Apply the effective host rule to effort-level publishing and reply ownership, including empty snapshots and handover. Preserve one page sender per effort and account. Fence a delayed publish from the old sender, or complete its withdrawal before the new sender publishes. Test both senders on one machine with the last Orca row removed while the herdr sender is active.

### M3. A message key does not make the recorded effects safe to repeat

**Scope:** Goal 5 (165–169), section 8 (504–537), and file 17 (1021–1022).

**Problem.** The Stage 7 change adds an `acting` flag and asks the coordinator to inspect the prior effect. It does not say what a replay must prove before doing the effect again. A crash after a Linear status update but before a note can leave the status correct and the note missing. A crash after the note and before `done` can duplicate the note. Both paths are possible in the existing move workflow (`cli/src/workflow/transition.rs:763–794,841–854`). Replaying a claim can also repeat actions beyond a local file write. The table omits a durable read record for plain worker replies and page replies, even though the nudge rule depends on knowing that they were read. Two delivery drivers, the sender and `wg next`, can both see a message before either archives it.

**Recommendation.** Keep one durable delivery contract: stable message IDs, one serialized or atomic publication step, and an explicit read receipt for each message class that drives nudges. Reuse the existing workflow guards and job lock for state changes. Record what an uncertain action must reconcile, or narrow exactly-once to operations with a stable key and a verifiable result. Keep unresolved external actions visible for recovery. Test the actual status-plus-note and concurrent-delivery cases.

### M4. Journal recovery covers row deltas and omits baselines, schedules, and old rebuilds

**Scope:** Section 3 (326–336), rollback (782–809), and files 9 and 17 (952–960, 1025–1028).

**Problem.** A prefixed node key does not preserve an unchanged hosted row across journal rotation. The current appender ( `cli/src/local/journal.rs:301–332` ) rotates at a size limit and emits a baseline containing only Orca rows and effort state. The current rebuild starts from the latest baseline and replaces the entire run object (`cli/src/local/rows.rs:279–362`). Therefore an old rebuild can also erase `run.hosted` from a readable keymap. This is an additional outside-downgrade limit. A non-Orca schedule needs a recovery rule as well as a node row.

**Recommendation.** Reuse the journal baseline and rotation model. Include hosted rows and schedules in the new baseline and encode changes with a record kind that old readers skip. Test a rebuild after rotation with an unchanged hosted row and schedule. Add old `wg run rebuild --apply` to the downgrade limits. Match file 14 to guard 2 so that a live coordinator alone can refuse a rollback.

### M5. Moving the duties into the sender couples the cadence to slow remote work

**Scope:** Sections 9–10 (559–596) and performance and risks (774–779, 819).

**Problem.** Reusing the sender avoids a new scheduler. The current sender loop takes the full duration of its pass and only sleeps for the remaining part of ten seconds (`cli/src/automation/activity.rs:392–468`). Three SSH commands with a 30-second limit can occupy one pass for substantially more than ten seconds on one responsive machine. A slow machine or long precheck can put local mail and five-minute duties behind it. A single shared SSH connection saves setup time but does not bound the pass.

**Recommendation.** Keep the sender and give local work and duties priority. Bound remote work per pass and carry unfinished batches to a later pass. State ten seconds and five minutes as targets with a delay budget based on that work. If strict isolation is required, add it only after the design states which latency has to hold. Check one slow remote machine while a local duty and a second machine have work.

### M6. The stack separates the job-first launch from the mail it needs

**Scope:** Section 6 (431–448), section 9 ship point (572–573), and the PR order and map (849–871).

**Problem.** PR 4 is supposed to start a worker job-first and test acceptance. The mailbox, `wg mail read`, and the worker protocol land in PR 5. The host instructions land in PR 8, even though the plan says herdr works on one machine before PR 7. As mapped, either PR 4 needs a temporary launch path, or its advertised behavior and tests cannot run. The map also leaves section 1's `wg tick` duty label and capability table (280, 314) in conflict with the sender-based design.

**Recommendation.** Make PR 4 cover only the adapter's transport and trust behavior. Land the job-first public path with its mailbox and acceptance tests in PR 5. Put the local host instructions in the same ship point as the local end-to-end check. Update the architecture and PR map to name the sender as the duty owner.

## Nit

### N1. The state path still has two definitions

**Scope:** Terms (38–40, 51–53) and section 8 (489–503, 525–526).

**Problem.** One entry defines the path passed to a command as the coordinator worktree. The other calls its `.wg/` folder the plan directory. Existing `state::worktree_root` rejects the second path (`cli/src/state/mod.rs:126–140`).

**Recommendation.** Use *plan directory* for the worktree root and *state folder* for `.wg/` in both entries and the nudge example.

### N2. The new Git exclude path skips a reusable check

**Scope:** Section 8 (496–500) and file 6 (928–935).

**Problem.** The existing worker settings code already finds the correct clone exclude file, locks it, and checks whether repository rules override it (`cli/src/workflow/settings.rs:55–103`). Appending an exclude alone does not establish that mail will stay out of Git.

**Recommendation.** Reuse the exclude and effective-ignore checks for worker mail paths. Test a repository that overrides the shared exclude.

## Stage comparison

The design still addresses the root dependency on Orca. The thin Orca wrapper retains the current transport behavior. The static table, separate hosted rows, and first prompt remove several Stage 5 and Stage 7 defects without requiring a plugin framework. Remote workers remain part of the approved first release. Moving duties into the sender is smaller than adding a scheduler. The remaining gaps are in the cost and admission boundaries and in shared code that still knows about one host. The current text does not establish either the exact section 5 cost or the one-adapter claim.

# Structural brainstorm review

## Blocker — A load-time pin can go stale and give two hosts ownership

**Dimension:** Long-term tech debt and maintainability.

An effort loaded in Orca and opened in herdr can still have an Orca schedule, an unanswered ask, or an unresolved worker start. A command that trusts the old pin can continue to act in Orca while its caller is in herdr. A command that replaces the pin can leave the old scheduler active and send an Orca recovery ID to herdr. A repeat load is a routine replan step, so it needs a rule that prevents accidental rebinding. Join also saves a local keymap and runs preflight and next without calling load. The shared keymap excludes run rows. A local pin alone cannot enforce one host across multiple joined checkouts if the rule applies to the whole Linear project.

**Evidence:** `feature_concept.md:48–50,62–64`; `cli/src/workflow/load.rs:225–255,320–333`; `cli/src/automation/manage.rs:84–100,214–230`; `cli/src/jobs/launch.rs:229–255`; `cli/src/page/collaboration.rs:122–132,673–719`; `skills/work-graph/references/recovery.md:35–49,84–92`.

**Requirement:** Make the pin a binding. Define whether it belongs to the project or to one local coordinator state. If it belongs to the project, enforce that at join through shared state or refuse cross-host collaborators. Treat absent pins in existing Orca efforts as Orca. Define initial binding for fresh load, adopt, and join, and keep dry runs read-only. Reject a known terminal mismatch before any write or host action. Keep repeat load from changing the binding. If switching ships, make it a separate operation that proves the prior run is settled, disables its schedules and sender enrollment, and retains its receipts as history. Include unknown liveness and unresolved starts in the refusal cases. The one-host decision can stand.

## Major — A herdr pin needs to identify the target session as well as the host type

**Dimension:** Long-term tech debt and maintainability.

A background sender or schedule can know the effort uses herdr and still reach the wrong server. The CLI can default to a different named session outside the original pane. Pane and agent IDs are scoped to one server. A stored ID can therefore identify a different pane on another server. Remote jobs also need an explicit destination for their completion even when nobody is attached to the remote machine.

**Evidence:** `feature_concept.md:54–69`; [Herdr socket paths](https://herdr.dev/tui/docs/socket-api/#socket-paths); [Herdr settings and automation](https://herdr.dev/tui/docs/connecting-machines/#settings-and-automation).

**Requirement:** Put session and machine routing in the herdr binding and worker references. Give headless jobs an explicit session target. Define what happens if that target or its current occupant cannot be verified. Require an unavailable result before sending input or changing worktrees. Keep the host-specific routing data in the adapter.

## Major — Orca call parity can regress through the shared sender and adapter

**Dimension:** Long-term tech debt and maintainability.

Any host resolver and adapter add new in-process code. Zero new external calls is achievable, but the concept gives no rule that preserves the existing call count. The Orca plugin runs one sender that takes one agent snapshot per scan across all plan directories. Per-effort setup that lists agents again or probes host availability adds calls to each scan. Using one subprocess wrapper for every Orca operation can also change existing behavior. For example, the automation wrapper uses a 30-second timeout and app-bundle fallback, while worker launch uses its own parser to recover an Orca request ID and has no matching timeout.

**Evidence:** `feature_concept.md:44–46,54–60`; `orca-plugin/src/worker.ts:1–9`; `cli/src/automation/activity.rs:152–175`; `cli/src/automation/machine.rs:27–38,101–126`; `cli/src/jobs/worktree.rs:141–150`; `cli/src/jobs/launch.rs:229–268`; `cli/src/workflow/cleanup.rs:22–35`.

**Requirement:** Define the allowed in-process change as local host selection and a direct call to the existing Orca implementation. Reuse loaded state and keep the Orca sender's snapshot shared across its efforts. Filter herdr efforts out of that sender without starting any herdr service from it. Preserve existing Orca command arguments, call order, timeouts, error behavior, and serialized rows. Use the existing fake CLI logs to compare call traces before and after the extraction. Cover dispatch and replay, the sender scanning multiple plans, a terminal reply, schedule precheck, and cleanup. Include legacy keymaps and a mixed plan root. Require zero extra subprocesses, network requests, state writes during normal runs, or fallback service activity for Orca. Existing trace seams are in `tests/cli-parity/jobs.py:192–220` and `tests/cli-parity/automation.py:95–108`.

## Major — File mail and pane input need independent recovery rules

**Dimension:** Long-term tech debt and maintainability.

A complete mail file can survive a crash and still leave the coordinator asleep if the process dies before it sends the wake. A lost prompt response can also leave the sender unable to tell whether a worker started or received a reply. The current Orca job already represents this uncertainty with a saved step and request ID. Herdr's socket request ID correlates a response and its pane input can confirm queue admission before execution. Prompt delivery and completion require distinct evidence. Remote workers add a second failure boundary because their files are on another machine.

**Evidence:** `feature_concept.md:34–36,54–60,66–69`; `cli/src/jobs/launch.rs:229–268,273–293`; `skills/work-graph/references/recovery.md:15–23,88–94`; [Herdr socket commands](https://herdr.dev/tui/docs/socket-api/).

**Requirement:** Specify one durable herdr job and mail protocol before committing to full parity. Give each dispatch and message a stable ID. Store mail before attempting wake and make the coordinator able to find and acknowledge unread mail after a missed wake or restart. Pick one remote transport with durable sender retry and coordinator deduplication. Define worker start and reply outcomes for refusal, confirmation, and uncertainty. Treat an uncertain prompt or unreachable worker as unresolved until reconciliation proves its state. Keep this protocol on the herdr path.

## Major — The workspace interface needs a cleanup contract for flat worktrees

**Dimension:** Long-term tech debt and maintainability.

Dispatch checks the Orca layout against the lane and child parents. Cleanup later uses child IDs to retain a lane with remaining child worktrees. If a flat adapter represents an unsupported parent relationship as an empty list, cleanup can remove a lane with an existing child. Cleanup can also record a child's worktree as gone after an empty result from the wrong server. These operations need the same meaning of a complete inventory and an owned workspace.

**Evidence:** `feature_concept.md:26–29,54–64`; `cli/src/jobs/worktree.rs:243–295`; `cli/src/workflow/cleanup.rs:116–121,155–225`.

**Requirement:** Specify which relationships come from the effort's branch and node records and which come from host layout. Preserve Orca's native nesting checks. Define how herdr proves ownership and lane membership before cleanup, including adopted branches and remote worktrees. Distinguish an authoritative absence from an incomplete inventory or an unavailable server before saving a removal record.

## Nit — Name the existing launchd ownership boundary

**Dimension:** Long-term tech debt and maintainability.

The concept proposes launchd for two herdr services. The repository already has a launchd installer for `wg tick`, with a label, GUI domain, PATH, and log paths. Without a defined ownership boundary, these services can accumulate separate installers with different upgrade and removal behavior.

**Evidence:** `feature_concept.md:54–60`; `cli/src/automation/scheduled.rs:113–126,150–205`.

**Requirement:** Identify which launchd installation mechanics can be shared. Give each new service a distinct identity and document its scope, log, and removal behavior.

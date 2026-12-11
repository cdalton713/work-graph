# Codebase Details Brainstormer

## Blocker — A later load can leave live workers and schedules on the old host

The pin can go stale. Load an effort in Orca, install autostart, start a worker, then open the same coordinator checkout in Herdr. If the next command follows the pin without checking the caller, it still addresses Orca from Herdr. If a later load replaces the pin, the keymap still contains Orca dispatch IDs, replay IDs, worktree IDs, and automation IDs. A retry, cleanup, or uninstall can then address the wrong backend. The Orca schedule can also remain installed and try to start a coordinator while Herdr is active. This is a defect in the proposed binding lifecycle. The one-host rule can prevent it.

**Evidence.** `feature_concept.md:48,62-63`. `cli/src/workflow/load.rs:233-254` reuses the existing keymap. `cli/src/jobs/launch.rs:229-256,272-284` replays and stores host receipts. `cli/src/workflow/cleanup.rs:103-116` uses saved worktree state to decide whether to list worktrees. `cli/src/automation/manage.rs:84-98,253-265` uses the saved schedule IDs for uninstall.

**Recommendation.** Compare the caller to the saved binding before any host action or associated mutation. Report both hosts and the next safe command. A dry run must leave the binding alone. Make a repeated load preserve the binding. If a move is in scope, use an explicit transition under the effort lock. Settle or recover pending dispatches and mail, disable and verify old schedules, and reconcile worktrees before the new binding takes effect. If a move is out of scope, reject it with recovery instructions. Include a test for an Orca load followed by a Herdr invocation with both pending launch state and installed schedules.

## Major — The host name alone cannot route headless jobs or establish a remote worker's identity

A headless Herdr sender or scheduler can connect to the default server while the coordinator uses a named server. Both can have a pane named `w1:p1`. Remote workers also need a coordinator route that survives a disconnect. A local `.wg/` mailbox gives the worker a path on its own machine, while the coordinator waits on a different machine. A socket connection proves that an endpoint answered. A reply must also reach the right dispatch on that endpoint. There is a separate bootstrap gap because `wg join` materializes an effort before it runs preflight and next, without calling `wg load`. Existing checkouts likewise have no host pin.

**Evidence.** `feature_concept.md:62-70`; `cli/src/page/collaboration.rs:122-139,668-704`; `cli/src/providers/collaboration.rs:52-89`; `cli/src/automation/manage.rs:19-35`. [Herdr socket path selection and pane IDs](https://herdr.dev/tui/docs/socket-api/#socket-paths).

**Recommendation.** Define where the local binding is stored, which stable runtime endpoint it identifies, how a new join gets it, and how unpinned Orca rows keep their existing behavior. State whether the one-host rule applies to the shared project or to its local execution. The shared keymap currently omits all run rows, so a project-wide rule needs explicit enforcement. Specify one remote mailbox transport with a stable worker and coordinator route, receipt and retry semantics, and a diagnostic that names the machine, runtime, and failed stage. Never infer an endpoint from whichever server happens to answer.

## Major — The proposed Orca path adds selection code and leaves the call budget untested

A single interface with automatic selection adds an in-process decision. It can preserve the current external calls and side effects if it selects the adapter from data already in memory and then enters the current native code. The concept leaves that distinction open. Dispatch, cleanup, and automation calls currently have different binary lookup, time limits, and error handling. A wrapper that gives them all the same defaults can change whether a launch is treated as refused or uncertain. Also, `wg agents` lists Orca agents once before it loops over efforts. A naïve implementation that selects and queries a host per effort adds an Orca call per effort. The sender and the proposed LaunchAgent would also contend for the existing machine-wide lock if both use it unchanged.

**Evidence.** `feature_concept.md:44-46,54-63`; `cli/src/automation/machine.rs:27-38,101-117`; `cli/src/jobs/worktree.rs:141-150`; `cli/src/jobs/launch.rs:229-270`; `cli/src/workflow/cleanup.rs:22-35`; `cli/src/automation/activity.rs:152-175,408-425`; `cli/src/automation/sender.rs:307-341`.

**Recommendation.** Define the allowed in-process selection explicitly. Require zero additional processes, host calls, I/O, and fill-in work on the Orca path. Reuse the existing keymap read and write if a binding needs persistence. Preserve call-specific time limits, JSON, error classification, and replay IDs. Use the existing fake executable to compare command traces before and after the change. Cover dispatch and retry, dry-run and applied load, cleanup, wake and health, and a sender scan of several efforts plus the existing reply safety checks. Keep one Orca snapshot per scan and test that the Herdr sender can run alongside the Orca sender without taking its lock or publishing rows for its efforts.

## Major — A mailbox write, a wake, and a handled message need separate evidence

The proposed file mailbox and pane prompt have no stated delivery model. A process can commit a file and die before waking the coordinator. A prompt can time out after input was accepted. Repeating the prompt could submit twice. A coordinator can also die after applying a reply or `worker_done` and before acknowledging it. A single “sent” flag or agent status cannot tell the operator which step happened. Herdr event history can be lost when a listener disconnects or falls behind.

**Evidence.** `feature_concept.md:54-60`; `cli/src/jobs/launch.rs:229-269,284-293` and `cli/src/automation/sender.rs:197-239` distinguish uncertain calls, confirmed refusals, and saved receipts. `skills/work-graph/references/recovery.md:17-23,89-91` handles uncertainty before retry. [Herdr input queue semantics](https://herdr.dev/tui/docs/socket-api/#raw-methods), [Herdr event recovery](https://herdr.dev/tui/docs/socket-api/#event-subscriptions).

**Recommendation.** Give each Herdr operation a durable ID. Record its timestamp and current phase for dispatch, mail commit, wake attempt, and acknowledgment. A coordinator restart must reconcile committed mail and apply each message at most once. Represent an ambiguous launch or wake as unconfirmed and show how to inspect the target before retry. Test a crash after a mailbox write, a timeout after input queues, a repeat of `worker_done`, and an event stream loss. Use the existing local journal and diagnostics where practical. Keep records of IDs and outcomes without logging prompt text, replies, or credentials.

## Major — Herdr needs a way to show why page replies and scheduled starts stop

The Orca page sender checks that the target is idle in the effort, screens out visible choice menus for terminal agents, and rechecks identity before sending. Herdr can reject a prompt to an agent it recognizes as blocked, but that result by itself does not establish the expected pane occupant or explain an agent detector's decision. The current page sender also backs off from repeated errors and reports recovery. Without equivalent evidence, a stalled LaunchAgent, a wrong endpoint, a blocked prompt, and an empty mailbox can all look like an idle effort.

**Evidence.** `cli/src/automation/sender.rs:65-123,150-169,369-385`; `cli/src/automation/precheck.rs:19-73,110-163`; `orca-plugin/src/worker.ts:25-42`. [Herdr prompt behavior](https://herdr.dev/tui/docs/socket-api/#raw-methods), [Herdr detector explanation](https://herdr.dev/tui/docs/socket-api/#response-shapes).

**Recommendation.** Define concrete conditions for Herdr to accept page input. Check the expected dispatch, current agent identity, and prompt readiness. Refuse when the adapter cannot establish them. Expose the sender heartbeat, schedule's last tick and skip reason, oldest pending mail age, and the last refused or unconfirmed operation in Herdr diagnostics. Distinguish “no work” from “cannot read runtime,” and link detector uncertainty to the supported Herdr diagnostic. Keep these diagnostics out of the Orca polling path.

## Nit — The remote parity baseline lacks a reference workflow

The native launch code pins worker starts to the local environment. Recovery lists remote workers, but that does not specify how native `wg` places or starts them. The owner decision to ship remote Herdr workers is clear. The acceptance criteria need to say which remote operations to exercise.

**Evidence.** `feature_concept.md:41-43,68-70`; `cli/src/jobs/launch.rs:168-181`; `skills/work-graph/references/jobs.md:8`; `skills/work-graph/references/recovery.md:17-23`.

**Recommendation.** Document whether the Orca baseline uses a direct Orca command for remote launch. Specify one end-to-end Herdr run across two machines. Include host placement, ask and reply, completion, a disconnect with an uncertain send, and recovery without a second launch.

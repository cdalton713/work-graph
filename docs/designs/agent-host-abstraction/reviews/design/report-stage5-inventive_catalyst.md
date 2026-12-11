# Stage 5 review — Inventive Catalyst Reviewer

## Blocker — The Orca path does more work than main

**Scope:** Goals 1 and 3 (56–66), CUJs 1 and 3 (100–128), §§3–5 (220–262), §11 (387–395), Alternatives C and I (438–443, 483–489), and the parity gate (578–589, 733–734).

**Problem.** The parity promise conflicts with the specified behavior. On an Orca-only machine the new path still reads herdr environment variables, scans the open rows, and probes for a herdr executable. The installed Orca precheck on main is `wg wake <path>` or `wg health <path> --due`, with Orca in the environment. Putting `--host orca` into the precheck changes the contents of the Orca automation call. On a machine with both executables, D2 adds a registry read and herdr processes to the Orca precheck. Doctor also starts `herdr --version` when the executable exists, despite §5 saying the precheck is the only lookup. The proposed recorder observes Orca argv and stdin. It can pass while every extra herdr or file operation occurs. The expected JSON fields also omit the stdout and stderr that Goal 1 promises to preserve.

**Recommendation.** Settle the parity requirement before implementation. If D2 remains the owner’s decision, specify two acceptance cases. Keep the native Orca argv, precheck strings, output, writes, and process count on the Orca-only path. Name the new in-memory selection work and list the exact allowed probes and reads on an opted-in dual-host path. Use the existing Orca job arguments as the legacy default. Gate the dual-host work at the entry point. If literal zero new operations is mandatory, keep the legacy Orca entry points and put the separation on the herdr side. For this version require a separate machine or an explicit handover that ends Orca coordination before herdr is enabled. These are different product requirements. Test both environments, pin the baseline commit, and capture all subprocesses, output and state writes. Check access to herdr state paths as well as calls to the fake Orca binary.

**Trade-off.** An opt-in check still has a selection cost. Machine separation or an explicit handover limits same-machine use. Broader tracing adds test maintenance. Main evidence: `cli/src/automation/manage.rs:19–35,154,369`, `cli/src/automation/precheck.rs:22–45`, and `cli/src/diagnostics/mod.rs:269–283`.

## Blocker — The liveness check can authorize a second coordinator

**Scope:** Goal 3 (64–66), CUJ 3 (121–128), §3 (214–232), §4 (235–246), and §10 (367–378).

**Problem.** The session list is populated only when a herdr caller runs `wg`. An active coordinator in a new session can be absent just before its first `wg next`. An incomplete or failed lookup also gives no evidence that the coordinator is absent. Even with complete lists, two prechecks can each see no coordinator before either launch completes. A precheck that exits before the Orca automation actually starts the agent cannot close that gap by locking the reads. The same gap exists for the first herdr worker if the row gets its host only with the receipt. A crash before the receipt leaves an open row that the reader interprets as Orca.

**Recommendation.** Specify which events require admission and which inputs prove absence. Under dual-host operation, serialize schedule admission with a per-effort starting reservation that the launching side writes before it approves or starts the launch. Keep it until a receipt, verified refusal, or explicit recovery settles the attempt. Make both schedules honor it. Refuse an automatic start when an enrolled host cannot be read. For a herdr worker, record the host, stable id, and session before the first recoverable host operation, under the existing job lock. If the intended guarantee also includes manually opened coordinators, define enrollment before they can coordinate. A machine-wide limit of two needs the same admission rule across efforts if it is a hard limit.

**Trade-off.** Reservations add state on dual-host machines and need recovery for a crash after reservation. An unreadable host delays startup. There is no all-host exclusion guarantee from polling alone.

## Major — The third-host example still needs changes outside its adapter

**Scope:** Goal 4 (67–69), CUJ 6 (147–153), capability table (184–209), §§8, 10–12 (314–411), and implementation items 3, 12–14 and 16 (591–598, 657–677, 692–700).

**Problem.** The proposed central enum, caller detection, row decoding, `--host` parsing, sender filter, tick duties, doctor branches, and skill redirect all name Orca or herdr. The paper adapter already needs a detection rule in addition to its match arm. It cannot reuse the herdr sender unchanged, because the sender is installed with `--host herdr`, filters for that value, and uses herdr’s named-session binding. The paper tmux adapter reports every state as `unknown`, while the shared nudge requires a herdr `agent get` with `idle` or `done`. With those rules, tmux cannot wake a worker for a follow-up. A fake test that accepts the adapter alone would miss this.

**Recommendation.** Keep the static dispatch. In its one registration entry supply the adapter’s name, caller match, binding codec, and reference path. Give the adapter the ability to reuse host-neutral mailbox and scheduler helpers. Put identity checks, input readiness and wake behavior in adapter methods. Let the sender route from saved host and binding, and let the adapter choose if it can nudge safely. Demonstrate the seam with a test-only third adapter that registers, restarts from a saved row, routes a sender and tick, and wakes a worker without edits to those commands. For tmux, define a trusted ready signal or document manual mail checks as an explicit limitation of that adapter.

**Trade-off.** This adds an internal registration and binding contract plus tests across restart. A tmux ready signal needs its own implementation. Manual mail checks preserve safe input at the cost of automatic wake.

## Major — Worker identity cannot settle an uncertain first prompt

**Scope:** Goal 2 (60–63), §6 worker start (274–284), §8 (314–347), and the lost-reply test (695–700).

**Problem.** `agent get <dispatch-id>` can establish that a named agent exists. It cannot establish that a particular prompt ran. A blocked startup also leaves the name available, according to the supplied herdr 0.9.5 skill. After a prompt timeout, a worker can therefore be present but have no job. Repeating a path to a spec can start the task a second time because it directs the agent to perform the work. The design promises both recovery without a duplicate start and progress after a lost prompt, but uses the same evidence for both.

**Recommendation.** Track agent creation and job acceptance separately. Before starting the agent, put a stable job record in its mailbox. Use the same content-free wake as for later mail. Require a durable acceptance keyed by job id when the worker reads the record. Base prompt recovery on that acceptance. A worker that already accepted the id can report its status when nudged again. Exercise a lost start reply, blocked startup, and a prompt lost both before and after acceptance as separate test cases.

**Trade-off.** Initial dispatch gets a mailbox write and an acceptance step. Recovery can take an extra tick. Agent existence is still useful for reconciling the start. [Herdr socket API](https://herdr.dev/tui/docs/socket-api/)

## Major — Mail deduplication covers a file, while Goal 5 promises each action once

**Scope:** Goal 5 (70–72), CUJ 5 (138–145), §8 (322–343), §9 (357–363), and herdr crash tests (698–700).

**Problem.** If `wg move` or `wg done` applies its effect and crashes before writing `handled.json`, the message appears again. Marking it first would lose the action if the process crashes before the effect. A second completion with a changed summary also bypasses the proposed duplicate rule. Separately, the nudge retry depends on an unchanged `completion_seq`. A worker can complete an unrelated turn or finish the nudge turn without reading the inbox. Its unread mail then has no defined route to another nudge.

**Recommendation.** Specify durable delivery with replay-safe handling. Key local replies by the inbound id and completion by the job id. For external side effects, record the intent and reconcile the result before replay, or state where exactly-once behavior is unavailable. Count an explicit mailbox read or job acceptance as acknowledgement. For unread messages, retry after a bounded delay when the agent is ready, regardless of unrelated turns. Add a test for a crash after the effect and before acknowledgement, and one for a turn completion without a mail read.

**Trade-off.** Reconciliation takes reads and keeps some messages pending longer. Retrying unread mail can consume a short extra turn. Stable action ids keep that cost separate from duplicate effects.

## Major — A remote worker lacks a local start contract

**Scope:** Goal 2 (60–63), CUJ 4 (130–136), §§6–9 (274–305, 337–363), and remote verification (736–738).

**Problem.** Only the new-tab command sets `WG_PLAN_DIR` and `WG_DISPATCH`. The first worker instead uses the existing root pane. On machine B, the design does not put the spec or a worker binding on B, or say how an A-side plan directory can identify a B-side outbox without access to A. The Claude trust step edits the invoking user's local config by default. A remote `agent start` needs trust in the remote agent's config, or it can stop at the trust dialog. The transport budget also claims one SSH round trip while export, ack, and optional import are specified as separate SSH commands.

**Recommendation.** Define a start step that stages the spec and job binding on the execution machine and prepares that machine’s exact worktree trust before starting the agent. Have worker mail resolve the local worktree and a stable effort/job id from the binding. Use the same binding for root and new panes. Test with different paths on the two machines and with a fresh untrusted worktree on B. Correct the SSH budget to match the protocol or keep export and durable-save acknowledgement on a single connection.

**Trade-off.** Staging adds a remote operation and a recovery point before worker start. A persistent SSH connection saves handshakes but needs reconnect and timeout handling. [Herdr machine connections](https://herdr.dev/tui/docs/connecting-machines/)

## Major — The dispatch prefix does not make older binaries fail safely

**Scope:** Rollback guards 1–3 (523–543).

**Problem.** The fallback guard assumes all older host operations pass the `wgh_` dispatch id to Orca. Main cleanup can resolve an Orca worktree by the row’s path and remove it, or stamp the row `gone` if the worktree is absent from Orca’s list. Lane cleanup can match by branch. These paths never use the prefixed id. The managed rollback refusal also looks only at `tick_roots`, although the design allows a herdr dispatch without installing a schedule or sender.

**Recommendation.** Treat pre-support binaries as incompatible while any herdr state remains that they could interpret as Orca. Track the herdr plan on first use so the managed rollback can find unscheduled efforts. Test older cleanup against a herdr row whose path or branch appears in Orca’s inventory. If old binaries must fail safely even outside managed rollback, put non-Orca host state behind a storage boundary an older binary cannot interpret as an Orca run. Otherwise state the limit and require a handover before downgrade.

**Trade-off.** A storage boundary adds data and migration work on the new hosts. A managed guard can block known unsafe rollbacks with less implementation work, but it cannot govern a binary invoked directly. Main evidence: `cli/src/workflow/cleanup.rs:155–225`.

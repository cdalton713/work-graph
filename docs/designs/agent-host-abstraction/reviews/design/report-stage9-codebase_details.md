# Stage 9 codebase details review

The implementation plan cannot yet produce a buildable stack with the specified behavior. This review covers lines 884–1121 of `docs/designs/agent-host-abstraction.md` against checkout `70757bd` and Herdr 0.9.5. The checks were read-only. Build commands and end-to-end cases were checked against the repository and CLI help. They were not run.

## Blocker — The PR file map omits required Rust module and command changes (lines 907–914, 941–960, 1017–1027, 1042–1048)

The new trait cannot compile as described. `cli/src/lib.rs:74–90` declares the library modules. It is absent from the plan. A standalone integration test such as `cli/tests/host_contract.rs` links the library built without its unit-test cfg, so it cannot see a `#[cfg(test)]` host registered inside it. Also, `automation::sender` and `jobs::worktree` are private modules, and visibility changes in their function definitions alone do not expose them to a sibling adapter. PR 7 does not list `cli/src/jobs/mod.rs:24–34,115–121`, which parses and routes `dispatch --machine`. PR 6 omits `cli/src/automation/mod.rs:179–228`, which routes health and wake and would need to pass the new binding and clear flag.

Add the exact module declarations or re-exports and entry point changes to the PR that first needs them. Run the in-memory host matrix as library unit tests with test-only registration, or specify an explicit integration-test feature and its Cargo/CI invocation. Keep process-level integration tests for the shipped adapters. Assign each contract case to the PR that adds the behavior so PR 4 does not depend on PR 5 and PR 6 implementations.

## Blocker — The Orca golden gate cannot enforce the required baseline (lines 886–889, 907, 918–939, 1105–1113)

The plan allows only test data and a Python driver in PR 1. Neither `.github/workflows/rust-ci.yml` nor `.github/workflows/cli-parity.yml` runs that driver or runs it under `strace`. A file snapshot cannot see reads, a full-path invocation can bypass a PATH wrapper, and counting calls to the marker helper cannot prove there are no other reads. The existing `tests/cli-parity/jobs.py:194` and `automation.py:103` process limits are shorter than the 30-second helper timeout case. The planned `wg worker stop` baseline has no current `wg` command to record. The command is `orca orchestration worker-stop` in `skills/work-graph/references/recovery.md:23`. The existing plan fixture holds a plan, keymap, and journal. Its Orca responses come from scenario-specific stubs such as `jobs.py:66–99`. Mixing these inputs does not give a runnable case without a command and service setup for each trace.

Pin the baseline commit in the plan. List the exact fixture names and the workflow file and CI step that run the candidate binary and Linux syscall comparison. Specify stable normalization for temp paths, clocks, generated IDs, and stdin hashes. Give the real timeout case an outer timeout longer than 30 seconds. Replace the worker-stop golden case with a valid existing native path. Exercise the direct Orca recovery operation separately if the project needs that coverage.

## Blocker — The hosted-row conversion leaves core workflow readers on Orca storage (lines 908–913, 986–1015, 1017–1027)

The new storage boundary splits current behavior across more files than the plan permits. `cli/src/jobs/worktree.rs:98–126` reads the current row and the lower task's branch inside `names()`. Keeping that function unchanged without specifying a host-specific view makes a second herdr task fail with “has no branch” or use the wrong saved parent. `cli/src/workflow/transition.rs:145,260–313,367,437,469` reads `run.nodes` for PR and milestone guards. `cli/src/automation/actions.rs` and `cli/src/workflow/levels.rs` read it to decide what work is running or complete. `cli/src/jobs/lifecycle.rs:305–350` reads it to finish a job. The plan names `record`, `receipt`, and `started`, but omits `done` and the other consumers. `cli/src/jobs/mod.rs:107` also refreshes shared workflow state before the launch-level admission check can run. Cleanup and move have their own entry points and state changes before the worktree removal.

List the exact consumers by PR. Define a host-specific row view for existing decision functions and a host-routed write path for lifecycle changes. Put admission before shared refresh, claim and status writes, and cleanup side effects at their actual entry points. Specify which locks protect each check and first write. Test two tasks in the same lane, a follow-up and finish across restart, and a refused shared command with no refresh writes.

## Blocker — The hosted journal instructions conflict with the old reader and with rotation recovery (lines 909, 995–1003, 1070–1074)

The file instructions say to use `@hosted:<host>:<node>`. Section 3 also requires a separate `kind: hosted` and schedule records and baselines. The existing reader skips unknown kinds, but it treats any `kind: run` key other than `@effort` as a node in `cli/src/local/rows.rs:287–319`. A key prefix alone does not provide the format boundary. Rotation in `cli/src/local/journal.rs:301–327` can occur on any append, including status and claim changes. Its baseline only copies the Orca effort and nodes. A hosted delta writer that emits baselines only on hosted mutations loses unchanged hosted rows and schedules if the journal next rotates during an Orca or workflow write.

Give the exact JSON for hosted node changes, schedule changes, deletion, and the baseline. Define a single rotation procedure that emits the hosted baseline beside the current baseline on every rotation when hosted state exists, including workflow-only appends. State baseline and delta replay order and how data is redacted. Test that an old reader skips the new kind and that two rotations with unchanged hosted data still permit rebuild.

## Blocker — The current page sender check does not reject a late publisher (lines 911–914, 1020–1022, 1092–1096)

The handover in section 10 relies on a server check that does not exist. `server/link.ts:948–968` accepts each agents frame and replaces the account's snapshot and sender. The sender ID matches queued replies to a sender. It does not authorize a publish. Also, `cli/src/automation/sender.rs:44–50,354–363` derives the sender ID from machine name and plan path. Reusing it gives both host senders on the same machine the same ID. An in-flight old-host frame can overwrite the new snapshot and take a queued reply.

Specify how the server checks the current publishing host and rejects a stale frame after handover. Define host-specific sender identity and what happens to pending replies addressed to the old sender. Include `server/link.ts`, `server/link.test.ts`, and any state files this changes in the same PR that permits both senders. Test an old-host frame deliberately delivered last and a reply queued during the handover.

## Blocker — Remote dispatch uses local Git paths, and the allowed SSH verbs cannot perform the missing work (lines 895–900, 913, 965–978, 995–1003, 1042–1047)

The plan creates the worktree on machine B but does not specify how it passes the existing branch and repository checks, stax setup, Git metadata reads, and worker settings writes. `cli/src/jobs/worktree.rs:204–220,300–327` canonicalizes and checks the worker path, compares its Git common directory to the coordinator clone, and runs stax in that path. `cli/src/jobs/launch.rs:135–157,575–631` also uses the path and generates spec references on the coordinator machine. The two clones may have different paths and refs. The SSH commands in section 9 cover mail, trust, and hostname. They do not check Git state or set up a remote clone and worker. The listed `wg mail ack <ids>` also provides no worker paths, though the acknowledged outboxes are in separate worktrees.

Specify the remote-side operation that resolves the target clone, validates repo identity and branch/base, performs required setup and stax operations, stages settings and the spec with remote paths, and returns a durable receipt. Update the allowed transport and PR allowlist to match. Include the worktree identifier with each ack or define a durable remote index. Test different clone paths, a missing base ref, and retries after the remote setup succeeds but its reply is lost.

## Major — The Herdr transport needs per-command parsing and executable start recovery (lines 910, 962–978, 1056–1070)

A common `.result` parser does not cover the 0.9.5 commands in sections 6 and 10. `herdr session list --json` returns a top-level `sessions` array. The spike's `agent get` returns `.result.agent.agent_status`, while its `agent read` returns a text tail. The worktree-create CLI takes `--cwd` or `--workspace` and has no `--setup` option. Current Orca prepares child worktrees with setup enabled (`cli/src/jobs/worktree.rs:286–295`). The installed `agent start` requires an existing shell prompt and reserves the name when startup blocks. Reapplying trust alone leaves the blocked process in the pane, so a second start cannot use that pane as an available shell.

List the exact argv and success and error fields per command, with versioned captures for the fake. Choose the shell-readiness probe, the child setup rule, and the point at which an initial prompt still in progress counts as an unconfirmed start. For a trust retry, say how to stop the verified blocked occupant, confirm the shell is ready, and reuse the tab and name without starting a second agent. Supply the resulting local Herdr test cases before adding remote support. [Herdr CLI reference](https://herdr.dev/tui/docs/cli-reference/)

## Major — The worker prompt cannot locate its spec and cannot match the proposed usage marker (lines 911, 974–975, 989–993, 1050–1054, 1085–1090)

The first user prompt is the fixed line “wg: new job. Run wg mail read.” The literal usage marker is put in the staged spec. `cli/src/usage/mod.rs:69–80` checks the transcript's first user message. A marker in the spec file cannot pass that test. The mail envelope in section 8 also does not identify the staged spec, and the current spec template directs the worker to ask via Orca when ownership changes. Merely prefixing a second protocol leaves both commands in the worker's instructions.

Define a versioned job payload with the worker-local spec path and the exact text and output of the first `wg mail read`. Either put the marker in the first prompt or identify another bounded usage input and specify how it takes precedence. Add the exact native spec generation and worker template changes, with a fresh worker test that reads the right spec, asks through the selected host, and appears as a worker in `wg usage`.

## Major — Mail replay has no command-to-message binding (lines 911, 971–978, 1042–1048, 1064–1075)

The plan asks `wg done`, `wg move`, and `wg claim` to journal a message as `acting` and later `done`. Existing parsers accept a dispatch and node for `done`, a job and node for `claim`, and a node and status for `move`. They do not receive a mail message ID. One node can have several messages, including multiple follow-up jobs. `cli/src/workflow/transition.rs:775–809` has multiple effects after the status mutation. `cli/src/jobs/lifecycle.rs:116–123` writes a comment without a replay ID.

Specify how each command selects and validates one inbox message ID and which command paths can still run without one. Define the claimed effect, its replay predicate, the comment ID lookup, and the lock boundary for each command. Assign the workflow parser, transition, lifecycle, and mail changes to the same PR. Resume the tests through normal command entry points with more than one message for the node.

## Major — Health and wake state have no compatible schema or end-to-end route (lines 909, 912, 1017–1033, 1073–1075)

`cli/src/automation/precheck.rs:75–90` reads each canonical plan path in `wake.json` as an array of timestamps and writes the array after a start decision. A `starting` object at the same key breaks that reader. The plan does not say where reservations live or how to tell an Orca-triggered launch refusal from a start that has yet to appear. Health also has a separate reporting path. `precheck.rs:120–170` reads `run.effort` and writes `health_started` through `machine::save_fields`, and `automation/production.rs::Effort::report` records the result used by future checks. The file map covers schedule records and prechecks but omits the health report path and its storage.

Specify a reservation schema that preserves the old timestamp reader and how each host can settle a refusal or keep a reservation outstanding. Define the row for health configuration, last start and report, and its readers, including doctor and the page if their current behavior must persist. Verify that a herdr status check reports successfully, stays due on the configured cadence, and does not reserve a coordinator slot.

## Major — The page contract cannot be regenerated or pass with the listed files (lines 914, 1092–1096)

`wg contract --write` generates the checked JSON from `cli/src/local/contract.rs:210–215`. The file map omits that source, and `src/lib/link.test.ts:101–109` compares the link contract exactly. The reply checks in `src/lib/reply.ts:44–46` and `server/link.ts:791–805` require `state === "done"`. Native Herdr `idle` would never reach the planned reply handler. Herdr pane IDs also contain colons, which the current client ID check rejects except for the existing Orca prefix.

Assign the wire schema and test files to the PR that first publishes Herdr rows. Specify a stable, session-and-machine-scoped page ID and a readiness representation accepted by both ends. Keep Orca reply behavior and exercise a real browser-to-sender idle Herdr reply plus an identity-change refusal.

## Major — New CLI help breaks the existing parity suite (lines 911–913, 1017, 1042–1054, 1079–1083, 1107–1113)

`cli/src/main.rs:3,187–204` reads root help from `cli/src/integration/help/root.txt`, which is not listed. The parity harness in `tests/cli-parity/suite.py:125–151` requires native and Python root verbs to match the cases, with an explicit exception for native `update`, and snapshots help flags. The current plan introduces native-only verbs and flags while leaving the harness and its expected results outside the write scope.

Specify which flags are public on an Orca-only machine and which help output remains in the golden contract. Add the root help source and exact parity files to the PRs that change the interface. Keep a strict harness check for the native-only verbs and flags and a separate check for common commands.

## Major — PR 8 has no exact write boundary for the required skill changes (lines 911–914, 1085–1090)

Item 19 modifies four unnamed-directory reference paths and leaves the modification for `skills/work-graph/SKILL.md` implicit. PR 8 says “the remaining references.” The design names `review-and-merge.md`, `ordering.md`, `health.md`, and `collab.md` too. The most important missing entry is `skills/work-graph/references/coordinator.md:3,11,40,82–87`. It instructs a Herdr coordinator to load Orca skills, use Orca mail for wake and takeover, and start its loop with Orca commands. The unchanged health prompt directly calls the current Orca-specific health reference via `wg explain health-check`.

List every existing and proposed reference by exact repository-relative path and edit type. Make the Herdr entry point, coordinator loop, health workflow, and reviewer start instructions actionable by the single-machine ship point in PR 6, or move that ship point to the PR that supplies them. Define the exact supported command for a reviewer that has no existing node worker.

## Nit — The pinned-binary rollback case and the trace fixtures lack exact inputs (lines 918–929, 1035–1040, 1070–1072)

The plan leaves “first release with host support” and “an older binary” unresolved. `cli/src/update/mod.rs:509–520` already has the verified previous manifest before it changes update state. The baseline build from a checkout and an installed release can also report different version strings via `cli/src/main.rs:15–35,172–177`.

Name the exact prior release or commit for the older-binary cases, the version threshold or release metadata that supplies it, and the expected refusal before the hold file or symlink changes. Use the same old binary in compatibility fixtures and record its version in the inputs.

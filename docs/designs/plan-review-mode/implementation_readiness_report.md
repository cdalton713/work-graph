# Goldfish Review Report

**Target:** `docs/designs/plan-review-mode.md` (`lines 843-1144`, Detailed Implementation Plan)

Mode: REVIEW, single pass. Three fresh-context reviewers read the plan and checked its paths, functions and claims against the repository code (read-only). The synthesizer removed duplicate findings. Each finding has one ID and names the other lenses that also found it. The synthesizer checked these claims in the code: `jobs/launch.rs:221` `fn launch` is private; `update/mod.rs:208` `extract` takes a `Manifest`; `WG_FIXTURE_PORT` is an `option_env!` (`update/mod.rs:296`); `local/graph.rs:213` refuses an unknown role; the plan names "the owner" at lines 858, 869 and 1137; `package.json` has no `lint` script.

## Reviewer Status

| Reviewer | Status |
| --- | --- |
| `egm-implementation-readiness` | completed |
| `egm-codebase-details` | completed |
| `egm-style` | completed |

Severity count after deduplication: 4 Blocker, 22 Major, 9 Nit.

## Prioritized Findings (Blockers -> Major -> Nits)

### R1. The readiness digest becomes stale when its own result is recorded - Severity: Blocker
* **Reviewer Lens:** `egm-implementation-readiness`
* **Affected Scope:** `Lines 1021-1025, 1045-1050` (items 17, 18, 20; A4)
* **Discrepancy Description**: The plan puts a "node card hash" in the readiness digest, but it does not define that hash. The only card hash in the code is `keymap.nodes[k].card.sha` (`workflow/load.rs:125`, `local/card.rs::refresh`). It is the SHA-256 of the whole rendered card, and the card includes `RUN_FIELDS` (`state`, `job`, `started_at`, `wave`, `next`, `review` and more). `publish.rs:121` and `jobs/lifecycle.rs` refresh the card at each `wg next` and each job step, and item 21 adds the readiness state to the card. So recording the review result, or any run-field change, changes the hash. `readiness_seen` then no longer matches, the gate opens again in a loop, and `wg dispatch` can refuse its own node after `state=starting`.
* **Rationale & Recommendation**: Define the readiness digest exactly as SHA-256 of (node digest, normalized description hash), and drop the card hash, because the node digest already covers acceptance, `owns` and `shares`. If you keep a card term, hash only the plan part of the card (`PLAN_FIELDS`, acceptance, files) and exclude all run fields. Add a test: "recording the result and refreshing the card leaves `readiness_seen` current".

### R2. `launch()` cannot start a reviewer job on the `@effort` row as written - Severity: Blocker
* **Reviewer Lens:** `egm-implementation-readiness` (also `egm-codebase-details`, `egm-style`)
* **Affected Scope:** `Lines 1011-1019, 1037-1043` (items 17, 20; A6 step 2)
* **Discrepancy Description**: `jobs/launch.rs::launch` (line 221) is a private `fn`, and `Agent` is `pub(super)`. The function is keyed on a node key `k`. It writes `step`, `dispatch`, `task`, `run_id`, `worktree` and `retry_request` to that node's run row through `ctx.change` and `lifecycle::record`. `record` requires `state == "starting"`, and `receipt()` posts "Claimed: dispatch ..." on the node's issue. `start_args` takes the worktree from `row.worktree` or `row.path`. The reviewer state lives on the `@effort` row as `<kind>_review_*`. Also, A6 says the reviewer runs "as the PR reviewer does today", but `wg` does not start the PR reviewer today: the coordinator does, with `orca orchestration worker-start` (`review-and-merge.md` line 12). The new module is in `workflow` and `launch` is in `jobs`, and the plan does not say how one calls the other.
* **Rationale & Recommendation**: Specify the new function, for example `pub(crate) fn launch_reviewer(ctx, kind, round, mode) -> Result<u8>`, and its visibility (and that of `Agent`). Name the `@effort` fields for the pending, retry and receipt states. Give the `worker-start` arguments (`--worktree`, `--agent`, `--task-title`). Name the recovery command that replaces the per-node `wg started`. State which side effects (claim comment, card refresh, lease) are skipped, and what the path without `--run` prints.

### C1. `update::extract` has no reusable "path rules" for a source tarball - Severity: Blocker
* **Reviewer Lens:** `egm-codebase-details` (also `egm-implementation-readiness`, `egm-style`)
* **Affected Scope:** `Lines 910-926, 928-937, 975` (items 6, 7, 12; B4 step 3)
* **Discrepancy Description**: `extract(dir, data, manifest)` (`update/mod.rs:208`) accepts only members listed in the signed `Manifest` with a SHA-256, only regular files, and only modes 0644 or 0755. It has no separate check for absolute paths, `..` or links. A GitHub source tarball has no manifest, has a `pax_global_header`, a top-level `<owner>-<repo>-<sha>/` folder and directory entries, so `extract` refuses every such tarball. `scratch()` calls `cleanup(root)` and writes `update-work` in the update root, so reusing it changes the state of the `wg` updater. The "HTTP client builder" is inline code near line 303, not a function. B4 step 3 says both "no link that leaves the tree" and "regular files and folders only". The plan does not list the API calls (ref to commit, tarball URL, annotated-tag dereference), and the NFR "one GitHub API call per source" is wrong because a ref resolve needs more than one call.
* **Rationale & Recommendation**: Specify a new `skills/fetch.rs::extract_source(dir, data, limit)`: strip the first path component, skip pax headers, create folders, accept only regular files and folders (refuse all links), set the modes, and set limits on member count and total size (64 MB). Reuse only `fetch` and `limited`, and extract the HTTP client builder into a function first. List the GitHub API calls in order, handle the rate limit, and correct the NFR count.

### T1. The plan names a person in a public repository - Severity: Blocker
* **Reviewer Lens:** `egm-style` (also `egm-codebase-details`)
* **Affected Scope:** `Lines 858, 869, 1137` (also lines 3, 32, 71, 522, 528, 660-662 outside the range)
* **Discrepancy Description**: AGENTS.md says that the repository "names no person, company, team, domain, or host". The plan says "the owner's private repository", "the owner's current copies" and "the owner compares". `docs/` is untracked now, but P1 commits this file. B1 says that the move removes such names, so the plan breaks its own rule.
* **Rationale & Recommendation**: Use a role: "the owner's private skills repository", "the current local copies", "the owner compares". If the document stays private, state that it is not committed.

### R3. The data structures of the gate state are missing - Severity: Major
* **Reviewer Lens:** `egm-implementation-readiness` (also `egm-codebase-details`)
* **Affected Scope:** `Lines 1011-1019, 1097-1108` (item 17; A6-A8)
* **Discrepancy Description**: Item 17 says "stores the findings in the run row" and "the run-row fields of A6-A8" but gives no schema. Not defined: the field that holds findings and their settle state (fix, contest, escalate, note, round); the field for the terminal state (`clean`, `resolved`, `capped`, `escalated`, `degraded`); when `<kind>_review_round` resets (each wave, each graph change); where `graph_seen` and `readiness_seen` are stored (node row or `@effort`); how `wg next` builds the readiness digest from the stored description hash without a Linear read; and the finding ID format across rounds. `wg run rebuild` rebuilds rows from the journal and the card's `RUN_FIELDS`, and the plan does not say that the new fields are journaled. A `keymap.json` loss can then lose the gate state or force a full re-review, against G4.
* **Rationale & Recommendation**: Add a table to item 17 with each new field (row, name, type, writer, cleared by). Name the journal entries that `result` and `settle` write. Add a rebuild test, and state whether a re-review after rebuild is intended.

### R4. `wg run set` can forge the gate fields - Severity: Major
* **Reviewer Lens:** `egm-implementation-readiness` (also `egm-codebase-details`)
* **Affected Scope:** `Lines 995-999, 1011-1019`
* **Discrepancy Description**: `local/rows.rs::set` accepts any lower-case field and refuses only `approved`. A coordinator can run `wg run set <dir> <key> graph_seen=...` or change `<kind>_review_dispatch` and pass the gate. This breaks A5 ("a coordinator that skips `wg next` cannot pass the gate") and G4. `cli/src/local/rows.rs` and the `wg.py` mirror are not in the file list.
* **Rationale & Recommendation**: Add `rows.rs` and `wg.py`. Refuse `graph_seen`, `readiness_seen`, `graph_phases`, `readiness_descriptions` and the `<kind>_review_*` fields with a message such as "set by wg plan-review". Add a test for each refused field.

### R5. The description hash is not normalized - Severity: Major
* **Reviewer Lens:** `egm-implementation-readiness`
* **Affected Scope:** `Lines 1037-1043` (item 20; A4)
* **Discrepancy Description**: `wg load` writes a `+++ Agent notes ... work-graph node <marker> ... +++` block into each description (`workflow/load.rs:547`), and `wg dispatch` strips it with a regex (`launch.rs:654`). The plan does not say whether the hash is of the raw or the stripped text. A load that changes the marker changes the raw hash, and `dispatch` then refuses a reviewed node.
* **Rationale & Recommendation**: Hash the description after the same regex strip and `trim()`. Put the normalization in one shared function that `start readiness` and `dispatch` both call.

### R6. The clap shape of `wg plan-review` is not designed - Severity: Major
* **Reviewer Lens:** `egm-implementation-readiness`
* **Affected Scope:** `Lines 1003-1009` (item 16)
* **Discrepancy Description**: The forms `wg plan-review <dir> [on|off]`, `start graph|readiness [--run] [--retry] [--fallback]`, `result ... --dispatch --report` and `settle <id> fix|contest|escalate --note` put an optional positional before a subcommand, which is ambiguous in clap. `workflow/command.rs` has only flat `Verb` variants. The plan does not say whether `--retry` and `--fallback` exclude each other, whether `--run` is required, or which exit codes apply.
* **Rationale & Recommendation**: Give the exact clap definitions, for example `PlanReview { dir, #[command(subcommand)] action: Option<PlanReviewAction> }` with `Set`, `Start`, `Result`, `Settle`. Add the verb to the workflow match list in `main.rs` (lines 68-76). State the flag rules and exit codes.

### R7. The reviewer agent is not defined when the coordinator's agent is unknown - Severity: Major
* **Reviewer Lens:** `egm-implementation-readiness`
* **Affected Scope:** `Lines 946-952, 1037-1043` (items 9, 20)
* **Discrepancy Description**: In `state/config.rs::resolved_agents` the default for `coordinator` is `{}`, and `defaults.json` has no coordinator agent. "The agent that is not the coordinator's agent" is then undefined. `automation/hold.rs:250` defaults to `"claude"`. If an implementer copies that default for a Codex coordinator, the reviewer is also Codex, which breaks G2.
* **Rationale & Recommendation**: Specify the order: `effort.agents.reviewer`, then config `agents.reviewer`, then the opposite of the resolved coordinator agent. For an unknown coordinator agent, say how to find it (for example the session environment) or refuse with an error. Give the same rule for the fallback.

### R8. Role validation and the Python oracle are incomplete in P2 - Severity: Major
* **Reviewer Lens:** `egm-implementation-readiness` (also `egm-codebase-details`)
* **Affected Scope:** `Lines 946-952, 1110-1114` (items 9, 28)
* **Discrepancy Description**: `cli/src/local/graph.rs:211-213` refuses every `effort.agents` role other than `worker` and `coordinator`, so a plan with `effort.agents.reviewer` fails `wg check`. That file is not listed. `wg.py` validates roles (line 130) and holds config defaults (line 102) and `AGENT_DEFAULTS` (line 109). Item 9 adds `skills`, `plan_review_minutes` and the `reviewer` role in P2, but item 28 mirrors only P3 and P4. A new default changes the `wg config` parity output, so the parity suite fails at P2. The plan does not name `sh tests/cli-parity/run.sh --record` to regenerate `expected.json`.
* **Rationale & Recommendation**: Add `local/graph.rs` to item 9. Move the `wg.py` and `test_wg.py` changes for config, roles and doctor into P2, or move the new keys to P4. Give error texts and ranges for each new key (for example `plan_review_minutes` 5-240). Name the record command.

### R9. The status document, card and metrics changes are contract changes that item 22 omits - Severity: Major
* **Reviewer Lens:** `egm-implementation-readiness` (also `egm-codebase-details`, `egm-style`)
* **Affected Scope:** `Lines 981-987, 1045-1058, 1081-1088` (items 13, 21, 22, 25)
* **Discrepancy Description**: `contract.rs` fixes `status_doc.fields` and `card.fields` (`PLAN_FIELDS` + `RUN_FIELDS`, `local/card.rs:10`). Item 13 publishes a metrics block and item 21 adds the plan-review state to the card and status document, but item 22 changes only `project_labels` and `project_label_groups`. No JSON shape is given for the metrics block or the per-node state, so the page (item 25, `src/lib/graph.ts` `EffortStatus`/`parseStatus`) cannot parse them. P3 promises to publish the metrics, but `automation/publish.rs` is edited only in P4. The plan does not decide whether `wg next` reads the Linear issue history on each run or uses only `.wg/metrics-cache.json`, or what it publishes when the read fails.
* **Rationale & Recommendation**: Give the exact JSON of the metrics block and of the card and status-document fields, add them to `status_doc.fields` and `card.fields`, and say whether `contract.version` changes. Add `publish.rs` to P3 (or move the publish step to P4). State that `wg next` publishes from the cache only, or set a time limit for the history read.

### R10. The `reviewer` role in `wg usage` cannot be built from the plan - Severity: Major
* **Reviewer Lens:** `egm-implementation-readiness` (also `egm-codebase-details`)
* **Affected Scope:** `Lines 989-993, 1060-1065` (items 14, 23)
* **Discrepancy Description**: `usage/mod.rs:71` marks a session as `worker` when the first message starts with Orca's `WORKER` preamble. The spec comes after that preamble, so "the spec's first line carries the marker" is not the first line of the message. The marker string is not defined. It is in the P4 template (item 23), but P3 needs it. `wg.py::usage_role` (line 1002) must agree, and `usage/table.rs:86` has the role list.
* **Rationale & Recommendation**: Give the exact marker (for example `<!-- wg plan-review -->`) and the detection rule (for example "within the first N characters after the Orca preamble"). Define it as a constant in P3 for item 23 to use. Update the roles sum loop (`mod.rs:220`) and `table.rs`.

### R11. The skill update in the background updater has undefined limits - Severity: Major
* **Reviewer Lens:** `egm-implementation-readiness` (also `egm-codebase-details`)
* **Affected Scope:** `Lines 928-944` (items 7, 8)
* **Discrepancy Description**: `update::on_start` runs the check in the old binary with a hard `exit(1)` after 60 s, and each HTTP timeout is 12 s. The `wg` check plus two skill downloads can be killed mid-switch. "After a `wg` activation, run the `work-graph` source update" runs in the old binary, which reads the old `requires.json` and fetches the old tag. The root lock uses `try_lock()`, which fails at once: the plan does not say what foreground `wg skills` does while the updater holds it, or whether `install.rs` calls the skill install after `install()` releases its lock. "The root lock of the update module" names no function or path.
* **Rationale & Recommendation**: Run the skill check as a separate process from the new generation (for example `wg skills --update --background`) with its own watchdog, and read `requires.json` from that generation. A held lock causes a skip in the background and an error with a retry hint in the foreground. Call the skill install only after `install()` returns. Name the lock function (`claim`) or a new lock file and path. State what remains after a kill.

### R12. `wg skills` behavior in a build that is not a managed release is undefined - Severity: Major
* **Reviewer Lens:** `egm-implementation-readiness` (also `egm-codebase-details`)
* **Affected Scope:** `Lines 910-926, 954-960` (items 6, 10)
* **Discrepancy Description**: `update::managed()` and `on_start` need `WG_RELEASE_VERSION` and `WG_RELEASE_REPOSITORY`, which exist only at compile time. A `cargo build` has no tag and no repository, so the `work-graph` source cannot resolve. The plan does not say what `wg skills`, `wg doctor` and `skills::status()` do then.
* **Rationale & Recommendation**: State the rule, for example: the `work-graph` source is "unavailable (not a release build)" as a `warn`, and EGM still installs. Or name a config override for the repository and ref.

### R13. The test fixture design does not match the code - Severity: Major
* **Reviewer Lens:** `egm-implementation-readiness` (also `egm-codebase-details`, `egm-style`)
* **Affected Scope:** `Lines 967-977, 1127-1132` (item 12)
* **Discrepancy Description**: Item 12 says `cli/tests/skills.rs` uses a local HTTP fixture "as `WG_FIXTURE_PORT` serves the update tests". `WG_FIXTURE_PORT` is a compile-time `option_env!` under `#[cfg(all(debug_assertions, feature = "update-fixture"))]` (`update/mod.rs:295-296`). Only `tests/cli-parity/update_trial.py` uses it, by building a special binary. `cli/tests/update.rs` does not use it, and `cargo test` cannot reach a fixture this way. The E2E step "`wg install` from a local release" does not say where the source tarballs come from.
* **Rationale & Recommendation**: Choose one seam and state it: a runtime base-URL override for `skills::fetch` behind `cfg(feature = "update-fixture")`, or a new Python trial like `update_trial.py` that serves releases, tags, commits and tarballs. Give the fixture tarball contents for each case and add the trial to the verification list.

### R14. `requires.json` must not hold the `work-graph` source repository - Severity: Major
* **Reviewer Lens:** `egm-implementation-readiness`
* **Affected Scope:** `Lines 882-891` (item 3)
* **Discrepancy Description**: Item 3 puts a `repo` for each source in `requires.json`. For `work-graph` that writes the owner's GitHub name into this public repository, against AGENTS.md, and it is wrong for forks. The release repository already exists as `WG_RELEASE_REPOSITORY`.
* **Rationale & Recommendation**: For `work-graph`, define `repo` as "the release repository of this binary". Give the full `requires.json` schema: an example, required keys and a schema version.

### R15. The phases are not each buildable - Severity: Major
* **Reviewer Lens:** `egm-implementation-readiness` (also `egm-codebase-details`)
* **Affected Scope:** `Lines 845-859, 900-906, 981-987`
* **Discrepancy Description**: P1 (item 5) replaces the README `ln -s` step with `wg skills`, which exists only from P2. P3 publishes metrics, but the contract field and the page display (item 25) are in P4.
* **Rationale & Recommendation**: Move the README install step to P2. Put the metrics publish, the `status_doc` field and the page change in the same phase.

### C2. Required files are missing from the file lists - Severity: Major
* **Reviewer Lens:** `egm-codebase-details` (also `egm-implementation-readiness`, `egm-style`)
* **Affected Scope:** `Lines 900-965, 1003-1079`
* **Discrepancy Description**: Not listed:
  * `cli/src/lib.rs` (`pub mod skills;`) and `cli/src/workflow/mod.rs` (`mod plan_review;`);
  * `cli/src/integration/help/root.txt` (verb list lacks `skills` and `plan-review`); the help file for `plan-review`; the path of the "new help file for `skills`";
  * `cli/src/integration/explain.txt`: `wg explain` refuses a verb not in it (`resources.rs:83`), and the coordinator runs `wg explain <verb>`, so `graph-review`, `readiness-review`, `plan-finding`, `plan-review-retry`, `plan-review-fallback`, `plan-reviewer` and `plan-review` are missing; `plan-review.md` also needs `<!-- explain: ... -->` markers;
  * `cli/src/local/rows.rs` (R4), `cli/src/local/graph.rs` (R8), `cli/src/usage/table.rs` (R10);
  * `skills/work-graph/references/page.md` (top-bar menus, page commands, `do autonomy` table, contract fields) and `references/recovery.md` (who writes which run field);
  * `src/lib/graph.ts` (`EffortStatus`, `parseStatus`).
* **Rationale & Recommendation**: Add each file to the phase that needs it, with the change.

### C3. The gate has no defined source for the plan-review mode - Severity: Major
* **Reviewer Lens:** `egm-codebase-details`
* **Affected Scope:** `Lines 1030-1035, 1040-1041` (items 19, 20)
* **Discrepancy Description**: `Actions::read(e, snap, claims, mode)` has no labels argument. `live_loop` reads labels (line 272) but passes them only to `levels()` (line 410), after `Actions::read`. The `wg wake` path (line 635) and the tick path (line 700) read no labels. `wg dispatch` must also know the mode. The shared gate function is used by `automation/actions.rs` and `jobs/launch.rs` but the plan puts it in `workflow/plan_review.rs`.
* **Rationale & Recommendation**: Decide whether the mode is passed in or read from `plan_review_seen` (a keymap value is one run late). Name the gate function's home and visibility, and what each caller (next, wake, tick, dispatch) passes.

### C4. The digest serialization is not defined exactly - Severity: Major
* **Reviewer Lens:** `egm-codebase-details`
* **Affected Scope:** `Lines 1021-1025` (item 18; A3)
* **Discrepancy Description**: "Canonical JSON" does not define key order, separators, array sort, edge form, or absent fields. The Rust CLI and the Python oracle must produce byte-identical SHA-256 values. "`@effort` `graph_phases`" does not say whether the field is in `km.run.effort` or at the top of the keymap.
* **Rationale & Recommendation**: Write the exact serialization and add one golden test vector to both suites.

### C5. The `claude plugin list` "same family" rule is undefined - Severity: Major
* **Reviewer Lens:** `egm-codebase-details`
* **Affected Scope:** `Lines 920-922` (item 6)
* **Discrepancy Description**: `claude plugin list --json` returns `scope`, `enabled`, `projectPath` and `installPath`. The plan does not say which scopes and `enabled` values count, how a plugin's skills are listed, how a plugin maps to a family, or what happens when the `claude` CLI is missing or fails.
* **Rationale & Recommendation**: Define each of these, for example: user scope and enabled only; skills from `installPath/skills/*`; `egm` matches `egm-*`; a missing CLI gives a `warn` and no skip.

### C6. The skill copy steps are underspecified and unsafe - Severity: Major
* **Reviewer Lens:** `egm-codebase-details` (also `egm-implementation-readiness`)
* **Affected Scope:** `Lines 865-880` (item 1)
* **Discrepancy Description**: The source paths are not given (the copies are in `~/.agents/skills/<name>/`). `~/.agents/skills/resolving-merge-conflicts/` holds a stray link `resolving-merge-conflicts -> ../../.agents/skills/resolving-merge-conflicts`; a plain copy commits a link that leaves the tree, and the plan's own extract check then refuses the `work-graph` source for good. `diagnosing-bugs/scripts/hitl-loop.template.sh` is not mentioned ("Markdown and `agents/`" only). `pr_threads.py:14` hard-codes the expected GitHub actor and enforces it at line 81, and `test_pr_threads.py` asserts it; "remove the private names" does not say what replaces the check.
* **Rationale & Recommendation**: List the exact files for each skill and the files to exclude. Specify the replacement for the actor check (drop, config, or environment value) and its test.

### C7. Item 4 does not name its target file - Severity: Major
* **Reviewer Lens:** `egm-codebase-details` (also `egm-implementation-readiness`, `egm-style`)
* **Affected Scope:** `Lines 893-898` (item 4)
* **Discrepancy Description**: "`.github/workflows/` test workflow" names no file, and "`package.json` (Modify if the Python tests run from it)" has an open condition. The Python tests run from job `skill` in `.github/workflows/ci.yml`; `package.json` runs no Python.
* **Rationale & Recommendation**: Name `ci.yml` job `skill`. Add a step `python3 -m unittest test_pr_threads` with `working-directory: skills/gh-close-review-loop/scripts`. Remove the `package.json` line.

### C8. The test plan has gaps - Severity: Major
* **Reviewer Lens:** `egm-codebase-details`
* **Affected Scope:** `Lines 967-977, 1097-1108`
* **Discrepancy Description**: No test cases for: the P3 counters (the 60 s match rule, cache hit or miss by `updatedAt`, efforts without `review_blocking`); the `reviewer` role in `wg usage`; the doctor MCP lines (parse `claude/codex mcp list`, `--fix` adds only when no server is set up, CLI not installed); `skills-check` with `WG_UPDATE=off` and `update-hold`; the update after an activation; `wg update status` output; `wg install` when a skill source fails.
* **Rationale & Recommendation**: Add a case for each, in the phase that adds the behavior.

### T2. The verification plan names a lint that does not exist and leaves out commands - Severity: Major
* **Reviewer Lens:** `egm-style` (also `egm-implementation-readiness`, `egm-codebase-details`)
* **Affected Scope:** `Lines 1097, 1123-1125, 1136`
* **Discrepancy Description**: `package.json` has no lint script; the page type check is `tsc --noEmit` inside `pnpm build`. Item 27 changes `e2e/bar.spec.ts`, but `pnpm test` excludes `e2e/**`, no CI workflow runs Playwright, and the plan never runs `pnpm test:e2e`. "The parity suite passes" gives no command. "One block per effort" is wrong: `wg status <plan-dir>` reads one effort.
* **Rationale & Recommendation**: Replace "page lint" with "`pnpm build` (tsc)". Add `pnpm test:e2e` to P4. Write out `cargo clippy --locked --all-targets -- -D warnings` and `cargo fmt --check` (`rust-ci.yml`), and `sh tests/cli-parity/run.sh` and `sh tests/cli-parity/check-candidate.sh` (`cli-parity.yml`). Correct the `wg status` wording.

### T3. The success measure has no criterion - Severity: Major
* **Reviewer Lens:** `egm-style` (also `egm-codebase-details`)
* **Affected Scope:** `Lines 1136-1138`
* **Discrepancy Description**: "Compares ... by hand" gives no procedure, threshold or decision, so no reader can tell whether the mode succeeded.
* **Rationale & Recommendation**: State a decision rule (for example "keep the mode on by default if blocking PR-review findings per node fall by at least X% at a reviewer cost of at most Y"), or state that the step is an observation with no pass or fail.

### R16. The meaning of `review_blocking` at each review effort is not clear - Severity: Nit
* **Reviewer Lens:** `egm-implementation-readiness`
* **Affected Scope:** `Lines 995-999` (item 15)
* **Discrepancy Description**: At review effort `standard` and `light` the coordinator reads the diff, so "at each PR-review round" is not clear.
* **Rationale & Recommendation**: Give the rule for each level (for example `light` does not record).

### R17. The start-of-run question for plan review is not decided - Severity: Nit
* **Reviewer Lens:** `egm-implementation-readiness`
* **Affected Scope:** `Lines 1067-1079` (item 24)
* **Discrepancy Description**: `SKILL.md` "Autonomy level and review effort" tells the coordinator to ask for both levels at the start of a run. The plan does not say whether it also asks about plan review.
* **Rationale & Recommendation**: Decide, and add the change to item 24.

### C9. `live_loop::label()` strips only `review:` - Severity: Nit
* **Reviewer Lens:** `egm-codebase-details` (also `egm-implementation-readiness`)
* **Affected Scope:** `Lines 1030-1035` (item 19)
* **Discrepancy Description**: `live_loop.rs:30` strips only the `review:` prefix. Without a change, `plan_review_seen` stores `plan-review:on`. `wake_command` also does not read the new group.
* **Rationale & Recommendation**: State that `plan-review:` is parsed by its own function and used in `label()` and `wake_command`.

### C10. The new `do` verbs have no command hints - Severity: Nit
* **Reviewer Lens:** `egm-codebase-details`
* **Affected Scope:** `Lines 1030-1035` (item 19)
* **Discrepancy Description**: The `-> wg ...` suffix map in `live_loop.rs:487-496` has no entries for `graph-review` and `readiness-review`.
* **Rationale & Recommendation**: Map them to `wg plan-review <dir> start graph|readiness --run`.

### T4. The readiness digest has no home in the file list - Severity: Nit
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Lines 1021-1025, 1076`
* **Discrepancy Description**: A4 defines a readiness digest, but item 18 stores only node and phase digests, and item 24's `terms.md` entry lists only "node digest".
* **Rationale & Recommendation**: Name the file that computes it (item 17, presumably) and add the term to `terms.md`.

### T5. Item 1 contradicts itself on names - Severity: Nit
* **Reviewer Lens:** `egm-style` (also `egm-implementation-readiness`)
* **Affected Scope:** `Lines 869-872`
* **Discrepancy Description**: Item 1 says to keep `metadata.source` and the upstream MIT notice, which name a person, and also to "remove any person, company or host name". The EGM repository name also contains a company name.
* **Rationale & Recommendation**: Add the exception for license and attribution lines, record it in AGENTS.md, and add a grep for private names over `skills/` to the verification plan.

### T6. "As in B4" is a bullet with no content - Severity: Nit
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Line 926`
* **Discrepancy Description**: "Offline and failure records as in B4" adds nothing an implementer can act on.
* **Rationale & Recommendation**: Name the record file and its fields, or remove the bullet.

### T7. Item 19 is one overloaded sentence - Severity: Nit
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Lines 1030-1035`
* **Discrepancy Description**: One sentence lists eleven behaviors separated by commas and semicolons.
* **Rationale & Recommendation**: Split it into one bullet for each behavior, as item 6 does.

### T8. The provenance footer is filler - Severity: Nit
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Lines 1142-1144`
* **Discrepancy Description**: "Drafted with EGM" and the HTML comment give the reader nothing to decide.
* **Rationale & Recommendation**: Remove them.

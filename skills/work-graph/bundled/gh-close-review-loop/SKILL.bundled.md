---
name: gh-close-review-loop
description: Resolve every unresolved GitHub PR review thread with root-cause fixes, behavioral tests, self-review, and an independent fresh-context review. Stops before pushing; after the push, the finalize phase resolves verified threads.
license: MIT
---

# Close the PR Review Loop

Turn review feedback into a push-ready local branch, not a sequence of literal comment patches. Treat the entire cumulative PR diff as the unit of correctness.

## Non-negotiable contract

- Verify every review claim against code, intent, tests, and repository instructions before changing code.
- Fix the intended contract at its owning layer. Do not add a local guard, fallback, duplicate, or special case that preserves the root cause.
- Review and test the cumulative PR diff, including all comment fixes and their interactions.
- Require an independent, read-only, fresh-context reviewer to report zero blocking findings on the final candidate diff, within at most 3 review rounds.
- Never push. Do not run `git push`, `st submit`, `st branch submit`, a GUI equivalent, or any command that updates the remote branch. Stop with a push-readiness report.
- Never resolve a thread before the commit containing its verified fix is the current remote PR head.
- Preserve user-owned changes. Never restore, reset, reformat away, or commit unrelated work.

If the independent review mechanism is unavailable, report the gate as incomplete and do not call the branch push-ready.

## Choose the phase

Use **prepare** by default. Use **finalize** only after the user says the prepared commits were pushed or asks to inspect the resulting review.

- **Prepare:** investigate, implement, test, self-review, independently review, commit as repository rules require, and stop before push.
- **Finalize:** prove the expected local commit is the remote PR head, inspect the review run for that SHA, resolve verified threads, and return to prepare if new valid findings exist.

## Prepare

### 1. Establish the exact review surface

1. Read root and applicable nested instruction files before editing.
2. Run `gh api user --jq .login` and confirm that the login complies with the repository instructions. An installation can also require one login: `github_user` in the `wg` config, or the environment variable `GH_REVIEW_LOOP_LOGIN`, which has precedence. With one of them set, `pr_threads.py` stops before it reads or writes a thread when `gh` uses a different login. If it stops, report the two logins and make no GitHub write. Never rewrite repository remotes, unset the variable, or change the config to pass the check.
3. Resolve the PR, base branch, remote head SHA, local HEAD, merge base, and dirty-worktree state.
4. Fetch thread-aware review data:

   ```bash
   python3 <skill-dir>/scripts/pr_threads.py fetch --pr <number-or-url> --repo <owner/repo>
   ```

5. Read the PR title, body, conversation, reviews, checks, and remote PR diff. Build the local candidate diff from the PR merge base through the current worktree so local fixes are included.
6. If the repository contains the automated review workflow, read its current prompt instead of relying on memory. Search `.github/workflows/` for the reviewer name, trigger, or review language. Treat its rubric and confidence bar as the acceptance criteria for the pre-push review.

Do not assume flat PR comments represent thread state. Track `id`, `isResolved`, `isOutdated`, path, line, author, and the complete thread conversation.

### 2. Build an evidence ledger

For every unresolved thread, record privately:

| Field | Required evidence |
|---|---|
| Claim | The concrete defect or requested contract |
| Scope | Changed behavior, owning layer, and affected callers/consumers |
| Verdict | valid, duplicate, already fixed, outdated, invalid, or ambiguous |
| Basis | Relevant code, instructions, tests, and PR intent |
| Action | Root-cause change or reason no code should change |
| Proof | Test/check that would fail for the defect and pass for the fix |

Do not implement ambiguous or conflicting feedback by guesswork. Investigate first; ask the user only when a product or architectural choice remains that evidence cannot resolve.

### 3. Implement verified fixes

For each valid finding:

1. Reproduce the failing behavior when the contract is testable.
2. Identify the intended contract and the layer that owns it.
3. Add or update a behavioral regression test and observe the expected failure before implementation when feasible.
4. Make the smallest coherent long-term fix across every required layer.
5. Run the focused test, then inspect related callers and error paths for secondary effects.
6. Follow repository commit rules after each meaningful change. Never include unrelated dirty hunks.

If the feedback is false, obsolete, or duplicates another root cause, make no appeasement change. Preserve the evidence for the finalize-phase thread disposition.

### 4. Self-review the cumulative candidate

Re-read the entire candidate diff from merge base—not merely the latest fixes. Review surrounding code as necessary. Apply the repository's reviewer rubric, then check at minimum:

- correctness, edge cases, async/error paths, and changed contracts;
- compliance with every applicable instruction file;
- security and authorization boundaries;
- reuse, layering, unnecessary complexity, and hot-path performance;
- test quality and missing behavioral coverage;
- interactions among original PR changes and all review-driven fixes;
- scope discipline and accidental user-owned changes.

Resolve every confirmed issue through the same test-and-fix cycle. A clean `git diff --check` or passing compiler is not a code review.

### 5. Run broader QA and evaluations

Choose checks from the changed behavior and repository instructions. Run focused tests first, then the affected project/package suite and its normal lint/type/build command. Add integration, migration, browser, accessibility, security, performance, or data-contract checks when the diff creates those risks.

Record exact commands, exit status, relevant output, and anything not run. Do not substitute an unrelated repo-wide command for the prescribed project command. Do not hide failures caused by pre-existing user changes; separate them in the report.

### 6. Enforce the independent zero-finding gate

Dispatch a new read-only reviewer with fresh context. Do not give it the evidence ledger, fixer reasoning, prior candidate list, or claims that the work is correct. Give it only raw review inputs:

- PR intent and base/head boundaries;
- the complete cumulative candidate diff;
- applicable repository instructions;
- the automated review workflow prompt when present;
- permission to inspect surrounding code and existing tests.

Require it to review changed lines for the same high-signal categories as the automated reviewer and report only concrete findings at that reviewer's confidence threshold (80 by default). Require file/line, defect, impact, evidence, and a concrete correction for each finding.

Require the reviewer to label each finding blocking or non-blocking using the bar in the `code-review` skill (section 7). Only blocking findings gate push-readiness.

Validate its findings; do not accept them blindly. Push back when a finding is wrong: record the counter-evidence (code path, test, invariant enforced elsewhere) and treat the finding as rejected. Do not make appeasement changes. For every valid blocking finding, return to implementation, rerun affected QA, and commission another genuinely fresh review of the updated cumulative diff.

#### Loop limits

- **Round cap:** at most 3 fresh-review rounds per prepare run. If blocking findings remain after round 3, stop and report them as blockers instead of starting round 4.
- **Stop rule:** stop when a fresh reviewer reports zero blocking findings. Remaining non-blocking findings go in the report as optional follow-ups; do not fix them in this loop unless they are one-line and clearly in scope.
- **Step back before round 2 and round 3:** before fixing the next round's findings, compare them with every finding fixed so far. If two or more share a cause, or a new finding sits in code a previous fix touched, stop patching. Name the structural change (contract, owning layer, state model, single source of truth) that would remove the whole group, and make that change instead of another local fix. If that change is a one-way door (public API, schema, data migration, cross-service contract), stop and ask the user for the decision.
- **Churn signal:** if a round's fixes touch the same lines as the previous round's fixes, treat it as an architectural problem, not a new defect. Apply the step-back rule immediately.

Run the final fresh review against the exact committed candidate whenever repository rules require commits. Confirm the worktree contains no accidental or unreported changes afterward.

### 7. Stop before push

Do not reply to or resolve GitHub threads in prepare. The fixed code is not yet reviewable at the PR head. Hand back:

- PR and candidate commit SHA;
- thread-by-thread disposition and changed files;
- focused and broader QA evidence;
- independent-review rounds, findings rejected with counter-evidence, any step-back changes, and the final zero-blocking result;
- non-blocking findings left as optional follow-ups;
- remaining risks, skipped checks, or blockers;
- worktree/commit scope and explicit confirmation that nothing was pushed;
- the finalize instruction: push only if the user accepts the report, then invoke this skill again.

Call the branch **push-ready** only if known valid blocking findings are fixed, required checks pass, the final fresh reviewer reports zero blocking findings within the round cap, and no unresolved ambiguity remains.

## Finalize after the user pushes

1. Re-fetch PR metadata and threads. Require the current local candidate SHA to equal the remote `headRefOid`. If it differs, resolve nothing.
2. Confirm the automated review workflow completed for that exact head SHA. Inspect its conclusion, tracking summary, new inline threads, and current checks. Do not treat an older successful run as evidence.
3. Re-evaluate each old thread against the remote code:
   - For a verified fixed thread, resolve it.
   - For a clearly false or obsolete thread, reply in that inline thread with concise technical evidence when explanation is useful, then resolve it.
   - For an ambiguous or still-valid thread, leave it open.
4. Resolve only explicit verified IDs, guarded by the remote SHA:

   ```bash
   python3 <skill-dir>/scripts/pr_threads.py resolve \
     --pr <number-or-url> \
     --repo <owner/repo> \
     --expected-head-oid "$(git rev-parse HEAD)" \
     --thread-id <thread-node-id>
   ```

5. Fetch threads again and verify GitHub reports every targeted conversation resolved.
6. If the new review contains any valid finding, return to prepare, fix the cumulative diff, repeat QA and the independent gate, and stop before the next push.
7. If the exact-SHA review has no new valid findings, report review completion, resolved/open threads, checks, and residual risks.

Resolving a thread is a state change, not a synonym for fixing code. A commit, push, reply, outdated marker, or passing test does not replace explicit resolution and post-write verification.

## Rationalization traps

| Temptation | Required response |
|---|---|
| "All reported comments are fixed." | Review the cumulative diff for unreported and newly introduced defects. |
| "Focused tests pass." | Run risk-based broader QA and independent review. |
| "I can review my own changes objectively." | Use a fresh-context reviewer that has not seen the fixer reasoning. |
| "One reviewer already found everything." | Re-review after fixes; the candidate diff changed. |
| "The thread is outdated, so it is done." | Verify the remote fix and explicitly resolve the thread. |
| "Resolving now saves time after push." | Never resolve code-fix threads before the fixed SHA is remote. |
| "The deadline is close; push and let CI decide." | Stop unpushed and report the incomplete gate. |
| "The reviewer asked for it, so implement literally." | Validate the claim and fix the owning contract, or document why it is wrong. |
| "One more round will get it to zero." | Respect the 3-round cap. Report remaining blockers instead. |
| "Each finding is small, so patch them one by one." | Step back. Several findings with one cause need one structural fix. |
| "The reviewer found another edge case, so it blocks." | Apply the blocking bar. Unrealistic edge cases are non-blocking follow-ups. |

## Completion test

The loop is closed only when the pushed SHA has completed review, no valid new findings remain, all verified fixed/invalid conversations are explicitly resolved, remaining open threads are explained, and required checks pass. Prepare mode alone ends at **push-ready**, never **review complete**.

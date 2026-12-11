# Goldfish Review Report

**Target:** `docs/designs/plan-review-mode.md` (`1-1144`, full file)
**Stage:** 8, intermediate zoom-out review

## Reviewer Status

| Reviewer | Status |
| --- | --- |
| `egm-zoom-out` (intermediate) | completed |

Severity count: 3 Blocker, 4 Major, 4 Nit.

Inputs read: the target, `zoom_out_report.md` (Z1-Z9, C1-C5), `comprehension_report.md` (K1-K16), `critic_report.md` (D1-D22, S1-S12, Y1-Y15), `concepts_brief.md`, the work-graph skill references, and the code that the findings cite.

**State of the target.** The target is the same text as `design_draft.md`. The only change is the `Status` line (line 4). No finding from the earlier zoom-out, comprehension, or critic stage is applied yet.

**Checked in the code for this report:**

* `cli/src/release/mod.rs:81-90` accepts each release path that starts with `skills/work-graph/`. The Alternative I con "new paths need a bridge release" (line 746) is still wrong.
* `cli/src/jobs/lifecycle.rs:216-224` refuses a key that is not in `km["nodes"]` and needs `state == "starting"`. D2 is correct.
* `cli/src/update/mod.rs:590-591` exits the background update process after 60 seconds. D10 is correct.
* `skills/work-graph/references/worker-spec.md:24` tells a worker to ask the human with `wg move … "Needs <human>"`. `cli/src/workflow/command.rs:114-127` and `transition.rs:786` journal that move through `record_status` with the command `move`. This is the basis of I2, which no earlier report found.
* No file under `skills/` or `README.md` names EGM or Goldfish. Z2 and D13 are still correct.
* Each EGM persona file named in A6 is 62-69 lines (`agents/*.md` of the local EGM copy).

## Prioritized Findings (Blockers -> Major -> Nits)

### I1. The per-node digest scope is the root of the gate-state defects; repair in place makes the design larger - Severity: Blocker
* **Affected Scope:** `Lines 272-302 (A3, A4), 404-438 (A7), 81-92 (G1, G4)`; earlier Z4, C2; critic D1, D8, D21, Y8, S9; comprehension K4, K5, K6
* **Description:** The critic's only design Blocker (D1) is a set of gaps in the digest model: a result marks digests that changed during the review as reviewed, a round-2 fix changes the digest again with no end state, a contest is never checked again, and "gate run" has no definition. K4, K5, K6, D21, and Y8 are more gaps in the same model: when the mode is turned on mid-effort, how one hash is compared "part by part", how `capped` is reached, and what an effort with no digests does. C2 shows that one node digest that mixes structure and text causes a loop between the two reviews. The critic's fix is a full state machine with digests recorded at `start`, a list of events, and transitions. That adds state to a design that the earlier Z4 already found too large for its use: the graph reviewer reads all of `PLAN.md` and `plan.json` (lines 358, 798), so the narrow scope changes only which nodes are held.
* **Rationale & Recommendation:** Use a gate run that has a snapshot, not node and phase digests:
  * At `start`, record the `plan.json` hash (`load.rs:256-262` computes it already) and, for a readiness review, the hash of each wave node's description.
  * `result` refuses the report when a recorded hash changed. This also closes D8 (a reviewer that writes to `plan.json`), with no added check.
  * The graph review covers the whole graph. It holds only nodes that are not dispatched. A new `plan.json` hash after the last clean graph review starts the next one. This also answers K4 (the mode turned on mid-effort) and D21 (no digests), because no per-node state is needed.
  * A round is one snapshot. Round 2 is the same review on the new snapshot, with the round-1 findings as context. After round 2, the run ends `capped` and the gate opens. One terminal state per run, chosen by a fixed priority, closes Y8.

  This removes the node digest, the phase digest, `graph_phases`, neighbour and phase expansion, and the readiness-digest arithmetic (A3, A4, file 18), and most of D1. Brief item 4 records the delta scope as an owner decision. The owner should decide again with D1 and C2 known, because the delta scope is now the cause of a Blocker and not only extra code.

### I2. The worker-ask counter leaves out the asks that it is meant to count - Severity: Blocker
* **Affected Scope:** `Lines 93-97 (G5), 471 (A10), 981-987 (file 13), 1136-1138`; earlier Z7; critic D22
* **Description:** A10 counts "each move of a node's issue into `Needs <human>` that `wg` did not make", where a move by `wg` is one in the journal. The worker spec (line 24) tells each worker to ask with `wg move … "Needs <human>"`, and `wg move` journals the move. So each worker ask that follows the contract is not counted. The counter counts only moves that the coordinator makes through the Linear MCP and moves that a person makes by hand. That is the reverse of what the counter is for. Worker asks is the first metric in G5 and in the success measure (line 1137), so the trial that is meant to decide whether the mode stays cannot answer its question. D22 found part of this (coordinator moves are counted). It did not find that worker moves are left out.
* **Rationale & Recommendation:** Count from the journal only. A worker ask is a `status` entry to `Needs <human>` for a `task` or `spike` node while its run row has a running job. `decision` and `ops` nodes, which go to `Needs <human>` by design, are not counted. This removes the Linear history read, `.wg/metrics-cache.json`, the 60-second match, and the extra Linear load at scale (S4). For efforts from before the release, the journal has the same entries, so the baseline stays.

### I3. The EGM dependency is the main cause of findings in all three reports; owned specs and a bundled release remove most of Part B - Severity: Blocker
* **Affected Scope:** `Lines 36-38, 64-65, 366-380, 505-641 (B1-B4), 742-770 (Alternatives I, J, K), 784-790, 857`; earlier Z1, Z2, Z3, Z5, C1; critic D3, D4, D10, D11, D13, D14, S2 (Alternative I); comprehension K1, K11, K12, Y7, Y15
* **Description:** The critic's D3 shows that the EGM persona files do not fit this use. `structural.md` checks document headings, not graph edges. The personas expect `Mode`, `TargetFile`, and a document standard. The readiness standard is for the plan section of a design document, not for a Linear issue. The personas say they cannot write files, but the reviewer must write the JSON report. Their severities do not map to `blocking|note`. D4 shows that the comprehension pass cannot be a fresh-context test in a worker that already read the code. To fix these in place, the specs must add persona inputs, a severity mapping, a persona replacement, and a second job for each readiness review.

  Part A needs EGM only for these persona files, and Part B carries EGM only for Part A. The EGM source is the reason for the network fetcher, `sources.json`, the ref rules, the pins, `auto_update`, the 64 MB tarball and the 60-second kill (D10), the unsigned-trust paragraph (D14), the `egm-*` links that no flow step loads (Z2, D13), the plugin-family rule (K8), and the dependency of P4 on all of P2 (Z5). With the five moved skills also fetched as a tarball, the same fetcher causes the rollback skew (Z1, D11).
* **Rationale & Recommendation:**
  1. `wg` ships its own two short review specs (graph and readiness) in `plan-review-spec.md`. They ask the questions of A6 for this input shape (a graph, an issue, a node card) and use the `blocking|note` format directly. This is Alternative K without copied text: the specs can follow EGM's method without its files, so no Apache-2.0 notice is needed. Run the text-only question ("can a worker do this from this text alone?") as the first step of the readiness job, before the reviewer opens code, or drop it. Do not add a second job.
  2. Ship the five moved skills in the signed release under `skills/work-graph/` (Z1, C1) and link them from `current/`, the same as `work-graph`. `wg update rollback` then rolls them back too.
  3. Part B is then: links from the release, the ownership rule, and `doctor` checks for the skills, for stax, for Orca, and for the Linear MCP server. No network source is left. This removes `fetch.rs`, `sources.json`, the store, pins, `auto_update`, `--rollback <source>`, D10, D11, D14, K11, K12, and Y15. Part A no longer depends on Part B, so Z5 is resolved and the coupling stated in lines 36-38 is removed.

  Owner decisions 3 and 6 in the brief (install from upstream, one fetcher) depend on two premises that the reviews found to be false: that bundling needs a bridge release (S2, line 746), and that the flow needs EGM. If the owner wants users to have EGM as a general tool, that is a separate feature that the flow does not need. If the owner keeps the upstream fetch, D10 and D11 become Major and need a separate background process and a rollback resync.

### I4. Alternative F is rejected on a `launch()` reuse that does not exist - Severity: Major
* **Affected Scope:** `Lines 327-350 (A6), 440-454 (A8), 715-722 (Alternative F), 1037-1043 (file 20)`; critic D2; earlier Z9
* **Description:** A6 says that the reviewer starts "through the same `launch()` path and the same unknown-outcome reconcile path as `wg dispatch --run`", "as the PR reviewer does today". D2 shows that `launch()` and `record()` work only for a key in `km["nodes"]` with a `starting` state, and that the PR reviewer starts with `orca orchestration worker-start --worktree current` and does not use `launch()`. The plan reviewer therefore needs a job-slot refactor of the core job lifecycle (or virtual nodes in the graph), and the design does not name it. The rejection of Alternative F (lines 718-722) says that the dispatch-id rule otherwise "stays a rule in prose". That is not true: `result` can check a dispatch id that the coordinator records with `wg run set` (or with a small `wg plan-review started --dispatch <id>`), the same as `review_dispatch` today.
* **Rationale & Recommendation:** Use the middle form of Alternative F. `wg` computes the scope, writes the spec, and checks the result, including the dispatch id and the snapshot of I1. The coordinator starts the worker as it starts the PR reviewer. This keeps P4 out of `jobs/launch.rs` and `lifecycle.rs`, and makes the plan review and the PR review alike, which is the first step of the future "one review gate" (line 838) that Z9 asked for. If the owner keeps the `launch()` start, name the job-slot refactor as its own PR before P4.

### I5. One reviewer-selection rule replaces the fallback chain and closes five findings - Severity: Major
* **Affected Scope:** `Lines 84-92 (G2, G4), 173-182 (CUJ 4), 352-356, 440-454 (A8), 800-801`; earlier Z6; critic D5, D6, D20, Y8; comprehension K2; catalyst C5
* **Description:** D5 shows that a user with one agent CLI, which the README allows, gets a reviewer that cannot start. Each review then goes to `degraded` after about 60 minutes. For that user, the "fallback" (a fresh worker of the coordinator's agent) is the only path, so it is not an exception. D6 shows that the fallback has no time limit and that the stated upper bound is false. K2 and D20 show that G2 conflicts with the fallback.
* **Rationale & Recommendation:** Choose the reviewer once: `effort.agents.reviewer`, else the other agent if its CLI is installed, else the coordinator's agent in a new worker. Record which one in the result. On a timeout, retry once, then `wait human` at every autonomy level. This removes the fallback step and the `degraded` state, gives the wait a true upper bound (two time limits per gate), and lets G2 say "never the coordinator's session". Do not add the liveness probe of C5: it couples `wg next` to the agent host, which the design wants to avoid.

### I6. Link ownership by inference makes G9 false; record the links instead - Severity: Major
* **Affected Scope:** `Lines 106-107 (G9), 555-580 (B3), 918-922 (file 6 links.rs)`; earlier Z2; critic D12; comprehension K8
* **Description:** B3 infers ownership: each symlink whose target is in `~/.local/share/work-graph/` is `wg`-owned, and a Claude plugin of the "same family" is user-managed. D12 shows that this lets `--uninstall` and the removal of a skill that is no longer required delete a link that the user made and tracks in Git. K8 shows that the "same family" rule has no definition.
* **Rationale & Recommendation:** Record each link that `wg` makes in a small list in the `wg` data folder, and treat only those as `wg`-owned. Any other entry with the name is user-managed, including an old hand link: report it and do not adopt it. With no `egm-*` links (I3), the plugin-family rule and the `claude plugin list` check are not needed. This rule is smaller than the current one and makes G9 true.

### I7. Apply the architecture changes before the text findings, or the text fixes will describe parts that should go - Severity: Major
* **Affected Scope:** Whole document; critic S4, S6, D9, Y5; comprehension K9
* **Description:** Earlier findings Z1-Z9 are all still open, because the target is unchanged. The comprehension and critic reports add about 70 findings. Most of the text fixes add material: a Risks & Mitigations section (S4) with about nine rows, goal tags on each CUJ and subsection (S6), a cost estimate and a decision rule (D9), a full gate state machine (D1), a glossary (K9), and a list of what each release changes (Y5). About half of the S4 risks and much of the D1 state machine are about parts that I1, I3, I4, and I5 remove: digests, the fetcher, the trust model, the fallback, and links that collide.
* **Rationale & Recommendation:** Decide I1-I6 with the owner first. Then apply the text findings to the smaller design. The audit table below shows, for each finding, whether it is removed, cheap, or a risk of bloat. With the simplified design, S4 becomes about five rows, and D1 becomes the short snapshot rule of I1.

### I8. Read the readiness code at the right base, in the cheap form - Severity: Nit
* **Affected Scope:** `Lines 362-365`; critic D7
* **Description:** D7 is correct: the coordinator worktree does not hold code that lower stacked nodes changed. A read-only worktree for each base would add worktree management to a review.
* **Rationale & Recommendation:** Give the reviewer the dispatch base of each node and tell it to read with `git show <base>:<path>`. Or say that a node whose blockers are not merged is read against the merge point, and accept that limit. Do not create worktrees.

### I9. Keep the text fixes small - Severity: Nit
* **Affected Scope:** critic S6, D9, S4; comprehension K9, K10, K16
* **Description:** Some of the text fixes can add more than they need to.
* **Rationale & Recommendation:** K9: link `references/terms.md` and define only the new terms. Do not add a glossary. S6: one goal-to-section table, with no tags in each section. D9: two sentences, an order of magnitude for jobs per effort and the keep-or-remove rule. K10: mark P1's copy as a step for the human (an `ops` node), because a worker cannot read the private source.

### I10. The Linear MCP auto-add is more than G8 asks for - Severity: Nit
* **Affected Scope:** `Lines 643-658 (B5), 954-960`; critic D16
* **Description:** G8 asks `doctor` to report the MCP server. `--fix` also adds the server, and D16 shows that detection by host adds a duplicate server when the user has a stdio or API-key Linear server.
* **Rationale & Recommendation:** Have `doctor` print `warn` with the exact `claude mcp add` and `codex mcp add` commands, and add nothing. This removes the duplicate-server risk and the detection rules.

### I11. The design document names people in a public repository - Severity: Nit
* **Affected Scope:** whole document; critic S1
* **Description:** S1 is correct by AGENTS.md. The fix is mechanical and does not change the architecture. `docs/` is not tracked now.
* **Rationale & Recommendation:** Decide whether the design document is committed at all. If it is, apply S1 when the text findings are applied (I7).

## Audit of the comprehension and critic findings

| Group | Findings | Effect of a fix in place | Status after I1-I6 |
| --- | --- | --- | --- |
| Gate state and digests | D1, D8, D21, Y8, S9, K4, K5, K6, C2 | Bloat: a state machine on top of three digests | Removed or one line each (I1) |
| Counters | D22, Z7 | Fix in place keeps the history read and cache | Replaced by a journal count (I2) |
| EGM and the fetcher | D3, D4, D10, D11, D13, D14, K1, K11, K12, Y7, Y15, S2 (Alt I) | Bloat: persona adapters, a second job, a separate process, a trust step | Removed (I3); K1 and Y7 become one sentence or are not needed |
| Reviewer start | D2 | Architecture: a job-slot refactor that is not named | Avoided (I4) |
| Reviewer agent and hangs | D5, D6, D20, K2, Y8, C5 | Adds cases to the fallback chain | One rule (I5) |
| Link ownership | D12, K8 | Adds detection rules | Smaller rule (I6) |
| Code base for readiness | D7 | Risk of worktrees for each base | Cheap form (I8) |
| Document structure and style | S1, S3, S5, S10, S11, S12, Y1-Y3, Y6, Y9-Y14 | Mechanical, no bloat | Apply after I7 |
| Added sections | S4, S6, D9, Y4, Y5, K9 | Moderate bloat | Smaller after I1-I6 (I7, I9) |
| Small clarifications | K3, K7, K13, K14, K15, D17, D18, D19 | Cheap, a sentence each | Apply; for D19, ignoring the report is enough |
| Catalyst ideas | C3 (early review, jobs per node), C4 (`wg check` rules) | Each adds code and states | Do not adopt in version 1; C4 stays a future improvement |

## Status of the earlier zoom-out findings

| ID | Still applies | Note |
| --- | --- | --- |
| Z1 | Yes | Part of I3. D11 and S2 confirm it. |
| Z2 | Yes | Part of I3 and I6. D13 confirms it. |
| Z3 | Yes | Resolved by I3. If the fetcher stays, Z3 applies as written. |
| Z4 | Yes, now higher | D1, C2, K4-K6 show that the digest scope causes a Blocker. Raised to I1. |
| Z5 | Yes | Resolved by I3, because Part A no longer needs Part B. |
| Z6 | Yes | Replaced by I5, which D5 and D6 support. |
| Z7 | Yes, now higher | The 60-second match is also wrong, not only too detailed. Raised to I2. |
| Z8 | Yes | The critic confirmed the line references are correct today. They are still code-level detail in A1-A6. |
| Z9 | Yes | I4 makes the plan review start like the PR review, which helps the later unification. |

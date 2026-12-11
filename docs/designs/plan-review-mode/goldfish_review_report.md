# Goldfish Annotated Review Report

Status: resolved

**Target:** `docs/designs/plan-review-mode.md` (full file). Line numbers in the stage reports refer to the reviewed draft (1-1144), not the final doc.
**Inputs:** `consolidated_review_report.md` and the five stage reports in this folder.
**Resolution date:** 2026-12-10. The owner's answers came through the coordinator.

## How the findings were resolved

The author (the Elephant) classified each finding as PROPOSE FIX, CONTEST, ESCALATE or DECLINE. An item that changed a settled decision, or that rested on a fact the author had given wrongly, went to the owner in one grouped ask. Every other PROPOSE FIX was applied directly. The design doc was then rewritten in one pass.

## Escalated to the owner (decided 2026-12-10)

| # | Findings | Issue | Owner's decision |
| --- | --- | --- | --- |
| E1 | I2 | The "worker asks" counter counted moves `wg` did not make, but workers ask with `wg move` (worker-spec step 8). The author had told the owner the wrong fact. | Asks come from the journal: moves of task/spike nodes to `Needs <human>` while a worker dispatch is live. No Linear history read. (A10) |
| E2 | I3, Z1, C1 (Stage 5), S2 | Alternative I's "bridge release" con was false: the verifier accepts `skills/work-graph/**`. | The five moved skills ship in the signed release under `skills/work-graph/bundled/`; only EGM is fetched. (B1) |
| E3 | D3 | `structural.md` is a document-layout persona. | Graph review uses `design_critic` and `zoom_out` with the zoom-out standard. (A6) |
| E4 | D4 | Comprehension in a worker that read the code does not test the text alone. | The readiness review runs a code worker and a text-only worker in parallel. (A6) |
| E5 | I1, Z4 | Drop delta scope for a whole-graph review. | Contested by the author, kept by the owner; the defects (D1, R1, K5, K6, C2) are fixed instead. (A3, A7) |
| E6 | I5 | Drop the fallback and `degraded`. | Contested, kept; the fallback gets a time limit, then `wait human`; a one-CLI user gets a degraded reviewer. (A6, A8) |
| E7 | D9, T3 | No decision rule for the trial. | Thresholds stated; the rule gives a recommendation and the owner decides. (A10) |
| E8 | D14, Y16 | Upstream changes with no checksum. | Use the EGM release zip and check it against `SHA256SUMS` (a download check, not a trust check); no attestation; tarball fallback with no checksum. (B4, Risks) |

The author resolved one detail of E2 inside the decision: the bundled skill file is `SKILL.bundled.md`, and `wg` copies it as `SKILL.md` into the store, so an agent that scans the linked `work-graph` folder for nested skills cannot load them twice.

## Applied fixes (PROPOSE FIX)

| Findings | Fix in the doc |
| --- | --- |
| D1, R1, K5, K6, C2 (Stage 5), D21, Y8, I1 | Structure and text digests apart; `result` marks the digest recorded at start; description hash stored apart and checked by `wg dispatch`; state table with round 2 scope, contest handling and `capped`. (A3, A4, A7) |
| D2, R2, I4 | `launch()` takes a job row (`@effort`: no claim, no status move); the text says the PR reviewer is still started by hand. (A6, item 24) |
| S1, Y1, T1, R14, I11 | No person, company or host name in the doc or the working files; the owner is "the owner". |
| C1 (Stage 9) | A new extractor; one GitHub request per check. (B4, item 11) |
| S2, Y2, K16 | Each alternative has a technical reason; the wrong con is gone. |
| D5, D6, Y3, K2, Z6 | Reviewer rule with one installed CLI; fallback time limit; "agent" and "worker" defined; G2 reworded. (Terms, A6, A8) |
| D12, K8, C5, I6 | Ownership by `links.json`; one exact adoption rule; the plugin rule names the plugin in `requires.json`. (B3) |
| D10, D11, R11, R12 | Separate skill-update process with its own lock and 5-minute limit, after activation and rollback, from the current version's list; source builds. (B4) |
| D7, D8, I8 | Code read at `origin/<phase target>` with `git show`; `result` refuses a run with writes. (A6, A7) |
| S3, S4, S5, S6, S7, Y5, Y6 | Heading levels; a Risks and Mitigations section; Problem subsections; goal tags on CUJs; CUJ 8 for G5; exact `wg next` lines; the rollout text says what a release changes. |
| K1, K9 | A Terms section: EGM, Goldfish, persona, standard, agent, worker, and the work-graph terms with links. |
| K3, K4, K7 | Decision nodes at `full`; turning the mode on and off; the action for `do plan-review`. (Overview, A1, A9) |
| R3, R4, R5, R6, R7, R8, R9, R10, R13, R15 | Run-field names and rebuild; `wg run set` refusals; description normalization; command shape; coordinator agent source; `reviewer` role in `local/graph.rs` and config; metrics line in the contract; usage marker; runtime test server; each PR builds alone. |
| C2-C8 (Stage 9), K10, K15, T2 | Missing files added; canonical JSON defined; safe copy steps and the owner's export step; `ci.yml` `skill` job; test cases for counters, usage, doctor, update hold, failed sources; exact verification commands. |
| Z3, Z5, K12 | No default-branch rule; EGM pin by tag only; EGM store in its own PR before the mode. |
| Z2, D13 | Links serve the EGM design flow; the doc says no work-graph step loads `egm-*` by name and how EGM skills find their files. |

## Contested

| Findings | Reason |
| --- | --- |
| C3 (Stage 5), early readiness review | The owner chose a per-node gate over early review at the design draft's Technical Plan gate (Alternative E of the design doc). Kept as a future improvement. |
| C4 (Stage 5), mechanical checks in `wg check` | Kept as a future improvement; the owner chose both LLM reviews for version 1. |
| I10, doctor should only warn about MCP | The owner approved `wg doctor --fix` adding the server (Technical Plan gate); it adds one only when none exists and never signs in. |

## Declined (Nits, recorded)

Z7, Z8, Z9 (Stage 5); K11, K13, K14; the remaining critic and readiness Nits; I9. Each is either fixed in passing by the rewrite or a wording preference with no effect on the design.

## Counts

Escalated: 8 (all decided). Applied: every Blocker and Major not listed under Contested. Contested: 3. Declined: the remaining Nits. Open: 0.

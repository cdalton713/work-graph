# Consolidated Review Report (EGM, uninterrupted full flow)

**Target:** `docs/designs/plan-review-mode.md` (the reviewed draft: lines 1-1144; FeatureRange 1-842, DetailedRange 843-1144; the final doc's line numbers differ)
**Date:** 2026-12-10

## Stage status

| Stage | Reviewers | Status | Report | Blocker / Major / Nit |
| --- | --- | --- | --- | --- |
| 5 Initial Zoom Out | egm-zoom-out, egm-inventive-catalyst | completed | `zoom_out_report.md` | 0 / 7 / 6 |
| 6 Comprehension | egm-comprehension (document only) | completed | `comprehension_report.md` | 0 / 10 / 6 |
| 7 Critic | egm-design, egm-structural, egm-style | completed | `critic_report.md` | 4 / 19 / 15 |
| 8 Intermediate Zoom Out | egm-zoom-out | completed | `intermediate_zoom_out_report.md` | 3 / 4 / 4 |
| 9 Implementation Readiness | egm-implementation-readiness, egm-codebase-details, egm-style | completed | `implementation_readiness_report.md` | 4 / 22 / 9 |

No reviewer failed.

## Consolidated action items

### Blockers

| # | Action | Raw findings |
| --- | --- | --- |
| B1 | Define the gate state machine: a result must refuse a report when a scope digest changed during the review; define what a round 2 fix or contest does next and how `capped` stops round 3; keep the run-card fields out of the readiness digest (loop). | D1, R1, K5, K6, I1, C2 (Stage 5), D21, Y8 |
| B2 | Design how a reviewer job starts on the `@effort` row: `launch()` is private and node-scoped; the PR reviewer does not start through it today. | D2, R2, I4 |
| B3 | Remove person and company names from the public repository (design doc and working files). | S1, Y1, T1, R14, I11 |
| B4 | The worker-asks counter is wrong: workers ask with `wg move … "Needs <human>"`, which `wg` journals. | I2 |
| B5 | The EGM dependency and the five moved skills: the "bridge release" premise of Alternative I is false (paths under `skills/work-graph/` are accepted); persona fit (structural is a layout persona); comprehension cannot run in a worker that read code. | I3, Z1, C1 (Stage 5), D3, D4, S2 |
| B6 | Skill fetch: `update::extract` has no path rules to reuse (manifest-based); a new extractor is needed; API call count is wrong. | C1 (Stage 9) |
| B7 | Alternatives give no technical reasons; Alternative I's con is wrong. | S2, Y2, K16 |

### Major (grouped)

| # | Action | Raw findings |
| --- | --- | --- |
| M1 | Reviewer choice with one agent CLI; fallback time limit; G2 wording ("agent" = session vs CLI). | D5, D6, Y3, K2, I5, Z6 |
| M2 | Ownership by recorded links, not by link target; define the plugin rule. | D12, K8, C5, I6 |
| M3 | Background update: 60 s kill window, old binary's list, lock; rollback and dev builds. | D10, D11, R11, R12 |
| M4 | Reviewer reads code at the right commit; read-only enforced by a check. | D7, D8, I8 |
| M5 | Cost estimate and a decision rule for the comparison. | D9, T3, Y4 |
| M6 | Doc structure: headings, Risks section, Problem subsections, goal tags, exact `wg next` lines, scope of "changes nothing". | S3, S4, S5, S6, S7, Y5, Y6 |
| M7 | Define EGM, Goldfish, and work-graph terms (glossary or link). | K1, K9 |
| M8 | Behaviour details: escalate at `full`; mode turned on mid-effort; the `do plan-review` action. | K3, K4, K7 |
| M9 | Implementation detail gaps: run-field schema and rebuild; `wg run set` guard; description normalization; clap shape; roles in `local/graph.rs` and `wg.py`; contract fields for metrics/card; usage marker; test fixture; phase build order; missing files; canonical JSON; copy safety; CI file; tests; verification commands. | R3-R10, R13, R15, C2-C8 (Stage 9), T2, K10, K15 |
| M10 | Scope creep in part B (default-branch rule, pins and rollback semantics) and phase split (P2a EGM store first). | Z3, Z5, K12 |
| M11 | Digest design: split structural and text digests; scope tracking justified against whole-graph review. | Z4, C2 (Stage 5) |
| M12 | Readiness review on the critical path (early review of the next wave). | C3 (Stage 5) |
| M13 | EGM links: no flow step loads `egm-*`; plain links and `${CLAUDE_PLUGIN_ROOT}`. | Z2, D13 |
| M14 | Upstream changes with no checksum; EGM publishes `SHA256SUMS` and an attestation. | D14, Y16 |

### Nits

Z6-Z9, C4-C5 (Stage 5), K11-K15, the critic and readiness Nits, I8-I10: recorded in the stage reports.

## Traceability

Each raw finding ID above maps to the stage report that holds its full text: Z*/C1-C5 (Stage 5) → `zoom_out_report.md`; K* → `comprehension_report.md`; D*/S*/Y* → `critic_report.md`; I* → `intermediate_zoom_out_report.md`; R*/C1-C8 (Stage 9)/T* → `implementation_readiness_report.md`. The resolution of each item is in `goldfish_review_report.md`.

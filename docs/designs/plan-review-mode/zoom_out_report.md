# Goldfish Review Report

**Target:** `docs/designs/plan-review-mode.md` (`1-1144`)

## Reviewer Status

| Reviewer | Status |
| --- | --- |
| `egm-zoom-out` | completed |
| `egm-inventive-catalyst` | completed |

Severity count: 0 Blocker, 7 Major, 6 Nit. Both reviewers found the same main issue (the five moved skills come from an unsigned tarball). It is listed once.

Checked by the synthesizer: `cli/src/release/mod.rs:81-90` accepts each release path that starts with `skills/work-graph/`. The "bridge release" claim in Alternative I (line 746) is therefore wrong for a path under `skills/work-graph/`.

## Prioritized Findings (Blockers -> Major -> Nits)

## Section: egm-zoom-out

### Z1. The five moved skills come from an unsigned tarball, not from the signed release - Severity: Major
* **Reviewer Lens:** `egm-zoom-out` (the inventive catalyst found the same issue, see C1)
* **Affected Scope:** `Lines 514-515, 546-547, 596-600, 742-752, 928-937`
* **Discrepancy Description**: `work-graph` comes from the signed release (line 514). The other five skills of this repository come from an unsigned GitHub tarball at the same tag, through a second install path. This causes two problems:
  - Version skew. `wg update rollback` does not touch the store (lines 546-547). File 7 updates the `work-graph` source only after an activation (line 936), not after a rollback. After a rollback, `work-graph` is at N-1 and its sibling skills stay at N. This breaks the reason for the `wg-tag` rule, "the skills match the `wg` that tested them" (line 598).
  - Wrong premise. Alternative I (line 746) says that new paths need a bridge release. The verifier accepts each path under `skills/work-graph/` (`cli/src/release/mod.rs:83`). The concepts brief lists "Bundle under `skills/work-graph/bundled/`, no bridge release". The design does not state this option or why it was rejected.
* **Rationale & Recommendation**: Ship the five skills inside the release under `skills/work-graph/` and link them from `current/`, the same as `work-graph`. Then a `wg` rollback also rolls them back. Use the fetcher, store, ref rules and pins for EGM only. If the owner keeps "one fetcher for every skill" (brief, resolved item 6), correct Alternative I and make `wg update rollback` resync the `work-graph` source.

### Z2. Every `egm-*` skill is linked into both agents, but no step loads an EGM skill by name - Severity: Major
* **Reviewer Lens:** `egm-zoom-out`
* **Affected Scope:** `Lines 61-65, 367-377, 516, 550-553, 566-568, 920-922`
* **Discrepancy Description**: In A6 the plan reviewers read EGM persona and standard files by absolute path from `skills/egm/current/`. A search of `skills/` and `README.md` finds no reference to "egm" or "goldfish". The links are the only reason for the "Claude plugin of the same family" ownership rule (lines 566-568), the `claude plugin list` check (line 921), and most of the collision cases in B3.
* **Rationale & Recommendation**: Install EGM into the store only, as read-only data for the specs, and make no links for it. This removes the plugin-family rule and its check. Change overview line 64 to say that EGM is a data dependency, not a skill that the flow loads.

### Z3. Part B is close to the "general skill package manager" that the Non-Goals exclude - Severity: Major
* **Reviewer Lens:** `egm-zoom-out`
* **Affected Scope:** `Line 118; lines 579, 599, 622-636, 889`
* **Discrepancy Description**: stax is removed (line 520). If Z1 is accepted, only one source is fetched (EGM). These features then have no user: the `default-branch` ref rule (lines 599, 889), SHA pins (line 634), `--rollback` that also pins (lines 635-636), `--uninstall` (line 579), and `auto_update` with a pin per source (lines 622-636).
* **Rationale & Recommendation**: For version 1, keep the EGM fetch at its latest release, `current` and `previous` with automatic rollback when a check fails (G7), and `WG_UPDATE=off` and `update-hold` as the off switch. Remove `default-branch`, SHA pins, manual rollback with a pin, and `--uninstall` until someone needs them. If owner decision item 3 (a pin per skill) stays, keep a tag pin only.

### Z4. Graph-review scope tracking keeps much state to narrow a review that reads the whole plan - Severity: Major
* **Reviewer Lens:** `egm-zoom-out` (related to C2)
* **Affected Scope:** `Lines 272-302, 358, 798`
* **Discrepancy Description**: The design adds three digests (node, phase, readiness, which includes the issue description hash). It also adds neighbour expansion, and phase expansion triggered by merge points, ship points, `ops` nodes and edges that cross phases. But the graph reviewer reads all of `PLAN.md` and `plan.json` (lines 358, 798). The narrow scope changes only which nodes are held. `load.rs:256` already hashes `plan.json`.
* **Rationale & Recommendation**: State why this simpler rule is not sufficient: "`plan.json` changed, so review the whole graph and hold only nodes not yet dispatched". If the reason is "do not hold unrelated nodes", keep the node digest and remove the phase digest and the phase-expansion rules. Brief item 4 records the delta scope as an owner decision, so this finding asks for a stated rationale, not necessarily a change.

### Z5. P4 depends on all of P2, but it needs only the EGM copy - Severity: Major
* **Reviewer Lens:** `egm-zoom-out`
* **Affected Scope:** `Lines 857-858`
* **Discrepancy Description**: P2 contains four parts: the store, link ownership, the update cycle, and the Linear MCP checks. Plan-review mode needs only an EGM tree at a known path. The dependency puts the part of Part B with the most risk (links and ownership, B3) on the critical path of Part A.
* **Rationale & Recommendation**: Split P2 into P2a (store, EGM fetch and check) and P2b (links, ownership, `doctor` MCP and skill lines). Make P4 depend on P2a and P3 only.

### Z6. The timeout chain has three steps and the gate has five terminal states - Severity: Nit
* **Reviewer Lens:** `egm-zoom-out`
* **Affected Scope:** `Lines 435-454`
* **Discrepancy Description**: On a timeout, the design does one retry, then starts a fallback worker with a different agent and records `degraded`, with a supervised variant of each step. This handles a failure that nobody has seen yet. The owner chose it (brief, resolved item 3).
* **Rationale & Recommendation**: Keep it if the owner wants it. Otherwise use "time out, one retry, `wait human`" for version 1. This removes the `degraded` state and the fallback path.

### Z7. The worker-ask counter depends on a 60-second match, and the page gets a metrics block that is optional - Severity: Nit
* **Reviewer Lens:** `egm-zoom-out`
* **Affected Scope:** `Lines 116, 471, 477-484, 1088`
* **Discrepancy Description**: To find whether `wg` made a move, the counter matches Linear history to the journal within 60 seconds and caches the result in `.wg/metrics-cache.json`. This is implementation detail in an architecture table. Line 116 says that people compare the counters by hand. The page metrics block (file 25) is page work that a comparison by hand from `wg status --metrics` does not need.
* **Rationale & Recommendation**: Move the 60-second rule to the file entry of P3. Think about moving the page block to a later improvement, so that G5 needs only `wg status`.

### Z8. The Technical Plan goes down to code level - Severity: Nit
* **Reviewer Lens:** `egm-zoom-out`
* **Affected Scope:** `Lines 237, 274-277, 306-307, 347-350`
* **Discrepancy Description**: The architecture sections name source line numbers (`actions.rs:668`, `:684`), a function path (`live_loop.rs::levels`), exact run-field names and the hash inputs. Line numbers become wrong at the first edit.
* **Rationale & Recommendation**: In A1-A6, describe the gate position ("before the task and spike dispatch decisions in `Actions::read`") and the state it keeps. Move field names and hash inputs to files 17-19.

### Z9. A second review state machine runs next to the PR review - Severity: Nit
* **Reviewer Lens:** `egm-zoom-out`
* **Affected Scope:** `Lines 404-438, 838-839`
* **Discrepancy Description**: Plan review gets its own code for rounds, dispatch-id checks, result checks and terminal states. The PR review keeps the same rules in prose (`review-and-merge.md` lines 12-18). Future Improvements names a unified gate, but this design builds the second state machine first, which makes the later unification larger.
* **Rationale & Recommendation**: Accept for version 1. Put the round, dispatch-id and result checks in `plan_review.rs` behind a small interface that the PR review can use later. Do not build the full gate for all kinds now.

**Checks that passed:** the design addresses the root problem (defects found before dispatch, lines 42-59). It reuses the label-level pattern in `levels.rs`, `launch()` at `jobs/launch.rs:221`, the `update` fetch helpers (`update/mod.rs` lines 107-250) and the `## Design` read in `wg dispatch` (`launch.rs:650`). The mode is off by default, as AGENTS.md requires.

## Section: egm-inventive-catalyst

The inventive catalyst found five false compromises. None blocks the design.

### C1. Signed install against fresh skills is a false compromise for the five moved skills - Severity: Major
* **Reviewer Lens:** `egm-inventive-catalyst` (same issue as Z1)
* **Affected Scope:** `Lines 512-515, 638-641, 742-752, 785-788`
* **Discrepancy Description**: Alternative I rejects bundling for two reasons. "New paths need a bridge release" is wrong: the verifier accepts `skills/work-graph/bundled/<name>/` today (`cli/src/release/mod.rs:83`). "A file that a skill writes in a signed generation breaks the next update" does not apply if `wg` copies the files into the store and does not link into the generation. The signed release already gives both properties for these five skills.
* **Rationale & Recommendation**: Segment by trust domain. Ship the five skills under `skills/work-graph/bundled/` in the signed release. At activation, copy them to `~/.local/share/work-graph/skills/work-graph/<tag>/`. Remove the `work-graph` tarball source, so only EGM is a network source. As an option, add a pinned EGM commit SHA to `requires.json` as a "tested-with" default; the daily check then reports "upstream newer than tested" and does not move `current` without approval. Costs: a larger release archive; a fix to one of the five skills needs a `wg` release (which the ref rule at line 598 already implies); a pinned EGM SHA needs a bump in each release.

### C2. One node digest mixes structure and text - Severity: Major
* **Reviewer Lens:** `egm-inventive-catalyst` (related to Z4)
* **Affected Scope:** `Lines 274-297, 319`
* **Discrepancy Description**: The node digest hashes `acceptance`, `owns` and `shares` together with `kind`, `phase`, `lane` and edges. The graph review checks only structure. A change to acceptance text only (for example a fix after a readiness finding) changes the node digest, starts a new graph review of the node and its neighbours, and holds their dispatch. The readiness digest contains the node digest, so an edge change on a neighbour also makes a text review stale. This makes a loop: a readiness fix starts a graph review, which runs before the readiness check (A5, line 319).
* **Rationale & Recommendation**: Split the digest. A structural digest (`kind`, `phase`, `lane`, `role`, `by`, edges) controls the graph review. A text digest (`acceptance`, `owns`, `shares`, card body hash, description hash) controls the readiness review. Each review goes stale only when its own inputs change. Costs: two digest fields per keymap entry and in the oracle; each field must go into the correct digest.

### C3. The readiness review wait stays on the critical path of each wave - Severity: Major
* **Reviewer Lens:** `egm-inventive-catalyst`
* **Affected Scope:** `Lines 320-323, 704-713, 800-801, 836-837`
* **Discrepancy Description**: Alternative E rejects early review of wave N+1 because the review "can go stale and run twice". But the A4 readiness digest and the description-hash refusal in `wg dispatch` already find a stale review for each node. Also, the gate per node (line 321) helps only after the single job for the wave returns. Until then the slowest node holds every node of the wave, which is the defect that Alternative E names.
* **Rationale & Recommendation**: Start the readiness review of the planned next wave (or of each refined node that is not dispatched) while the current wave runs. Let the digest decide at dispatch time if the result is still current. As an option, run one reviewer job per node or per small group, so that each node is released when its own report arrives. Costs: some wasted reviews when wave N changes nodes of N+1; more concurrent reviewer jobs; jobs per node lose the view across nodes (shared assumptions, overlapping `owns`).

### C4. Mechanical graph checks go to an LLM reviewer - Severity: Nit
* **Reviewer Lens:** `egm-inventive-catalyst`
* **Affected Scope:** `Lines 358-362, 833-835`
* **Discrepancy Description**: Version 1 sends checks such as "missing `ops` node for a deploy" and "phase that does not end in a shippable state" to an LLM job, with its cost and gate wait. `wg check` already has a `warn` rule tier (`graph.md` line 94) and already rejects a node that cannot reach the ship point.
* **Rationale & Recommendation**: Move the deterministic checks into `wg check` warn rules in P4. Give those warnings to the graph-review spec as input, and let the LLM review only the semantic gaps (needless edges, expand/migrate/contract intent). Costs: more rule code in the Rust CLI and the Python oracle, with parity tests; possible false warnings on unusual graph shapes.

### C5. A hung reviewer is found only by a 30-minute wall clock - Severity: Nit
* **Reviewer Lens:** `egm-inventive-catalyst`
* **Affected Scope:** `Lines 90-92, 442-451, 801; CUJ 4`
* **Discrepancy Description**: A reviewer that crashes in minute 1 holds the gate for 30 minutes. The retry can take 30 more minutes before the fallback. The worst case is about 90 minutes.
* **Rationale & Recommendation**: Let `wg next` also read the liveness of the reviewer job through the `launch()` path (for example, a process exit with no `worker_done`). On a dead job, retry at once. Keep the 30-minute limit only for a job that is alive but stopped. Costs: one more job-status read, which couples `wg next` to the agent-host layer that the design keeps abstract (line 343); a false "dead" signal starts an unnecessary retry.

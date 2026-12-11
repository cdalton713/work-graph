# Plan-review mode and bundled required skills (work-graph)

* **Author:** work-graph maintainers
* **Date:** 2026-12-10


> **Historical.** This brief records the brainstorm. Where it differs from `../plan-review-mode.md`, the design doc wins. Replaced later: Resolved item 6 and Owner decisions 2–3 (the moved skills are bundled in the signed release; no default-branch rule; see `goldfish_review_report.md` E2), the single digest of item 4 (now a structure digest and a text digest), `degraded` as a terminal state (now a flag), and Suggested staging (now P1–P4).

## Overview

The concept has two parts.

- **(A) Plan-review mode.** A per-effort switch (a `plan-review` project label group). When it is on, `wg next` holds dispatch behind two fresh-context reviews by the agent that is not the coordinator: a graph review after each `wg load --apply` that changes nodes or edges, and a review of each wave before its first dispatch. The coordinator resolves the findings (PROPOSE FIX / CONTEST / ESCALATE), with at most one re-review. Counters record the effect so that on and off can be compared.
- **(B) Required skills and MCP servers, installed and updated from upstream.** `wg` installs each skill that the flow loads from its own upstream source, keeps it updated on `wg`'s background update cycle, and links it into `~/.claude/skills` and `~/.agents/skills`. EGM comes whole from google/elephant-goldfish-model, the stax skill text from cesarferreira/stax, and the owner's own skills and forks (gh-close-review-loop, code-review, grilling, diagnosing-bugs, resolving-merge-conflicts, stax) from the public work-graph repository, where they move. A same-name skill that the user manages is never overwritten or linked twice. `wg doctor` checks every skill, Orca's own skills, and the Linear MCP server. (This replaces the first concept, "bundled in the signed release, offline": see "Owner decisions after the Goldfish review".)

Seven reviewers examined the concept in BRAINSTORM mode and checked its claims against the code. All seven completed. They agree that the concept fits the repository, but that it conflicts with three existing contracts: the "only review gate is the merge" rule, the term "wave review", and the release manifest verifier. They also agree that the gate state, the trigger, and the measurement are not yet defined well enough to build.

## Analysis

### Reviewer status

| Reviewer | Role title | Status |
| --- | --- | --- |
| `egm-design` | UX & Design Critic Brainstormer | completed |
| `egm-codebase-details` | Codebase Details Brainstormer | completed |
| `egm-zoom-out` | Zoom-Out Strategist Brainstormer | completed |
| `egm-comprehension` | Comprehension Brainstormer | completed |
| `egm-implementation-readiness` | Implementation Readiness Brainstormer | completed |
| `egm-structural` | Skeptical Architect Brainstormer | completed |
| `egm-inventive-catalyst` | Inventive Catalyst Brainstormer | completed |

### Strongest objections

The reviewers raised many overlapping points. They are merged below and ordered by severity. The lenses that raised each point are given in brackets.

**Blockers**

1. **The concept conflicts with the current review contract and its names.** `skills/work-graph/SKILL.md` lines 31-32 say that reviews never stop other work and that the only review gate is the merge request of the reviewed PR. Plan-review mode adds a dispatch gate, and a coordinator that reads the current skill will follow the old rule. Also, `references/terms.md` line 10 and `references/review-and-merge.md` already use **wave review** for the per-PR code review after code done, with the run fields `review`, `review_round` and `review_dispatch`. The concept uses the same name for a different review before dispatch. The two gates will be mixed in `wg next` lines, run fields, counters and talk. Give the new reviews their own names (for example "graph review" and "readiness review"), their own run fields, and their own `wg next` lines in `contract.json`, and change the gate rule in SKILL.md. [design, comprehension]

2. **An older wg will refuse the release that carries the bundle.** Self-update verifies the new manifest with the installed binary. `release::verify_manifest` (`cli/src/release/mod.rs:81-90`) accepts only `wg`, `skills/work-graph/...` and `orca-plugin/...`, and `Manifest` has `deny_unknown_fields` with `schema == 1`. An archive with `skills/code-review/...` or `vendor/egm/...`, or a new `licenses` field, is rejected on every machine, and self-update stops. Either put all bundled content under `skills/work-graph/` (for example `skills/work-graph/bundled/...`) with schema 1 and no new fields, or ship a bridge release first. Add a test that the current verifier accepts the new archive. [implementation-readiness]

3. **Files written at run time break later updates and rollback.** `inspect_generation` (`cli/src/update/mod.rs:163-205`) rejects any added or changed file in a generation folder. EGM ships Python scripts, so `__pycache__` or any file a skill writes in its own folder makes the next update and the rollback fail with "local changes". The bundled trees must be read-only data. [implementation-readiness]

4. **The gate state has no defined home, and the trigger cannot be detected.** The two reviews act on the effort and on a wave, not on one node. The concept names no field for their state, so it can live only in the coordinator's context and is lost at a compaction or restart. `cli/src/workflow/load.rs` hashes node cards only and stores no digest of nodes and edges, so "a load that changes nodes or edges" and "the delta since the last review" cannot be computed. All lenses that looked at state asked for the same fix: put gate fields on the `@effort` run row (journaled), store a hash of the reviewed graph (node keys, kinds, phases, edges), accept a report only when its dispatch id matches (the `review_dispatch` rule), and refuse a "clean" result whose hash is no longer current. [design, codebase-details, comprehension, structural, implementation-readiness]

5. **The order at autonomy `supervised` contradicts itself.** `references/autonomy.md` line 14 says the human approves the graph before `wg load --apply`. The concept runs the graph review after `wg load --apply`, and also says that at `supervised` the review runs first. A review after the load also means Linear already holds the unreviewed graph, and each fix needs another load. The design must fix one order per autonomy level, for example a review of the local `plan.json` before `--apply`. [comprehension]

6. **A project label child named `on` can collide.** A workspace has one project label per name, which is why the review labels are `review:<level>`. Use `plan-review:on`, parse it like `Level::parse_label`, and add a test that it does not match the `review:` prefix logic. [comprehension, implementation-readiness]

7. **The gate code becomes a brittle state machine.** `wg next` is one long `if`/`return` chain in `cli/src/automation/actions.rs`, and the PR-review gate already has its own round and dispatch states. Two more gates, each with dispatch, rounds, a re-review cap and escalation, must also be copied into the Python oracle. The interaction with a replan during a pending review, a wave that starts during a graph review, and an abandoned review dispatch is not defined. Define one generic review gate (subject, dispatch field, round field, round cap, terminal states) with a state table, and use it for all review kinds. [structural]

**Major**

8. **A reviewer that hangs blocks the whole wave.** Today a failed review blocks one PR. The concept has no time limit, so a reviewer that stops or loses its Orca reply stops dispatch for every node of the wave. Add a time limit, use the existing job recovery, show gate kind, dispatch id and age in the `wait` line, gate per node where possible, and give a fallback (same spec in a fresh context of the coordinator's agent, recorded as `degraded`, or `wait human` at `supervised`). `wg doctor` should check that the reviewer agent can start before the effort begins. [design, codebase-details, inventive-catalyst]

9. **The measurement cannot answer its question.** "Compare on vs off by hand after 2-3 efforts" has no baseline, because efforts differ in size and domain and the counters run only when the mode is on. "Worker Needs-human asks" is counted nowhere today. `wg usage` puts reviewer sessions in with implementation workers, so the cost side is not measured. Record the counters on every effort from the first release, derive outcome counts from the journal, record reviewer time and job counts, keep metrics apart from gate state (some cleanup removes run-field rows), and state the decision rule before the trial. [design, codebase-details, zoom-out, comprehension, structural, implementation-readiness]

10. **Path coupling to EGM and to user-managed skills.** The reviewer specs "point at the installed EGM persona files". EGM's folder layout and persona names are not a published interface. If install skips a user-managed EGM or `code-review`, the flow runs a version whose files or output contract wg does not control, and fails late inside a worker. Several EGM skills also read `${CLAUDE_PLUGIN_ROOT}`, which is not set when the skill is a plain link. Point reviewer specs at the bundled, pinned path, keep a manifest of role-to-file paths checked at release build and by doctor, or copy the few persona paragraphs into wg's own specs with the Apache-2.0 notice. [design, comprehension, structural, implementation-readiness, zoom-out]

11. **Self-update and rollback do not manage the skill links.** `activate` and `rollback` change only `current` and `previous`. A skill added in a later release is never linked, a removed one leaves a broken link, and a rollback to a version before the bundle leaves broken links. Links must go through `current/`, a reconcile step must run after install, update and in doctor, and an uninstall path is needed. Install must also adopt the link users already made by hand from the README (a symlink whose target is inside `~/.local/share/work-graph`). [implementation-readiness, structural, comprehension]

12. **Version skew between the page and wg.** The page deploys apart from wg releases. A page with the toggle can let a user turn on a mode that an older `wg next` ignores. A `contract.json` change also shows the contract mismatch banner until both sides update. Use the `*_seen` pattern (`plan_review_seen`), show "on, not yet applied" until wg reports support, send the toggle as a label write plus `next` (no new link command), and roll out in the order wg release, `wg contract --write`, page deploy. [implementation-readiness, codebase-details]

13. **Token cost grows with wave size.** The wave review reads every node's text and its code. A large wave can pass one context window, and a reviewer that skipped nodes still says "clean". Limit nodes per reviewer job, give each reviewer only the files that `owns`/`shares` name, run the three personas in one job, and refuse a result that does not list every wave key. [design]

14. **Findings and resolutions leave no trail.** The coordinator wrote the plan and also settles each finding alone, and CONTEST lets it dismiss a finding with no second view. Write one evidence file per review (findings, class, resolution, before and after hashes), post a summary comment, and give each terminal state its own name (`clean`, `resolved`, `capped`, `escalated`) so that a capped pass is not counted as clean. [codebase-details, comprehension, inventive-catalyst]

15. **Other gaps.** The project-label reads use `labels(first:50)` with no pagination, so more groups move toward a silent loss of a label. A failed label read must not count as "off". Turning the mode on or off in the middle of a wave has no defined behavior, and `Level::set` has no remove path. A new `reviewer` role must be added to both `ROLES` lists at once, or not added. The Python oracle and `wg contract --write` must be in the rollout tasks. [design, codebase-details, implementation-readiness, structural]

### Inventive contradictions

The Inventive Catalyst found six contradictions. Other lenses reached some of the same resolutions.

| Contradiction | Resolution pattern |
| --- | --- |
| Plan safety against dispatch delay and token cost | Review wave N+1 while wave N runs, stored with a content fingerprint, so the gate is usually already open. Move the mechanical graph checks into `wg check` warn rules so the LLM reviews only what rules cannot see. |
| Small delta scope against defects that cross phases | Set the scope from the type of change: delta for a change inside one lane; full phase or full graph when the change touches a merge point, ship point, `ops` node, phase target or cross-phase edge. Skip nodes whose hash did not change. |
| On/off comparison against the data needed (open question 1) | A non-blocking `plan-review:shadow` value. Reviews run and record findings but gate nothing. Later failures are matched to findings on the same node, which gives a per-class hit rate and answers open question 1 inside each effort. |
| Hard gate against reviewer availability | Time limit and fallback to a fresh-context review by the coordinator's agent, recorded as `degraded`. Doctor checks the reviewer agent at setup. |
| Respect user skills against a predictable flow | Load flow-internal skills by absolute path from the vendor folder, not by name lookup. Only `work-graph` gets a link. A config override names a user fork on purpose. This removes collisions and double loads. |
| Coordinator self-resolution against reviewer independence | The one re-review sees each CONTEST with its reason. If the reviewer keeps the finding, it becomes ESCALATE. |

The Inventive Catalyst found no false compromise in a separate `plan-review` group or in `effort.agents` as the place for the role override.

### Ideal Final Result

The gate is almost always already open when a wave becomes ready, so the human sees no delay. Deterministic rules in `wg check` catch the structural faults, and an LLM reviews only what rules cannot see. Each review covers the smallest scope that can still see every defect the change could cause. The mode measures its own value on real efforts, by failure class. A reviewer failure cannot stop a wave, and each fallback shows in `wg status`. `wg install` writes one link, never meets a name collision, and the flow always runs the skill versions it was tested with.

## Owner decisions after the Goldfish review (2026-12-10)

The owner answered the open questions after the reviewers ran. Two answers change part (B); the reviewer findings below were written against the first concept and are read in that light.

1. **Failure types.** Target all four: worker Needs-human asks, wrong or missing edges, missing `ops` nodes, and verification commands that prove nothing. This is no longer an open question. The counters (decision 9) show which ones the mode catches.
2. **gh-close-review-loop and the owner's other skills.** gh-close-review-loop is shared under MIT. Every skill and MCP server that the flow needs must be available to other users. The owner's private skills repository is private, so it cannot be the source. The public work-graph repository becomes the source of truth for the owner's skills and forks that the flow loads: `skills/<name>/` next to `skills/work-graph/` (gh-close-review-loop, code-review, grilling, diagnosing-bugs, resolving-merge-conflicts, and the stax skill, which is the owner's own text with a copy of upstream `skills.md`). The owner's private skills repository then links or syncs them from there, so one copy exists. That change belongs to `~/.agents` (owned by another agent setup) and is a follow-up step, not part of this design.
3. **Install and update from upstream (replaces "bundled, offline").** `wg` installs each required skill from its upstream source and keeps it updated by itself: on `wg install`, on `wg doctor --fix`, and on `wg`'s existing daily background update check. Upstream is the skill's own repository, at its latest release tag where one exists (EGM: tags `v0.x`; stax: release tags; work-graph: `wg-v*` release tags), else the default branch at a recorded commit. An update downloads into a new versioned folder, switches a symlink, keeps the last good copy, and rolls back when a check fails. Offline, `wg` keeps the installed copy and says so. A user turns auto-update off, or pins one skill, in the config. `wg` records the source and the commit of each install so that `wg doctor` can show it. The install stays simple: no trust ceremony beyond what a release install already has.
4. **MCP servers.** The only MCP server the flow needs is the Linear MCP server (workers and the coordinator read and write issues and comments through it: `references/worker-spec.md`, `references/recovery.md`, `references/coordinator.md`). `wg doctor` checks that Claude Code and Codex each have it, and `wg doctor --fix` adds it (`claude mcp add` at user scope; `[mcp_servers.linear]` in `~/.codex/config.toml`). Sign-in stays with the user.
5. **Orca's skills.** `orca-cli` and `orchestration` still come with Orca. `wg doctor` checks them and names Orca as the fix.

Effect on the reviewer findings: Blocker 2 (the release verifier refuses new archive paths) and Blocker 3 (files written in a signed generation folder) no longer apply to third-party skills, because they leave the release archive. They still apply if the owner's skills ride in the `wg` release; the design must pick between that and a fetch from the work-graph repository at the matching tag. Finding 10 (path coupling to EGM) and finding 11 (links after update and rollback) apply with more weight, because skills now update apart from `wg`.

## Goals vs. Non-Goals

**Goals**

- Find plan defects (wrong or missing edges, missing ops nodes, phases that do not end shippable, expand/migrate/contract gaps, text a worker cannot act on, verification commands that prove nothing) before workers start.
- Keep the human out of approval, except at autonomy `supervised`.
- Give each gate a durable, journaled state that survives a coordinator restart and refuses stale results.
- Measure whether the mode reduces worker asks and blocking findings, and at what cost, with data from efforts with the mode on and off.
- Remove the manual `ln -s` step. Install and update every required skill from upstream, record its source and commit, and make `wg doctor` report missing, outdated, or user-managed skills and the Linear MCP server.
- Make every skill and MCP server the flow needs available to users without the owner's private `~/.agents`.
- Keep self-update and rollback working on every installed version.

**Non-Goals**

- A human approval step for graphs or designs at `full` or `standard`.
- Replacing the existing per-PR wave review or its Blocking/Notes contract.
- Managing the user's own skills: install never overwrites or removes a skill it does not own.
- Installing Orca's `orca-cli` and `orchestration`.
- A general package manager: `wg` installs only the fixed list of skills that the flow needs (several lenses warn that (B) drifts toward this).
- The change in the owner's private skills repository (a follow-up step for its owner).

## Alternatives Weighed

| Alternative | Raised by | For | Against |
| --- | --- | --- | --- |
| New `plan-review` label group (the concept) | concept; supported by inventive-catalyst | Levels and a `shadow` value can come later with no migration. Clear switch on the page. | Fourth copy of level code in Rust, TS, Python and contract unless levels become data-driven first. |
| Map plan review onto `review:thorough` | zoom-out | No new label, page control or contract change. | Couples two separate choices; a user cannot have thorough PR review without plan review. |
| `effort.plan_review` field in plan.json | zoom-out | No Linear or page work. | No page toggle; outside the existing levels pattern. |
| Measure first, gate later | zoom-out | Builds only the gate that fixes the largest failure. Answers open question 1 before spending. | Delays any protection by several efforts. |
| Shadow mode (`plan-review:shadow`) | inventive-catalyst | Per-class hit rate from each effort; answers open question 1. | Full reviewer cost with no protection. |
| One review only (wave readiness) in version 1 | zoom-out | Targets worker asks directly; less gate state; no delta logic. | Graph defects (edges, ops nodes) wait for a later version. |
| Move mechanical graph checks into `wg check` | zoom-out, inventive-catalyst | Zero tokens, deterministic, smaller LLM review. | Rules need maintenance and can warn falsely; contract change. |
| Generic review gate for all review kinds | structural | One state machine and one test table for graph, wave and PR review. | Refactors the existing PR-review gate before the feature. |
| Copy persona text into wg specs instead of vendoring all of EGM | zoom-out, structural | No dependency on EGM's layout; smaller archive. | Loses EGM updates; must keep the Apache-2.0 notice. |
| Load flow skills by absolute path, link only `work-graph` | inventive-catalyst | No collisions, no double loads, tested versions always run. | Reference text changes; relies on the agent reading a file, not a native skill load. |
| Doctor checks only, link only `work-graph`, bundle later if needed | zoom-out | Smallest (B); settles open question 2 as a warning. | Users still install third-party skills by hand. |
| Bundle under `skills/work-graph/bundled/` with manifest schema 1 | implementation-readiness | No bridge release; current verifiers accept it. | Unusual tree layout. |
| Bridge release that accepts new prefixes | implementation-readiness | Clean layout. | Two releases; a documented minimum version. |

## Key Decisions & Staging for Next Steps

**Decisions the design must make before a spec**

1. Names: the new reviews get names and run fields that do not collide with "wave review" and `review*`. SKILL.md lines 31-32 change to allow the new gate.
2. Gate state: fields on `@effort`, a stored hash of the reviewed graph, dispatch-id matching, terminal states (`clean`, `resolved`, `capped`, `escalated`, `degraded`), and the behavior of a load or a mode change while a gate is open.
3. Gate scope and failure: per wave or per node; time limit; fallback reviewer; what happens after the re-review cap.
4. Order at each autonomy level, in particular whether the graph review runs on the local `plan.json` before `--apply`.
5. Label form `plan-review:on` (and whether to add `shadow`), and whether level axes become data-driven first.
6. Version 1 scope: both reviews, or the readiness review first with `wg check` warn rules for the mechanical graph checks.
7. Source and layout for (B): where the owner's skills ship from (the `wg` release under `skills/work-graph/`, or a fetch of the work-graph repository at the tag that matches `wg`), the upstream ref rule for each source, the install folder and its read-only rule, the update and rollback steps, offline behavior, and the config for auto-update off and per-skill pins.
8. Skill loading: links into both skills folders, or absolute paths from the vendor folder with only `work-graph` linked. Links go through `current/`, with reconcile on install, update, rollback and doctor, and an uninstall path.
9. Measurement: counters on every effort, metrics apart from gate state, reviewer cost recorded, and a decision rule stated before the trial.

**Resolved in the Step 3 iteration (the owner, through the coordinator, 2026-12-10)**

1. Names and gate rule: the new reviews are the **graph review** and the **readiness review**, with their own run fields on the `@effort` row and their own `wg next` lines. SKILL.md's rule "the only review gate is the merge request" changes to name this dispatch gate. The page toggle's helper text names both reviews in plain words (graph review after the plan loads, readiness review before each wave starts) and says what they cost.
2. Order: the graph review runs after `wg load --apply`. The gate holds dispatch, not the load. At `supervised`, the human's graph approval moves to after the load and the graph review, before the first dispatch.
3. Hung reviewer: a time limit (default 30 minutes), then one retry, then a fallback review by the coordinator's own agent, still as a new Orca worker with a fresh context, never inside the coordinator session. It is recorded as `degraded`, and `wg next` and the page show "degraded". At `supervised`: wait for the human. Terminal states: `clean`, `resolved`, `capped`, `escalated`, `degraded`.
4. Gate state and delta: `wg load --apply` stores a digest of each node (kind, phase, lane, edges, acceptance, owns, shares). The graph review covers the changed nodes and their direct neighbours, and the whole phase when a merge point, ship point, `ops` node, phase target, or cross-phase edge changed.
5. Measurement: the counters run on every effort, with the mode on or off, from the first release. No shadow mode in version 1.
6. Skill source: one fetcher for every skill, and no change to the release archive. The owner's skills come from the work-graph repository at the tag of the installed `wg`; EGM and stax at their latest release tag. Links go into both skills folders (not absolute-path loading).

7. Changed at the design draft's Technical Plan gate (2026-12-10): stax is not a `wg` source. stax installs and updates its own skill with `st skills update`, as Orca does for its skills, and `wg doctor` checks it. The owner's own stax fork has company-specific notes and stays in their private repository. This replaces "stax at their latest release tag" in item 6 and the stax entries in "Owner decisions" item 2.

**Open questions**

None from the concept: the owner answered both on 2026-12-10 (see "Owner decisions after the Goldfish review").

**Suggested staging**

1. Counters on every effort from existing data (journal, run fields, `wg usage` with a reviewer role), and `wg check` warn rules for the mechanical graph checks.
2. `wg doctor` skill checks and self-linking of the `work-graph` skill through `current/`.
3. Generic review gate and the plan-review label, starting with the readiness review (or shadow mode), with the rollout order wg release, `wg contract --write`, page deploy, and the Python oracle updated in the same change.
4. Graph review with scope by change type.

Part (B) is now needed before plan-review mode can run for other users, because the reviewers read EGM files. Stage 2 therefore grows to: move the owner's skills into the work-graph repository, add the upstream installer and updater, and add the `wg doctor` checks for skills and the Linear MCP server.

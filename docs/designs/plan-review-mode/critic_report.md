# Goldfish Review Report

**Target:** `docs/designs/plan-review-mode.md` (`lines 1-842`; the Detailed Implementation Plan from line 843 is out of scope)

## Reviewer Status

| Reviewer | Status |
| --- | --- |
| `egm-design` | completed |
| `egm-structural` | completed |
| `egm-style` | completed |

**Counts after deduplication:** 4 Blocker, 20 Major, 18 Nit.

IDs: `D` = egm-design, `S` = egm-structural, `Y` = egm-style. When two or more reviewers reported the same problem, this report gives one finding and lists the other IDs under "Also reported as".

The reviewers checked these claims against the code, and the code agrees with them: the dispatch branches at `cli/src/automation/actions.rs` lines 668 and 684, `live_loop.rs::levels`, `update::extract`, `update::on_start`, `journal.rs::record_status`, the `SKILL.md` line 31 text that lines 267-269 cite, `load.rs` hashes only the node card body, and `wg usage` has three roles today (coordinator, worker, other).

## Prioritized Findings (Blockers -> Major -> Nits)

### D1. A reviewer's result can mark unreviewed changes as reviewed, and the review loop has no defined end - Severity: Blocker
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 89-92, 281-288, 404-416, 430-437`
* **Discrepancy Description**:
  * `result` sets `graph_seen` / `readiness_seen` to the node's *current* digest (line 415). If the coordinator runs `wg load --apply` while a reviewer runs, the nodes get new digests, and `result` marks those new digests as reviewed. The spec-hash check (line 412) covers only the spec file, not `plan.json`. So the promise in G4 to refuse a stale report does not hold.
  * A round-2 "fix" is not checked again (line 433), but it changes the digest. Nothing says what sets `graph_seen` after that, so `wg next` can print a new round 1 with no end.
  * A contest leaves the digest unchanged, but round 2 covers "the changed scope only" (line 431). The contested node is then never checked again, which breaks the contest rule at line 423.
  * "Gate run" (line 435) has no definition: when the round number resets, and what a load during round 2 does.
* **Rationale & Recommendation**: Record each scope node's digest at `start`. In `result`, set `*_seen` to the recorded digest, and refuse the result if a covered digest changed. Define the gate run as a state machine (states, events, transitions), including load during review, capped fix, contest, and escalate. State that `capped` and `escalated` set `*_seen`. See also Y8 (states that can occur together) and S9 (diagram).

### D2. `launch()` cannot start a reviewer as written - Severity: Blocker
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 341-350, 444-446, 454`
* **Discrepancy Description**:
  * `cli/src/jobs/launch.rs::launch()` and `cli/src/jobs/lifecycle.rs::record()` assume a node row. `record()` fails with `{k}: not loaded` unless `km["nodes"][k]` exists. It also needs `row["state"] == "starting"` and writes `dispatch`, `step`, `retry_request`, `state`, and `started_at` into `km["run"]["nodes"][k]`.
  * The design keeps reviewer state on the `@effort` row (`km["run"]["effort"]`) under `<kind>_review_*` names. The graph and readiness reviews would also share one `step` / `retry_request` slot.
  * The PR reviewer today does not start through `launch()`. The coordinator starts it with `--worktree current` (review-and-merge.md step 1). So "as the PR reviewer does today" (line 343) is wrong.
* **Rationale & Recommendation**: The claim of "the same `launch()` path and the same unknown-outcome reconcile path" (line 342) needs a refactor that the design does not name. Specify a job-slot abstraction (`(row, slot)` to dispatch, step, retry_request, state), or virtual rows such as `@graph-review` / `@readiness-review` in `run.nodes`. Say how `wg started` and the reconcile path find them. Correct the PR-reviewer comparison.

### S1. The design names a person and a private team in a public repository - Severity: Blocker
* **Reviewer Lens:** `egm-structural`, `egm-style`, `egm-design`
* **Also reported as:** Y1, part of D14
* **Affected Scope:** `Lines 3, 32-33, 37, 71, 122-125, 129, 197-205 (CUJ 6), 522-523, 527-528, 638, 660-665 (B6 heading), 674, 682, 691, 701, 750-751, 787, 823`
* **Discrepancy Description**: `AGENTS.md` says the repository is public and its code and docs name no person, company, team, domain, or host. The document names the owner by full or first name about 20 times. It gives the issue key of a private team, says a private fork holds "company-specific notes" (line 522), and names an upstream author (line 527). The design's own rule B1 (lines 529-531, 793-794) removes such names from the moved skills, but the design does not obey that rule.
* **Rationale & Recommendation**: Use role words: "the human" (the term in SKILL.md), "the owner", "a user who manages their own skills", "the user's private skills repository". Remove the Author and Issue lines or make them neutral. State a decision with its date and no name. Keep only the `metadata.source` line that the license needs for the upstream author. Or keep this document out of the committed tree.

### S2. Alternatives are rejected by the owner's choice, with no technical reason - Severity: Blocker
* **Reviewer Lens:** `egm-structural`, `egm-style`, `egm-design`
* **Also reported as:** Y2, part of D15
* **Affected Scope:** `Lines 667-778` (all 12 "Rejected by author" lines; worst at 674-675 A, 682-683 B, 691-693 C, 701-702 D, 750-752 I)
* **Discrepancy Description**: The standard's Alternatives Rule says a rejection must give a concrete technical or scope trade-off, and must not name a maintainer unless it links that person's issue, discussion, or PR.
  * A, C, and I give only "the owner asked" or "the owner chose".
  * B's reason ("the mode must be a page toggle") restates the requirement.
  * J and K say only what the design does instead.
  * Lines 129-131 point to a local, untracked brief, which is not a link to an issue, discussion, or PR.
  * The con of Alternative I ("new paths need a bridge release") does not hold if the skills ship under `skills/work-graph/...`. The verifier already accepts that path (`release/mod.rs` lines 83-84), and the design uses it for `requires.json` (line 510).
* **Rationale & Recommendation**: Remove "Rejected by author:". Start each reason with the technical cause. The Cons already hold most of this text. Example for A: plan review and PR-review effort are separate choices, and one label cannot set them apart. Link the tracking issue or PR where the owner's decision is the real reason. Correct the Alternative I con.

### D3. The EGM persona files do not fit this use - Severity: Major
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 366-384`
* **Discrepancy Description**:
  * `structural.md` checks heading hierarchy and formatting of a document. It does not fit a review of edges, phases, and `ops` nodes in `plan.json`.
  * The personas expect `Mode`, `TargetFile`, and a document standard. `implementation-readiness-standard.md` is for the Detailed Implementation Plan of a design document, not for a Linear issue.
  * Each persona says it has no tools to write files, but the reviewer must write the JSON report (line 384).
  * The personas report Blocker / Major / Nit. The report format uses `blocking|note` and a `type` list, and the design gives no mapping.
* **Rationale & Recommendation**: Name the persona inputs for each review (Mode, target, standard). Define the severity mapping (for example Blocker to `blocking`, the rest to `note`). Replace `structural.md` with a persona that fits, or drop it. Or reconsider Alternative K (copy the persona text into `wg`'s own specs).

### D4. The comprehension test runs in a context that already read the code - Severity: Major
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 372-378`
* **Discrepancy Description**: EGM runs `comprehension.md` as a separate subagent with no other context. Here it runs in the same worker that already opened the code for `codebase_details.md`. The instruction "text only: do not open the repository" cannot remove what is already in that worker's context, so the test does not measure whether the text stands alone.
* **Rationale & Recommendation**: Run the comprehension pass as its own reviewer job, or as the first step before the worker opens any code. Say which. Count it in the cost (D9).

### D5. A user with one agent CLI has no defined reviewer - Severity: Major
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 84-85, 186-187, 352-356`
* **Discrepancy Description**: The README needs one agent CLI (Claude Code or Codex). The default reviewer is "the agent that is not the coordinator's agent". With only one CLI, every review fails to start or times out, then falls to `degraded` after up to 60 minutes. At `supervised` it waits for the human each time.
* **Rationale & Recommendation**: Define the single-CLI case. For example: when the other agent is not installed, use the coordinator's agent in a new worker from the start, mark the run `degraded`, and have `wg doctor` warn.

### D6. The upper bound on the dispatch wait is not true as written - Severity: Major
* **Reviewer Lens:** `egm-design`, `egm-style`
* **Also reported as:** Y3
* **Affected Scope:** `Lines 89-92 (G4), 440-454, 800-801`
* **Discrepancy Description**: G4 and line 801 say a gate holds a wave for at most its time limit plus one retry and one fallback. A8 gives the fallback no time limit and no next state if it hangs. At `supervised`, the step after the retry is `wait human` (line 452), with no limit. A wave also pays for two gates in series, graph then readiness (line 319), so the worst case is about 2 x 90 minutes, not what a reader takes from line 801.
* **Rationale & Recommendation**: Give the fallback a time limit and an end state (for example `wait human` at every autonomy level). State the worst case for each wave. Or reword the bound: "at most two time limits before the fallback starts; at `supervised`, until the human chooses".

### D7. The readiness reviewer reads the code at the wrong base - Severity: Major
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 20-22, 362-365`
* **Discrepancy Description**: The reviewer reads `owns` / `shares` in the coordinator worktree (`cd/<effort>-core`). A worker branches from its merge point or from the node below it in the stack, so code that lower nodes changed is not in the coordinator worktree. The verdict "a worker can act on this text" can then rest on old code.
* **Rationale & Recommendation**: Read the code at the base that `wg dispatch` will use (for example `git show <base>:<path>`, or a read-only worktree at that base). Record that base in the gate state.

### D8. "Read-only" is only an instruction - Severity: Major
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 342-343, 791-792`
* **Discrepancy Description**: The reviewer runs in the worktree that holds `.wg/plan.json`, `keymap.json`, and the journal. "Read-only" is a sentence in the prompt, and no code stops a write. A plan reviewer that "fixes" `plan.json` could settle its own findings.
* **Rationale & Recommendation**: Have `result` check that the `plan.json` / `keymap.json` hashes did not change between `start` and `result`, apart from coordinator commands in the journal. Or run the reviewer on a copy of the plan.

### D9. The design has no cost estimate and no decision rule for the comparison - Severity: Major
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 141-143, 284-291, 796-805`
* **Discrepancy Description**: "One reviewer per graph change" leaves out several costs: the scope grows to neighbours and whole phases; each fix `wg load --apply`, replan, and triage adoption is a graph change; turning the mode on mid-effort puts the whole graph in scope; and D4 may need a second job. There is no estimate of jobs or tokens per effort; the counters (A10) only measure afterwards. G5 compares 2-3 efforts with 2-3 efforts and gives no rule for the decision, and that sample is too small to compare by eye.
* **Rationale & Recommendation**: Add an estimate of jobs and tokens per effort for a typical graph. State the rule for keeping or removing the mode.

### D10. The daily update process is killed after 60 seconds - Severity: Major
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 591-594, 602-615`
* **Discrepancy Description**: `update::on_start` starts a background thread that calls `std::process::exit(1)` after 60 seconds (`cli/src/update/mod.rs` near line 589). The design adds two GitHub ref lookups, tarballs of up to 64 MB, extraction, and a link reconcile to that process. A kill in the middle of step 5 (rename plus two link switches) can leave the store half changed.
* **Rationale & Recommendation**: Run the skill check as a separate background process with its own time limit and lock. Make step 5 safe after a crash: switch `current` atomically, then `previous`, and reconcile on the next start. Say that the store reuses the `scratch` / `cleanup` work-record pattern.

### D11. `wg update rollback` leaves the skills at the newer version - Severity: Major
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 545-547, 594-600`
* **Discrepancy Description**: The ref rule ties the moved skills to the tag of the installed `wg`. `wg update rollback` writes `update-hold` (`mod.rs` line 519), and the skill check obeys the same hold (line 594). After a rollback the skills stay on the newer tag and are not checked, which is the mismatch the ref rule exists to prevent. Dev and non-release builds return early from `on_start` (`option_env!("WG_RELEASE_VERSION")?`), so they never update skills, and the design does not say so.
* **Rationale & Recommendation**: Have rollback and `wg skills` set the `work-graph` source to the active version even under the hold. State the behavior for dev builds.

### D12. The ownership rule makes G9 false - Severity: Major
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 106-107, 562-580`
* **Discrepancy Description**: "`wg`-owned" means any symlink whose target is inside `~/.local/share/work-graph/`, whoever made it. A user can have such a link inside a private Git repository that they track. `wg skills --uninstall` and "remove links for skills no longer required" would then delete or change files the user tracks, which G9 forbids. `wg` also adds new links into `~/.agents/skills`, which can be the working tree of a Git repository.
* **Rationale & Recommendation**: Record the links that `wg` makes in `sources.json`, and treat only those as `wg`-owned. Treat an adopted link as user-managed unless the user confirms. Warn when `~/.agents/skills` is inside a Git working tree.

### D13. Linking the `egm-*` skills has no stated reason, and the links will not work - Severity: Major
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 73-74, 118-119, 516, 609-611`
* **Discrepancy Description**: Plan review reads persona files by absolute path (B2) and loads no EGM skill by name; no flow step loads `egm-*`. Linked EGM skills resolve `../../resources` and `${CLAUDE_PLUGIN_ROOT}`, and they start named plugin subagents (`egm-synthesizer`, `egm-design`). A plain symlink in `~/.claude/skills` supplies none of these. The concepts brief (item 10) raised this, and lines 1-842 do not answer it. "Every folder under `skills/` of the tag" also turns the "fixed list" non-goal (lines 118-119) into a list that upstream controls.
* **Rationale & Recommendation**: Keep only the EGM store (B2) for the persona files and do not link `egm-*`. Or show that a linked EGM skill runs in both agents, and pin the list in `requires.json`.

### D14. The trust model states a preference, not a mitigation - Severity: Major
* **Reviewer Lens:** `egm-design`, `egm-style`
* **Also reported as:** Y16
* **Affected Scope:** `Lines 638-641, 785-790`
* **Discrepancy Description**: Agents follow skill text with tool access. The design applies upstream's latest release on every machine within 24 hours, unpinned by default, and links new `egm-*` folders without a prompt. EGM releases publish `SHA256SUMS` and provenance attestations (`docs/releases.md`), but the design uses the unverified source tarball. The paragraph gives a person's preference as the reason for a security decision, and states the accepted risk only at line 641.
* **Rationale & Recommendation**: Verify the published checksums or attestations where they exist, or pin by default and update on request. Start the paragraph with the risk: "The install has no signature check. A change to the upstream tag reaches each machine at its next daily check. A pin or `auto_update: false` stops this." Put the risk in the Risks section (S4). Remove the attribution (S1).

### S3. "Additional Resources" and "Future Improvements" are nested under Non-Functional Requirements - Severity: Major
* **Reviewer Lens:** `egm-structural`
* **Affected Scope:** `Lines 820, 829`
* **Discrepancy Description**: Both are H3 headings after the H2 "Non-Functional Requirements" (line 782), so the heading tree makes them children of that section. They are top-level sections. The horizontal rule at line 818 does not change the heading level.
* **Rationale & Recommendation**: Make both headings H2.

### S4. There is no "Risks & Mitigations" section - Severity: Major
* **Reviewer Lens:** `egm-structural`, `egm-design`
* **Also reported as:** part of D15
* **Affected Scope:** whole scope; the nearest text is at `Lines 252-255, 440-454, 638-641, 782-816`
* **Discrepancy Description**: The standard requires the specification to name its failure modes, security implications, and scale limits, each with a mitigation. These are spread across subsections or missing. Missing items include: a reviewer whose false positives stall a wave; gate deadlock (D1); the scale of `wg status --metrics` (one Linear history read per issue); the cost of a readiness review for a wave with many nodes or large `owns` paths; an upstream change to EGM's `agents/` or `resources/` layout (line 610 refuses the update, but nobody is told how long the effort stays on the old copy); a supply-chain change upstream (D14); a duplicate Linear MCP server (D16); an old user-managed skill copy that runs a different contract; and a failed label read during a gate.
* **Rationale & Recommendation**: Add an H2 "Risks & Mitigations" with one row per risk: risk, effect, mitigation, and a cross-reference (for example A8 or B4).

### S5. The Problem section does not use the standard's name and holds two problems without subsections - Severity: Major
* **Reviewer Lens:** `egm-structural`
* **Affected Scope:** `Lines 40-77`
* **Discrepancy Description**: The standard's section is "Problem Statement". The document uses "The Problem", with two bold run-in paragraphs (lines 42, 61) as subsections. The rest of the document splits A and B with real H3 headings (lines 222, 505).
* **Rationale & Recommendation**: Rename the section to "Problem Statement". Give it two H3 subsections, "A. Plan defects reach workers" and "B. Other users cannot run the flow", to match the Technical Plan.

### S6. Goals have IDs, but nothing traces back to them - Severity: Major
* **Reviewer Lens:** `egm-structural`
* **Affected Scope:** `Lines 79-107 (G1-G9), 133-215 (CUJs), 217-665`
* **Discrepancy Description**: No CUJ or Technical Plan subsection names the goal it serves. Some goals have no journey: G5 (counters and the comparison) has none, CUJ 7 covers only half of G7's rollback, and the B5 MCP fix has one clause in CUJ 5. A reader cannot confirm that each goal has a design.
* **Rationale & Recommendation**: Add "Goals: Gn" to each CUJ and each Technical Plan subsection, or add a short goal-to-section table. Add a CUJ for reading the counters (G5).

### Y4. "Typically minutes" has no evidence - Severity: Major
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Line 800`
* **Discrepancy Description**: No measurement supports this duration, and line 58 says no measured data exists yet.
* **Rationale & Recommendation**: Remove "typically minutes" and keep only the limits. Or give an estimate and say how it was made.

### Y5. "A release changes nothing for an effort" is too broad - Severity: Major
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Lines 812-814`
* **Discrepancy Description**: The same release changes every effort: the counters run with the mode on or off (lines 477-478), `wg load --apply` writes node and phase digests to `keymap.json` and `@effort` (A3), `wg install` and the daily check install and update skills (B4), and `wg doctor` gets new checks (B5).
* **Rationale & Recommendation**: Write "the gate holds no dispatch until the human turns the mode on". Then list what always changes: digests, counters, skill install, and doctor checks.

### Y6. The `wg next` lines differ between the CUJs and the specification - Severity: Major
* **Reviewer Lens:** `egm-style`, `egm-structural`
* **Also reported as:** S7
* **Affected Scope:** `Lines 145-146 vs 240-241; 154 vs 311; 166-167 vs 313`
* **Discrepancy Description**: These lines become part of the `wg contract`, so their text must be exact. Line 154 has `do graph-review @effort round 1: <scope>`, but line 311 has `... round <k>: <n> nodes, agent <reviewer>`. Line 166 has `... round 1: <k1,k2>`, and line 313 adds `, agent <reviewer>`. Line 145 has a capitalized literal `The human turned plan review on (was off)...`, and line 240 has `<human> turned plan review on (was off); ...` with different end punctuation.
* **Rationale & Recommendation**: Use one format. Make the CUJs use the A1 and A5 strings, with placeholders.

### Y7. "EGM", "Goldfish", and "EGM's classes" are not defined - Severity: Major
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Lines 36, 65, 130, 376, 418, 738`
* **Discrepancy Description**: "EGM" first appears at line 36 and the document never gives its full name. "Goldfish review" (lines 130, 738), "EGM's classes" (line 418), and "EGM's comprehension stage" (line 376) need outside knowledge.
* **Rationale & Recommendation**: At first use, write "the Elephant-Goldfish Model (EGM, `google/elephant-goldfish-model`)". Add one sentence that says a Goldfish reviewer is a fresh-context reviewer. Name fix, contest, and escalate as the classes, or remove "EGM's classes".

### D16. Linear MCP detection is too narrow - Severity: Nit
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 649-658`
* **Discrepancy Description**: Detection by the `mcp.linear.app` host misses a stdio or API-key Linear server, so `--fix` adds a second server and duplicate tools. It also misses connectors outside the `claude mcp list` scope and a project `.mcp.json`. `claude mcp list` runs health checks, which makes `wg doctor` slow.
* **Rationale & Recommendation**: Detect any server whose name or command matches Linear. Only warn when the result is not clear.

### D17. The new label group needs its own value parsing - Severity: Nit
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 226-231, 237`
* **Discrepancy Description**: `live_loop.rs::label()` removes only the `review:` prefix, so the new value reads `plan-review:on`.
* **Rationale & Recommendation**: State that the `plan-review:` group gets its own parsing.

### D18. Version-skew wording leaves out one page cycle and the coordinator's action - Severity: Nit
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 238-242, 252-255`
* **Discrepancy Description**: After the human turns the mode on, the first `wg next` prints `do plan-review` (not `note`), so the page shows "waiting for wg" for one more cycle. The design does not state the coordinator's required action for that `do` line.
* **Rationale & Recommendation**: State the extra cycle and the coordinator's action.

### D19. A running reviewer is not stopped when the mode turns off - Severity: Nit
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Line 257`
* **Discrepancy Description**: Turning the mode off ignores a later report but does not stop the reviewer, which keeps using tokens.
* **Rationale & Recommendation**: Cancel the running reviewer when the mode turns off.

### D20. G2 wording conflicts with the fallback - Severity: Nit
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 84-85, 447-449`
* **Discrepancy Description**: G2 says "never the agent that wrote the plan", but the fallback uses the coordinator's agent.
* **Rationale & Recommendation**: Say "never the same session". State whether `effort.agents.reviewer` may name the coordinator's agent.

### D21. Existing efforts have no digests - Severity: Nit
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 274-279`
* **Discrepancy Description**: An existing effort gets digests only at its next `wg load --apply`. The design does not say what `wg next` does with the mode on and no digests.
* **Rationale & Recommendation**: State that behavior.

### D22. The counter sources are not exact - Severity: Nit
* **Reviewer Lens:** `egm-design`
* **Affected Scope:** `Lines 471, 477-481`
* **Discrepancy Description**: "Worker asks" counts every `Needs <human>` move that `wg` did not journal, which includes a coordinator move made through the Linear MCP (coordinator.md line 60). Past efforts also need their `.wg/` journal to still exist for the PR-review rounds.
* **Rationale & Recommendation**: Exclude coordinator moves from the count, and state what the counters do for a past effort with no journal.

### S8. The A5 table does not show the check order - Severity: Nit
* **Reviewer Lens:** `egm-structural`
* **Affected Scope:** `Lines 309-316, 319-320`
* **Discrepancy Description**: The prose says the graph check runs before the readiness check. The table does not say where the "open blocking finding" row (315) and the "time limit" row (316) fall. The "..." in row 316 hides the condition that picks retry or fallback.
* **Rationale & Recommendation**: Add a "Check order" column, or state that the rows run top to bottom. Replace "..." with the retry and fallback conditions from A8.

### S9. The data-flow diagram leaves out states that A1-A8 define - Severity: Nit
* **Reviewer Lens:** `egm-structural`
* **Affected Scope:** `Lines 488-503`
* **Discrepancy Description**: The diagram has no round-2 review, no retry or fallback (A8), no `capped`, `degraded`, or `escalated` end state, and no mode-off path. The `gresult --> wave` edge suggests a readiness review always waits for the graph review, but A5 says the gate is per node.
* **Rationale & Recommendation**: Add the round-2 loop and the retry/fallback branch, or label the diagram "happy path only".

### S10. Horizontal rules are placed unevenly - Severity: Nit
* **Reviewer Lens:** `egm-structural`
* **Affected Scope:** `Lines 8, 780, 818, 841`
* **Discrepancy Description**: Rules come before NFR, before the resources sections, and at the end of scope, but not between the other H2 sections.
* **Rationale & Recommendation**: Put a rule between all H2 sections or between none. Do not use a rule to group sections (see S3).

### S11. "Additional Resources" gives plain paths, not links - Severity: Nit
* **Reviewer Lens:** `egm-structural`
* **Affected Scope:** `Lines 129-131, 822-827`
* **Discrepancy Description**: The paths are code spans, not Markdown links. "EGM v0.2.0" has a version but no link or repository path; line 516 names the source `google/elephant-goldfish-model`.
* **Rationale & Recommendation**: Use relative Markdown links for repository files, and the upstream URL with the tag for EGM.

### S12. Inline code is wrapped across source lines - Severity: Nit
* **Reviewer Lens:** `egm-structural`
* **Affected Scope:** `Lines 145-146, 166-167, 180-181, 298, 301-302, 444-447, 599-600, 633-635, 654-656`
* **Discrepancy Description**: A reader cannot copy a wrapped command or output line as one exact string. This matters most for the `FAIL` message at 301-302 and the `claude mcp add` command at 654-655.
* **Rationale & Recommendation**: Keep each command or output line on one source line, or put it in a fenced `text` block.

### Y8. More than one end state can apply to one gate run - Severity: Nit
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Lines 435-437`
* **Discrepancy Description**: One gate run can be `escalated` and also `capped` or `resolved`, and `degraded` can occur with any other state. It is not clear which single state `wg status` and the page show.
* **Rationale & Recommendation**: Give a priority order (for example degraded, escalated, capped, resolved, clean), or show `degraded` as a separate flag. Settle this in the state machine of D1.

### Y9. The helper text appears twice - Severity: Nit
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Lines 139-143, 245-249`
* **Discrepancy Description**: The same helper text is in CUJ 1 and A1.
* **Rationale & Recommendation**: Keep the full text in A1, and refer to A1 from CUJ 1.

### Y10. A note about a separate effort is out of scope - Severity: Nit
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Lines 343-346`
* **Discrepancy Description**: "A separate effort designs an agent-host abstraction (Orca or herdr)..." is not part of this design, and "herdr" is not defined.
* **Rationale & Recommendation**: Keep only "the reviewer starts through `launch()` and adds no direct Orca call". Move the note to Additional Resources, or remove it.

### Y11. The comprehension-pass sentence is too long - Severity: Nit
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Lines 372-378`
* **Discrepancy Description**: One sentence has five clauses and repeats the question from lines 22-23 and 365.
* **Rationale & Recommendation**: Use two sentences: "The readiness review also runs `agents/comprehension.md` on each node's description and node card, with no code. The spec marks this part 'text only: do not open the repository'." (See D4 for the design problem in this passage.)

### Y12. The letter `k` has two meanings - Severity: Nit
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Lines 164-166, 311-316, 336`
* **Discrepancy Description**: `k1`, `k2` are node keys, and `<k>` is a round number.
* **Rationale & Recommendation**: Use `<round>` for the round number.

### Y13. Some wording is not precise - Severity: Nit
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Lines 85, 86-88, 98, 316, 545`
* **Discrepancy Description**: Line 85 "also in the fallback"; lines 86-88 use a double negative ("still never approves ..., except"); line 98 "both agents" is unclear because "agent" also means the reviewer or the coordinator; line 316 "reviewer older than the time limit"; line 545 "is apart from".
* **Rationale & Recommendation**: Line 85: "including the fallback". Lines 86-88: "At autonomy `full` and `standard`, the human does not approve a graph, a design, or a wave. At `supervised`, ...". Line 98: "Claude Code and Codex". Line 316: "a reviewer job that runs longer than the time limit". Line 545: "is separate from".

### Y14. The reason for the label name is too short - Severity: Nit
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Lines 229-231`
* **Discrepancy Description**: "a workspace has one project label per name, and a later level ... needs no migration" does not show how the prefix gives these results.
* **Rationale & Recommendation**: "A workspace allows only one project label with a given name. The prefix keeps `on` from colliding with other groups. A new child, for example `plan-review:graph`, can be added later with no migration."

### Y15. "One GitHub API call per source" may be too low - Severity: Nit
* **Reviewer Lens:** `egm-style`
* **Affected Scope:** `Lines 804-805`
* **Discrepancy Description**: Resolving "latest release" to a commit SHA (line 600) can need a second call: one for the release tag, one for the tag's commit.
* **Rationale & Recommendation**: Write "one or two API calls per source".

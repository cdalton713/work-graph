# Plan-review mode and required skills for work-graph

*   **Author:** work-graph maintainers
*   **Status:** In Review (EGM review resolved; waits for the owner's approval)
*   **Date:** 2026-12-10

--------------------------------------------------------------------------------

## Overview

This design adds two linked features to work-graph.

1.  **Plan-review mode.** A per-effort switch, off by default. When it is on,
    reviewers with a fresh context read the plan before workers start:
    *   the **graph review** runs after `wg load --apply` changes the graph. It
        reads only `PLAN.md` and `plan.json`, and looks for wrong or missing
        edges, phases that do not end in a shippable state, missing `ops`
        nodes, and expand/migrate/contract gaps;
    *   the **readiness review** runs before the first dispatch of each wave
        node. It reads each node's issue description, node card (acceptance,
        owns, shares) and the code, and asks: "can a worker do this from this
        text alone?"

    `wg next` and `wg dispatch` hold each node that a review covers until no
    open blocking finding names it. The coordinator settles the findings
    itself. A finding that needs an architecture choice becomes a `decision`
    node (who answers it: A9).
2.  **Required skills and MCP servers for every user.** `wg` installs, links,
    checks, and updates the skills that the work-graph flow loads, for Claude
    Code (`~/.claude/skills`) and Codex (`~/.agents/skills`), and checks the
    one MCP server the flow needs (Linear). The owner's own skills that the
    flow loads move into this public repository and ship in the signed `wg`
    release. EGM comes from its own upstream releases.

The two parts are linked: the plan reviewers read EGM persona files, so plan-
review mode needs part 2.

### Terms

*   **EGM** (the Elephant-Goldfish Model, `google/elephant-goldfish-model`,
    Apache-2.0) is a set of review skills. A **Goldfish** is a reviewer that
    starts with a fresh context: it sees only the files it is given, not the
    conversation that wrote them. A **persona** is an EGM file
    (`agents/<name>.md`) that tells a reviewer what to look for; a **standard**
    (`resources/document_standards/<name>.md`) is a checklist that a persona
    applies.
*   **Agent** means an agent CLI: Claude Code or Codex. **Worker** means one
    Orca job of an agent, with its own fresh session.
*   The work-graph terms (effort, node, phase, wave, lane, merge point, ship
    point, soak, `ops` node, `decision` node, spike, coordinator, run row and
    run field, `@effort` row, `keymap.json`, node card, journal, the
    `work-graph status` document, claim) are defined in
    `skills/work-graph/references/terms.md` and
    `skills/work-graph/references/setup.md`. Two that those files do not
    define: an **effort** is one multi-PR project with its own Linear project;
    `Needs <human>` is the Linear status for "waits on the human", with the
    configured human's name.

## The Problem

### Plan defects reach workers

The coordinator writes the graph and each node's text, and nobody with a fresh
view reads them before workers start. Today a defect shows up late:

*   a worker cannot act on its node's text and moves the issue to
    `Needs <human>`, or guesses;
*   a missing edge lets two nodes run in the wrong order, or a needless edge
    removes parallel work;
*   a deploy, backfill, flag flip or prod check has no `ops` node, so the phase
    "ships" with a step that nobody owns;
*   a node's verification command passes without proving the acceptance, so a
    wrong change reaches the PR review, or the merge.

The existing wave review (`references/review-and-merge.md` "Wave review")
reads each PR after the code is done. It finds defects in the code, not in the
plan, and by then the worker has spent its run. There is no measured data yet
on which of the four defect types costs the most, so this design targets all
four and adds counters to find out.

### Other users cannot run the flow as written

The flow loads the skills that `references/setup.md` "Worker sessions" names
(`work-graph`, `orchestration`, `orca-cli`, `stax`, `code-review`,
`resolving-merge-conflicts`, `diagnosing-bugs`), plus `grilling` and
`gh-close-review-loop`, and uses the Linear MCP server. Plan-review mode adds EGM. Today:

*   `wg install` installs only the `work-graph` skill, and the README tells the
    user to link it by hand;
*   `wg doctor` checks `gh`, `st`, `orca`, the config and tokens, but no skill
    and no MCP server;
*   five of the skills (`code-review`, `grilling`, `diagnosing-bugs`,
    `resolving-merge-conflicts`, `gh-close-review-loop`) are the owner's text
    or forks, kept in a private repository that other users cannot read;
*   EGM's skills read `agents/`, `resources/` and `docs/` two folders above
    each skill at run time, so a copy of `skills/` alone does not work.

A teammate who installs `wg` from a release gets a flow that names skills they
do not have, and no command tells them so.

## Goals

*   **G1.** With plan-review mode on, every graph change that `wg load --apply`
    writes and every wave node gets a fresh-context review before the nodes it
    covers are dispatched.
*   **G2.** No review runs inside the coordinator's session. The reviewer is a
    new worker of the agent that did not write the plan when that agent is
    installed; otherwise, a new worker of the coordinator's agent, recorded as
    `degraded`.
*   **G3.** The human still never approves a graph, a design or a wave, except
    at autonomy `supervised`, where the reviews run first and the human sees
    their findings and resolutions.
*   **G4.** Gate state is durable: it survives a coordinator restart, refuses a
    stale or foreign reviewer report, and a reviewer that hangs holds its
    nodes for a bounded time (A8).
*   **G5.** Each effort records, with the mode on or off: worker asks, PR-review
    rounds, blocking PR-review findings, plan-review findings by type and
    resolution, and reviewer jobs, minutes and tokens. After a trial, the
    coordinator reports the numbers and a recommendation from a rule stated
    here; the owner decides.
*   **G6.** After `wg install`, both agents can load every required skill that
    `wg` provides, from a recorded source and version, with no manual link
    step.
*   **G7.** `wg` keeps EGM up to date on its own daily check, keeps the last
    good copy, and keeps the installed copy when an update fails.
*   **G8.** `wg doctor` reports, for each required skill and agent, whether it
    is installed by `wg`, managed by the user, missing, or broken, with its
    source and version; and whether each agent has the Linear MCP server.
*   **G9.** `wg` never overwrites, removes, or links a second copy of a skill
    that the user installed, and never changes a link that it did not make.

## Non-Goals

*   A human approval step for graphs, designs or waves at autonomy `full` or
    `standard`.
*   Replacing or changing the per-PR wave review, its rounds, or its
    Blocking/Notes contract.
*   A shadow mode (reviews that record but do not hold) in version 1.
*   A comparison tool for efforts. The coordinator reports the numbers; the
    owner decides.
*   A general skill package manager. `wg` provides only the fixed list of
    skills in `requires.json`.
*   Installing Orca's skills (`orca-cli`, `orchestration`) or the `stax` skill.
    Orca and stax install their own; `wg doctor` checks them.
*   Signing in to the Linear MCP server for the user.
*   Verifying EGM's in-toto attestation.
*   The change in the owner's private skills repository that makes it use the
    moved skills (a follow-up for that repository).

## Open Questions

None open. The owner answered the brainstorm questions and the review
escalations on 2026-12-10 (`docs/designs/plan-review-mode/concepts_brief.md`
and `docs/designs/plan-review-mode/goldfish_review_report.md`).

## Critical User Journeys (CUJs)

### CUJ 1: Turn on plan-review mode for an effort (G1, G3)

*   **Given**: an effort with a loaded graph, plan-review mode off, and the
    page open on its project.
*   **When**: the human clicks the **Plan review** button in the top bar.
*   **Then**: the project gets the label `plan-review:on`. The coordinator's
    next `wg next` prints `do plan-review @effort -: <human> set plan review to
    on (was off); <rule>`. Every node not yet dispatched has no `graph_seen`, so the
    same `wg next` also prints `do graph-review @effort round 1: <n> nodes,
    agent <reviewer>`. Running nodes keep running.

### CUJ 2: Graph review after a load (G1, G2, G4)

*   **Given**: plan-review mode on; the coordinator changed two nodes and one
    edge in `plan.json` and ran `wg load --apply`.
*   **When**: the coordinator runs `wg next`.
*   **Then**: `wg next` prints `do graph-review @effort round 1: <n> nodes,
    agent <reviewer>` and no `dispatch` line for a node in the scope. The
    coordinator runs `wg plan-review <plan-dir> start graph --run`. At the
    reviewer's `worker_done`, it runs `wg plan-review <plan-dir> result graph
    --dispatch <id> --report <path>`, settles each blocking finding with
    `wg plan-review <plan-dir> settle`, and the `dispatch` lines come back for
    each node that no open finding names.

### CUJ 3: Readiness review of a wave (G1, G2)

*   **Given**: plan-review mode on; the coordinator recorded the wave with
    `wg run set <plan-dir> @effort wave=k1,k2` and refined its nodes.
*   **When**: the coordinator runs `wg next`.
*   **Then**: `wg next` prints `do readiness-review @effort round 1: k1,k2,
    agent <reviewer>`. `start readiness --run` starts two workers: one reads
    the code, one reads only the text. A finding that names `k1` holds only
    `k1`; `k2` dispatches when its own findings are settled.

### CUJ 4: A reviewer hangs (G4)

*   **Given**: a readiness review started 30 minutes ago and its worker sent no
    `worker_done`.
*   **When**: the coordinator runs `wg next`.
*   **Then**: `wg next` prints `do plan-review-retry @effort: readiness review
    round 1, dispatch <id>, 30m`. After the retry's time limit, it prints `do
    plan-review-fallback @effort: …, agent <coordinator's agent>`; the result is
    recorded as `degraded`, and `wg next`, `wg status` and the page show
    "degraded". After the fallback's time limit, or after the retry at
    autonomy `supervised`, it prints `wait human @effort: …`.

### CUJ 5: A teammate installs work-graph (G6, G8)

*   **Given**: a teammate on macOS or Linux with Claude Code, Codex, Orca and
    stax, and no private skills repository.
*   **When**: they run the release install command, then `wg doctor`.
*   **Then**: `wg install` installs `wg` with its bundled skills, downloads
    EGM's latest release, links each skill into `~/.claude/skills` and
    `~/.agents/skills`, and prints one line per skill with its source and
    version. `wg doctor` prints `ok` for each skill, `ok` or `FAIL` for the
    Orca and stax skills (fix: install or update Orca; `st skills update`), and
    `warn` for each agent without the Linear MCP server, with the commands
    that add it.

### CUJ 6: A user who manages their own copies (G9)

*   **Given**: `~/.claude/skills/grilling` is the user's own link into their
    private repository, and `~/.agents/skills/grilling` is their own folder.
*   **When**: they run `wg install` or `wg doctor --fix`.
*   **Then**: `wg` makes no link for `grilling` in either folder, prints
    `skip grilling (claude, codex): user-managed`, and `wg doctor` reports
    `ok grilling: user-managed`. Nothing loads twice. Each skill that they do
    not have gets a `wg` link.

### CUJ 7: An EGM update fails its check (G7)

*   **Given**: EGM `v0.2.0` installed by `wg`, and upstream releases `v0.3.0`.
*   **When**: `wg`'s daily skill check runs.
*   **Then**: `wg` downloads the `v0.3.0` package and its `SHA256SUMS`. If the
    checksum or the content check fails, the links stay on `v0.2.0` and `wg
    skills` shows the failure. If both pass, `current` moves to `v0.3.0` and
    `v0.2.0` stays as `previous`. With no network, nothing changes and the
    next daily check tries again.

### CUJ 8: The trial report (G5)

*   **Given**: 2 to 3 efforts finished with the mode on and 2 to 3 with it off.
*   **When**: the coordinator runs `wg status <plan-dir> --metrics` on each.
*   **Then**: it reports the counters of each effort and the recommendation of
    the rule in A10. The owner decides whether the mode becomes the default.

## Technical Plan (Architecture)

Part A (plan-review mode) depends on part B for the EGM persona files.

### A. Plan-review mode

#### A1. The switch

The mode is a Linear project label, as the autonomy level and the review
effort are (`cli/src/workflow/levels.rs`). The single-select project label
group is `plan-review`, with one child `plan-review:on`. No label means off.
The prefixed child name follows `review:<level>`, because a workspace has one
project label per name; a later level (for example `plan-review:graph`) needs
no migration.

*   CLI: `wg plan-review <plan-dir>` prints `on` or `off`;
    `wg plan-review <plan-dir> on|off` sets it. `Level` gets a third variant,
    `PlanReview`. `Level::set` gets a remove path for `off`.
*   `wg next` reads the label as a third row of the level table of
    `levels()` in `cli/src/automation/live_loop.rs` (`plan-review`,
    `plan_review_seen`, `plan-review`, default `off`), so it prints the shared
    level line: `note plan-review @effort -: on|off`, or, when the label
    changed since the last `wg next`, `do plan-review @effort -: <human> set
    plan review to on (was off); <rule>`. The table's `label()` strips each
    level's own prefix through `Level::parse_label`, not a fixed `review:`,
    and the table marks which `*_seen` fields are quiet for the status check. The coordinator's only action for this line is to say the
    change in its next status line; the review lines that follow say what to
    do. `wg wake` starts a coordinator for it, as for an autonomy change.
*   A failed read of the labels is an error line, never "off".
*   **Turning on** applies to every node not yet dispatched: those nodes have
    no `graph_seen`, so the next `wg next` starts one graph review of them (A3).
    A running node keeps running.
*   **Turning off** ends each open review at once: `wg` clears the
    `*_review_*` fields of the `@effort` row, ignores a later report, and
    prints `dispatch` lines again.
*   **Page.** One toggle button in the top bar, next to the Autonomy and
    Review menus, for the project's owner only. Helper text (button title and
    mobile menu): "Plan review: a different agent reads the plan before
    workers start. Graph review after the plan loads; readiness review before
    each wave starts. Costs one or two reviewer jobs per graph change and per
    wave, and a wait of minutes before dispatch." The button posts
    `projects/:id/plan-review`; the server adds or removes the label and
    enqueues `next`, as the review-effort route does.
*   **Version skew.** The page and `wg` deploy apart. The page shows "on,
    waiting for wg" until the `work-graph status` document holds the line
    `note plan-review @effort -: on`. An older `wg` never prints that line.

#### A2. Names and the gate rule

The new reviews are the **graph review** and the **readiness review**. "Wave
review" keeps its present meaning: the review of a PR after code done. The
run fields, `wg next` verbs, contract entries, and counters of the new reviews
never use the bare names `review` or `review_*`.

`skills/work-graph/SKILL.md` "Rules" says today that the only review gate is
the merge request of the reviewed PR. It changes to: "With plan-review mode
on, the graph review and the readiness review also hold the dispatch of the
nodes they cover. No other review holds other work."

#### A3. Digests and the scope of a graph review

`wg load --apply` stores two digests in each `keymap.json` entry, as
`digest.structure` and `digest.text`:

*   **Structure digest**: the node's `kind`, `phase`, `lane`, `role`, `by`,
    and its sorted incoming and outgoing edges.
*   **Text digest**: the node's `acceptance`, `owns`, and `shares`.

It also stores a **phase digest** for each phase (target, merge point, ship
point, soak) in the `@effort` field `graph_phases` (`<phase>:<digest>`,
comma-separated).

Each digest is the SHA-256 of the canonical JSON form that `wg` already uses
for the `load_attempt` fingerprint (`json_text(v, true)` in
`cli/src/page/collaboration.rs`; Python oracle `json.dumps(v,
sort_keys=True)`), with unordered lists (edges, `owns`, `shares`) sorted
first. The existing `card.sha` of each entry hashes the rendered node card,
which also changes with run-row state, so the text digest covers only the plan
fields.

A node is **graph-reviewed** when its run field `graph_seen` equals its
structure digest. The scope of a new graph review (round 1) is:

1.  every node whose structure digest differs from `graph_seen`, plus each
    direct neighbour;
2.  every node of a phase when, in that phase, a merge point, ship point or
    `ops` node is in step 1, the phase digest changed, or an edge that crosses
    phases was added or removed.

A load that changes no structure digest and no phase digest starts no graph
review. Text changes never start a graph review; they start a readiness
review.

The scope decides which nodes are held; the reviewer still reads the whole
plan for context (a whole-graph scope: Alternative N).

#### A4. Readiness state

A wave node is **ready-reviewed** when both hold:

*   its run field `readiness_seen` equals its text digest (checked by
    `wg next` with no Linear read);
*   its run field `readiness_description` equals the hash of its issue
    description (checked by `wg dispatch`, which reads the description
    already).

The description hash is the SHA-256 of the description after `wg` removes the
Agent-notes block that `wg load` writes into it (with the regex that `spec()`
in `cli/src/jobs/launch.rs` already uses for the worker spec, moved into one
shared helper), converts `\r\n` to `\n`, and trims
trailing whitespace. When the hash differs, `wg dispatch` refuses: `FAIL <key>:
the description changed after the readiness review; wg plan-review <plan-dir>
start readiness`.

#### A5. The gate in `wg next` and `wg dispatch`

With the mode on, `Actions::read` (`cli/src/automation/actions.rs`) checks
these before each `do dispatch` line (task and spike), in this order. The
first match replaces the `dispatch` line:

| Condition | Line |
| --- | --- |
| a node in the graph scope (A3), no graph review running | `do graph-review @effort round <k>: <n> nodes, agent <reviewer>` (one line) |
| graph review running, within its time limit | `wait plan-reviewer @effort: graph review round <k>, dispatch <id>, <age>` |
| a wave node not ready-reviewed, no readiness review running | `do readiness-review @effort round <k>: <keys>, agent <reviewer>` |
| readiness review running, within its time limit | `wait plan-reviewer @effort: readiness review round <k>, dispatch <id>, <age>` |
| an open blocking finding names the node | `do plan-finding <key> <identifier>: <finding ids>` |
| a review past its time limit | `do plan-review-retry @effort: …`, `do plan-review-fallback @effort: …`, or `wait human @effort: …` (A8) |

Only `dispatch` lines are held. Merges, `ops` asks, decisions, and running
workers continue. The graph check comes first, because a graph fix can change
a wave node. The readiness gate is **per node**: a node dispatches as soon as
no open blocking finding names it, and a finding that names several nodes
holds each of them. `wg dispatch` checks the same conditions and refuses with
the same reason, so a coordinator that skips `wg next` cannot pass the gate.
It reads the project labels in the same Linear request as the description
(`issue{description project{labels…}}`), so the check adds no request.

`cli/src/local/rows.rs` gets one table of field prefixes that a `wg` verb
owns (verb → prefixes), and `wg run set` refuses each of them and names the
owner verb. Plan review adds `graph_seen`, `readiness_`, `graph_review_` and
`plan_finding_`, owned by `wg plan-review`.

#### A6. Starting a reviewer

`wg` writes the spec and starts the reviewer:

```text
wg plan-review <plan-dir> start graph|readiness [--run] [--retry | --fallback]
```

Without `--run`, it writes the spec and prints the start command, as `wg
dispatch` does; with `--run`, it starts the worker.

1.  It computes the scope (A3, or the wave keys that are not ready-reviewed),
    assigns the round, and records for each scope node the digest it reviews
    (`<kind>_review_digests`, key → digest). A readiness start reads the
    descriptions of all scope nodes in one Linear query
    (`issues(filter:{id:{in:[…]}})`); a retry or fallback reuses the spec and
    the hashes of the first start.
2.  It writes `.wg/specs/plan-review-<kind>-<round>[-retry|-fallback].md` from
    a template embedded in `wg` (`include_str!` of
    `skills/work-graph/references/plan-review-spec.md`, as the worker spec is
    embedded today). The first line of the spec is the marker
    `WG-PLAN-REVIEW <kind> <round>`.
3.  It starts the worker through `launch()` in `cli/src/jobs/launch.rs`, which
    changes to take a **job row**: a node key as today, or `@effort` for a plan
    review. For `@effort`, `launch()` writes the `<kind>_review_*` fields of
    the `@effort` row, adds no claim label, moves no status, and keeps the
    same unknown-outcome reconcile path (`pending`, `retry_request`). The
    worker runs in the coordinator worktree, read-only. (The PR reviewer is
    still started by hand; why `wg` starts this one: Alternative F.) A
    separate effort
    designs an agent-host abstraction (Orca or another host) for work-graph:
    plan reviews add no Orca call outside `launch()`, so they move with it.
4.  On the `@effort` row, `launch()` writes its usual job fields (`state`,
    `step`, `job`, `agent`, `dispatch`, `started_at`, `retry_request`) with
    the prefix `<kind>_review_` (for the readiness text worker,
    `readiness_text_`); `pending()` and the reconcile path take the prefix as
    an argument. Plan review adds only `_round`, `_spec` (hash), `_attempt`
    (`first`, `retry`, `fallback`), and the values at start that `result`
    compares: the hashes of `PLAN.md` and `plan.json`, the worktree's `HEAD`,
    and the SHA-256 of `git status --porcelain=v1 -z`.

**Reviewer agent.** One helper, `reviewer_agent(writer)`, picks it:
`effort.agents.reviewer` (a new optional role with the fields of `worker`)
when set, else the other agent when Orca lists it as installed (`orca agent
installed`), else a new worker of the writer's agent, recorded as `degraded`.
Plan review calls it with the coordinator's agent as the writer. The PR-review
line in `actions.rs`, which picks the other agent today, calls the same helper
with the node's agent and keeps its present output. The coordinator's agent is the `coordinator`
role of `effort.agents` or the config, else the agent of the calling Orca
session (`launch()` already needs that session).

**Graph review.** One worker. Its spec gives only the absolute paths of
`PLAN.md` and `plan.json`, the scope keys, and the checks: missing or needless
edges, phases that do not end in a shippable state, missing `ops` nodes for
deploys, backfills, flag flips and prod checks, and expand/migrate/contract
gaps. It names the personas `agents/design_critic.md` and `agents/zoom_out.md`
and the standard `resources/document_standards/zoom-out-standard.md`.

**Readiness review.** Two workers, started together:

*   the **code worker** gets each scope node's description and node card
    (written into the spec), its `owns` and `shares` paths, and the commit to
    read them at (`origin/<phase target>`, read with `git show
    <commit>:<path>`). Checks: can a worker do this from this text alone,
    unstated assumptions, and verification commands that do not prove the
    acceptance. Personas `agents/implementation_readiness.md` and
    `agents/codebase_details.md`, standard
    `resources/document_standards/implementation-readiness-standard.md`;
*   the **text worker** gets only the descriptions and node cards, written into
    its spec, and the instruction not to open the repository. Persona
    `agents/comprehension.md`, no standard. Its paraphrase test is the direct
    form of "can a worker do this from this text alone?".

The persona paths are absolute paths into `wg`'s own EGM copy (B2). Each spec
says that its own inputs, read-only rule, and report format replace the
persona's, and maps severities: a persona's Blocker or Major is `blocking`, a
Nit is `note`.

**Round 2 context.** A round 2 spec adds the round 1 report and each
finding's resolution, and the rule: "check only that each listed finding is
fixed or that its contest holds; raise no new finding".

**Report format.** Each worker writes
`.wg/evidence/plan-review/<kind>-<round>[-text].json`, and its `worker_done`
names it:

```json
{
  "kind": "graph|readiness",
  "part": "graph|code|text",
  "round": 1,
  "scope": ["k1", "k2"],
  "covered": ["k1", "k2"],
  "findings": [
    {
      "id": "G1",
      "round1_id": null,
      "severity": "blocking|note",
      "nodes": ["k1", "k2"],
      "type": "edge|ops|shippable|expand-contract|text|assumption|verification",
      "finding": "…",
      "fix": "…",
      "verdict": null
    }
  ]
}
```

In round 2, each finding has `round1_id` and a `verdict` (`fixed`, `contest
holds`, `still open`).

#### A7. Recording and settling the result

```text
wg plan-review <plan-dir> result graph|readiness --dispatch <id> --report <path>
wg plan-review <plan-dir> settle <finding id> fix|contest|escalate --note "<text>"
```

**`result`** refuses:

*   a dispatch id other than the recorded one (the PR review's dispatch-id
    rule, now in code);
*   a spec hash that changed;
*   a report whose `covered` list misses a scope key;
*   a run where `PLAN.md`, `plan.json`, the worktree's `HEAD`, or the hash of
    `git status --porcelain=v1 -z` changed between start and result, other
    than by a `wg load` that the journal records (the reviewer is read-only by
    instruction; this check finds a write without hashing the tree).

It then stores the findings in the `@effort` row (`plan_finding_<id>` with
kind, nodes, severity, type, state), posts one summary comment on the issue of
each named node, and, for each covered node that no blocking finding names,
sets `graph_seen` (or `readiness_seen` and `readiness_description`) to the
digest **recorded at start**. A node whose digest changed while the reviewer
ran therefore stays unreviewed and joins the next review. A readiness gate
opens only when both its workers' results are in. Notes never hold a node.

**`settle`**, for each blocking finding:

*   **fix**: the coordinator changes `plan.json` or the issue description and
    runs `wg load <plan-dir> --apply`, then `settle … fix`. The node's digest
    changed, so the node stays held until round 2 covers it.
*   **contest**: the coordinator keeps the plan and writes why. The node stays
    held until round 2 checks the contest.
*   **escalate**: the coordinator adds a `decision` node that blocks each
    named node, loads it, and runs `settle … escalate`. `wg` checks that the
    decision node exists and blocks each named node. The finding is then
    closed; the decision node holds the nodes through the normal blockers.

**State table** (per review kind, per cycle; a cycle starts at round 1):

| State | Entered when | Next |
| --- | --- | --- |
| `running` (round k) | `start` | `reported` at `result`; retry, fallback or `wait human` at the time limit (A8) |
| `reported` (round 1) | `result` with blocking findings | each finding settled → round 2 `running` if any fix or contest; else `escalated` |
| `reported` (round 2) | `result` of round 2 | a `still open` finding must be settled again as fix or escalate, with no review; then `capped` |
| `clean` | round 1 `result` with no blocking finding | end of cycle |
| `resolved` | round 2 `result` with every finding `fixed` or `contest holds` | end of cycle |
| `escalated` | the last open finding was settled by escalate | end of cycle |
| `capped` | round 2 findings settled with no review | end of cycle |
| `degraded` | a cycle ends after a fallback review | flag on the end state |

Round 2 covers only the nodes that a round 1 finding named (fixed or
contested), with no A3 widening. At `capped`, `settle` sets `graph_seen` or
`readiness_seen` to the node's **current** digest, so no round 3 starts. A
later graph change starts a new cycle at round 1. `wg status`, the node cards,
and the page show the end state.

#### A8. A reviewer that hangs

*   The time limit is 30 minutes from `_started` (config
    `plan_review_minutes`).
*   After it: `do plan-review-retry @effort`. `start … --retry` starts a new
    worker of the same agent with the same spec. The old dispatch id is no
    longer accepted.
*   After the retry's limit: `do plan-review-fallback @effort`. `start …
    --fallback` starts a new worker of the coordinator's agent, with a fresh
    context, never inside the coordinator session. The cycle's end state is
    flagged `degraded`, and `wg next`, `wg status` and the page show
    "degraded".
*   After the fallback's limit: `wait human @effort: <kind> review round <k>
    did not finish (3 workers)`. The human retries, or turns the mode off.
*   At autonomy `supervised`, the line after the retry's limit is `wait human`.
*   A failed start follows the reconcile path of `launch()`.

#### A9. Autonomy levels

| Level | Change |
| --- | --- |
| `full` | The coordinator settles every finding. Decision nodes follow `references/autonomy.md`: the coordinator may answer one that is not hard to reverse. |
| `standard` | None beyond A5–A8. Decision nodes go to the human. |
| `supervised` | The human's graph approval moves from "before `wg load --apply`" to "after the load and the graph review, before the first dispatch"; the human sees the findings and their resolutions. The wave approval comes after the readiness review. After a retry times out, the gate waits for the human. |

#### A10. Counters and the trial rule

`wg status <plan-dir> --metrics` prints one block per effort. Every counter
comes from the effort's journal (`.wg/journal.jsonl` and `journal.1.jsonl`)
and run fields, so it needs no Linear read:

| Counter | Definition |
| --- | --- |
| Dispatched nodes | Task and spike nodes with at least one dispatch. |
| Worker asks | Journal status changes of a task or spike node to `Needs <human>` while its run row holds a live worker dispatch (workers ask with `wg move <key> "Needs <human>"`, worker-spec step 8). |
| PR-review rounds | Changes of a node's `review_round`. |
| Blocking PR-review findings | Sum of `review_blocking`, which the coordinator records with `wg run set <plan-dir> <key> review_blocking=<n>` at each PR-review round. |
| Plan-review findings | By kind, severity, type, and resolution (fix, contest, escalate, capped), from `result` and `settle`. |
| Plan-review cost | Reviewer jobs, retries, fallbacks, and minutes from start to result; tokens from `wg usage`, which gets a fourth role `reviewer`: a session whose first user message holds the line `WG-PLAN-REVIEW`. |

The counters run on every effort, with the mode on or off, from the first
release. Efforts that finished before the release have asks and PR-review
rounds from their journal, but no blocking-finding counts; for them, rounds
are the proxy.

`wg next` publishes the block to the `work-graph status` document as one line,
`note metrics @effort -: nodes=<n> asks=<n> pr_rounds=<n> pr_blocking=<n>
plan_blocking=<n> plan_notes=<n> reviewer_jobs=<n> reviewer_minutes=<n>
reviewer_tokens=<n>`, which the page shows. `wg next` takes
`reviewer_tokens` from the `@effort` row, where `wg plan-review result` stores
the reviewer session's tokens (from `wg usage`); only `wg status --metrics`
reads transcripts.

**Trial rule.** After 2 to 3 efforts with the mode on and 2 to 3 with it off,
the coordinator reports the numbers and a recommendation. It recommends the
mode as the default for new efforts when worker asks per dispatched node fall
by at least 30%, blocking PR-review findings per PR fall by at least 20%, and
reviewer tokens stay under 10% of the effort's tokens; otherwise it recommends
keeping the mode opt-in. The rule makes a recommendation, not a switch: the
owner decides.

#### A11. Data flow

```mermaid
flowchart TD
  load["wg load --apply<br/>(structure, text and phase digests)"] --> next1["wg next"]
  next1 -->|"structure digest ≠ graph_seen"| gstart["wg plan-review start graph --run"]
  gstart --> greviewer["Graph reviewer<br/>(new worker, other agent)"]
  greviewer -->|"report JSON"| gresult["wg plan-review result graph"]
  gresult -->|"blocking finding"| settle["wg plan-review settle<br/>fix / contest / escalate"]
  settle -->|"fix: wg load --apply"| load
  settle -->|"escalate"| decision["decision node"]
  gresult -->|"no open finding"| wave["wg run set @effort wave=…"]
  wave --> rstart["wg plan-review start readiness --run"]
  rstart --> code["Code worker"]
  rstart --> text["Text worker<br/>(no repository)"]
  code --> rresult["wg plan-review result readiness"]
  text --> rresult
  rresult -->|"no open finding names the node"| dispatch["wg dispatch &lt;key&gt; --run"]
  rresult -->|"finding names the node"| settle
```

### B. Required skills and MCP servers

#### B1. The required list

`wg` carries the list in `skills/work-graph/requires.json`:

| Skill | Provided by | `wg` action |
| --- | --- | --- |
| `work-graph` | the `wg` release | link |
| `code-review`, `grilling`, `diagnosing-bugs`, `resolving-merge-conflicts`, `gh-close-review-loop` | the `wg` release (bundled) | link |
| `egm-*` (each folder under `skills/` of the EGM package) | `google/elephant-goldfish-model`, latest release | download, link, update |
| `stax` | stax (`st skills update`) | check; fix `st skills update` |
| `orca-cli`, `orchestration` | Orca | check; fix: install or update Orca |

**Bundled skills.** The five skills in the second row move into this
repository as their source of truth, at
`skills/work-graph/bundled/<name>/`. Their upstream is this repository's
release, so they are signed with `wg`, and `wg update rollback` takes them
back with `wg`. The release verifier already accepts every path under
`skills/work-graph/`. Their skill file is stored as `SKILL.bundled.md`, not
`SKILL.md`: an agent that scans the linked `work-graph` folder for nested
skills must not find them there. `wg` makes a read-only copy of each in the
store (B2) with the file named `SKILL.md`, and links that copy.

Each bundled skill keeps `license: MIT` and gets a `LICENSE` file: the four
Matt Pocock forks keep the upstream MIT notice and their `metadata.source`
lines; `gh-close-review-loop` is MIT under this repository's copyright. The
repository is public and names no person, company or host (AGENTS.md), so the
move removes such names from each file; `gh-close-review-loop` has them in
`SKILL.md` and in its scripts, including a hard-coded GitHub login that
becomes the result of `gh api user`.

**stax and Orca.** stax has its own skill installer (`st skills update`) that
writes the upstream skill into each agent's folder, as Orca does for its
skills. `wg` does not provide them; it checks them.

#### B2. The skill store

```text
~/.local/share/work-graph/skills/
  sources.json             # per source: version, commit or tag, last check and result
  links.json               # every link that wg made: path, target, agent
  .lock
  bundled/<wg-version>/<name>/   # read-only copies of the bundled skills
  egm/<tag>/               # one EGM package tree, read-only (files 0444, folders 0555)
  egm/current -> <tag>
  egm/previous -> <tag>
```

The store is apart from the signed release generations, so a file that a
skill writes in it does not break `wg`'s update check. `bundled/` keeps the
copies of the current and the previous `wg` version; `egm/` keeps `current`
and `previous`; `wg` deletes older trees.

`wg` always keeps its own EGM copy in the store, also when the user manages
their own EGM skills. The plan-review specs (A6) read persona files from
`skills/egm/current/` by absolute path, so the reviewers read the files that
`wg` checked, whatever copy the user's agent loads by name. The `egm-*` links
serve users who run the EGM design flow; no work-graph step loads an `egm-*`
skill by name. EGM's skills find `agents/` and `resources/` two folders above
the skill's real path; an agent that reads a linked skill must resolve the
link to find them, as EGM's own docs say for plain-path use.

#### B3. Links and ownership

For each skill and each agent, `wg` makes one link: Claude Code
`~/.claude/skills/<name>`, Codex `~/.agents/skills/<name>`.

`wg` records each link it makes in `links.json`. An entry is **`wg`-owned**
only when `links.json` holds it and it is still a symlink to the recorded
target. Every other entry with that name, in any folder that the agent reads,
is **user-managed**, and `wg` never changes or removes it:

*   Claude Code reads `~/.claude/skills`. An enabled Claude plugin named in
    `requires.json` for a skill family (`egm` for `egm-*`), as `claude plugin
    list --json` shows it, makes that family user-managed for Claude Code.
*   Codex reads `~/.agents/skills` and `~/.codex/skills`.

This is the rule that `wg install` already applies to `~/.local/bin/wg`: it
never replaces a launcher it did not make (README "Migrate a source
installation"). For a user-managed name, `wg` makes no link in that agent and
prints `skip <name> (<agent>): user-managed at <path>. Keep it if you still
use it.` So a skill never loads twice in one
agent, and `wg` never overwrites a user copy.

One adoption: a symlink whose target is exactly
`~/.local/share/work-graph/current/skills/work-graph` (the README's old manual
step) is recorded as `wg`-owned for `work-graph`.

A `wg`-owned link whose target is gone is relinked. A `wg`-owned link for a
skill that is no longer required is removed. `wg skills --uninstall` removes
every `wg`-owned link and the store, and leaves user-managed entries alone.

#### B4. Install and update

Commands:

*   `wg skills` prints one doctor line per required skill and agent, from
    `skills::status()`, which returns doctor findings: level `ok|warn|FAIL`,
    name `<skill> (<agent>)`, detail `<provider>; <fix>` (provider `wg
    <version>`, `egm <tag>`, `user-managed <path>`, `stax`, `Orca`). `wg
    doctor` prints the same lines.
*   `wg skills --install` copies the bundled skills, downloads EGM when it is
    missing, and reconciles the links. `wg install` runs it as its last step
    (a failure prints the fix and does not fail the `wg` install), and `wg
    doctor --fix` runs it.
*   `wg skills --update` checks EGM now.
*   `wg skills --rollback egm` switches `current` to `previous` and writes its
    tag to `skills.pin.egm` in the `wg` config.

**Daily check.** `due`, `claim` and `schedule` in `cli/src/update/mod.rs`
change to take a daily-job value (`flag`, `stamp`, `lock`, `limit`). The
release check is one job (`--wg-background-update`, `update-check`, 60 s);
the skill check is a second (`--wg-skills-update`, `skills-check`,
`skills/.lock`, 5 minutes). As for the release check, the calling `wg` reads
the stamp and the `WG_UPDATE=off` and `update-hold` rules, and starts the
detached process only when a check is due; the 60-second limit of the release
process does not apply to it. It reads `requires.json` of the current `wg` version. After
`wg` activates a new version or rolls back, the same process copies the
bundled skills of that version and reconciles the links.

**EGM update:**

1.  If a pin names `current`, stop. If it names `previous`, reuse that
    tree. Otherwise ask the GitHub API for the pinned release, or for the
    latest release of `google/elephant-goldfish-model` when there is no pin
    (one request). If the result names `current`, stop. If it names
    `previous`, reuse that tree. A reused tree goes straight to the
    pointer switch and link reconciliation in step 5.
2.  Download the release asset `egm-claude-<version>.zip` and the release's
    `SHA256SUMS` into a scratch folder in the store (size limit 64 MB), and
    check the zip's SHA-256 against it. This check finds a broken or partial
    download; it is not a trust check. If the release has no such zip, or
    the zip does not hold `skills/`, `agents/`, `resources/` and `docs/`,
    download the source tarball of the tag instead, with no checksum step.
3.  Extract with a new extractor (the release extractor accepts only members
    of a signed manifest): no absolute path, no `..`, no symbolic or hard
    link, regular files and folders only, at most 5,000 files.
4.  Check: each `skills/egm-*/SKILL.md` has a matching `name`, and the
    persona and standard files of A6 exist.
5.  Rename the tree into place and make it read-only. Switch `previous` to
    the old tree and `current` to the new, then reconcile the links.
6.  On any failure: delete the scratch tree, keep `current`, and record the
    error in `sources.json`; `wg skills` and `wg update status` show it.

**Offline.** A failed request keeps the installed copy and records `offline
<time>`; the next daily check tries again. A first install with no network
copies the bundled skills, and `wg skills` prints `FAIL egm: not installed`
with the fix `wg skills --install`.

**Builds that are not a managed release.** A source build has no daily
check. `wg skills --install` copies the bundled skills from the checkout's
`skills/work-graph/bundled/` and downloads EGM on request.

**Control.** Config `skills`:

```json
{
  "skills": {
    "auto_update": true,
    "pin": { "egm": "v0.2.0" }
  }
}
```

`auto_update: false` stops the daily EGM check. `wg skills --update` still
runs on request. `skills.pin.egm` selects an EGM release tag. Delete that key
to resume checks for the latest release. `wg skills` and `wg update status`
show `pinned to <tag>` while the key is set.

#### B5. MCP servers

The flow needs one MCP server, Linear: workers and the coordinator read and
write issues and comments through it (`references/worker-spec.md`,
`references/recovery.md`, `references/coordinator.md`).

*   `wg doctor` checks each installed agent CLI for a server on
    `mcp.linear.app`. A Codex server can reach that host through any
    transport. A disabled entry gives a warning.
*   If the Claude server is missing, `wg doctor --fix` runs
    `claude mcp add --scope user --transport http linear https://mcp.linear.app/mcp`.
    The user signs in at first use.
*   Codex setup is manual because `codex mcp add` can block for sign-in.
    When the server is missing and the name is free, `wg doctor --fix`
    prints `codex mcp add linear --url https://mcp.linear.app/mcp` and
    `codex mcp login linear` for the user to run. If an existing entry uses
    the name `linear`, `wg` leaves it for the user to edit.

#### B6. The owner's private skills repository (follow-up)

After the move, the owner's private skills repository should link the five
bundled skills from `wg`'s store and stop keeping its own copies. That change
belongs to that repository; this design only names it as a follow-up issue.

## Alternatives Considered

### Alternative A: Map plan review onto `review:thorough`

*   **Pros**: No new label, page control, or contract change.
*   **Cons**: Couples two separate costs: a user cannot buy a thorough PR
    review without the dispatch delay of plan review, or the reverse.
*   **Reason for Rejection**: Rejected by author: the two reviews catch
    different defects at different times, and the owner asked for a separate
    switch per effort.

### Alternative B: A field `effort.plan_review` in `plan.json`

*   **Pros**: No Linear or page work.
*   **Cons**: Only the coordinator could change it; the human changes the
    other levels on the page at any time, and `wg next` already detects label
    changes.
*   **Reason for Rejection**: Rejected by author: a label gives the page
    toggle and change detection with the existing level code.

### Alternative C: Measure first, gate later (or one review only in version 1)

*   **Pros**: Builds only the gate that fixes the largest failure type.
*   **Cons**: No protection for several efforts; graph defects (edges, `ops`
    nodes) wait.
*   **Reason for Rejection**: Rejected by author: the counters run from the
    first release, so the trial measures both reviews while they protect.

### Alternative D: Shadow mode (`plan-review:shadow`)

*   **Pros**: A hit rate per failure type, with no dispatch delay.
*   **Cons**: Full reviewer cost with no protection; matching later failures
    to findings is new, uncertain work.
*   **Reason for Rejection**: Rejected by author for version 1; the label
    group leaves room for it.

### Alternative E: Readiness gate per wave, or early review of the next wave

*   **Pros**: Per wave: one gate on `@effort`. Early review: the gate is often
    open when the wave becomes ready.
*   **Cons**: Per wave: one bad node holds every node. Early review: a review
    of wave N+1 before wave N's results change the plan runs twice.
*   **Reason for Rejection**: Rejected by author: a per-node gate keeps a
    failure local, as a failed node already stops only itself and the nodes
    above it.

### Alternative F: The coordinator starts the reviewer (as the PR reviewer today)

*   **Pros**: Least new code.
*   **Cons**: Scope, spec, dispatch id and the result check stay rules in
    prose that a coordinator can skip.
*   **Reason for Rejection**: Rejected by author: `wg` holds the rules that
    must not slip; generalizing `launch()` to a job row costs less than
    recovering a wrong gate.

### Alternative G: Counters from Linear issue history, or live in `wg next`

*   **Pros**: Linear history also counts moves made outside `wg`.
*   **Cons**: Workers ask with `wg move`, which the journal already records;
    a Linear read adds rate limits and a cache. Live counting in `wg next`
    misses asks answered between two runs.
*   **Reason for Rejection**: Rejected by author: the journal is one exact
    source, local, and covers past efforts.

### Alternative H: A review in the coordinator's own context

*   **Pros**: No reviewer job, no delay.
*   **Cons**: The coordinator wrote the plan and reads it with the same
    assumptions, which is what a fresh-context review exists to avoid.
*   **Reason for Rejection**: Rejected by author: every review, the fallback
    included, is a new worker.

### Alternative I: Fetch the five moved skills from this repository by tag

*   **Pros**: One fetch path for every skill.
*   **Cons**: Unsigned; `wg update rollback` would not take them back; a
    network failure at install leaves the flow without them.
*   **Reason for Rejection**: Rejected by author: their upstream is this
    repository's release, which is signed, offline-safe, and rolls back with
    `wg`.

### Alternative J: Bundle EGM in the `wg` release

*   **Pros**: Signed, offline, pinned with `wg`.
*   **Cons**: EGM has its own releases; its fixes would wait for a `wg`
    release, and `wg` would re-publish a third-party package.
*   **Reason for Rejection**: Rejected by author: EGM is installed and updated
    from its own releases.

### Alternative K: Load the flow's skills by absolute path, and link only `work-graph`

*   **Pros**: No name collision; the tested versions always run.
*   **Cons**: Every "load `<skill>`" in the references becomes a file path,
    and the agent reads a file instead of loading a skill.
*   **Reason for Rejection**: Rejected by author: links with recorded
    ownership avoid collisions; only the plan-review specs read EGM files by
    path.

### Alternative L: Copy the EGM persona text into `wg`'s own specs

*   **Pros**: No dependency on EGM's layout.
*   **Cons**: Loses EGM updates; the copy drifts and must keep the Apache-2.0
    notice.
*   **Reason for Rejection**: Rejected by author: the specs point at the
    installed persona files, and the EGM check (B4 step 4) fails an update
    that moves them.

### Alternative M: `wg` installs the `stax` skill

*   **Pros**: One installer for every skill except Orca's.
*   **Cons**: stax installs and updates its own skill in the same folders;
    two installers for one name break the ownership rule.
*   **Reason for Rejection**: Rejected by author: stax owns its skill.

### Alternative N: Review the whole graph after each change

*   **Pros**: No per-node scope state.
*   **Cons**: Each small replan holds every undispatched node of the effort.
*   **Reason for Rejection**: Rejected by author: the owner chose a review of
    the changed nodes and their neighbours, widened to the phase when a phase
    boundary changes.

## Risks and Mitigations

| Risk | Mitigation |
| --- | --- |
| An upstream EGM change (or a compromise of its releases) reaches every machine at the next daily check. | `wg` records the tag, keeps `previous`, and supports a pin, `auto_update: false`, and `wg skills --rollback egm`. The `SHA256SUMS` check only finds broken downloads. Plan reviewers are read-only workers whose output `wg` checks. |
| A reviewer writes to the coordinator worktree. | `result` refuses a run where `PLAN.md`, `plan.json`, or tracked files changed outside `wg load`. |
| The gate holds work too long. | Per-node holds and the time limits of A8; turning the mode off releases every node at once. |
| Reviewer findings are noise, and the coordinator settles them with no second view. | Round 2 checks fixes and contests; a contest that round 2 rejects must become a fix or a decision. The counters show notes against blocking findings. |
| EGM moves or renames a persona file. | The EGM update check (B4 step 4) fails, and `current` stays on the last good tag. |
| Page and `wg` versions differ. | The page shows "on, waiting for wg" until `wg` publishes the `plan-review` line. |
| An agent loads a skill twice. | Recorded ownership, the per-agent folder rules, the plugin rule, and the bundled `SKILL.bundled.md` name. |

## Non-Functional Requirements

*   **Security and privacy.** Skill updates bring text that agents follow
    (see Risks). The extractor refuses absolute paths, `..`, and links. Plan
    reviewers write only their report under `.wg/evidence/plan-review/`. The
    public repository gets no private names. `wg` never handles the Linear MCP
    sign-in.
*   **Performance and cost.** With the mode on, each graph change costs one
    reviewer job, and each wave two. A graph reviewer reads two files; a
    readiness code worker reads each node's text and its `owns`/`shares`
    files. Their token cost is measured by A10, not assumed. Dispatch waits
    for the review, within the limits of A8.
*   **Rollout and rollback.**
    *   Order: a `wg` release with the mode, the counters and `wg skills`;
        then `wg contract --write` and the page deploy.
    *   The Python reference oracle and its tests change in the same PR as
        the CLI.
    *   The mode is off by default. A release adds the digests, the
        counters, the skill links and the doctor lines, but changes no gate
        until the human turns the mode on. To roll back the mode, turn it
        off.
    *   `wg skills --rollback egm` restores the previous EGM tree; `wg
        skills --uninstall` removes every `wg` link.

## Additional Resources

*   `docs/designs/plan-review-mode/concepts_brief.md`: the brainstorm brief and
    the owner's decisions.
*   `docs/designs/plan-review-mode/consolidated_review_report.md` and
    `goldfish_review_report.md`: the EGM review and its resolution.
*   `skills/work-graph/SKILL.md`, `references/review-and-merge.md`,
    `references/autonomy.md`, `references/setup.md`, `references/terms.md`.

## Future Improvements

*   **Shadow level** `plan-review:shadow` (Alternative D).
*   **Rule checks**: move mechanical graph checks into `wg check` warn rules.
*   **Early readiness review** of wave N+1 while wave N runs (Alternative E).
*   **One review gate for all kinds**: one state machine for the PR review,
    the graph review and the readiness review.

--------------------------------------------------------------------------------

## Detailed Implementation Plan

Four PRs, in this order. Each passes AGENTS.md "Before each push" and the
checks of `.github/workflows/`.

1.  **P1, bundled skills and links:** the five skills move in; `wg skills`
    with bundled skills, links, ownership, and the doctor checks.
2.  **P2, EGM store:** download, check, update process, rollback, pin.
3.  **P3, counters:** `wg status --metrics`, `review_blocking`, the
    `reviewer` usage role, the metrics line.
4.  **P4, plan-review mode:** label, digests, gate, reviewer jobs, page.

P4 depends on P2 (the EGM copy) and P3 (the counters run before the mode is
first turned on). A follow-up issue covers the owner's private repository
(B6). Each PR builds and passes the checks on its own: no PR documents a
command that a later PR adds.

### Target Files to Create/Modify

#### P1. Bundled skills and links

##### 1. `skills/work-graph/bundled/{code-review,grilling,diagnosing-bugs,resolving-merge-conflicts,gh-close-review-loop}/` (Create)

*   **Type / Scope**: Agent skills (Markdown, each skill's `agents/` folder,
    and `gh-close-review-loop/scripts/pr_threads.py` and
    `scripts/test_pr_threads.py`).
*   **Proposed Changes**: The owner exports the five folders from the private
    skills repository into the worker's worktree before the PR (a step that
    needs that repository's access; the PR's issue says so). The worker then:
    renames each `SKILL.md` to `SKILL.bundled.md`; keeps `license: MIT` and
    the `metadata.source` lines; adds a `LICENSE` (the upstream MIT notice for
    the four forks; this repository's MIT notice for `gh-close-review-loop`);
    removes every person, company and host name; replaces the hard-coded
    GitHub login in `pr_threads.py` with the result of `gh api user`; copies
    no symbolic link; and checks the folder with `git ls-files -s` (no mode
    `120000`).

##### 2. `skills/work-graph/requires.json` (Create)

*   **Type / Scope**: Data file, shipped in the release.
*   **Proposed Changes**: For each required skill: `name`, `provider`
    (`release`, `bundled`, `egm`, `stax`, `orca`), `path` (for bundled:
    `bundled/<name>`), `agents` (`claude`, `codex`), and for EGM the
    `claude_plugin` name (`egm`), the repository, the asset pattern
    (`egm-claude-{version}.zip`), and the files the check needs.

##### 3. `packaging/releases/package.py`, `packaging/releases/test_release.py` (Modify)

*   **Type / Scope**: Release packaging.
*   **Proposed Changes**: Include `skills/work-graph/bundled/**` (already
    under the accepted prefix); a test that the manifest holds each bundled
    file and no file named `SKILL.md` under `bundled/`.

##### 4. `cli/src/skills/mod.rs`, `cli/src/skills/links.rs`, `cli/src/skills/store.rs` (Create), `cli/src/lib.rs`, `cli/src/main.rs` (Modify)

*   **Type / Scope**: Rust module and registration.
*   **Proposed Changes**:
    *   `mod.rs`: the `wg skills` verb and flags (`--install`, `--update`,
        `--rollback <source>`, `--uninstall`; `--update` and `--rollback`
        print "needs P2" until P2 lands), and `status() -> Lines` for doctor.
    *   `links.rs`: `links.json`, the ownership rule of B3, the folders each
        agent reads, `claude plugin list --json`, the one adoption rule,
        reconcile, and uninstall.
    *   `store.rs`: `sources.json`, the lock, the `bundled/<wg-version>/` copy
        with `SKILL.bundled.md` → `SKILL.md`, read-only modes, prune to the
        current and previous `wg` versions.
    *   For a source build: the bundled copy comes from the checkout.

##### 5. `cli/src/update/install.rs`, `cli/src/update/mod.rs` (Modify)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: `wg install` runs `skills --install` last and prints
    its lines. After activation and after `wg update rollback`, start `wg
    --wg-skills-update` (detached) to copy the bundled skills of the new
    version and reconcile links.

##### 6. `cli/src/integration/checks.rs`, `cli/src/diagnostics/mod.rs` (Modify)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: `wg doctor` adds `skills::status()` and the Linear
    MCP lines (B5), each only for an installed agent CLI (`claude`, `codex` on
    PATH). `--fix` runs `wg skills --install` and the two `mcp add` commands
    when the server is missing.

##### 7. `cli/src/integration/help/root.txt`, `cli/src/integration/help/doctor.txt`, `cli/src/integration/help/skills.txt` (Modify, Create)

*   **Type / Scope**: Help text.
*   **Proposed Changes**: Register `skills`; describe the new doctor lines.

##### 8. `cli/tests/skills.rs` (Create)

*   **Type / Scope**: Rust integration tests with a temporary `HOME`.
*   **Proposed Changes**: first install links both agents; a user-managed
    entry in any read folder is skipped and unchanged, also a link that the
    user made to a `wg` path; the README hand link is adopted; a broken
    `wg` link is relinked; an enabled `egm` Claude plugin skips `egm-*` for
    Claude only; uninstall removes only recorded links; a source build copies
    from the checkout.

##### 9. `.github/workflows/ci.yml` (Modify)

*   **Type / Scope**: CI.
*   **Proposed Changes**: In the `skill` job, also run `python3 -m unittest`
    for `skills/work-graph/bundled/gh-close-review-loop/scripts/test_pr_threads.py`.

##### 10. `README.md`, `skills/work-graph/references/setup.md` (Modify)

*   **Type / Scope**: Docs.
*   **Proposed Changes**: "Install the skill": `wg install` links the skills;
    list the required skills and providers, `wg skills`, `st skills update`,
    Orca, and the Linear MCP step; the licenses of the bundled skills. setup.md
    "Run wg" names `wg skills`, and "Worker sessions" points to
    `requires.json` as the one list of required skills.

#### P2. EGM store

##### 11. `cli/src/skills/fetch.rs`, `cli/src/skills/extract.rs` (Create), `cli/src/skills/mod.rs` (Modify)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: `fetch.rs`: the latest-release request, the pin, the
    asset and `SHA256SUMS` download with the HTTP client of
    `update::check` (made `pub(crate)`) and a 64 MB limit, the source-tarball
    fallback, the checks of B4 step 4, the switch of `current`/`previous`,
    the failure and offline records. `extract.rs`: zip and tar.gz extraction
    with the B4 step 3 rules. `mod.rs`: `--update`, `--rollback egm`.

##### 12. `cli/src/update/mod.rs` (Modify)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: The `--wg-skills-update` entry point: `skills-check`
    stamp, `skills/.lock`, a 5-minute limit; `due`, `claim` and `schedule`
    take the daily-job value of B4. `wg update status` prints the EGM check
    result and the configured pin.

##### 13. `cli/src/state/config.rs`, `cli/src/state/defaults.json` (Modify)

*   **Type / Scope**: Rust, config.
*   **Proposed Changes**: Accept and validate `skills` (`auto_update` bool,
    `pin` map with the key `egm` and a tag value).

##### 14. `cli/tests/skills_fetch.rs` (Create)

*   **Type / Scope**: Rust tests with a local HTTP server started by the test
    (the fetch base URL comes from an environment variable that only test
    builds read, as a runtime setting).
*   **Proposed Changes**: update to a new tag keeps `previous`; a checksum
    mismatch keeps `current`; a zip without `agents/` falls back to the
    tarball; a tarball with `..`, an absolute path or a link is refused; a
    missing persona fails the check; offline records and keeps `current`; a
    pin selects a release; rollback pins; unpinning reuses the retained
    latest release; `auto_update: false` stops the daily check; `update-hold`
    stops it.

#### P3. Counters

##### 15. `cli/src/local/metrics.rs` (Create), `cli/src/workflow/command.rs`, `cli/src/local/help/run.txt`, `cli/src/automation/publish.rs` (Modify)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: `wg status <plan-dir> --metrics` with the counters
    of A10 from the journal and run fields; the `note metrics` line published
    to the status document. The status help names `--metrics`.

##### 16. `cli/src/usage/mod.rs`, `cli/src/usage/transcript.rs` (Modify)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: Role `reviewer` for a session whose first user
    message holds the line `WG-PLAN-REVIEW`, checked before the `worker`
    role.

##### 17. `cli/src/local/contract.rs`, `skills/work-graph/contract.json`, `src/lib/types.ts`, `src/App.tsx` (Modify)

*   **Type / Scope**: Contract and page.
*   **Proposed Changes**: The `metrics` note verb and its fields in the
    contract; the page shows the line on the project's status view.

##### 18. `skills/work-graph/references/review-and-merge.md` (Modify)

*   **Type / Scope**: Skill docs.
*   **Proposed Changes**: At each PR-review round, `wg run set <plan-dir>
    <key> review_blocking=<n>`.

##### 19. `tests/cli-parity/reference/wg.py`, `tests/cli-parity/reference/test_wg.py`, `cli/tests/local.rs` (Modify)

*   **Type / Scope**: Python oracle and tests.
*   **Proposed Changes**: Mirror the metrics, the usage role
    (`usage_role`), and the contract change; test each counter's definition
    with journal fixtures, including an ask by a worker and a move by the
    coordinator that must not count.

#### P4. Plan-review mode

##### 20. `cli/src/workflow/levels.rs`, `cli/src/workflow/mod.rs`, `cli/src/workflow/command.rs`, `cli/src/main.rs` (Modify)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: `Level::PlanReview` (group `plan-review`, child
    `plan-review:on`, default off, verb `plan-review`); a remove path in
    `Level::set`. `wg plan-review` parses its first argument after the plan
    directory: none, `on`, `off` (level); `start <kind>`, `result <kind>`,
    `settle <id> <class>` (subcommands).

##### 21. `cli/src/workflow/plan_review.rs` (Create)

*   **Type / Scope**: Rust module.
*   **Proposed Changes**: Scope (A3, A4); spec writing; start through the job
    row of `launch()`; `result` checks and the writes of A7; `settle` with the
    decision-node check; the state table; the time limits of A8; summary
    comments.

##### 22. `cli/src/workflow/load.rs`, `cli/src/local/graph.rs` (Modify)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: Compute and store the structure, text and phase
    digests with the canonical JSON of A3. Accept the `reviewer` role in
    `effort.agents`.

##### 23. `cli/src/automation/actions.rs`, `cli/src/automation/live_loop.rs`, `cli/src/automation/findings.rs` (Modify)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: The gate of A5; the third row of the `levels()`
    table (A1), read in `refresh_effort`, also for `wg wake` and `wg tick`;
    `label()` through `Level::parse_label`; the notes filter of `live_loop.rs`
    adds `plan-review` and `metrics`; `changes_effort` in `findings.rs` reads
    the quiet mark of the level table instead of a hard-coded list.

##### 24. `cli/src/jobs/launch.rs`, `cli/src/state/config.rs` (Modify)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: `launch()` takes a job row (`node key` or `@effort`);
    for `@effort`, no claim label and no status move. `dispatch` refuses a
    held node and a changed description hash. `Agent` and `validate_agents` /
    `resolved_agents` accept the `reviewer` role; config accepts
    `plan_review_minutes`.

##### 25. `cli/src/local/rows.rs`, `cli/src/local/card.rs` (Modify)

*   **Type / Scope**: Rust.
*   **Proposed Changes**: The owned-prefix table of A5, and `wg run set`
    refuses its fields. `wg run rebuild` restores them from the journal like
    the other fields. The node
    card shows the graph and readiness state.

##### 26. `cli/src/local/contract.rs`, `skills/work-graph/contract.json` (Modify)

*   **Type / Scope**: Contract.
*   **Proposed Changes**: `project_labels` gets `plan_review_group`,
    `plan_review_prefix`, `plan_review_levels` (`on`), default `off`;
    `setup.project_label_groups` adds `plan-review`; the new `wg next` verbs;
    the card fields. Regenerate with `wg contract --write`.

##### 27. `skills/work-graph/references/plan-review-spec.md`, `skills/work-graph/references/plan-review.md` (Create)

*   **Type / Scope**: Spec template (embedded) and coordinator docs.
*   **Proposed Changes**: The graph, code and text specs of A6 with
    placeholders, the report format, the marker line; the coordinator's steps
    for each new verb, settling, and the fallback.

##### 28. `skills/work-graph/SKILL.md`, `references/autonomy.md`, `references/terms.md`, `references/coordinator.md`, `references/recovery.md`, `references/page.md`, `cli/src/integration/explain.txt` (Modify)

*   **Type / Scope**: Skill docs.
*   **Proposed Changes**: SKILL.md: the gate rule (A2), and a link to
    `plan-review.md` from steps 2 and 3. autonomy.md: A9. terms.md: graph
    review, readiness review, digests. coordinator.md: the new lines.
    recovery.md: a lost reviewer. page.md: the toggle. `explain.txt`: the
    `wg explain` text of the new verbs.

##### 29. `src/lib/planReview.ts` (Create), `src/lib/types.ts`, `src/api.ts`, `src/App.tsx`, `src/styles/bar.css`, `src/lib/graph.ts` (Modify)

*   **Type / Scope**: Page.
*   **Proposed Changes**: `planReviewOf(labels)`; `planReview` on Project;
    `api.planReview(projectId, on, workspace)` (the workspace id, as the other
    level calls pass it); the top-bar toggle, its mobile-menu place, owner
    only, the helper text of A1 and the waiting state; the graph and
    readiness state on node cards.

##### 30. `server/app.ts`, `server/access.ts`, `server/linear.ts` (Modify)

*   **Type / Scope**: Server.
*   **Proposed Changes**: `POST projects/:id/plan-review` (owner only) adds
    or removes the label through `setGroupLabel` with a new remove path, and
    enqueues `next`; `listProjects` reads the label.

##### 31. Tests: `server/app.test.ts`, `server/linear.test.ts`, `src/lib/link.test.ts`, `src/lib/graph.test.ts`, `e2e/bar.spec.ts`, `cli/tests/plan_review.rs` (Modify, Create)

*   **Type / Scope**: Tests.
*   **Proposed Changes**: Server: the route, access, add and remove. Page:
    contract agreement, toggle, helper text, waiting state. CLI: canonical
    digests; scope (delta, neighbours, phase widening, no widening in round
    2); the gate order; per-node and multi-node holds; `dispatch` refusals;
    `run set` refusals; `result` refusals (dispatch id, spec, coverage,
    worktree writes) and start-digest marking; `settle` with the escalate
    check; every row of the state table; time limits, retry, fallback, `wait
    human`; `supervised`; mode on mid-effort and off; `plan-review:on` not
    parsed as a `review:` level; the job row of `launch()`.

##### 32. `tests/cli-parity/reference/wg.py`, `tests/cli-parity/reference/test_wg.py`, `tests/cli-parity/workflow.py`, `tests/cli-parity/automation-decisions.py`, `tests/cli-parity/expected.json`, `tests/cli-parity/cases.txt` (Modify)

*   **Type / Scope**: Python oracle and parity tests.
*   **Proposed Changes**: Mirror the level, the digests (same canonical
    JSON), the gate lines, the run fields, the `run set` refusals, and the
    contract. `wg skills` (P1, P2) is not mirrored: it acts on the local
    machine, not on a plan.

### Verification Plan

*   **Repository checks**: AGENTS.md "Before each push", and the workflows
    `ci.yml`, `rust-ci.yml` (clippy and fmt) and `cli-parity.yml`.
*   **Added by this design**: `pnpm test:e2e` for the page toggle;
    `python3 -m unittest` for `packaging/releases/test_release.py` and the
    bundled `test_pr_threads.py` (item 9 adds it to `ci.yml`); `wg contract
    --write` leaves no diff.
*   **End to end**:
    *   P1/P2: with a temporary `HOME`, `wg install` from a local release,
        then `wg skills` shows every skill `ok` with its version; a second run
        changes nothing; a pre-made `~/.claude/skills/grilling` folder shows
        `user-managed` and is unchanged.
    *   P4: on a test effort with the mode on, a load starts a graph review, a
        wave starts a readiness review, and a held node dispatches only after
        its findings are settled.
*   **Success measure**: the trial of A10: `wg status <plan-dir> --metrics`
    on 2 to 3 efforts each way, the coordinator's recommendation from the
    trial rule, and the owner's decision.

--------------------------------------------------------------------------------

<!-- Provenance: Indicates initial structural drafting via EGM. -->

*Drafted with EGM*

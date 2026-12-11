# Feature concept: plan-review mode and bundled required skills (work-graph)

Author: work-graph maintainers. Date: 2026-12-10. Repository root: the folder that holds this `docs/` folder.


Status: superseded input. See `concepts_brief.md` (the owner's decisions) and `../plan-review-mode.md`.

## Background (facts from the code)

- work-graph plans a multi-PR effort as a graph (`plan.json`, `PLAN.md`), syncs it to Linear with `wg load --apply`,
  and a coordinator agent runs Orca workers. `wg next` prints `do`/`wait`/`note` lines and gates each step.
  See `skills/work-graph/SKILL.md` and `skills/work-graph/references/*.md`.
- Per-effort levels are Linear project label groups: `autonomy` (full/standard/supervised) and `review`
  (`review:thorough|standard|light`). Code: `cli/src/workflow/levels.rs`; page: `src/lib/autonomy.ts`,
  `src/lib/review.ts`, `src/App.tsx`; shared names in `skills/work-graph/contract.json` (`project_labels`).
- The existing wave review (`references/review-and-merge.md`) reviews each PR after code done, by a different agent
  from the writer, as an Orca worker; results go to run fields (`review`, `review_round`, `review_dispatch`).
- `effort.agents` in plan.json already has roles `coordinator` and `worker` (`cli/src/automation/page_agents.rs`).
- `wg install` (`cli/src/update/install.rs`) installs `wg`, the work-graph skill, and the Orca plugin under
  `~/.local/share/work-graph/versions/<v>` with `current` link, from a signed release archive. The README tells the
  user to `ln -s` the skill into `~/.claude/skills` (Claude Code) or `~/.agents/skills` (Codex) by hand.
  `wg agents --install` registers the Orca plugin only. `wg doctor` (`cli/src/diagnostics/`) checks gh, st, orca,
  config and tokens, not skills.
- Skills the flow loads: work-graph, orchestration, orca-cli, stax, code-review, resolving-merge-conflicts,
  diagnosing-bugs, grilling, gh-close-review-loop. Sources: Matt Pocock MIT forks (code-review, grilling,
  diagnosing-bugs, resolving-merge-conflicts), stax upstream (stax repo), Orca ships its own orca-cli and
  orchestration, gh-close-review-loop is the owner's own (no license).
- EGM (google/elephant-goldfish-model, Apache-2.0, v0.2.0) skills read `agents/`, `resources/` and `docs/` two
  folders above each skill at run time, so the whole repo must be installed, and each `skills/egm-*` is linked
  from the skills folder into the vendored repo.
- Claude Code reads only `~/.claude/skills`; Codex reads `~/.agents/skills`. A same-name skill in two places, or a
  claude.ai-synced copy, loads twice.

## Anchored hypothesis (confirmed by the owner)

(A) Plan-review mode is a per-effort project label group `plan-review` (one child `on`; no label = off), so levels
can come later without a migration. One top-level toggle button on the page, with helper text that says what the
mode does and what it costs (one more reviewer per graph and per wave, a short delay before dispatch). When on,
`wg next` gates dispatch behind two fresh-context reviews, each run as an Orca worker of the agent that is not the
coordinator (overridable through `effort.agents` if roles fit):
- Graph review after each `wg load --apply` that changes nodes or edges: reads only PLAN.md and plan.json; on a
  mid-effort replan, only the delta (new/changed nodes and edges plus direct neighbours). Looks for missing or
  needless edges, phases that do not end shippable, missing ops nodes (deploys, backfills, flag flips, prod
  checks), expand/migrate/contract gaps.
- Wave review before the first dispatch of each wave: for each node, the issue description, acceptance,
  owns/shares and the code. "Can a worker do this from this text alone?", unstated assumptions, verification
  commands that do not prove what they claim.
- wg ships its own short reviewer specs that point at the installed EGM persona files (design critic,
  implementation readiness, codebase details). Findings are classed PROPOSE FIX / CONTEST / ESCALATE. The
  coordinator resolves them itself (edit plan.json or the description, `wg load` again, at most one re-review).
  An ESCALATE that needs an architecture choice becomes a `decision` node for the human. The human still never
  approves a graph or design (except at autonomy `supervised`, where the review runs first so the human sees
  findings and resolutions).
- Measurement: per-effort counters in run fields (worker Needs-human asks, blocking wave-review findings, fix
  rounds, plan-review findings by class), shown in `wg status` / page; compare on vs off by hand after 2-3 efforts.

(B) Required skills: `wg install` bundles the MIT/Apache skills it needs (the Matt Pocock forks, stax, the whole
EGM repo at a pinned tag) in the signed release archive (offline, no install-time fetch), with license notices.
It links them into `~/.claude/skills` and `~/.agents/skills`. A same-name skill that is already installed and is
not a wg link is never overwritten or linked twice: install skips it and says so; doctor reports it as
user-managed. Orca's orca-cli and orchestration are not bundled; doctor checks them and names Orca as the fix.
Updates ride wg's existing signed self-update.

## Open questions at concept time (answered 2026-12-10)

1. Which failure type hurts most (worker asks, wrong edges, missing ops nodes, bad verification commands)? No data.
2. gh-close-review-loop: license it for bundling, or leave it out and have doctor warn.

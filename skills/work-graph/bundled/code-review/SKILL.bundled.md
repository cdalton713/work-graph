---
name: code-review
description: Review a branch, pull request, commit range, or worktree diff against repository standards and the originating specification. Use when the user asks for code review or review since a fixed point.
license: MIT
metadata:
  source: https://github.com/mattpocock/skills
  source-commit: 58af1d77d729302e277e034758973e42561a63f8
  adaptation: Uses local repository instructions and does not require upstream setup files.
---

# Code Review

Review one fixed diff on two separate axes:

- **Standards:** Does the change follow repository rules and sound code design?
- **Spec:** Does the change implement the requested behavior without omissions or
  scope creep?

This is a read-only workflow. Report findings. Do not change code, resolve
threads, or publish comments unless the user also asks for those actions. Use
`gh-close-review-loop` instead when the task is to resolve existing PR review
threads.

## 1. Pin the Review Surface

Resolve the fixed point before reviewing:

- Use the commit, tag, or branch the user supplied.
- For a pull request, use its base branch and merge base.
- For “this branch,” derive the tracking or repository default branch when that
  relation is clear.
- For uncommitted work alone, use `HEAD` as the fixed point and state that the
  review is not a commit range.

The review surface is every change since the merge base in this checkout:
commits, uncommitted edits, and untracked files.

```text
git diff --merge-base <fixed-point>
git ls-files --others --exclude-standard
git log <fixed-point>..HEAD --oneline
```

Read each untracked file in full; it is new code that the diff does not show.

Confirm that the fixed point resolves and that the intended diff is not empty.
If more than one base is plausible and the choice changes the review, ask the
user.

Preserve user-owned dirty changes. A review does not authorize cleanup.

## 2. Gather the Sources of Truth

Read repository instructions first, including applicable `AGENTS.md`,
`AGENTS.local.md`, contributing guides, and subsystem rules. `AGENTS.local.md`
is definitive where it conflicts with `AGENTS.md`. Then search the repository
for every other file that documents how code should be written (for example
`CODING_STANDARDS.md`, `CONTRIBUTING.md`, style guides, and per-directory
rules). Each file found is a Standards source; list them in the report.
Follow the repository's required navigation tools and source order.

Find the spec in this order:

1. Issue or ticket references in branch or commit metadata.
2. A pull request body, linked issue, or path provided by the user.
3. An approved design, implementation plan, ADR, or local spec associated with
   the branch.
4. The current conversation.

Use the configured connector or CLI for the actual tracker. Do not require a
special setup document when repository instructions already define the tracker.
If no spec exists, say so and review the Standards axis only.

## 3. Review the Standards Axis

Apply documented repository rules first. A repository rule overrides a generic
heuristic.

Then examine the changed behavior for:

- correctness errors, edge cases, races, unsafe state, and security exposure;
- missing behavioral tests or tests that cannot catch the claimed break;
- error handling that hides failures or changes the public contract;
- duplicated business logic or fixes placed outside the owning layer;
- interface changes that leak implementation detail or increase caller burden;
- unnecessary abstractions, hooks, options, or compatibility paths;
- changes that conflict with neighboring idioms or existing internal clients.

Use these code smells only as named judgment aids, not automatic violations:

- mysterious name,
- duplicated code,
- feature envy,
- data clump or primitive obsession,
- repeated conditional dispatch,
- shotgun surgery or divergent change,
- speculative generality,
- message chain or middleman,
- refused inheritance.

Skip findings that normal lint or formatting tools report more precisely unless
the tool output is itself part of the review request.

## 4. Review the Spec Axis

For each requirement, trace it to the diff and its tests. Report:

- missing or partial requirements;
- implemented behavior that contradicts the requirement;
- unrequested behavior or public contract changes;
- acceptance criteria with no verification;
- tests whose expectations come from current output instead of intended
  behavior.

Quote or link the smallest spec fragment needed to support each finding. Do not
invent requirements that the source does not contain.

## 5. Keep the Axes Independent

When the runtime and task authorize delegation, use two fresh-context reviewers
in parallel: one for Standards and one for Spec. Give both the same diff
commands (tracked diff, untracked file list, commit list) and only the sources
needed for that axis.

When delegation is unavailable, review the axes sequentially. Keep separate
notes and finish one axis before loading the conclusions of the other. Do not
let strong code quality hide a wrong implementation, or strong spec alignment
hide unsafe code.

## 6. Step Back to the Architecture

Before writing findings, look at them together. When two or more findings
share one cause (a missing invariant, a contract owned by the wrong layer, a
state model that allows impossible states, a duplicated source of truth),
report that cause as one architectural finding and list the symptoms under it.
Do not report each symptom as its own patch. A review that yields many local
guards for one design flaw has missed the real finding.

Ask once per review: "Is there one structural change that would make several
of these findings impossible?" If yes, lead with it.

## 7. Classify Blocking vs Non-blocking

Label every finding **blocking** or **non-blocking** using this bar.

Blocking:

- incorrect behavior on a realistic input or path the change touches;
- data loss, corruption, or an irreversible side effect;
- a security or authorization gap;
- a broken public contract or an unrequested contract change;
- a missing or contradicted spec requirement;
- a missing test for behavior the change claims to add or fix;
- an architectural finding from section 6.

Non-blocking:

- edge cases that need unrealistic inputs or states the system already
  prevents elsewhere;
- naming, structure, or readability improvements that do not change behavior;
- defensive checks for conditions the owning layer already guarantees;
- follow-up refactors outside the change's scope.

When unsure, state the concrete scenario that would make it blocking. If you
cannot name one, it is non-blocking.

## 8. Report Findings First

Order findings by severity within each axis, blocking before non-blocking. For
each finding, include:

- severity, axis, and blocking or non-blocking;
- file and line;
- the observed behavior;
- why it violates a rule, contract, or requirement;
- the smallest root-cause direction, without implementing it.

Do not report style preferences as defects. If evidence is incomplete, label
the item as a question and state what would resolve it.

End with separate summaries for Standards and Spec, each with a blocking count.
If no blocking findings exist, say the change is mergeable on this review and
list non-blocking items as optional. If no findings exist, state that directly
and list any verification limits or residual risks.

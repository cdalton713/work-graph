# EGM design review of agent-host-abstraction.md

Target: [`../../../agent-host-abstraction.md`](../../../agent-host-abstraction.md). Method: EGM review stages 5 to 9,
run in order, with read-only fresh-context reviewers (Orca workers); fixes applied by the author after each stage;
one re-audit of Stage 9. Decisions that change the scope, a goal, or the Orca path went to the owner.

## Reviewer status

| Stage | Reviewer | Agent | Status | Findings |
|---|---|---|---|---|
| 5 Initial zoom out | zoom out | Claude | completed | 0 Blocker, 4 Major, 8 Nit |
| 5 Initial zoom out | inventive catalyst | Codex | completed | 2 Blocker, 5 Major |
| 6 Comprehension | comprehension | Claude | completed | 0 Blocker, 7 Major, 10 Nit |
| 7 Critic | design critic | Claude | completed | 0 Blocker, 8 Major, 6 Nit |
| 7 Critic | structural | Codex | completed | 1 Blocker, 7 Major, 2 Nit |
| 7 Critic | style | Claude | completed | 0 Blocker, 8 Major, 11 Nit |
| 8 Intermediate zoom out | zoom out | Codex | completed | 2 Blocker, 6 Major, 2 Nit |
| 9 Implementation readiness | implementation readiness | Codex | completed | 5 Blocker, 7 Major, 1 Nit |
| 9 Implementation readiness | codebase details | Codex | completed | 6 Blocker, 7 Major, 1 Nit |
| 9 Implementation readiness | style | Claude | completed | 0 Blocker, 6 Major, 10 Nit |
| 9 re-audit | implementation readiness | Codex | completed | 1 of 25 resolved, 24 partly resolved, 1 new Blocker |

## Owner decisions taken during the review

*   **R1 (Stage 5).** The Orca path may add one `stat` of a marker file per command and one trait call, and nothing
    else on a machine without another host. Rejected: literal zero new work (no mismatch refusal from Orca
    commands, duplicated code paths).
*   **D2 refined (Stage 8).** The cross-host read in the Orca autostart check runs where the marker file lists
    herdr, not wherever herdr is installed. The marker is also written by every herdr setup step. The first-use
    gap is a documented limit.
*   **A5 (draft).** `wg update rollback` and `wg doctor` refuse when an older `wg` meets open herdr work, where they
    can detect it; the design lists what they cannot detect.

## Main changes made in response

*   Stage 5: the exact Orca-path cost; Orca functions keep their bodies (thin adapter); golden trace extended to
    output, files, processes, and error branches; non-Orca rows stored in `run.hosted` (storage boundary for older
    binaries); start reservations; fill parts call only the trait; job-first worker start with acceptance; keyed
    mail effects; remote staging and batching.
*   Stage 6: Terms, owner decisions, spike evidence, PR-to-file map, one condition for the herdr read, consistent
    command names.
*   Stage 7: one admission rule (plain shell, hosted keymaps, lock); herdr name rule; duties in the sender every 5
    minutes; herdr server start; journal records; page replies refused before any write; mail kept out of git
    through the clone exclude file (a false claim about `.gitignore` was corrected); `Unconfirmed` for remote
    mutations; Risks and Mitigations with a release gate.
*   Stage 8: cost contract table and `strace` on Linux CI; reservations settled by evidence; adapter-owned herdr
    details; one page publisher per effort; read receipts and a delivery lock; journal baselines; sender pass
    budget; PR order so each PR is testable.
*   Stage 9: 18 implementation decisions (trait, call-site map, merged row view, admission entry points, journal
    JSON, schemas, release floor, reservations, herdr commands, trust retry, setup, job payload, mail binding,
    remote preparation, page fence, help parity, golden gate, test host), exact files per PR, and a test table with
    expected results.
*   Stage 9 re-audit: cross-host liveness and marker writing moved to PR 4 (new Blocker); reservation rule made
    consistent; explicit page ownership handover with takeover and release; receipt eligibility; herdr syntax
    corrections. The remaining partly resolved items are listed in the design under "Residual review items for the
    phase 2 work specs".

## Reports

Stage reports in this folder: `report-stage5-*.md` to `report-stage9b-*.md`. Brainstorm reports and the spike are in
[`../brainstorm/`](../brainstorm/).

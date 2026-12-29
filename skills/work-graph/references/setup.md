# Setup: plan location, Linear, and labels

| Item | Location |
|---|---|
| `<plan-dir>` | The effort's `<slug>-core` coordinator worktree; branch `<prefix><slug>-core` (config `branch_prefix`). Give this path to each `wg` command. |
| `<plan-dir>/.wg/` | The work-graph files of the effort: each file below. `wg` adds `.wg/` to the repository's `.gitignore` when the line is missing. An older wg kept these files at the worktree root; the first `wg` command moves them into `.wg/`. |
| `PLAN.md` | Flowchart, phase table, project link, `## Notes` (recovery.md "Run state") |
| `plan.json` | The graph: effort, phases, nodes, edges ([graph.md](graph.md#planjson)) |
| `keymap.json` | Written by `wg` only: project, phase milestones, key → issue id, identifier, node card, and what `wg next` last published for the page; the id of the `work-graph status` document; the run rows |
| `journal.jsonl` | Written by `wg` only, mode 600: a baseline line with the run rows, then one JSON line for each change of a status, a claim, or a run row; `journal.1.jsonl` holds the older lines after 5 MB (recovery.md "Run state") |
| `evidence/` | Written by `wg evidence`: the last test run of each node, and the repo-wide run of each phase |
| `specs/` | Written by `wg dispatch` and `wg claim`: the worker spec of each job |
| Linear | The plan's team. One project per effort; one project milestone per phase. `wg load --apply` writes the name and the description (target, ship environment, soak) of each milestone from `plan.json`: it overwrites an edit made in Linear. |

## Run wg

Use `wg` on PATH. For a managed installation, the launcher is `~/.local/bin/wg` and the registered skill points to `~/.local/share/work-graph/current/skills/work-graph`. Use `wg update status` to inspect the active version and plugin review notice. If the launcher is missing, check PATH, then install from a release: run the command from the release notes, or extract the release archive with its `.json` and `.sig` files and run `./wg install`.

Use `wg skills` to check the required skills and their providers. Use `wg skills --install`
to repair links that `wg` manages. Use `wg doctor --fix` to add a missing Linear MCP server
for Claude Code. For Codex, follow the setup steps in the output and complete sign-in
in your terminal.

For the prerequisites (`gh`, stax `st`, Orca, an agent CLI), installation, migration from a preserved source checkout, and recovery, see the [installation guide](../../../README.md#install-the-skill) in the source repository.

## Use a hosted service

1. Open the hosted page and choose **Sign in with Linear**.
2. Follow the setup guide to set your name, connect workspaces, and select teams.
3. Create a coordinator token. Run `wg login https://wg.example.com` with your page URL and paste the token at the prompt.
4. Run the `wg setup` commands from the guide.
5. Run `wg doctor` to check the setup and coordinator token.

See [Run the hosted service](../../../README.md#run-the-hosted-service) for service settings and limits.

## Plan location

Select or create the `<slug>-core` coordinator worktree through Orca before writing the plan: `orca worktree list --json`, else `orca worktree create --name <slug>-core --branch <prefix><slug>-core --no-parent --base-branch origin/<target> --setup skip --json`. It is the only top-level workspace of the effort; every lane parent, spike, and integration workspace nests under it. `wg load --apply` gives it the display name `<Effort>: core` in Orca, where `<Effort>` is the name of the Linear project; its path and its branch stay `<slug>-core`, so find it by its path. Reuse it for the core lane parent when the names match. Keep `PLAN.md`, `plan.json`, `keymap.json`, `journal.jsonl`, `journal.1.jsonl`, `evidence/`, and `specs/` together in its `.wg/` folder. Git ignores that folder: do not commit these files. If `keymap.json` is lost, follow recovery.md "Failure" before any `wg load --apply`.

To set up a coordinator worktree for a shared project, use `wg join`.
Follow [Join as a collaborator](collab.md#join-as-a-collaborator) for the page
token, Linear key, and worktree steps.

When moving an existing setup, copy all of them, check that `wg status <new-dir>` prints the same issues, then delete the old copies.

## Linear

1. Set up the workspace and key as described in [Linear workspace](#linear-workspace). Set `team_labels: false` for workspace project labels if your plan does not support team project labels.
2. Run `wg setup --team WG --name "Work Graph"` to see the existing and missing items. Use `--apply` to create missing items or configure them by hand as described below. The first configured workspace and its team key are the defaults. Use `--workspace <id>` to select a different configured workspace. Give `--name` if the team does not exist.
3. Add the workspace entry that `wg setup` prints to the config if necessary. Run `wg doctor` and `wg preflight <plan-dir>`. `wg preflight` checks the tools (`git`, `gh`, `st`), the Linear key, the statuses and claim labels below, and the target of each phase.

Use `--parent KEY` to create a sub-team under the team with that key. Setup stops before creation if the parent does not exist or you cannot see it. For an existing team, setup checks its parent. It prints `exists parent KEY` for a match or `warn parent KEY` with the current parent if they differ. Setup keeps the existing parent in both cases. Setup adds the statuses to the team that you name. If that team inherits its statuses from its parent (Linear `inheritWorkflowStatuses`), turn the inheritance off in Linear before you run setup.

Setup creates a public team by default. Use `--private` for a private team on a paid Linear plan. Setup first creates an empty team, then sets and checks its privacy before it adds workflow items. If Linear refuses the privacy change, make the team private in Linear and run setup again, or run again with `--no-private`. For a team with issues or projects, change its privacy in Linear.

- **Statuses** use the names in the table below. `Needs <human>` uses the configured `human`, for example `Needs Ada`. `wg` finds each status by its name, so do not rename them. Linear supplies Duplicate and adds Triage when triage is enabled.
- **Team issue labels** are `merge-point`, `ship-point`, `ops`, `decision`, `spike`, and `reviewed`.
- The **workspace issue label** `answered` marks an issue when the human answers on the page.
- **Claim labels** belong to the workspace group `agent`. The single-select group holds `agent:codex`, `agent:claude`, and `agent:coordinator`. An issue holds at most one claim. The claim comment names the Orca dispatch.
- **Project labels** include single-select groups `initiative`, `autonomy`, and `review`, and plain labels `paused`, `on-hold`, and `shared`. Setup creates the fixed choices for autonomy and review. `wg load --apply` creates initiative choices when an effort first uses them. Set `team_labels: true` for team project labels or `false` for workspace project labels.

Agents use the human's API key, so Linear shows them as the author of each agent comment and status change. Record an agent's words about a node with `wg approve --quote`. Record ops evidence and answers with `wg move --note`.

| Status | Meaning |
|---|---|
| Triage | New, unsorted. Agent-found follow-ups land here. |
| Backlog | Deferred. No agent picks it up. |
| Todo | Planned, but it has open blockers or an incomplete spec. |
| Ready | No open blockers, and the spec is complete. It can be dispatched. |
| In Progress | Dispatched to a worker, or taken by the coordinator. While a worker job runs, the issue has an `agent:*` claim label. |
| Needs <human> | Waits on the human: a decision, a login, a deploy, or an answer. The latest comment says what is needed. |
| In Review | PR open. CI and an independent review run. |
| Ready to Merge | CI green, review threads resolved. The human merges, or the coordinator at level `full` where agents may merge. |
| Merged | Merged. Waits for the deploy. |
| Verifying | Deployed. Post-deploy checks or a soak run. |
| Done | Acceptance criteria verified. |
| Canceled, Duplicate | Closed without the work. |

## Linear workspace

The config lists the Linear workspaces. Set `effort.workspace` to the id of the workspace that owns the work; a plan without it uses the first one. `effort.team` defaults to the workspace's `team`. A workspace with `teams` accepts only those teams, and a team that another workspace names stops `wg`. Choose from the work's owner, not the current shell key. Do not copy issues from one workspace into another.

Set `page_url` on a workspace to use a separate page for its plans. Other workspaces use the
top-level `page_url`. Set `WG_UI_URL` to override either setting for a command.

## Coordinator token

Run `wg login https://wg.example.com` to connect to a hosted page. For a page in your
config, run `wg login --workspace <id>`. Without a workspace id, the command selects
the first workspace. Enter the coordinator token at the prompt. For scripts, use
`--token-stdin` to read the token from standard input.

`wg login` checks the token with the page and saves it in a mode-600 file under
`~/.config/work-graph/pages/`. It shows the workspaces on the page and the config
entries to add. Use HTTPS. The command also accepts HTTP for a loopback or tailnet
URL already in your config.

Run `wg doctor` to check the token for each page in your config. Use
`wg logout [<page-url>]` to remove the saved token. Use the page settings to revoke it.

## Linear keys

`wg` selects the key for every command from the plan: `LINEAR_<ID>_API_KEY`, then the workspace's `key_env` names, then the private file `~/.config/work-graph/<id>-linear-api-key` (mode 600). A missing key stops the command; it never uses the key of another workspace. Keep keys out of plans, comments, and command arguments.

`wg` tries a Linear request again when it failed for a short time, at most 4 tries. The base delay is 1 s and doubles for each new try; a random factor from 0.5 to 1.5 changes each delay, so one delay can be shorter than the one before. It tries a query again after a network error, a timeout, HTTP 429, HTTP 5xx, or a `RATELIMITED` error. It tries a mutation again only when Linear refused it before it ran (HTTP 429, or a `RATELIMITED` error code below HTTP 500 with no data and no error path), because after a timeout, a 5xx, or a partial execution Linear can have applied it. A document that `wg` cannot prove to be a query counts as a mutation. At a rate limit, `wg` uses the times of that refusal (`Retry-After`, and the reset time of each used-up limit, also the limit of one endpoint; a complexity limit with fewer points than the request costs is used up). When that time is at most 60 s away, `wg` waits for it in place of the base delay; when it is farther, `wg` stops at once. Each new try prints one `warn linear:` line to stderr. After a failed mutation, read the issue before you run the command again.

Linear's Free plan holds 250 issues in a workspace; archived issues do not count. In a workspace with no paid plan, `wg` archives every completed and canceled issue of the workspace, not only the nodes of the plan: at each `wg move` to `Done` or `Canceled`, and at each `wg tick`. `wg archive <plan-dir>` shows what it would archive; `--apply` archives it. An archived node stays in the graph, on the page, and in `wg next`. A `wg move` of an archived node to an open status restores it first. Do not archive or restore issues by hand.

## Worker sessions

For a coordinator and workers in herdr, see [host-herdr.md](host-herdr.md).

A worker session loads the full setup of the machine: all plugins, MCP servers, skills, and tools. Most of it is not necessary for a worker. A worker needs Bash, the file tools, git, `gh`, `wg`, the Orca CLI and the Orca status hooks, and the Linear MCP server (the worker spec reads and writes Linear through it). Put the settings that turn off the rest in the config `worker_settings` (README "Config"). `wg dispatch` writes them into each new worker worktree before the worker starts. Do not turn off hooks as a group: the Orca status hooks are hooks. A Codex project file has an effect only when Codex trusts the repository.

A coordinator session also needs `AskUserQuestion`, `SendMessage`, `ListAgents`, auto memory,
and the skills in [requires.json](../requires.json). Put the settings that turn off the rest
in `coordinator_settings`. `wg load --apply` and `wg doctor --fix` write those settings into
the core worktree. A new coordinator session uses them.

To see the effect of a change, compare `wg usage <plan-dir>` of an effort before the change with one after it. It prints the tokens of each session (coordinator, worker, other) and the start size: the context of its first call. It reads the transcripts of Claude Code and Codex only, and writes nothing.

## Autostart

`wg autostart <plan-dir> --install` makes an Orca automation for the effort's `<effort>-core` worktree. Every 5 minutes it runs `wg wake <plan-dir>` as its precheck, and starts a coordinator agent (the human's default agent, in a fresh session) only when `wg wake` says `start`. Otherwise it prints `skip: <reason>`, which Orca keeps in the automation's run history. `wg autostart <plan-dir>` prints the state; `--uninstall` removes the automation. The human installs it; a coordinator does not install it on its own.

The coordinator is the Orca session that runs `wg next` in the plan worktree: each `wg next` records it (`coordinator_session` and `coordinator_seen` of `@effort`). A session whose Orca dispatch is in a run row (`dispatch`, `review_dispatch`, `merge_review_dispatch`) is a worker or a reviewer: it never takes the record and never blocks a start. Another session takes over the record only when Orca no longer lists the recorded one, and `wg wake` releases the record when it starts a replacement; the replaced session cannot take it back (`coordinator_released`).

`wg wake` checks, in this order:

1. The recorded coordinator works (Orca state `working`): `skip`. After 30 minutes with no state change, it still reads the effort for the stall alarm. The coordinator waits at a prompt, ran `wg next` in the last 10 minutes, or got a nudge in the last 10 minutes: `skip`.
2. The effort has work: a page message waits for a coordinator, an answer from the page, an autonomy change, or a `do` line from `wg next`. The autonomy level is not `supervised`, and the effort is not paused. Else `skip`. This read also sends the notices of the human's moves and the stall alarm ("Notices" in the README).
3. The recorded coordinator is idle: `wg wake` sends it one Orca message, "run wg next" (to its session, or to the pane of a terminal agent), and says `skip: nudged …`. If it does not run `wg next` within 10 minutes of the nudge, or the nudge fails, `wg wake` starts a fresh coordinator. The `start:` line says why. Before a start, `wg wake` reads the record and Orca again: a coordinator that ran `wg next` or began to work during the check is not started again.
4. A start needs fewer than 2 other coordinators that run on the machine, fewer than 3 starts for this effort in the last hour, and no start in the last 15 minutes whose coordinator has not run `wg next` yet.

One `wg wake` runs at a time for each effort.

A run that autostart started uses the project's current autonomy level and review effort, and does not ask for them. It runs the coordinator loop (coordinator.md) as any other run.

## Stax trunk and targets

stax has one trunk for the repository (`git cat-file -p refs/stax/trunk`); it stays as it is. A lane runs in one of two modes:

- **Target is the trunk:** `st sync` refreshes it.
- **Target is an imported, frozen base:** its metadata (`git cat-file -p refs/branch-metadata/<target>`) has a non-empty `sourceRemote` and `"frozen": true`. stax never pushes, restacks, or syncs it. `wg base <plan-dir>` refreshes it (fast-forward only, one refresh at a time in the repository). The coordinator runs it, and each lane worker runs it immediately before each `st branch submit` (worker-spec.md "submit lane"), because the base moves while a worker runs and stax refuses a submit whose parent is behind `origin`. On a `FAIL base` line the coordinator stops and asks the human; a worker escalates.

Setup of a base, one time for each branch, in the checkout that holds it: `st get <target> --parent <trunk> --no-checkout --downstack --no-restack && st freeze <target>`. Only the human runs or approves it: on `FAIL trunk` the coordinator stops and asks them. In a routine refresh, the coordinator and the workers never run `st sync`, `st get`, `st unfreeze`, or `st branch untrack` on a frozen base. If the human later makes a base the trunk, they first run `st branch untrack <branch>`.

<!-- explain: load -->
On `FAIL base` in `wg preflight` or `wg load`: the frozen base's PR targets another branch than its stax parent, carries foreign commits, or sits in a native stack. Stop and ask the human which base is right; never pick one. On `FAIL trunk`: stop and ask the human to do what the `FAIL trunk` lines say: set up the base (this section), set the trunk with `st init`, or freeze the integration branch. Never run `st trunk`: it checks out the trunk.
<!-- /explain -->

## ENG tickets

A node with `"eng": "ENG-123"` is an existing ENG ticket. `wg load` maps it, adds relations, and keeps a node card comment on it; it never changes the title or the description. `wg move <plan-dir> <key> "<status>"` writes the ENG twin:

| Status | ENG write |
|---|---|
| Todo, Ready | `Ready for Eng` |
| In Progress | `In Dev` |
| In Review | `In Review` |
| Ready to Merge | `In Review`, and the workspace label `ready-to-merge` |
| Merged | `Ready for Deploy` |
| Done / Canceled | `Done` / `Canceled` |
| Needs <human> | no status change; adds the workspace label `needs-<human>` |
| Triage, Backlog, Verifying | exit 2: `no ENG status for <status>: ask the human` |

Every other ENG move removes `needs-<human>` and `ready-to-merge`. `wg` creates each workspace label on first use. `wg ready --apply` moves only plan-team nodes (Todo ↔ Ready); every other move is `wg move`; `wg ready` prints `skipped <key>: status <name>` for a task in an ENG status with no twin (for example `Scoping`).

Reading (`next`, `ready`, `status`): the `needs-<human>` label reads as `Needs <human>`, and `In Review` with the `ready-to-merge` label reads as `Ready to Merge`. Else a completed state reads as `Done`, canceled or duplicate as `Canceled`, `Ready for Eng` as `Todo`, `In Dev` as `In Progress`, `External QA` as `In Review`, `Ready for Deploy` as `Merged`. Other names read as they are.

## Queries

- `wg next <plan-dir>`: one status line for the open phase, then each `do`, `wait`, and `note` line (coordinator.md "Loop"). It reads Linear, GitHub, and the run rows: one GitHub request for each 50 PRs of the run rows, and one `gh pr view` only for a PR that the request does not return. It changes no status, no claim, and no run field. It copies its result to Linear for the page: the wave and the next action on each node card, and every line in the project document `work-graph status`; `--no-publish` skips the copy.
- `wg verify <plan-dir> <key>`: the code done checks of `wg done`, on the PR's current head, with the node's worktree as the current directory. It prints each `ok` and `FAIL` line and sets or removes `code_done_head`. It changes no claim, no status, and no review. Use it to see why a node is not code done; a `verify <key>` line of `wg next` still means `wg done`.
- `wg status <plan-dir> [--phase P]`: every node in run order, with its status, claim, and run row (`state`, `pr`, `code_done_head`, `review`, `dispatch`).
- Run order (also the Linear manual sort order, set by `wg load --apply`): phases in `plan.json` order; inside a phase, a topological order of the edges, with lane nodes kept together. Linear shows a lower `sortOrder` higher, so the first node to run is at the top. ENG nodes keep their own sort order. In Linear, set the project view's ordering to **Manual** to see it.
- `wg ready <plan-dir>`: the `Todo` or `Ready` nodes whose blockers are satisfied. Readiness rules: a lane task is satisfied by the task below it at `Merged` or `Done`, or at `In Review` or `Ready to Merge` with a `code_done_head` in its run row: the task below is code done, and its wave review can still run. A merge point is satisfied by a pre-merge task at `Merged` or `Done`. Each node after a post-merge task (SYNC, integration), such as the ship point, a deploy `ops` node, or the SYNC task, is satisfied by it at `Merged` or `Done`: a post-merge task reaches `Done` only at the ship point. Every other edge needs `Done`. `Canceled` satisfies every edge.
- `wg` keeps `Todo` and `Ready` in step with the blockers after each of its writes that can satisfy an edge. For edits in Linear or on the page, follow [page.md](page.md#after-an-edit).
- In Linear, what waits on the human: status `Needs <human>` or `Ready to Merge` (plan-team issues), and label `needs-<human>` or `ready-to-merge` (ENG tickets). Filter by label group `agent` to see the issues that workers are writing to now.

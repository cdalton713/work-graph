# Inventory: where work-graph depends on Orca

* **Date:** 2026-12-10
* **Base:** `main` at db75741
* **Method:** `rg -i orca` over the tracked files, then a read of each call site. The repository has no
  `graphify-out/`, so no graph query was made.

Each row names the host capability that the call needs, not the Orca verb. The capability names are
used in the design (`../agent-host-abstraction.md`).

## 1. Orca CLI calls in the native `wg` (Rust, `cli/src`)

There are three copies of the "run the Orca CLI" helper. Each reads `ORCA_CLI_COMMAND`:

- `automation/machine.rs:27` `orca_path()` (env, then `PATH`, then `/Applications/Orca.app/.../bin/orca`) and
  `machine::orca()` (adds `--json`, 30 s time limit, unwraps `{ok,result,error}`).
- `jobs/worktree.rs:141` `orca()` and `request()` (env or `orca`; no time limit).
- `workflow/cleanup.rs:22` `orca()` (env or `orca`).
- `providers/collaboration.rs:71` calls `Command::new(ORCA_CLI_COMMAND or "orca")` inline.

| Capability | Orca call | Call sites | What `wg` uses from the result |
|---|---|---|---|
| Workspace list | `worktree list --limit 10000` | `jobs/worktree.rs:155,245`, `automation/manage.rs:301`, `workflow/settings.rs:166`, `workflow/cleanup.rs:116` | `id`, `path`, `branch`, `repoId`, `parentWorktreeId`, `displayName`, `truncated`, child ids, main flag |
| Workspace show by path | `worktree show --worktree path:<p>` | `automation/manage.rs:214` | `worktree.id` (to attach an automation) |
| Workspace create (nested) | `worktree create --name --branch --parent-worktree id: --base-branch --setup run\|skip` | `jobs/worktree.rs` `create()`, `automation/manage.rs:332` (health) | `worktree.id`, `path`, `branch`; nesting under the coordinator and the lane parent |
| Workspace create (top level, in a repo) | `worktree create ... --repo path: --no-parent` | `providers/collaboration.rs:71` (`wg join`) | `worktree.path` |
| Workspace display name | `worktree set --worktree id: --display-name` | `jobs/worktree.rs:300`, `workflow/settings.rs:195` (`wg load`) | none |
| Workspace remove | `worktree rm --worktree id:` | `workflow/cleanup.rs:51` (`wg move ... Merged/Done`, `wg cleanup`) | none |
| Worker start | `orchestration worker-start --spec-file --task-title --worktree id:\|path: --agent --model --effort --environment local [--retry-request]` | `jobs/launch.rs:166` (`wg dispatch --run`, `wg claim --send` with a fresh worker) | `dispatchId`, `taskId`, `runId`, `workspace`; on a lost reply `error.data.recovery.orchestrationRequestId` |
| Message to a worker (follow-up job) | `orchestration send --to dispatch:<id> --subject --body-file [--retry-request]` | `jobs/launch.rs:1039` (`wg claim --send`) | same receipt fields |
| Read the asks of a run | `orchestration inbox --run <id> --full --limit 100` | `automation/notices.rs:145` (`wg next` page asks) | `messages[].{id,type,handled,payload.dispatchId,from,body}`; `question`/`escalation` only |
| Reply to an ask | `orchestration reply --id <ask> --body-file - [--run]` | `automation/live_loop.rs:362` (page reply in `wg next`) | exit status |
| Message to an idle agent (page reply) | `orchestration send --to orca_session_id:<id> --subject --body-file --environment local [--retry-request]` | `automation/sender.rs:182` (`wg agents`) | `result.message.id` |
| List live agents | `agent list [--environment local]` | `automation/machine.rs:124` (`wg agents`, `wg wake`, precheck) | `orcaSessionId`, `paneKey`, `worktreeId`, `state` (`working`/`blocked`/`waiting`/`done`), `agent`, `title`, `lastAssistantMessage`, `updatedAt`, `kind` (`chat`/`terminal`) |
| List installed agent kinds | `agent installed` | `automation/manage.rs:38` (`wg health --install`, autostart provider) | `agents[].id` |
| Terminal list and screen read | `terminal list --include-visual-layouts`, `terminal read --terminal <h> --screen` | `automation/sender.rs:79,107` | proves that a terminal agent sits at a free prompt (not a choice menu) before a page reply |
| Scheduled automation | `automations create --name --trigger <cron> --prompt --provider --workspace id: --precheck --precheck-timeout --fresh-session [--extra-agent-args]`; `show`, `edit`, `remove` | `automation/manage.rs` (`wg autostart`, `wg health`), `diagnostics/mod.rs:222` | automation `id`, `enabled` |
| Host extension | `plugin list`, `plugin inspect <dir>`, `plugin install`, `plugin update`, `plugin uninstall` | `automation/activity.rs:220-385` (`wg agents --install`), `diagnostics/services.rs:71-210` (`wg doctor`) | `pluginKey`, `status`, `needsReconsent`, content hash, consent |
| Host present | `orca --version` | `diagnostics/mod.rs:270` (`wg doctor` tools) | exit status |
| Caller is in a host terminal | env `ORCA_AGENT_SESSION_ID` or `ORCA_TERMINAL_HANDLE` | `jobs/launch.rs:52` (`--run`), `providers/collaboration.rs:55` (`wg join`), `automation/sender.rs:322`, `diagnostics/services.rs:208` | presence only |
| Worker prompt marker | the literal Orca worker preamble | `usage/mod.rs:11` (`wg usage` tells workers from other sessions) | string match |

Other Orca-shaped data in the CLI:

- Run rows in `keymap.json` hold `dispatch`, `task`, `run_id`, `worktree` (Orca ids), and `retry_request`
  (an Orca request id). `recovery.md` documents them. These are persisted: a migration must keep reading them.
- `state/config.rs:205`: `health_agent must be an Orca agent id`.
- `update/install.rs`, `update/mod.rs:472-485`, `release/mod.rs`: the release archive carries
  `orca-plugin/`, and `release::verify_manifest` accepts only `wg`, `skills/work-graph/...`, and
  `orca-plugin/...` (schema 1, `deny_unknown_fields`). A new top-level folder (for example a herdr plugin) is
  rejected by every installed `wg` until a bridge release ships. The plan-review design found the same limit.

## 2. Orca plugin (`orca-plugin/`)

A trusted-worker Orca plugin (`wg-agents`, manifest v2, `engines.orca >=1.4.259`). It keeps one
`while :; do wg agents --wait; sleep 10; done` terminal alive, because Orca accepts reply mail only from a
process inside an Orca terminal. Capabilities: `workspace:read`, `agent:read`, `terminal:send`, `storage:own`,
`settings:own`; events `workspace.changed`, `agent.status.changed`; a status bar item. Installed and checked by
`wg agents --install` and `wg doctor`.

## 3. The work-graph skill (`skills/work-graph/`)

The skill text tells the coordinator to run Orca commands that `wg` does not run itself:

| File | Orca use |
|---|---|
| `SKILL.md` | description ("with Orca workers"), "Orca runs the workers", "Orca liveness decides if a worker is dead" |
| `references/coordinator.md` | load `orchestration`/`orca-cli`; Orca mail wakes the coordinator; `orca orchestration check`; fork rule; take-over with `run-use` |
| `references/jobs.md` | printed `orca worktree create/set`, `orca orchestration worker-start`, `send`; `--retry-request`; the `--run` env rule; `orca worktree list` |
| `references/recovery.md` | `worker-show`, `worker-list --include-remote`, `worker-stop`, `worker-abandon`, `run-list`, `run-use`, `task-list`, `inbox --terminal run:` |
| `references/review-and-merge.md` | reviewer start `orca orchestration worker-start --worktree current` |
| `references/ordering.md` | worktree tree layout in Orca; merge point `orca worktree create/set` |
| `references/setup.md` | prerequisites (Orca), coordinator worktree via Orca, worker tool list, `wg autostart` Orca automation |
| `references/health.md` | health worktree and hourly Orca automation |
| `references/page.md` | `wg agents` reads Orca, reply rules, `orca orchestration reply` relay |
| `references/collab.md` | `wg join` in Orca |
| `references/worker-spec.md` | "an Orca ask" |

## 4. The page and server (`src/`, `server/`)

Only words and one field name: "Agent in Orca", "answer this agent in Orca", "Orca mail delivery was not
confirmed", "Default (Orca's default)". The agent row id comes from `orcaSessionId` (or `paneKey`); the page
treats it as opaque. The `/api/link` contract (`skills/work-graph/contract.json`) carries agent rows and
`agent-reply` and does not name Orca.

## 5. Tests

- `tests/cli-parity/reference/wg.py` (the Python oracle, 211 matches) mirrors every call above;
  `test_wg.py` (137) stubs Orca.
- `tests/cli-parity/{jobs,automation,automation-live,automation-decisions,diagnostics,doctor-review,workflow}.py`,
  `update_orca_fixture.py`, `tests/cli-upgrade/orca.py`: fake `orca` executables set through `ORCA_CLI_COMMAND`.
- `cli/src/automation/tests.rs:202`, `cli/tests/automation.rs`: a shell stub for `orca agent list`.
- `orca-plugin/src/worker.test.ts` (run by `orca plugin test`).

So the fake-host seam already exists in one form: every test replaces the `orca` executable through
`ORCA_CLI_COMMAND` and answers Orca's JSON.

## 6. Docs and repository files

`README.md` (38 matches: prerequisites, install, `wg agents`), `orca-plugin/README.md`, `orca.yaml` (Orca's
per-repository setup script: `pnpm install`), `AGENTS.md`, `packaging/releases/*`, `.github/workflows/*`
(the plugin in the release archive).

## 7. Things that are not in the repository but the flow needs

- The `orchestration` and `orca-cli` skills, which ship with Orca. The coordinator loads them. The plan-review
  design makes `wg doctor` check them.
- Orca's coordinator wake: Orca types a wake line into the coordinator's terminal when mail arrives. Nothing in
  `wg` does this; the skill depends on it ("An Orca message wakes you").
- Orca's worker preamble (the `ask`/`worker_done` instructions each worker gets). `wg` writes only the spec
  body; Orca adds the protocol.

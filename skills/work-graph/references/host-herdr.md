# Run an effort in herdr

## Set up and resume

Load the `stax` skill for branches and PRs. Skip the Orca skills. Open the plan worktree in your herdr session and run `wg next <plan-dir>`. A replacement coordinator runs the same command to read the saved run rows. Use `run-use` for take-over only in Orca.

When a worker is lost, run `wg host workers <plan-dir>` for the saved bindings. To stop a worker, use `wg host stop <plan-dir> <key>`. Wait for a confirmed stop before you reuse its worktree. The job stays open after a stop: close it with `wg done <plan-dir> <key> --failed "<reason>"`.

## Agent launch arguments

Use `agent_args` in the [configuration](../../../README.md#config) to add
arguments for `codex` or `claude`. These arguments apply to worker, reviewer,
coordinator, and health starts. `wg doctor` shows the arguments in use.

A herdr Codex worker needs an approval-free `agent_args.codex` setting to
commit in a linked worktree. Without it, the worker stops at the first Git
commit. For example, `--dangerously-bypass-approvals-and-sandbox` disables
approvals and sandboxing. This is the same as Orca's setting that bypasses
approvals.

## Workers on another machine

A herdr worker can run on another machine. The coordinator stays here. The other machine opens no connection to this one: `wg` reads and writes its mail through SSH, and herdr opens the agent through `herdr --machine <label>`.

Prepare the machine once:

1. Install the same `wg` release there, and update both computers together: with different versions, `wg` can refuse to start a worker there. Mail of a worker that runs goes on. Also install `st`, `git`, `gh`, and the agent CLI. Sign in to `gh` and the agent CLI in a terminal of that machine: the worker uses them in its own herdr session.
2. Put the tools in the `PATH` of a non-interactive SSH shell, because `wg` uses that shell. `wg` is in `~/.local/bin`: for zsh, add `export PATH="$PATH:$HOME/.local/bin"` to `~/.zshenv` (`~/.zshrc` and `~/.zprofile` have no effect there). `ssh <alias> 'wg mail version && st --version && git --version'` must succeed without a password.
3. Clone the repository there. Its `origin` must be the same repository as here. The path can be different. An address with SSH and one with HTTPS are the same repository.
4. Give `git` access to `origin` in an SSH session: `ssh <alias> 'git -C <clone> ls-remote origin HEAD'` must succeed. A login in the macOS keychain does not work there, and `gh auth login` uses the keychain. These ways work: an SSH key without a passphrase, or a read-only deploy key that only this clone uses. Both need an SSH address: with an HTTPS address, git does not use the key. Run `git remote set-url origin <SSH address>` in the clone first. For a deploy key, then run `git config core.sshCommand 'ssh -i <key> -o IdentitiesOnly=yes'`, and set the address for the push of the worker with `git remote set-url --push origin <HTTPS address>`: its herdr session can use the keychain.
5. If a phase has a base that is not the stax trunk, import and freeze that base in this clone too ([setup.md](setup.md) "Stax trunk and targets"). Without it, `wg base` of the worker fails.
6. Give that machine a `wg` config with the same workspace. Its own `worker_settings` apply to its workers. A plan without `effort.test` also needs `test_runner` there. `agent_args` come from the config of the coordinator.
7. Add the machine to herdr, and start its herdr session. `herdr machine list` shows its label. Start that session in a normal terminal, not in a terminal of Orca: with another `CLAUDE_CONFIG_DIR` than an SSH session, the agent does not find the folder trust that `wg` sets, and it asks for it.
8. Add the machine to the config here, with the herdr label: `"herdr_machines": {"<label>": {"ssh": "<alias>", "repo": "<absolute path of the clone>"}}`. Then run `wg doctor`. It checks that the alias and herdr reach the same machine, that `wg` on both computers can work together, and that `git` there can read `origin`.

Keep the sender running (`wg agents --install` in herdr). Only the sender and the commands below exchange mail with the other machine.

Place a node with `wg dispatch <plan-dir> <key> --machine <label> --run`, with `agents.worker.machine` in the node, or with `effort.agents.worker.machine` in the plan. The flag wins over the node, and the node wins over the plan. The base branch of the node must be on `origin`: push it first. `wg` fetches that branch and refuses a worktree that does not contain it.

- `wg next` makes no SSH call. It shows what the sender last saw: the machine, the failed step, and the age of the last contact. An error of one worktree does not hold the other workers of the machine. Mail on a machine that is down stays there until the next contact.
- After an interrupted dispatch or a lost connection, run the same `wg dispatch` command again. It finds the worktree that exists and does not repeat a completed setup. A slow setup goes on there without the connection: the command asks for its result for 20 minutes, and other `wg` commands of the effort can run in that time. The output of the setup is on that machine in `~/.local/state/work-graph/setup/`, and the errors of the preparation are in `prepare/` next to it.
- A result that the machine cannot read blocks a new start. Repair the file that `wg next` names. A job that you close after its delivery and before the worker reads it is closed in its inbox too. Until the machine confirms that, `wg` wakes the worker for no other mail.
- You can close a job with `wg done --failed` while its machine is away. The worker can still read that job until the machine confirms the close, so the node gets no other work before that: `wg mail send` and `wg claim` stop with `has not confirmed that job <id> is closed; try again after the next contact`. The sender delivers the close, and then the command works. If the machine does not come back, add `--unconfirmed` to the command. The worker can then do both jobs: compare its branch before you use the result of the new one.
- Do not change a run row while a start runs. If the path or the state changes during a call to the machine, the start stops and keeps your change. An agent can already run there: run `wg next`, and then the same command again.
- The worker gets a copy of the plan in `<worktree>/.wg/plan/`. It cannot move issues or change run rows, so it sends an escalation.
- `wg done --mail <id>` saves the receipt of the job: the commit, the state of the tree, and the test record. `wg verify` compares the pushed branch and the PR with that receipt. If the branch moves after the job, send a follow-up job that runs the tests again.
- The page does not show agents on another machine.
- `wg cleanup` does not remove a worktree on another machine. It prints the machine and the path. Remove the worktree there, then run `wg run set <plan-dir> <key> worktree_removed=yes`.

## Dispatch and follow-up jobs

`wg dispatch <plan-dir> <key> --run` creates the lane and child worktrees when needed. It saves the job and opens the worker in its own tab. Before you change branches use the same stax steps as in [ordering.md](ordering.md).

Repeat the same dispatch command after an interrupted start. A crash during setup or before `wg` saves its completion can run the setup script again.

If a claim or a restart stops before `wg` records its job, the worker can already finish that job. `wg next` then shows the result with the command that records the job, and `wg done` refuses it. Run the same `wg claim --send` again, or `wg dispatch <plan-dir> <key> --run`. The command records the job and starts no second worker. Then run `wg done`. If a restart replaced a job, a late result of the old job is stale. `wg done` without `--mail` follows the same rule. Do not pass the ID of a result to `wg claim` before `wg done` settled that job: the claim refuses it.

Use `wg claim <plan-dir> <key> <job> --send --work-file <file>` to claim and send a follow-up. If an unhandled message prompted the claim, pass its ID with `--mail <id>`. To send a follow-up after the current job has settled, use `wg mail send <plan-dir> <key> --subject "<subject>" --body-file <file>`.

`wg mail send` only queues the follow-up and records the job. Use `wg claim --send` for claim bookkeeping.

## Read and act on mail

A mail nudge wakes the coordinator. Run `wg next <plan-dir>` to read the mail. In herdr, this replaces `orca orchestration check`. Use `wg next <plan-dir> --wait` when you have no action. The worker reads the spec and sends questions, escalations, and results with the commands in [worker-protocol.md](worker-protocol.md).

- Question. Run `wg mail reply <plan-dir> <id> --mail <id> --body-file <file>`. Use `--again` only to send another answer deliberately.
- Escalation. Check the cause in [recovery.md](recovery.md). Pass `--mail <id>` to a `wg move` that records the response.
- Worker result. Run `wg done <plan-dir> <key> --mail <id>` after you check the result. Use the same message ID on a retry.

Run `wg next` after you send a reply to deliver it.

An `acting` message marks an interrupted command. Check its effect and repeat the same command with the same ID to finish recording it. The replay check applies to the recorded Work Graph command. Track effects you perform manually, such as a GitHub comment, before you repeat them.

## Reviews

Use `wg host start-reviewer <plan-dir> --spec-file <file> --agent <kind>` to start a reviewer in a new tab of the plan workspace. The reviewer reads its spec with `wg mail read`. Give the spec a place to record the review result.

Reviewer mail has no delivery route in this version.

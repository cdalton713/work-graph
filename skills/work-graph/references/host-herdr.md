# Run an effort in herdr

## Set up and resume

Load the `stax` skill for branches and PRs. Use the Work Graph commands on this page for worker control and mail. Open the plan worktree in your herdr session and run `wg next <plan-dir>`. It reads the same run rows after a coordinator restart. When a worker is lost, run `wg host workers <plan-dir>` for the saved bindings. To stop a worker, use `wg host stop <plan-dir> <key>`. Wait for a confirmed stop before you reuse its worktree.

## Dispatch and follow-up jobs

`wg dispatch <plan-dir> <key> --run` creates the lane and child worktrees when needed. It saves the job and opens the worker in its own tab. Before you change branches use the same stax steps as in [ordering.md](ordering.md).

Repeat the same dispatch command after an interrupted start. A crash during setup or before `wg` saves its completion can run the setup script again.

Use `wg claim <plan-dir> <key> <job> --send --work-file <file>` to claim and send a follow-up. If an unhandled message prompted the claim, pass its ID with `--mail <id>`. To send a follow-up after the current job has settled, use `wg mail send <plan-dir> <key> --subject "<subject>" --body-file <file>`.

## Read and act on mail

Run `wg next <plan-dir>` on a nudge. Use `wg next <plan-dir> --wait` when you have no action. The worker reads the spec and sends questions, escalations, and results with the commands in [worker-protocol.md](worker-protocol.md).

- Question. Run `wg mail reply <plan-dir> <id> --mail <id> --body-file <file>`. Use `--again` only to send another answer deliberately.
- Escalation. Check the cause in [recovery.md](recovery.md). Pass `--mail <id>` to a `wg move` that records the response.
- Worker result. Run `wg done <plan-dir> <key> --mail <id>` after you check the result. Use the same message ID on a retry.

An `acting` message marks an interrupted command. Check its effect and repeat the same command with the same ID to finish recording it. The replay check applies to the recorded Work Graph command. Track effects you perform manually, such as a GitHub comment, before you repeat them.

## Reviews

Use `wg host start-reviewer <plan-dir> --spec-file <file> --agent <kind>` to start a reviewer in a new tab of the plan workspace. The reviewer reads its spec with `wg mail read`. Give the spec a place to record the review result.

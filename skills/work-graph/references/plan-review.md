# Plan review

The project owner can turn on plan review in the page or with
`wg plan-review <plan-dir> on`. The default is off. After a graph change,
a fresh reviewer checks the graph. Before a wave starts, two fresh
reviewers check the wave nodes' readiness. The mode holds dispatch for the
nodes that the reviews cover. Merges, decisions, operations, and running
workers continue.

<!-- explain: plan-review -->
On a `do plan-review` line, report the new level in the next status line.
Follow the review actions that `wg next` gives. Turning the mode off ends
each open review and releases its holds.
<!-- /explain -->

<!-- explain: graph-review,readiness-review -->
For `do graph-review` or `do readiness-review`, run
`wg plan-review <plan-dir> start graph|readiness --run` with the kind in
the line. The graph worker reads the plan. The readiness code worker reads
the assigned files at the phase target, and the readiness text worker reads
only the issue descriptions and node cards. Each worker uses a fresh
context in the coordinator worktree. The optional `effort.agents.reviewer`
role sets the agent, model, and effort.

Use the report path and dispatch ID from `worker_done` in Orca. In herdr,
read the report path from the reviewer's final response in its tab and use
the dispatch ID printed by `start`. Record each report:

```sh
wg plan-review <plan-dir> result <kind> --dispatch <id> --report <path>
```

Both readiness reports must arrive before the readiness gate can open.
After each report run `wg next` again.

If `result` refuses a report because the coordinator worktree or plan
changed, check the change. Accept a deliberate plan change with
`wg load <plan-dir> --apply`. If the report is still refused, follow the
retry or fallback action when the attempt reaches its time limit. Each
new attempt checks subsequent changes from its own worktree snapshot.
Keep the original review scope and use the new dispatch's report.
<!-- /explain -->

<!-- explain: plan-finding -->
Read the summary on each named issue. Settle each blocking finding:

```sh
wg plan-review <plan-dir> settle <id> <fix|contest|escalate> --note "<reason>"
```

- For `fix`, correct the plan or issue description and load the plan again.
- For `contest`, keep the plan and explain why it meets the requirement.
- For `escalate`, add and load a decision node that blocks all named nodes.
  Follow the autonomy rules when you resolve that decision.

Round 2 checks only the fixes and contests that remain. After round 2, fix
or escalate a finding that stays open. It gets no third round.
<!-- /explain -->

<!-- explain: plan-reviewer,plan-review-retry,plan-review-fallback -->
On `wait plan-reviewer`, wait for the review dispatch in the line. The
default limit is 30 minutes per job. The config field
`plan_review_minutes` sets the limit.

If the line says a worker start has no receipt, check the host for the
worker. When you find it, record its dispatch with
`wg started <plan-dir> @effort part=<graph|code|text> dispatch=<id>`.
When the host confirms no worker started and the row has `step=start`
with no `retry_request`, run
`wg plan-review <plan-dir> reset-start <kind> <graph|code|text>` for that
part, then run `wg plan-review <plan-dir> start <kind> --run`. This starts
the same attempt with a fresh snapshot. With a `retry_request`, run
`start <kind> --run` to replay the recorded request.

On `do plan-review-retry`, run
`wg plan-review <plan-dir> start <kind> --run --retry`.
On `do plan-review-fallback`, use `--fallback` instead of `--retry`.
The fallback uses a fresh worker of the coordinator's agent and marks the
result degraded. A result from an earlier dispatch is refused.

At supervised autonomy the human decides after the retry times out. At other
levels the human decides after the fallback times out. Show the current
state and ask whether to recover the worker or turn off the mode.
<!-- /explain -->

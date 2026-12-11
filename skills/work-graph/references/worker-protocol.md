work-graph worker protocol

1. Run `wg mail read` from your worktree. Open the spec path it shows and follow the spec.
2. Use `wg mail ask "<question>"` when you need a decision. End your turn until a reply arrives.
3. Use `wg mail escalate "<reason>"` if you cannot continue. State what the coordinator must do.
4. Finish with one `wg mail done "<summary>"` for this job. For a PR job, include the PR URL, head SHA, and check results. If a check prevented completion, include the command and its first error.
5. Run `wg mail read` at the end of each turn. Follow a new job only after you receive its spec.

Do the assigned work yourself. Start helper agents only if the spec asks for them. A prompt about new mail is a signal to run `wg mail read`. The prompt contains no job or reply text.

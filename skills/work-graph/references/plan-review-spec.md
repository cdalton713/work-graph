WG-PLAN-REVIEW {{kind}} {{round}}

Review the following scope as the {{part}} reviewer: {{scope}}.

Read these persona or standard files first:

{{personas}}

Only the inputs, read-only rule, and report format in this spec apply. Map a
persona's Blocker or Major to `blocking` and its Nit to `note`.

{{checks}}

## Inputs

{{inputs}}

Do not change the plan, checkout, branch, Linear issues, or run state.
Write your report to `{{report}}`. In Orca, send `worker_done` with your
dispatch ID and the absolute report path. In herdr, give the report path in
your final response in the reviewer tab.
Use this JSON shape:

```json
{
  "kind": "{{kind}}",
  "part": "{{part}}",
  "round": {{round}},
  "scope": ["<node key>"],
  "covered": ["<node key>"],
  "findings": [
    {
      "id": "F1",
      "round1_id": null,
      "severity": "blocking",
      "nodes": ["<node key>"],
      "type": "text",
      "finding": "What needs correction",
      "fix": "Suggested correction",
      "verdict": null
    }
  ]
}
```

List every scope node in `scope` and every node you checked in `covered`.
Use an empty findings array when there are no findings. Types are `edge`,
`ops`, `shippable`, `expand-contract`, `text`, `assumption`, and
`verification`. In round 2 use the recorded finding's ID in
`round1_id` and give it a verdict of `fixed`, `contest holds`, or
`still open`.

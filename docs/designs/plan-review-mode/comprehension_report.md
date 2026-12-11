# Comprehension Report (EGM Stage 6)

**Target:** `docs/designs/plan-review-mode.md` (FeatureRange 1-842, DetailedRange 843-1144)
**Reviewer:** `egm-comprehension` (fresh context, the document only, no standard). Status: completed.

## What this proposes

The document adds two linked features to `wg`, a command-line tool that plans multi-PR work as a dependency graph and runs it with coordinator and worker agents. The first feature is plan-review mode, an optional switch for each effort. When the switch is on, a reviewer with a fresh context checks the graph after each `wg load --apply` that changes it (the "graph review"). A reviewer also checks each wave's node texts and code before dispatch (the "readiness review"). `wg next` and `wg dispatch` hold each affected node until its blocking findings are settled by fix, contest or escalate. There is at most one re-review, a time limit, one retry and one fallback. Counters run on all efforts so that a person can compare efforts with the mode on and off. The second feature makes `wg` install, link, update and check the skills the flow needs, plus the Linear MCP server, for Claude Code and Codex. Skills come from their upstream sources into a versioned store, and `wg` never touches copies that the user manages. Five of the owner's private skills move into the public repository so that other users can get them.

## How the existing system works, per this document

A coordinator agent writes `PLAN.md` and `plan.json` and loads them into Linear with `wg load --apply`. It then repeats `wg next`, which prints action lines (`do dispatch`, `wait …`), and starts workers as Orca jobs that end with a `worker_done`. Autonomy (`full`, `standard`, `supervised`) and review effort (`review:<level>`) are Linear project labels, which the human changes from a page. The only review today is the per-PR "wave review", which runs after the code is done. `wg install` installs only the `work-graph` skill, the user must link it by hand, and `wg doctor` checks no skills and no MCP servers. State lives in `keymap.json`, run fields on rows such as `@effort`, a journal, and a `work-graph status` document that the page reads.

## Findings

| ID | Severity | Lines | Finding |
| --- | --- | --- | --- |
| K1 | Major | 36, 65, 131, 367-380, 516, 739 | "EGM" and "Goldfish" are never defined. Add one sentence on what EGM is and what a persona or Goldfish review does. |
| K2 | Major | 84-85, 352-356, 447-451 | "Agent" means both a session and an agent CLI, so G2 ("never the agent that wrote the plan … also in the fallback") seems to contradict A8 (fallback = a worker of the coordinator's agent). Define the term and reword G2. |
| K3 | Major | 27, 428-429 vs 460 | Overview and A7 say escalated decision nodes go to the human; A9 `full` says the coordinator may answer them under autonomy.md rules that the document does not give. |
| K4 | Major | 144-147, 256-257, 281-285 | Turning the mode on mid-effort: A1/CUJ1 say "next graph change", but no node has `graph_seen`, so A3/A5 imply an immediate whole-graph review. State which is intended. |
| K5 | Major | 295-298 | `readiness_seen` is one SHA-256 of three parts, yet `wg next` compares "the first two parts". One hash cannot be compared part by part. Say how the parts are stored. |
| K6 | Major | 335-336, 430-434, 284-285 | Round 2 scope and the cap do not connect: a contested finding changes no digest; unclear whether A3 widening applies in round 2; an unchecked round 2 fix changes the digest again and would start a new graph review, so how does the gate know it is `capped`? |
| K7 | Major | 145-146, 240-242 | The coordinator's action for `do plan-review @effort -:` is not given. |
| K8 | Major | 566-568, 921-922 | The "same family" plugin rule is vague (how detected; do Codex plugins count?). G9 depends on it. |
| K9 | Major | 14-503 | Many work-graph terms are used and not defined (effort, node, wave, phase, lane, merge/ship point, soak, `ops`/`decision` node, spike, `@effort` row, run field, keymap, node card, journal, status document, `worker_done`, `launch()`, reconcile path, claim label, herdr). Add a glossary or a link to `references/terms.md`. |
| K10 | Major | 869-872, 878 | P1 "copy from the owner's current copies" gives no location, and the copies are private: a worker cannot do items 1-2. Say the source and who does the copy. |
| K11 | Nit | 514-515, 543, 597-599, 886-889 | `work-graph` names both a skill and a store source; `requires.json` uses another set of names. |
| K12 | Nit | 599 | The `default-branch` ref rule has no user. |
| K13 | Nit | 71 | "Six of the skills" is not explained (five moved + stax fork). |
| K14 | Nit | 47, 332, 592-594 | Undefined flags and names: `--run`, `update::on_start`, `update-hold`, `WG_UPDATE=off`, `Needs <human>`. |
| K15 | Nit | 893-898, 1035, 1073, 1085, 1113 | Unclear references in the detailed range: test workflow file, "shown-notes verb filter", "step 2 and step 3 links", `workspace` parameter, whether P2's `wg skills` needs the Python oracle. |
| K16 | Nit | 674-778 | Most rejection reasons record the owner's choice, not a technical reason. |

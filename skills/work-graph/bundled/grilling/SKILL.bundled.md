---
name: grilling
description: Grill the user relentlessly about a plan, decision, or idea. Use when the user wants to stress-test their thinking, or uses any 'grill' trigger phrases.
license: MIT
metadata:
  source: https://github.com/mattpocock/skills
  source-commit: 58af1d77d729302e277e034758973e42561a63f8
---

Interview the user relentlessly until you reach a shared understanding. Map this as a **design tree**: every decision branches into the decisions that hang off it.

Work the tree in **rounds**. The **frontier** is every decision whose prerequisites are already settled: the questions you can ask _now_ without guessing at answers you haven't heard yet. Ask the whole frontier in one round, each question with your recommended answer, worded so "yes" accepts it. Then wait for the user's answers before the next round.

Ask through the agent's built-in **answer prompt** (Claude Code: `AskUserQuestion`; other agents: their structured-question tool). Give each question 2-4 concrete options, the recommended one first with its label ending in "(Recommended)". The prompt shows the options and adds its own free-text "Other" choice, so the question text carries only the question and its context, and the options list carries the choices. Split a frontier larger than the prompt's per-call limit across consecutive calls.

When the agent has no answer prompt, ask the round as text: number each question and give your recommended answer, like so:

```
❓ **Q1** - **<question title>**: <question body, might be multiple paragraphs, including multiple choices>

➡️ <your recommended answer>

---

❓ **Q2** - **<question title>**: <question body, might be multiple paragraphs, including multiple choices>

➡️ <your recommended answer>
```

Each round the user answers reshapes the tree: settled decisions push the frontier outward and unblock questions that depended on them. Recompute the frontier and ask the next round. A question whose answer depends on another question still open in this round belongs to a _later_ round, not this one.

Finding _facts_ is your job, never the user's: look up anything you can find yourself, with the available read tools. When the user or the applicable runtime instructions authorize agent delegation, you can dispatch a sub-agent with a fresh context window to find a fact. Keep asking while it runs: a running exploration is an unsettled prerequisite, so only the questions downstream of it wait for its report; ask the rest of the frontier now. The _decisions_ are the user's: put each material choice to them and wait.

The session is done when the frontier is empty: every branch of the design tree visited, nothing left silently assumed. Do not act on it until the user confirms you have reached a shared understanding.

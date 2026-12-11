# EGM stage 7 review: Style Goldfish

- Target: `docs/designs/agent-host-abstraction.md`, lines 1-719 (everything before "Detailed Implementation Plan").
- Mode: REVIEW. No document standard applies. The test is whether a fresh reader can understand the document alone.
- Result: 0 Blocker, 8 Major, 11 Nit.

The prose is mostly direct and factual. It has no marketing language. The problems are in four areas: terms with more than one meaning, counts and labels that do not match, claims that go further than the evidence, and references to text after line 719.

---

## Major

### M1. "Herdr-only parts" and "host-neutral parts" name the same code, and the count does not match the list

- **Affected scope:** lines 25-26, 223, 249-254, 262-263, 289-290, Non-Goal 5 (line 152), section 12 (lines 533-534).
- **Problem:** Line 26 says `wg` fills the gaps with "four parts of its own, used only by herdr: a mailbox, a nudge, tick duties, and a sender". CUJ 6 (line 223) calls them "the four herdr-only parts". The diagram (lines 249-254) calls them "host-neutral parts" and lists five `host/fill/` modules (mailbox, nudge, duties, remote, trust). The sender is not one of them; it is a launchd job from `scheduled.rs`. Section 12 says tmux inherits all of them, so they are not "used only by herdr". The table and line 289 call the same code the "default method". The reader sees four names (herdr-only parts, host-neutral parts, fill, default method) and two counts (four, five) for one set of code.
- **Recommendation:** Pick one name, for example "fill parts (`host/fill/`)", and define it in Terms with the exact list of modules. Then use "default method" only for a trait method whose body calls the fill parts. Change line 26 and line 223 so that the count and the list agree with the diagram, and remove "used only by herdr" and "herdr-only".

### M2. The actors have five names, and one has a gendered pronoun

- **Affected scope:** line 3 ("Author: the owner"), line 52 ("the human"), line 104 ("A user"), line 106 and the rest ("the owner"), line 172 ("An Orca user"), line 221 ("A developer"), line 571 ("autostart would be off for him").
- **Problem:** "Owner" is a role that the document uses for decisions (D1-D5, R1), but Terms does not define it. "The human" (line 52) and "the owner" (line 106) seem to be the same person, but the document does not say so. Line 571 uses "him". AGENTS.md says the repository is public and names no person, and the rest of the document is neutral. The pronoun also tells the reader something about a person that the design does not need.
- **Recommendation:** Add "Owner" to Terms: the person who approves this design and runs efforts on two machines. Use "the owner" for that person, "a user" for any other installer, and remove "the human" in this document's own sentences (keep it only where it quotes an existing term of the page). Change line 571 to "autostart would be off for the owner".

### M3. "Binding" has two meanings, and Terms defines neither

- **Affected scope:** lines 238-286 (table row "Caller", `detect(env) -> Option<Binding>`), line 296 ("the host's binding"), line 302 ("The binding is saved"), line 380 ("the worker binding `.wg/worker.json`"), line 431 ("Binding, not environment"), line 498, line 532.
- **Problem:** "Binding" means (a) the host ids saved in a run row (session, agent name, pane, workspace, machine), and (b) the worker's file `.wg/worker.json` (plan id, effort slug, dispatch id, coordinator machine). The two have different fields and different owners. The word appears first in a table cell (line 285) before the text says what it is.
- **Recommendation:** Add two Terms entries: "Row binding: the host ids of a run row" and "Worker file: `.wg/worker.json`, which tells a worker its effort and dispatch". Use "worker file" in lines 380 and 431.

### M4. "Tick" means two different schedules

- **Affected scope:** line 59 (`wg tick`, a launchd job), lines 478-483 ("On each tick, for each remote worker"), line 503 ("on each tick" of the sender), line 675 ("per sender tick").
- **Problem:** Terms defines `wg tick` as one launchd job. Section 10 creates a second launchd job, the sender loop (`wg agents ... --wait`). Section 9 says remote mail moves "on each tick" without naming which loop runs it. Line 437 says `wg next` and the sender both call `deliver_pending`. The reader cannot tell whether remote mail runs in `wg tick`, in the sender loop, or in both.
- **Recommendation:** Use "`wg tick` run" only for the existing job and "sender pass" for one loop of the sender. In section 9, name the loop that runs `wg mail export` and `ack`.

### M5. Goal 5 promises more than section 8 delivers

- **Affected scope:** Goal 5 (lines 141-143) against section 8 (lines 447-448).
- **Problem:** Goal 5 says each message "is acted on exactly once". Section 8 says exactly once holds only for `wg` state and Linear moves, not for actions the coordinator takes outside `wg`. A reader who reads only the Goals gets the wider claim. Action: CALIBRATE.
- **Recommendation:** Write Goal 5 as: "... and each effect that `wg` records (run rows, handled set, Linear moves) happens once, also after a crash of the sender or the coordinator. Actions that the coordinator takes outside `wg` are not covered (section 8)."

### M6. Spike claims are wider than the spike

- **Affected scope:** line 506 ("The spike proved that a launchd process reaches the named session and can start agents"), line 604 (Alternative G, "the spike proved that launchd reaches herdr"), Non-Goal 6 line 153 ("It works for them").
- **Problem:** The Evidence section (lines 84-97) says that the spike ran on machine B only, with Claude only, and did not test machine A, Codex, or remote machines. Lines 506 and 604 give the result with no limit. Non-Goal 6 says herdr "works" for other users, but nothing tested that. Action: CALIBRATE.
- **Recommendation:** Line 506 and line 604: "The spike on machine B showed that ...". Non-Goal 6: "Testing herdr for users other than the owner. Only the owner's two macOS machines are tested."

### M7. Decision labels mix "owner" and "author"

- **Affected scope:** "Owner decisions" (lines 72-80), section 7 title "(author decision)" (line 400), every "Reason for Rejection" in Alternatives (lines 559-658), for example line 566 "Rejected by author (D1)" and line 641 "Rejected by author (owner decision R1)".
- **Problem:** D1 is listed as an owner decision. Alternative B says that the author rejected it under D1. Line 3 says that the author is the owner. The reader cannot tell whether "author" and "owner" are two people, or which decisions still need approval (line 4 says "awaiting owner approval"). "Rejected by author:" also repeats 14 times and adds no information.
- **Recommendation:** State once, at the top of Alternatives, who rejected the options and which ones depend on an owner decision. In each entry, write only "Reason: ..." and add "(D1)" where it applies. If section 7 is a decision that is still open for the owner, say that in Open Questions; if it is closed, list it with the other decisions.

### M8. The scope refers to items that are defined only after line 719

- **Affected scope:** line 361 ("PR 1"), line 487 ("Detailed Implementation Plan"), line 539 ("The contract tests (file 17)").
- **Problem:** A reader of the design part (lines 1-719) does not know what "file 17" or "PR 1" is. "File 17" is a row number in a later list, so it is meaningless here.
- **Recommendation:** Line 539: "The contract tests (`cli/tests/host_contract.rs`)". Line 361: "The first PR of the implementation (Detailed Implementation Plan) records ...".

---

## Nit

### N1. Subjective heading in The Problem

- **Affected scope:** line 111, "The obvious design is wrong."
- **Problem:** "Obvious" and "wrong" are judgments. The bullet then gives the fact.
- **Recommendation:** "A host pinned per effort goes stale."

### N2. Contradiction: "Orca is native for every capability"

- **Affected scope:** lines 261-262 and line 290 against the table row "Agents in a workspace" (line 277: "not used").
- **Problem:** Orca does not implement the agent methods, so "native for every capability" and "Orca overrides every one" are not exact.
- **Recommendation:** "Orca is native for every capability that it uses; it does not use the agent methods, because Orca starts workers itself."

### N3. Run row step list does not include the herdr steps

- **Affected scope:** Terms, lines 39-41, against section 6, lines 379-386 (`stage`, `trust`, `agent`, `wake`).
- **Recommendation:** In Terms, write "the `step` of a job that is starting (for Orca: `claim` ... `receipt`; for herdr, section 6 adds `stage`, `trust`, `agent`, `wake`)".

### N4. "Priority host" is not defined

- **Affected scope:** line 21, line 647.
- **Recommendation:** Replace with the fact: "Orca, the host that must not change" or define "priority" once (Goal 1).

### N5. Statement with no reader decision

- **Affected scope:** lines 335-336, "the design does not promise more than that."
- **Problem:** Action: DROP. The previous sentence already states the limit.
- **Recommendation:** Delete the clause.

### N6. Coalescing claim is wider than the nudge rule

- **Affected scope:** lines 453-454 and lines 676-677 ("Coalescing keeps a wave of finishes to one coordinator turn").
- **Problem:** Section 8 sends the nudge again after 120 s while mail is unread, so one wave can cause more than one turn. Action: CALIBRATE.
- **Recommendation:** "A wave of finishes causes one nudge per retry delay, not one per message."

### N7. Unclear reasons in Alternatives

- **Affected scope:** line 617 ("there is one author"), line 640 ("every gated command would need a second entry point").
- **Problem:** "One author" does not say why that rules out external adapters (one maintainer? one adapter writer?). "Second entry point" is not explained.
- **Recommendation:** Line 617: "only one team writes adapters, so a plugin boundary has no user". Line 640: say what the second entry point is, or delete the clause.

### N8. Text written for the process, not for the reader

- **Affected scope:** line 166, "kept so that later sessions do not ask again".
- **Recommendation:** "Resolved questions:" is enough.

### N9. Mixed forms of section references

- **Affected scope:** "Technical Plan, section 5" (line 128), "section 5" (line 272), "(Technical Plan, section 7: ...)" (line 167), "spike finding 3, Evidence" (line 307), "inventory.md section 1" (line 102).
- **Recommendation:** Use one form for this document ("section 5") and one form for other files ("inventory.md, section 1").

### N10. Lines that break the wrap width

- **Affected scope:** lines 28, 102, 113, 670, 708.
- **Problem:** These lines are much longer than the rest, which makes the source diff hard to read.
- **Recommendation:** Wrap them like the other paragraphs.

### N11. Retry terms

- **Affected scope:** line 25 ("retry ids"), line 41 (`retry_request`), line 68 (`--retry-request`), line 269 (`retry_key`).
- **Problem:** Four names for related ideas. The reader cannot tell whether `retry_key` is the same as Orca's `retry_request`.
- **Recommendation:** In section 2, say what `retry_key` holds for Orca (`retry_request`) and for herdr (the dispatch id).

---

## Checked and correct

- The code references `cli/src/state/mod.rs:238-262` (the git exclude line) and `cli/src/update/mod.rs:509-521` (`rollback`) point to the code that the text describes.
- The Evidence section separates what was tested from what was not (line 97). Use the same limits in the sentences listed in M6.

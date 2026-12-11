# Stage 9 Style review: Detailed Implementation Plan (lines 884-1121)

Reviewer: Style Goldfish (fresh context). Target: `docs/designs/agent-host-abstraction.md`, lines 884-1121.
The question for each finding: can a new reader understand and carry out this plan using only this document?

Summary: no Blockers. 6 Major, 10 Nit. The plan mostly agrees with sections 1-13. The main problems:
a review-process label ("Stage 8 cases") is used as content; the "allowed `stat`" exception contradicts how the trace works;
two numbering systems are mixed in the PR to file map; and the test and E2E lists name cases but not the results that count as a pass.

---

## Major

### M1. "Stage 8 cases" is a review-process label, not content (line 1073)
- **Problem:** File 17 starts a group of tests with "Stage 8 cases:". "Stage 8" is an EGM review stage. The document
  does not define it, and a reader who implements the tests cannot use the label. It tells the reader where the
  cases came from, not what they test.
- **Recommendation:** DROP the label. Put each case under the topic it tests (journal, delivery, Linear crash points,
  admission, remote, sender handover, git exclude). See M5.

### M2. "Except the one allowed `stat`" contradicts the trace design (lines 886-887, 1110-1111; compare 936-938)
- **Problem:** Lines 886-887 and 1110-1111 say the golden trace shows zero differences "except the allowed `stat`".
  But lines 936-938 say the trace cannot see that `stat` ("A read that leaves no trace ... is checked in Rust
  instead"). So the trace cannot show a `stat` difference, and the exception has nothing to apply to. A reader
  could think the runner has a filter or allow-list for one `stat` entry, and add one.
- **Recommendation:** CALIBRATE. Lines 886-887: "...and the Orca golden test at zero differences. The marker `stat` is
  not in the trace; a Rust unit test checks it (file 2)." Do the same at line 1111.

### M3. The PR to file map mixes two numbering systems (lines 905-914)
- **Problem:** The rows are PR numbers (1-8). The cells are file-section numbers (1-21), and some have a
  parenthetical subset, for example "9 (`state/mod.rs`, `lifecycle.rs`, ...)" and "12 (`precheck.rs`)". In the
  ordered list above (lines 889-901) and in the prose ("With PR 6", line 897), numbers mean PRs. "3 (trait,
  table, marker), 4, call sites in 8, 9, 10, 11, 12, 13" in the "PR 2" row needs two lookups for each number. The
  header "Files (numbers below)" is the only hint.
- **Recommendation:** Prefix the file sections, for example "F3 (trait, table, marker)", in the map and in the
  `####` headings. Or replace the numbers with the short file names. Keep "PR n" only for PRs.

### M4. The PR map and the file sections disagree in three places (lines 908-913 versus file sections)
- **Problem:** A reader who follows the map will find scope that no file section describes, or scope placed in a
  different PR:
  1. PR 4 lists "16 (`config.rs` agent mapping)". File 16 (lines 1050-1054) names only `herdr_machines` and the
     `health_agent` message. The agent mapping is in file 3 (`host/mod.rs`, line 949: "each entry's mapping").
  2. File 8 (line 992) calls `host::check_caller` before the claim. `check_caller` and the mismatch refusal are in
     PR 3, but the PR 3 row does not list file 8. PR 2 lists file 8 "through the trait only", and PR 5 lists it as
     "non-Orca steps".
  3. The list item for PR 3 (lines 892-893) does not name the journal. The map row (line 909) does ("`run.hosted`,
     journal, ...").
- **Recommendation:** Make file 16 name the agent mapping, or move that cell to file 3. Add "8 (`check_caller` before
  the claim)" to PR 3. Add "the journal" to list item 3.

### M5. The test list in file 17 is one 22-line paragraph, and most cases do not state the expected result (lines 1059-1077)
- **Problem:** About 40 cases are in one paragraph, joined by semicolons. Many of them name a situation but not what
  must happen, so a test author cannot tell when a case passes. Examples: "a lost first nudge before and after
  acceptance", "a duplicate `worker_done`", "a second reply to one question", "two drivers delivering at once",
  "a start reservation unconfirmed past 20 minutes", "both senders on one machine at a handover", "a repository
  whose `.gitignore` overrides the exclude file", "lane cleanup is listed as unprotected" (listed where?). Some
  cases do state the result ("ten finishes giving one nudge", "`git status --porcelain` is empty", "give
  `Unavailable`", "started once"). The list does not use one form for all cases.
- **Recommendation:** Make a table or a grouped bullet list (Contract, Mailbox, Trust, Names, Git, herdr answers,
  Server, Journal, Rollback, Admission, Sender). Give each case one row: the situation and its expected result,
  with the section that defines the rule. For example: "Duplicate `worker_done` → recorded once; second is a no-op
  (section 8)."

### M6. The E2E step has no pass criteria (lines 1114-1117)
- **Problem:** "An effort of three nodes with one question, one page reply, one review fix, one restack, autostart
  ..., and health" lists activities but not results. The reader cannot record a pass or fail, which the next
  sentence requires for the release gate. CUJ 3 and CUJ 4 have results in their CUJ sections. The machine A run
  does not.
- **Recommendation:** CALIBRATE. State the result that counts as a pass, for example: "every node reaches `Done`;
  the question and the page reply are answered once; autostart starts the missing herdr session and exactly one
  coordinator; health reports without writing." Point each release-gate check (1)-(3) to its E2E step by number.

---

## Nit

### N1. The term "ship point" is not defined (lines 897-900)
"The single-machine ship point" and "its own ship point" use a work-graph term that the Terms section does not
define. Add it to Terms, or write "the first release a user can use" / "can ship by itself".

### N2. "Usable" before the docs land (line 900)
"herdr on one machine is usable before this lands", but the README "Use herdr" section is in PR 8, after PR 7, and
the release gate (line 863) keeps herdr from users until the gate passes. CALIBRATE: "works on one machine
(skill reference from PR 5) before this lands; it is offered to users only after PR 8 and the release gate."

### N3. The command-family list in file 1 is hard to parse (lines 921-926)
The list is one sentence of comma-separated families with qualifiers in parentheses. "claim --send", "move Merged", and
"load with a rename" have no code formatting, so the command and the scenario run together. Use a bullet list with
the command in backticks and the scenario after it.

### N4. Line wrapping (lines 934, 849)
Line 934 (and line 849 in the design part) is much longer than the wrap width of the rest of the document. Wrap
it the same way as the other lines.

### N5. Fields are not explained in file 3 (lines 945-949)
`reference: &str` does not say what it refers to (probably the skill file `references/host-<name>.md`). "Each
entry's mapping" does not say what is mapped to what (probably the shared agent ids to host agent names). Name both.

### N6. "Serve rows whose host equals mine" (line 1021)
A quoted first-person phrase in a spec list. Write: "serves only rows whose host is the sender's host (section
10)". In the same section, "install refuses outside `tick_roots`" does not say what is installed: write "schedule
install refuses for an effort outside `tick_roots`".

### N7. Two names for one thing (line 1039 versus line 834)
File 14 says "the marker file lists a plan directory". Rollback guard 2 says "lists a coordinator worktree".
Terms makes these the same thing, but use one term in both places.

### N8. The PR 6 "herdr server start" overlaps PR 4 (lines 894-899, 910, 912)
PR 4 adds `ensure_running` and "server tests". PR 6 is titled "herdr server start". Write that PR 6 adds the
sender's call to `ensure_running` (section 10), so the reader does not look for a second implementation.

### N9. The page strings in file 20 are not in the design (lines 1095-1096)
"Agent in <host>" is not in section 11, which names only "answer this agent in <host>". "Orca by default" is
ambiguous. Write: "when `agent_host` is absent, the text says Orca". Name the component that shows each string.

### N10. The process footer (line 1121)
"*Drafted with EGM*" gives the reader of the plan nothing to act on. DROP it, or move it into document metadata.

---

## Checked and acceptable (not findings)
- The references to D4, CUJ 3, CUJ 4, Goal 4 (section 12), Rollback guards 2 and 3, `tick_roots`, the 20-minute
  admission timeout, `deliver_pending`, `acting`/`done`, and the binding codec all resolve to definitions in
  lines 1-883.
- All 21 file sections appear in the PR to file map at least once.
- The Verification Plan commands match the "Before each push" commands in AGENTS.md.
- The tone is dry and factual. The plan section has no hyperbole, marketing words, or subjective quality judgments.

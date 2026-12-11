# Stage 5 review: Zoom Out (Skeptical Architect)

Target: `docs/designs/agent-host-abstraction.md` (full file, 742 lines).
Mode: REVIEW. Standard: zoom-out-standard.md.

Context sufficiency: passes. The objective (run work-graph on herdr at full parity, with zero Orca regression and a
one-adapter path to a third host) and the reason (work-graph cannot run without Orca) are clear.

Summary: the core shape is sound (per-row host, no effort pin, one trait, in-tree adapters, the golden argv test).
But the two claims that the task asked me to check are both overstated in the text. (1) The Orca path does run new
code, and on some commands new I/O, beyond the one "D2 file test" that section 5 admits. (2) A third host needs edits
outside `cli/src/host/`, including `automation/`, which CUJ 6 and section 12 say does not change. The design also
puts herdr-specific code inside the "shared" `fill/` parts, so these parts are not host-neutral as Goal 4 needs.

---

## Blocker

None. Nothing here makes the design wrong at its root. The Major items are claims that a reader or the
implementer will rely on, and the claims are not true as written.

## Major

### M1. The "Orca path runs nothing new" claim is false for several commands

Affected: Goal 1 (lines 56-59), CUJ 1 (lines 106-108), section 3 "One effort, one host, checked" (lines 227-232),
section 5 last paragraph (lines 260-262), section 11 Doctor (lines 392-395), Rollback guards 1 and 2 (lines 523-537),
NFR "Orca: no new calls, files, or processes" (line 518).

Problem: section 5 says that on the Orca path "no `herdr` lookup happens except the D2 file test in the autostart
precheck". Other parts of the same document add Orca-path work:

*   **Doctor, every run.** "It adds a `herdr --version` line only when a `herdr` executable exists" (line 392) needs a
    PATH search on every `wg doctor`, also on an Orca-only machine. "Or with open herdr rows" (line 393) needs doctor to
    know about herdr rows. Today `diagnostics/mod.rs` loads only the keymap of the plan directory it was given. If
    "open herdr rows" means any effort (guard 2 talks about the sender plist, `wg tick`, and remote machines), doctor
    must read the keymap of every effort in `tick_roots`. That is new file I/O on an Orca-only machine.
*   **`wg update rollback`, every run.** Guard 1 (lines 525-529) reads the version of the `previous` generation and
    then scans every effort in `tick_roots` for herdr rows. This runs for Orca users too, because the guard cannot know
    there are no herdr rows until it reads them. It can also run `previous/wg --version` (a new process) if the
    version is not stored as data.
*   **`wg doctor` guard 2** (lines 530-534) runs `--version` of other `wg` binaries. The text limits this to "while
    herdr rows or herdr schedules are open", so it is gated, but only after the scan above.
*   **Every gated command.** `check_caller` and `open_hosts` (lines 227-232, 596-597) run on `dispatch`, `claim`,
    `next`, `move`, `cleanup`, `autostart`, `health`. The text says "no call, no I/O", which is true, but it is new code
    on the Orca path that can refuse. A bug in `open_hosts` (for example a row with a stray `host` key) refuses an
    Orca command. The golden test will not catch this unless a fixture has such a row.
*   **The Orca sender** gets a per-host row filter (line 376-377, file 12). New code, in memory.
*   **`notices.rs::asks` and `live_loop.rs`** go "through the effort's open host" (line 662). On Orca this means a
    computation of the open host before each inbox read.
*   **Trait dispatch itself.** `for_kind(...) -> Box<dyn Host>` and `Outcome<T>` / `Inventory<T>` wrappers (line 595)
    are new code between each call site and the moved Orca functions. Today's functions do not return `Outcome`
    (I found no `Outcome`, `Unconfirmed`, or `Refused` type in `cli/src`; `sender.rs` uses JSON strings
    `refused`/`unconfirmed`/`delivered`). So "Each Orca method calls the same moved function" is right, but each Orca
    method also converts its result. Line 193, "These are the outcome classes that `jobs/launch.rs` and
    `automation/sender.rs` use today", is true only as concepts, not as a type. An implementer will write a new mapping
    layer for Orca.

Recommendation:

1.  Replace the absolute claim in section 5 and the NFR with an exact list: "On an Orca-only machine, the Orca path
    adds: (a) in-memory host checks on seven commands, (b) one PATH search in the autostart precheck and in doctor,
    (c) a `tick_roots` keymap scan in `wg update rollback`. It adds no Orca call and no process." Let the owner accept
    that list, or remove items from it.
2.  Remove the scan from Orca-only machines with one cheap marker: write a machine-level file (for example the
    existing `~/.local/state/work-graph/herdr-sessions.json` of section 4) the first time a herdr caller runs `wg`.
    Doctor's herdr lines, rollback guard 1, and doctor guard 2 run only when that file exists. Then an Orca-only
    machine does one `stat` and nothing more, and CUJ 1 is literally true.
3.  Fix line 193: say that `Outcome<T>` is new, and that the Orca adapter maps today's results into it. Add the
    mapping to the golden test scope (the printed text and the saved rows must not change).
4.  Add a golden fixture with a pre-existing row that has unusual keys, so that `open_hosts` cannot refuse an Orca
    effort by accident.

### M2. A third host needs changes outside `cli/src/host/`, so Goal 4 and CUJ 6 are not met as written

Affected: Goal 4 (lines 67-69), CUJ 6 (lines 147-153), section 4 (lines 237-246), section 10 (lines 365-378),
section 12 (lines 400-411), Rollback guards (lines 523-537), files 12, 13, 14, 15a.

Problem: these parts are written as Orca-versus-herdr pairs, not as a loop over hosts:

*   **D2 liveness** (section 4, `automation/precheck.rs`): "the Orca precheck ... also runs `herdr ... agent list`",
    and "the herdr tick duty does the same in reverse: ... one `orca agent list`". With three hosts, each precheck must
    read the other two. As written, adding tmux edits `precheck.rs` (in `automation/`) and `fill/duties.rs`. Section
    12 says tmux liveness uses "a window with the coordinator's name exists", but nothing calls it from the Orca or
    herdr precheck.
*   **Sender row filter** (lines 376-377): "the Orca sender skips rows with `host=herdr`, the herdr sender skips rows
    without it". Read literally, the Orca sender would serve tmux rows (they have `host=tmux`, not `host=herdr`). The
    rule must be "each sender serves only rows whose host equals its own", which is a change to `sender.rs` now or
    later.
*   **`fill/duties.rs` is herdr code.** Section 10 says a duty "opens a tab in the core worktree's herdr workspace, runs
    `agent start coordinator-<slug>`". That is herdr CLI inside a part that file 6 says is shared "by a future tmux
    adapter". Same for `fill/nudge.rs`: it uses `herdr agent prompt` and `agent get` with `completion_seq` (lines
    330-335), which tmux does not have.
*   **Doctor** (file 13), **rollback** (file 15a), **`wg mail` refusals** ("this effort uses Orca mail", file 14),
    and the `wgh_` id prefix (line 216, guard 3) are all written for herdr by name.
*   **The tick and sender** are launchd jobs labelled for herdr (`agents-herdr.json`, `--host herdr`).

Recommendation: make the shared parts call the trait, never a host CLI, and make every cross-host rule iterate over
`HostKind` values.

1.  `fill/nudge.rs` takes a `&dyn Host` and calls `Host::prompt(agent, line)` and `Host::worker_state(agent)`. The
    re-nudge rule uses only "state changed since the last nudge", which each host can give (tmux returns `unknown`,
    so it nudges once per batch).
2.  `fill/duties.rs` starts the coordinator with `Host::start_worker` (or a `start_coordinator` method), not with
    `herdr tab create`.
3.  D2: give the trait `live_coordinators() -> Inventory<Path>`. The precheck asks every host whose
    `HostKind::installed()` is true. This also keeps the Orca precheck as today when no other host is installed
    (one `stat` per other kind).
4.  Sender filter: "serve rows whose host equals mine; a row with no host is Orca".
5.  Doctor, rollback, and mail refusals: phrase them as "non-Orca rows" or "rows of host X", with X from the trait.
    The `wgh_` prefix becomes a per-host prefix from the adapter (or a single `wg_` prefix for all `wg`-made ids).
6.  Then rewrite CUJ 6 and section 12 to list the true set of files a third host touches. If some stay (for example
    a launchd label), say so; Goal 4 is more useful when it is exact than when it is round.

The shared contract test (file 16) can then run the D2, sender filter, and nudge tests for every `HostKind`, which is
the real proof of Goal 4. Today the tmux adapter is "on paper", so nothing proves the claim; the contract suite is
the only evidence, and it must cover the cross-host rules.

### M3. The rollback section is large for the risk it covers

Affected: NFR Rollback (lines 523-543), file 15a, file 13 (guard 2).

Problem: three guards plus a list of cases they cannot detect, for one user on two machines. Guard 2 runs
`--version` on launchd plist binaries, on a `wg` earlier on PATH, and over SSH on each remote machine. That is a
lot of new doctor behaviour (and new failure modes, for example an SSH timeout that fails doctor) for a downgrade
that the owner can avoid by reading one README line. Guard 3 (the `wgh_` id that Orca refuses) already makes an older
binary safe: it cannot act on another worker.

Recommendation: keep guard 3 and guard 1 (rollback is a `wg` command, so the check is local and cheap, if it is gated
as in M1 item 2). Drop guard 2, or limit it to the local launchd plists, which `wg` wrote itself. Keep the README
sentence. This removes the SSH and PATH probing from doctor.

### M4. The Orca refactor (PR 2) is the riskiest step for the priority host, and the design does not offer a smaller one

Affected: Implementation plan PR 2 (line 565), section 5, file 4, files 7-13.

Problem: the priority is "Orca must not pay". PR 2 moves about 20 Orca call sites from four modules into
`host/orca.rs` and puts a trait between them and their callers. The golden test reduces the risk, but the golden test
covers only the command families listed in file 1, with the existing fake `orca`. Paths that the fixtures do not
reach (error branches, retries with `--retry-request`, `stop_unknown`, the 30 s time-out branch) are not covered.

Recommendation: either (a) state in the plan that PR 1 must include fixtures for the error and retry branches of
each transport (lost reply, time-out, refused, `--retry-request` replay), so the golden test proves the "no change in
time limits ... error handling" part of Goal 1; or (b) consider the narrower option: keep the Orca functions in
their current files, and have `host/orca.rs` be a thin `impl Host` that calls them where they are. That still gives
one adapter file and one trait, but the Orca diff in PR 2 is call-site only, not a move. Option (b) also makes the
Non-Goal "no change to Orca calls" easy to review: the Orca functions have no diff.

## Nit

### N1. "Three transports" versus "four helpers"

Lines 174, 252-255 say "three transports" and then list four (`call_with_limit`, `call_jobs`, `call_cleanup`, and the
inline `worktree create` of `wg join`). Non-Goal 3 and Alternative D say "four Orca call helpers". Use one number.

### N2. `wg started` with `host=herdr` "for the printed path of a future host"

File 9 (lines 642-643). herdr always uses `--run`; this is code for a host that does not exist. YAGNI: remove it, and
let the third host add it if it needs a printed path.

### N3. `wg host workers` and `wg host stop`

Section 11 (line 391), file 14. Check that the skill cannot use `herdr agent list` and `herdr agent send-keys`
directly (as `host-herdr.md` does for the other Orca commands). If it can, these two verbs are new surface that
duplicates herdr. If the reason is that only `wg` knows which agent belongs to which dispatch, say so in one line.

### N4. Name collision: `host`

`automation/sender.rs:39-50` already sends `"host"` (the machine hostname) in the sender hello to the page. The design
adds `host` (the agent host kind) to agent rows of `/api/link` and to run rows. Different objects, but the same word
for two meanings on the page side. Consider `agent_host` for the new field.

### N5. Altitude

Sections 6, 7, 8, and 10 give exact flags, time-outs (`--timeout 120000`, 120 s re-nudge, 10 s tick, 2-minute
heartbeat), file names, and the text of nudge lines. These are useful to the implementer but they belong in the
implementation plan or `host-herdr.md`. The architecture sections would be shorter and easier to review with only the
rule (for example "a nudge is content-free, coalesced, and repeated only when the target has not moved") and a
pointer to the values.

### N6. `herdr-sessions.json` grows without removal

Section 4 (lines 240-242): `wg` adds a session each time a herdr caller runs, and the precheck reads every running
session in the file. Say when a session leaves the file (for example when `herdr session list` does not show it), or
the precheck's "normally one read" becomes several over time.

### N7. Existing herdr features that can replace `wg` code

The herdr skill (`herdr --skill`, 0.9.5) documents `agent wait --until <state>` and `pane wait-output`. The
"Future Improvements" list names `events.subscribe` for the sender. Check whether `agent wait` can replace the
nudge's `completion_seq` bookkeeping in v1 (wait for `idle`/`done`, then nudge). If it can, `fill/nudge.rs` gets
smaller. If it cannot (for example because the sender must not block), say why in one line.

### N8. Remote workers in v1

Section 9 and files for `fill/remote.rs` and the remote doctor checks add the most new machinery (SSH export, ack,
import, protocol version, remote doctor, remote rollback check). The owner kept remote workers in v1 (D3), so this is
not a finding against scope. The stack order already puts remote last (PR 7); keep it as a separate ship point so
that herdr on one machine can ship and be used before PR 7 lands.

---

## Checks requested by the dispatch

*   **Orca path runs no extra code, call, file, or process compared to main:** Not met as written. No extra Orca
    call, and no extra process on an Orca-only machine, if the design is followed. But there is extra code on seven
    commands (host check), extra PATH searches (precheck, doctor), and extra file reads (rollback guard 1, and doctor
    if "open herdr rows" means all efforts). See M1 for a marker-file gate that brings an Orca-only machine down to
    one `stat`.
*   **A third host needs only one adapter:** Not met as written. D2 liveness, the sender filter, `fill/duties.rs`,
    `fill/nudge.rs`, doctor, rollback, and mail refusals are written for herdr by name. See M2 for the trait methods and
    host loops that make the claim true, and for the contract tests that would prove it.

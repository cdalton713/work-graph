"""Exercise worker sends and recovery through wg and the recorded herdr wire shapes."""

import json
import os
from pathlib import Path
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Event
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from host_mail import MailService
from orca_trace import CONTRACT, Fixture, read, write
from services import Handler, fixture_service


NAME = "wg-13579bdf0246"
WORKSPACE = "w5"
PANE = "w5:p2"
TAB = "w5:t2"
PROMPT = "wg: new job (work-graph worker protocol). Run wg mail read."


def check(root, binary, settings, part):
    fixture = Fixture(root, binary, {"name": "claim-send"}, settings,
                      (HERE.parents[1] / CONTRACT).read_bytes())
    service = MailService(fixture)
    service.status = {"name": "In Review", "type": "started"}
    fixture.env.pop("ORCA_AGENT_SESSION_ID")
    config = Path(fixture.env["WG_CONFIG"])
    write(config, dict(read(config), agent_args={"codex": ["--no-alt-screen"]}))
    fake = HERE.parent / "fakes/herdr/0.9.5/worker_jobs.py"
    replayer = fixture.tools / "herdr"
    replayer.write_text(f"#!{sys.executable}\nimport runpy\nrunpy.run_path({str(fake)!r}, run_name='__main__')\n")
    replayer.chmod(0o755)
    fixture.env.update(HERDR_ENV="1", HERDR_SESSION="wg-fixture", FIXTURE_WORKTREE=str(fixture.work),
                       HERDR_CLI_COMMAND=str(replayer), FIXTURE_WG=str(fixture.launcher),
                       FIXTURE_CORE=str(fixture.core))
    keymap = fixture.core / ".wg/keymap.json"
    km = read(keymap)
    row = km["run"]["nodes"].pop("a")
    row.update(dispatch=NAME, state="failed", binding={"host": "herdr", "agent_name": NAME,
               "herdr_session": "wg-fixture", "workspace": WORKSPACE, "tab": TAB, "pane": PANE})
    km["run"]["hosted"] = {"herdr": {"nodes": {"a": row}}}
    write(keymap, km)
    (fixture.work / ".wg").mkdir()
    write(fixture.work / ".wg/worker.json", {"version": 1, "host": "herdr", "node": "a",
                                            "effort": str(fixture.core), "dispatch": NAME})
    state_file = fixture.home / "worker-state.json"
    write(state_file, {"tabs": {TAB: {"label": NAME, "pane": PANE}}})

    def run(*args, worker=False, code=0):
        result = subprocess.run([fixture.launcher, *args], env=fixture.env, text=True,
                                cwd=fixture.work if worker else fixture.core,
                                capture_output=True, timeout=20)
        assert result.returncode == code, (args, result)
        return result.stdout + result.stderr

    def calls(*verb):
        commands = [json.loads(line) for line in (fixture.home / "worker-calls.jsonl").read_text().splitlines()]
        return [command[4:] for command in commands if command[2:4] == list(verb)]

    def current():
        return read(keymap)["run"]["hosted"]["herdr"]["nodes"]["a"]

    def show_job(text):
        job = current()["mail_job"]
        assert f".wg/specs/{job}.md" in run("mail", "read", worker=True)
        assert text in (fixture.work / f".wg/specs/{job}.md").read_text()
        return job

    with patch.object(Handler, "do_POST", lambda h: service.post(h)):
        work = root / "work-file"
        claim = ("claim", fixture.core, "a", "review", "--send", "--work-file", work)
        run(*claim)
        start, = calls("agent", "start")
        assert not calls("tab", "create")
        assert start[:5] == [NAME, "--kind", "codex", "--pane", PANE]
        assert f'projects={{{json.dumps(str(fixture.work))}={{trust_level="trusted"}}}}' in start
        assert "check_for_update_on_startup=false" in start
        assert start[-1] == "--no-alt-screen"
        assert calls("agent", "prompt") == [[NAME, PROMPT]]
        first_job = show_job("Review the changes.")
        next_cmd = ("next", fixture.core, "--no-publish")
        dispatch = ("dispatch", fixture.core, "a", "--run")
        settle = ("done", fixture.core, "a", "--failed", "Try again.")

        def finish(result):
            """Read and complete the pending job, then return its worker_done ID."""
            before = {path.name for path in (fixture.core / ".wg/mail/in").glob("*.json")}
            run(*next_cmd)
            assert f".wg/specs/{current()['mail_pending']}.md" in run("mail", "read", worker=True)
            run("mail", "done", result, worker=True)
            message, = (read(path) for path in (fixture.core / ".wg/mail/in").glob("*.json")
                        if path.name not in before and read(path)["type"] == "worker_done")
            assert message["body"]["job"] == current()["mail_pending"]
            # The start of the job has no record yet, so its result cannot settle.
            assert "is not recorded" in run(*settle, "--mail", message["id"], code=2)
            return message["id"]

        def exit_agent():
            state = read(state_file)
            del state["agent"]
            write(state_file, state)

        def interrupt(**fields):
            saved = read(keymap)
            saved["run"]["hosted"]["herdr"]["nodes"]["a"].update(state="starting", **fields)
            write(keymap, saved)

        handled = fixture.core / ".wg/mail/handled.json"

        def effects():
            return read(handled) if handled.exists() else {}

        def during_lookup(action):
            """Make the worker act while the next command looks up its agent."""
            write(state_file, dict(read(state_file), during_lookup=action))

        def interrupted_claim(*mail):
            """Stop a claim after its follow-up is delivered and before its job is current."""
            write(state_file, {"tabs": {TAB: {"label": NAME, "pane": PANE}}})
            old_job = current()["mail_job"]
            run(*claim, *mail)
            row = current()
            marker = row.get("mail_claim", row["mail_job"])
            interrupt(step="claim", mail_job=old_job)
            service.comments[:] = [item for item in service.comments if marker not in item["body"]]
            return marker

        def interrupt_at_linear(*args):
            """Kill a command at its first Linear request, or let it exit before that request."""
            reached, release = Event(), Event()

            def hold(handler):
                reached.set()
                release.wait(20)
                handler.close_connection = True

            with patch.object(Handler, "do_POST", hold):
                process = subprocess.Popen([fixture.launcher, *args], env=fixture.env, cwd=fixture.core,
                                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                           start_new_session=True)
                try:
                    while process.poll() is None and not reached.wait(0.05):
                        pass
                finally:
                    if process.poll() is None:
                        os.killpg(process.pid, signal.SIGKILL)
                    process.wait(20)
                    release.set()

        def interrupted_restart():
            """Stop a restart after its agent starts and before the new pane is saved."""
            write(state_file, {"tabs": {TAB: {"label": NAME, "pane": PANE}}})
            run(*claim)
            old = current()
            run(*next_cmd)
            show_job("Use the live agent.")
            write(state_file, {"tabs": {}})
            run(*dispatch)
            replaced = current()
            assert replaced["mail_job"] != old["mail_job"]
            interrupt(step="restart-agent", mail_job=old["mail_job"], binding=old["binding"],
                      restart_spec=str(work))
            return old, replaced

        def adopted(job, starts):
            assert calls("agent", "start") == starts, "a finished job started again"
            assert current()["mail_job"] == job
            assert (current()["state"], current()["step"]) == ("running", "receipt-done")

        def worker_done():
            message, = (item for item in map(read, (fixture.core / ".wg/mail/in").glob("*.json"))
                        if item["type"] == "worker_done" and item["body"]["job"] == current()["mail_job"])
            return message["id"]

        def session_restart():
            # Without a test command in the plan, the evidence reads the branch below from the row.
            settings_before = read(config)
            write(config, dict(settings_before, test_runner={"run": ["/bin/echo"], "suite": ["suite"]}))
            (fixture.work / "file.txt").write_text("change\n")
            fixture.git("add", "file.txt")
            fixture.git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                        "commit", "-qm", "add a file")
            run("evidence", fixture.core, "a", worker=True)
            assert read(fixture.core / ".wg/evidence/a.json")["command"] == ["/bin/echo", "suite"]
            write(config, settings_before)

            run("done", fixture.core, "a", "--failed", "Try another review.")
            work.write_text("Use the live agent.\n")
            (fixture.work / ".wg/mail/nudged_at.json").unlink()
            run(*claim)
            assert calls("agent", "start") == [start]
            assert "wait worker a EX-1" in run(*next_cmd)
            assert calls("agent", "prompt")[1:] == [[NAME, "wg: new mail. Run wg mail read."]]
            live_job = show_job("Use the live agent.")
            assert live_job != first_job

            # An unreadable session cannot prove that the worker has exited.
            state = read(state_file)
            write(state_file, dict(state, unreadable=True))
            assert "wait worker a EX-1" in run(*next_cmd)

            # The session is readable again, but the original pane has another process.
            state.pop("agent")
            state["busy_pane"] = PANE
            write(state_file, state)
            next_steps = run(*next_cmd)
            assert "wait worker a EX-1" not in next_steps
            assert f"run wg dispatch {fixture.core} a --run" in next_steps
            service.reject_comment = True
            assert "interrupted before comment" in run(*dispatch, code=2)
            assert current()["step"] == "receipt"
            assert current()["binding"]["pane"] == "w5:p3"
            assert len(calls("tab", "create")) == 1
            original, replacement = calls("agent", "start")
            assert original == start
            assert replacement == start[:4] + ["w5:p3"] + start[5:]
            run(*dispatch)
            assert calls("agent", "start") == [start, replacement]
            assert current()["step"] == "receipt-done"
            assert show_job("Use the live agent.") != live_job

            # A send retried for the same running job also recovers a removed pane.
            write(state_file, {"tabs": {}})
            run(*claim)
            assert len(calls("tab", "create")) == 2
            assert calls("agent", "start") == [start, replacement, replacement]
            assert "wait worker a EX-1" in run(*next_cmd)
            show_job("Use the live agent.")

            # Recover a claim interrupted after reserving its job but before writing the mail.
            state = read(state_file)
            state.pop("agent")
            write(state_file, state)
            saved = read(keymap)
            pending = "abcdef012345"
            saved["run"]["hosted"]["herdr"]["nodes"]["a"].update(
                state="starting", step="claim", mail_pending=pending)
            write(keymap, saved)
            # wg saves the exact spec before it reserves the ID. It never guesses another one.
            assert "the saved job spec is missing" in run(*dispatch, code=2)
            spec = fixture.core / f".wg/mail/specs/{pending}.md"
            spec.write_text((fixture.core / ".wg/specs/a-review.md").read_text())
            run(*dispatch)
            assert len(calls("tab", "create")) == 2
            assert show_job("Use the live agent.") == pending

            # The worker sends worker_done, and its agent exits before the coordinator runs wg done.
            # A restart now would make the finished result stale, so wg next waits and dispatch refuses.
            run("mail", "done", "Review complete.", worker=True)
            state = read(state_file)
            state.pop("agent")
            write(state_file, state)
            starts = calls("agent", "start")
            # Put the completion back in the worker outbox, as if its delivery had failed.
            sent, = (path for path in (fixture.work / ".wg/mail/sent").glob("*.json")
                     if read(path)["type"] == "worker_done")
            (fixture.core / ".wg/mail/in" / sent.name).unlink()
            sent.rename(fixture.work / ".wg/mail/out" / sent.name)
            assert "wg done for it" in run(*dispatch, code=2)
            next_steps = run(*next_cmd)
            assert f"wg done {fixture.core} a --mail" in next_steps
            assert "the worker exited after worker_done" in next_steps
            assert f"run wg dispatch {fixture.core} a --run" not in next_steps
            assert "wg done for it" in run(*dispatch, code=2)
            assert calls("agent", "start") == starts

        def adopted_jobs():
            # A claim stops after it sends the follow-up and before it saves the job as current.
            # The worker completes that job and exits. Each resume takes the job over.
            for resume in (claim, dispatch):
                write(state_file, {"tabs": {TAB: {"label": NAME, "pane": PANE}}})
                run(*claim)
                run(*next_cmd)
                show_job("Use the live agent.")
                run(*settle)
                old_job = current()["mail_job"]
                work.write_text("Finish before the claim is saved.\n")
                run(*claim)
                interrupt(step="claim", mail_job=old_job)
                done = finish("Complete.")
                exit_agent()
                starts = calls("agent", "start")
                pending = current()["mail_pending"]
                run(*resume)
                assert calls("agent", "start") == starts
                assert current()["mail_job"] == pending
                assert (current()["state"], current()["step"]) == ("running", "receipt-done")
                assert f"wg done {fixture.core} a --mail {done}" in run(*next_cmd)
                run(*settle, "--mail", done)
                assert current()["mail_settled"] == pending
                work.write_text("Use the live agent.\n")

            # A restart stops after the replacement starts and before its pane is saved. The
            # replacement completes the job, and then it exits or stays in its new pane.
            for exits in (True, False):
                write(state_file, {"tabs": {TAB: {"label": NAME, "pane": PANE}}})
                run(*claim)
                old = current()
                show_job("Use the live agent.")
                write(state_file, {"tabs": {}})
                run(*dispatch)
                replaced = current()
                interrupt(step="restart-agent", mail_job=old["mail_job"], binding=old["binding"],
                          restart_spec=str(work))
                done = finish("Complete.")
                if exits:
                    exit_agent()
                starts = calls("agent", "start")
                run(*dispatch)
                assert calls("agent", "start") == starts
                assert current()["mail_job"] == replaced["mail_job"]
                assert current()["binding"] == (old if exits else replaced)["binding"]
                assert "restart_spec" not in current()
                run(*settle, "--mail", done)

        def finish_during_claim():
            # The worker completes the pending job and exits while the resume looks for its agent.
            for resume in (claim, dispatch):
                interrupted_claim()
                pending = current()["mail_pending"]
                run(*next_cmd)
                run("mail", "read", worker=True)
                starts = calls("agent", "start")
                during_lookup("finish")
                run(*resume)
                adopted(pending, starts)
                run(*settle, "--mail", worker_done())

        def interrupted_restart_lives():
            # A restart is interrupted while its agent runs. The agent keeps its pane, or it
            # completes the job and exits during the lookup. No second agent starts.
            for finishes in (False, True):
                old, replaced = interrupted_restart()
                run("mail", "read", worker=True)
                starts = calls("agent", "start")
                if finishes:
                    during_lookup("finish")
                run(*dispatch)
                adopted(replaced["mail_job"], starts)
                assert current()["binding"] == (old if finishes else replaced)["binding"]
                if finishes:
                    run(*settle, "--mail", worker_done())
                else:
                    run(*settle)

        def finished_restart():
            # The replacement completed its job. Then it exits during the lookup, or it is blocked.
            for blocked in (False, True):
                _, replaced = interrupted_restart()
                done = finish("Complete.")
                starts = calls("agent", "start")
                if blocked:
                    state = read(state_file)
                    state["agent"]["agent_status"] = "blocked"
                    write(state_file, state)
                else:
                    during_lookup("exit")
                run(*dispatch)
                adopted(replaced["mail_job"], starts)
                assert current()["binding"] == replaced["binding"]
                run(*settle, "--mail", done)

        def replaced_result():
            # The result of the replaced job arrives after the restart reserved a new job. Only the
            # result of the new job counts, and wg next names the command that records its start.
            interrupted_restart()
            run("mail", "done", "Old result.", worker=True)
            old_done, = (item["id"] for item in map(read, (fixture.core / ".wg/mail/in").glob("*.json"))
                         if item["type"] == "worker_done" and item["body"]["job"] == current()["mail_job"])
            done = finish("New result.")
            exit_agent()
            next_steps = run(*next_cmd, "--all")
            assert f"--mail {old_done}: worker_done from an earlier job" in next_steps
            assert f"wg done {fixture.core} a --mail" not in next_steps
            pending_line, = (line for line in next_steps.splitlines() if f"--mail {done}" in line)
            assert f"wg dispatch {fixture.core} a --run" in pending_line
            assert "from an earlier job" in run(*settle, "--mail", old_done, code=2)
            run(*dispatch)
            assert f"wg done {fixture.core} a --mail {done}" in run(*next_cmd)
            run(*settle, "--mail", done)

        def prompted_claim():
            # A message prompted the interrupted claim. A dispatch that adopts the job also finishes
            # that message, so the same claim cannot start the job again.
            run("mail", "escalate", "Please fix.", worker=True)
            question, = (item["id"] for item in map(read, (fixture.core / ".wg/mail/in").glob("*.json"))
                         if item["type"] == "escalation")
            prompted = ("--mail", question)
            interrupted_claim(*prompted)
            write(handled, dict(read(handled), **{question: {"effect": "claim", "state": "acting"}}))
            done = finish("Fixed.")
            exit_agent()
            starts = calls("agent", "start")
            pending = current()["mail_pending"]
            run(*dispatch)
            adopted(pending, starts)
            assert read(handled)[question] == {"effect": "claim", "state": "done"}
            run(*claim, *prompted)
            run(*settle, "--mail", done)
            assert question not in run(*next_cmd)
            run(*claim, *prompted)
            assert calls("agent", "start") == starts
            assert current()["mail_job"] == pending

        def claim_receipt():
            # The claim comment of an adopted job fails after the worker exited. Each retry, and
            # also wg done, writes it once.
            for retry in (claim, dispatch, settle):
                marker = interrupted_claim()
                done = finish("Complete.")
                exit_agent()
                starts = calls("agent", "start")
                service.reject_comment = True
                assert "interrupted before comment" in run(*dispatch, code=2)
                assert current()["step"] == "receipt"
                if retry is not settle:
                    run(*retry)
                    adopted(marker, starts)
                run(*settle, "--mail", done)
                assert current()["step"] == "receipt-done"
                assert sum(marker in item["body"] for item in service.comments) == 1

        def done_without_mail():
            """wg done --dispatch settles the current job only, and never a replaced one."""
            _, replaced = interrupted_restart()
            done = finish("Complete.")
            exit_agent()
            before = current()
            for reason in ((), ("--failed", "Try again.")):
                output = run("done", fixture.core, "a", "--dispatch", NAME, *reason, code=2)
                assert "is not recorded" in output
                assert current() == before
            run(*dispatch)
            run(*settle, "--mail", done)
            assert current()["mail_settled"] == replaced["mail_job"]
            # Without a result, --failed gives up the reserved job and not the job before it.
            _, replaced = interrupted_restart()
            run(*settle)
            assert current()["mail_settled"] == replaced["mail_job"]
            exit_agent()

        def result_as_claim():
            """A claim cannot use up the result of the current job and start that work again."""
            interrupted_claim()
            pending = current()["mail_pending"]
            done = finish("Complete.")
            exit_agent()
            starts = calls("agent", "start")
            before = effects()
            assert "is the result of the current job" in run(*claim, "--mail", done, code=2)
            assert effects() == before
            assert current()["mail_pending"] == pending
            run(*claim)
            adopted(pending, starts)
            before = effects()
            # A claim that stops in its first Linear read must not hold the adopted result either.
            interrupt_at_linear(*claim, "--mail", done)
            assert effects() == before
            assert "is the result of the current job" in run(*claim, "--mail", done, code=2)
            assert effects() == before
            assert "wg done" in run(*dispatch, code=2)
            run(*settle, "--mail", done)
            assert calls("agent", "start") == starts

        def split_tab():
            """A changed tab cannot block the result of a finished job."""
            for change in ({"split": True}, {"label": "renamed"}):
                old, replaced = interrupted_restart()
                done = finish("Complete.")
                state = read(state_file)
                state["tabs"][replaced["binding"]["tab"]].update(change)
                write(state_file, state)
                starts = calls("agent", "start")
                run(*(dispatch if "split" in change else claim))
                adopted(replaced["mail_job"], starts)
                # The binding changes only when the lookup can verify the pane.
                assert current()["binding"] == (replaced if "split" in change else old)["binding"]
                run(*settle, "--mail", done)

        def repeated_claim():
            """The original claim returns success only when nothing of its job is open."""
            work.write_text("Use the live agent.\n")
            run("mail", "escalate", "Please fix.", worker=True)
            question, = (item["id"] for item in map(read, (fixture.core / ".wg/mail/in").glob("*.json"))
                         if item["type"] == "escalation")
            write(state_file, {"tabs": {TAB: {"label": NAME, "pane": PANE}}})
            prompted = (*claim, "--mail", question)
            run(*prompted)
            old = current()
            run(*next_cmd)
            show_job("Use the live agent.")
            write(state_file, {"tabs": {}})
            run(*dispatch)
            replaced = current()
            assert read(handled)[question] == {"effect": "claim", "state": "done"}
            interrupt(step="restart-agent", mail_job=old["mail_job"], binding=old["binding"],
                      restart_spec=str(work))
            done = finish("Fixed.")
            exit_agent()
            starts = calls("agent", "start")
            run(*prompted)
            adopted(replaced["mail_job"], starts)
            # The last write of the receipt is lost after the message is marked as done.
            saved = read(keymap)
            saved["run"]["hosted"]["herdr"]["nodes"]["a"]["step"] = "receipt"
            write(keymap, saved)
            run(*prompted)
            adopted(replaced["mail_job"], starts)
            run(*settle, "--mail", done)
            settled = current()
            run(*prompted)
            assert current() == settled and calls("agent", "start") == starts

        def first_start():
            """The first job of a worker follows the same rule before its start is recorded."""
            run(*claim)
            exit_agent()
            for action in ("live", "finish", "exited"):
                # Each pass stands for a new worker whose job ID is its own name.
                first = dict(read(fixture.work / ".wg/worker.json"), job=NAME)
                write(fixture.work / ".wg/worker.json", first)
                for folder in (fixture.work / ".wg/mail/sent", fixture.core / ".wg/mail/in"):
                    for path in folder.glob("*.json"):
                        if read(path)["type"] == "worker_done":
                            path.unlink()
                handled.unlink(missing_ok=True)
                write(state_file, {"tabs": {TAB: {"label": NAME, "pane": PANE}}})
                run(*settle)
                run(*claim)
                interrupt(step="agent", fresh_worker=True, mail_start=NAME, mail_job=NAME,
                          mail_pending=None, mail_settled=None)
                assert "agent" in read(state_file)
                starts = calls("agent", "start")
                if action == "finish":
                    during_lookup("finish")
                elif action == "exited":
                    run("mail", "done", "Complete.", worker=True)
                    exit_agent()
                    assert "is not recorded" in run(*settle, "--mail", worker_done(), code=2)
                run(*(dispatch if action == "exited" else claim))
                adopted(NAME, starts)

        def unreadable_result():
            """A result in the worker outbox that cannot be read blocks a restart."""
            run(*claim)
            run(*next_cmd)
            show_job("Use the live agent.")
            run("mail", "done", "Complete.", worker=True)
            sent = fixture.work / f".wg/mail/sent/{worker_done()}.json"
            # Put the result back in the outbox, as if its delivery had failed.
            (fixture.core / ".wg/mail/in" / sent.name).unlink()
            queued = sent.rename(fixture.work / ".wg/mail/out" / sent.name)
            exit_agent()
            before, starts = current(), calls("agent", "start")
            queued.chmod(0)
            assert queued.name in run(*dispatch, code=2)
            assert (current(), calls("agent", "start")) == (before, starts)
            steps = run(*next_cmd)
            assert "wait worker a EX-1" in steps and queued.name in steps, steps
            queued.chmod(0o600)
            run(*next_cmd)
            run(*settle, "--mail", worker_done())

        def closed_follow_up():
            """A follow-up that was closed before its delivery never reaches the worker."""
            def send(text):
                body = root / "follow-up"
                body.write_text(text)
                run("mail", "send", fixture.core, "a", "--subject", "Follow-up", "--body-file", body)
                body.unlink()
                return current()["mail_job"]

            outbox = fixture.work / ".wg/mail/in"
            old = send("Open the original document.")
            run(*settle)
            new = send("Read the new draft.")
            run(*next_cmd)
            assert not (outbox / f"{old}.json").exists() and (outbox / f"{new}.json").exists()
            assert old not in (output := run("mail", "read", worker=True)) and new in output, output
            # Its replacement gets the text of this follow-up, and the file of the sender is gone.
            write(state_file, {"tabs": {}})
            run(*dispatch)
            assert show_job("Read the new draft.") != new
            # A job that is closed after its delivery and before the read never reaches it either.
            run(*settle)
            old = send("Print the last page.")
            run(*next_cmd)
            assert (outbox / f"{old}.json").exists()
            run(*settle)
            new = send("Print the last page.")
            run(*next_cmd)
            assert old not in (output := run("mail", "read", worker=True)) and new in output, output

        def changed_restart():
            """A path or state that changes while the restart looks for the agent stays, and
            nothing starts with the old value."""
            run(*claim)
            run(*next_cmd)
            show_job("Use the live agent.")
            before, starts = current(), calls("agent", "start")
            for field, value in (("path", str(fixture.core)), ("state", "failed")):
                during_lookup(f"{field}={value}")
                assert "another command changed the job" in run(*dispatch, code=2)
                assert current() == dict(before, **{field: value}) and calls("agent", "start") == starts
                run("run", "set", fixture.core, "a", f"{field}={before[field]}")
            run(*dispatch)
            assert len(calls("agent", "start")) == len(starts) + 1
            assert show_job("Use the live agent.") != before["mail_job"]

        def downgrade_steps():
            """The steps of README "Before you go back to an old release" close all herdr work."""
            def orca(command, *args):
                env = {key: value for key, value in fixture.env.items() if not key.startswith("HERDR_")}
                return subprocess.run([fixture.launcher, command, fixture.core, *args], env=env, text=True,
                                      cwd=fixture.core, capture_output=True, timeout=20)

            def refused(reason):
                result = orca("next", "--no-publish")
                assert result.returncode and "open work on herdr (" in result.stderr, result
                assert reason in result.stderr, result

            write(config, dict(read(config), tick_roots=[str(fixture.core.parent)]))
            run("autostart", fixture.core, "--install")
            # This replayer has no worktree list, which the health installation reads.
            saved = read(keymap)
            effort = saved["run"]["hosted"]["herdr"]["effort"]
            effort["health_automation"] = dict(effort["autostart"], schedule="health")
            write(keymap, saved)
            run(*claim)
            exit_agent()
            run("host", "stop", fixture.core, "a")
            assert current()["state"] == "running"
            refused("row a")
            run(*settle)
            assert current()["state"] == "failed"
            # A job with a result closes with the ID of that result.
            run(*claim)
            run(*next_cmd)
            run("mail", "read", worker=True)
            run("mail", "done", "Completed.", worker=True)
            done, = (message["id"] for message in map(read, (fixture.core / ".wg/mail/in").glob("*.json"))
                     if message["type"] == "worker_done")
            exit_agent()
            run("host", "stop", fixture.core, "a")
            refused("row a")
            # This fixture has no pull request checks and no attachments, so the receipt has failures.
            run("done", fixture.core, "a", "--mail", done, code=1)
            service.errors[:] = [error for error in service.errors if "attachment" not in error]
            assert "state" not in current()
            refused("schedule autostart")
            assert "off" in run("autostart", fixture.core, "--uninstall")
            refused("schedule health_automation")
            assert "off" in run("health", fixture.core, "--uninstall")
            result = orca("autostart", "--uninstall")
            assert (result.returncode, result.stdout) == (0, "autostart off\n"), result
            result = orca("next", "--no-publish")
            assert "open work on herdr" not in result.stderr, result

        if part == "session_restart":
            session_restart()
        else:
            run(*settle)
            work.write_text("Use the live agent.\n")
            {scenario.__name__: scenario for scenario in (
                adopted_jobs, finish_during_claim, interrupted_restart_lives, finished_restart,
                replaced_result, prompted_claim, claim_receipt, done_without_mail, result_as_claim,
                split_tab, repeated_claim, first_start, unreadable_result, closed_follow_up,
                changed_restart, downgrade_steps)}[part]()

    assert not service.errors, service.errors


if __name__ == "__main__":
    with TemporaryDirectory() as temp, fixture_service() as (env, _):
        check(Path(temp).resolve(), Path(sys.argv[1]).resolve(), env, sys.argv[2])

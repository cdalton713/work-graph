"""Exercise worker sends and recovery through wg and the recorded herdr wire shapes."""

import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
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


def check(root, binary, settings):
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
                       HERDR_CLI_COMMAND=str(replayer))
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
        assert start[-2:] == ["--no-alt-screen", PROMPT]
        first_job = show_job("Review the changes.")

        run("done", fixture.core, "a", "--failed", "Try another review.")
        work.write_text("Use the live agent.\n")
        (fixture.work / ".wg/mail/nudged_at.json").unlink()
        run(*claim)
        assert calls("agent", "start") == [start]
        next_cmd = ("next", fixture.core, "--no-publish")
        assert "wait worker a EX-1" in run(*next_cmd)
        assert calls("agent", "prompt") == [[NAME, "wg: new mail. Run wg mail read."]]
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
        dispatch = ("dispatch", fixture.core, "a", "--run")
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

        settle = ("done", fixture.core, "a", "--failed", "Try again.")
        run(*settle)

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

    assert not service.errors, service.errors


if __name__ == "__main__":
    with TemporaryDirectory() as temp, fixture_service() as (env, _):
        check(Path(temp).resolve(), Path(sys.argv[1]).resolve(), env)

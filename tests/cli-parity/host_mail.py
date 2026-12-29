"""Exercise file-mail hosts through wg with a loopback Linear fixture."""

from io import BytesIO
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from orca_trace import CONTRACT, Fixture, Service, page, read, write
from services import Handler, fixture_service


class MailService(Service):
    def __init__(self, fixture):
        super().__init__(fixture)
        self.comments = []
        self.reject_comment = False

    def post(self, h):
        raw = h.rfile.read(int(h.headers["Content-Length"]))
        request = json.loads(raw)
        query, variables = request["query"], request["variables"]
        if "comments(first:50,after:" in query:
            return h.reply({"data": {"issue": {"comments": page(self.comments)}}})
        if "commentCreate(" in query and "<!-- wg:msg:" in variables["i"]["body"]:
            if self.reject_comment:
                self.reject_comment = False
                return h.reply({"errors": [{"message": "interrupted before comment"}]})
            self.comments.append({"body": variables["i"]["body"]})
        h.rfile = BytesIO(raw)
        return super().post(h)


def test_mail(tmp, binary, settings):
    contract = Path(__file__).resolve().parents[2] / CONTRACT
    fixture = Fixture(tmp, binary, {"name": "dispatch-fresh"}, settings, contract.read_bytes())
    fixture.env.pop("ORCA_AGENT_SESSION_ID")
    fixture.env.pop("ORCA_CLI_COMMAND")
    fixture.env["WG_TEST_HOST"] = "1"
    agent_log = tmp / "host-agents.jsonl"
    fixture.env["WG_TEST_HOST_LOG"] = str(agent_log)
    fixture.env["WG_TEST_WORKSPACES"] = json.dumps([
        {"id": "core", "path": str(fixture.core), "repoId": "sample", "branch": "wg/sample-core"},
        {"id": "worker", "path": str(fixture.work), "repoId": "sample", "branch": "wg/sample-spike-a"},
    ])
    keymap = fixture.core / ".wg/keymap.json"
    km = read(keymap)
    km["run"]["nodes"] = {}
    write(keymap, km)
    service = MailService(fixture)

    def run(*args, worker=False, code=0, contains=None):
        (tmp / "calls.jsonl").write_text("")
        result = subprocess.run([fixture.launcher, *args], env=fixture.env, text=True,
                                cwd=fixture.work if worker else fixture.core,
                                capture_output=True, timeout=15)
        assert result.returncode == code, (args, result)
        if contains:
            assert contains in result.stdout + result.stderr, (args, result)
        return result.stdout

    def row():
        return read(keymap)["run"]["hosted"]["testhost"]["nodes"]["a"]

    def mail_file(directory, kind, message_id):
        return directory / f".wg/mail/{kind}/{message_id}.json"

    def messages(kind):
        records = [read(path) for path in (fixture.core / ".wg/mail/in").glob("*.json")]
        return [msg for msg in records if msg["type"] == kind]

    def events():
        return [json.loads(line) for line in agent_log.read_text().splitlines()]

    def check_spec(job):
        text = (fixture.work / f".wg/specs/{job}.md").read_text()
        assert text.startswith("work-graph worker protocol")
        assert "orca orchestration" not in text and "--outcome" not in text

    def interrupt_completion_record(message):
        assert row()["mail_settled"] == message["body"]["job"]
        path = fixture.core / ".wg/mail/handled.json"
        state = read(path)
        assert state[message["id"]] == {"effect": "done", "state": "done"}
        state[message["id"]]["state"] = "acting"
        write(path, state)

    with patch.object(Handler, "do_POST", lambda h: service.post(h)):
        ignored = fixture.work / ".gitignore"
        ignored.write_text("!/.wg/\n")
        fixture.git("add", ".gitignore")
        fixture.git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                    "commit", "-qm", "exercise a tracked ignore override")
        run("dispatch", fixture.core, "a", "--run", code=2, contains="overrides info/exclude")
        assert not (fixture.work / ".wg").exists()
        ignored.write_text("# no override\n")
        fixture.git("add", ".gitignore")
        fixture.git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                    "commit", "-qm", "drop the ignore override")
        # The test host has no ready signal. Its saved receipt captures the
        # first prompt, and its start refuses if the job is absent.
        service.reject_comment = True
        run("dispatch", fixture.core, "a", "--run", code=2, contains="interrupted before comment")
        saved = row()
        dispatch = saved["dispatch"]
        assert saved["step"] == "receipt"
        assert saved["binding"]["first_prompt"] == "wg: new job (work-graph worker protocol). Run wg mail read."
        assert not fixture.git("status", "--porcelain")
        workers = run("host", "workers", fixture.core)
        key, host, binding = workers.strip().split(maxsplit=2)
        assert (key, host, json.loads(binding)["agent_name"]) == ("a", "testhost", dispatch)
        check_spec(dispatch)
        run("dispatch", fixture.core, "a", "--run", contains="started a dispatch=")
        assert events() == [["start", dispatch]]
        assert row()["dispatch"] == dispatch
        run("mail", "read", worker=True, contains=f".wg/specs/{dispatch}.md")
        accepted = messages("accepted")
        assert len(accepted) == 1 and accepted[0]["body"]["job"] == dispatch
        run("dispatch", fixture.core, "a", "--run")
        assert events() == [["start", dispatch]]
        run("mail", "ask", "Can I proceed?", worker=True)
        question, = messages("question")
        question_id = question["id"]
        corrupt = mail_file(fixture.core, "in", "bad000000000")
        corrupt.write_text("{")
        output = run("next", fixture.core, "--no-publish", contains=str(corrupt))
        corrupt.unlink()
        assert f"--mail {question_id}" in output
        assert mail_file(fixture.core, "out", f"r-{question_id}").exists()
        response = tmp / "answer"
        response.write_text("Proceed.")
        run("mail", "reply", fixture.core, question_id, "--body-file", response)
        run("mail", "reply", fixture.core, question_id, "--body-file", response,
            code=2, contains="question already has a reply")
        run("mail", "read", worker=True)
        run("mail", "read", worker=True, contains="Proceed.")

        run("done", fixture.core, "a", "--mail", question_id,
            code=2, contains="cannot record Done")
        run("mail", "escalate", "Need a decision.", worker=True)
        escalation = next(read(path) for path in (fixture.core / ".wg/mail/in").glob("*.json")
                          if read(path)["type"] == "escalation")
        escalation_id = escalation["id"]
        run("move", fixture.core, "merge", "Ready", "--mail", escalation_id,
            code=2, contains="belongs to a")
        move = ("move", fixture.core, "a", "In Review", "--note", "A decision was recorded.",
                "--mail", escalation_id)
        service.reject_comment = True
        run(*move, code=2, contains="interrupted before comment")
        assert service.status["name"] == "In Review"
        assert read(fixture.core / ".wg/mail/handled.json")[escalation_id]["state"] == "acting"
        run(*move)
        assert sum(escalation_id in comment["body"] for comment in service.comments) == 1
        handled = fixture.core / ".wg/mail/handled.json"
        state = read(handled)
        state[escalation_id]["state"] = "acting"
        write(handled, state)
        run(*move)
        assert sum(escalation_id in comment["body"] for comment in service.comments) == 1

        run("mail", "done", "Spike complete.", worker=True)
        run("mail", "done", "Repeat.", worker=True, contains="Duplicate worker_done")
        finish, = messages("worker_done")
        run("next", fixture.core, "--no-publish", contains=f"worker_done a EX-1 --mail {finish['id']}")
        run("done", fixture.core, "a", "--mail", finish["id"])
        interrupt_completion_record(finish)
        run("done", fixture.core, "a", "--mail", finish["id"])
        assert read(handled)[finish["id"]]["state"] == "done"
        interrupt_completion_record(finish)
        output = run("next", fixture.core, "--no-publish", "--all")
        assert finish["id"] not in output
        assert read(handled)[finish["id"]]["state"] == "done"
        assert service.status["name"] == "Done"

        # Keep the checkout to simulate a late completion from a job whose
        # worker has already received a follow-up.
        km = read(keymap)
        current = km["run"]["hosted"]["testhost"]["nodes"]["a"]
        work_id = "f123456789ab"
        current.update(job="review", state="starting", step="claim", pr="1",
                       mail_pending=work_id, mail_claim=finish["id"])
        write(keymap, km)
        plan_path = fixture.core / ".wg/plan.json"
        plan = read(plan_path)
        plan["nodes"][0]["kind"] = "task"
        write(plan_path, plan)
        state = read(handled)
        del state[finish["id"]]
        state[finish["id"]] = {"effect":"claim", "state":"acting"}
        write(handled, state)
        queued = dict(question, id=work_id, type="follow_up", to=dispatch, **{"from":"coordinator"},
                      body={"protocol":1,"job":work_id,"dispatch":dispatch,
                            "spec":str(fixture.work / f".wg/specs/{work_id}.md")})
        write(mail_file(fixture.core, "out", work_id), queued)
        claim = ("claim", fixture.core, "a", "review", "--send", "--work-file", response,
                 "--mail", finish["id"])
        run(*claim)
        run(*claim)
        assert row()["mail_job"] == work_id
        assert [path.stem for path in (fixture.core / ".wg/mail/out").glob("*.json")
                if read(path)["type"] == "follow_up"] == [work_id]
        state = read(handled)
        del state[finish["id"]]
        write(handled, state)
        run("done", fixture.core, "a", "--mail", finish["id"],
            code=2, contains="from an earlier job")
        assert row()["state"] == "running"
        assert read(handled)[finish["id"]]["state"] == "stale"
        run("next", fixture.core, "--no-publish")
        run("mail", "read", worker=True, contains=f".wg/specs/{row()['mail_job']}.md")
        assert read(fixture.work / ".wg/worker.json")["job"] == row()["mail_job"]
        check_spec(row()["mail_job"])

        run("done", fixture.core, "a", "--failed", "Stopped during review")
        assert row()["mail_settled"] == work_id
        status_before_late_result = service.status
        run("mail", "done", "Late result.", worker=True)
        late, = [message for message in messages("worker_done") if message["body"]["job"] == work_id]
        output = run("next", fixture.core, "--no-publish", "--all", contains="job already settled")
        assert f"do worker_done a EX-1 --mail {late['id']}" not in output
        run("done", fixture.core, "a", "--mail", late["id"], code=2, contains="job already settled")
        assert row()["state"] == "failed" and service.status == status_before_late_result

        run("mail", "send", fixture.core, "a", "--subject", "Try again", "--body-file", response,
            contains="Queued follow-up")
        follow_up = row()["mail_job"]
        assert follow_up != work_id and not service.labels
        run("next", fixture.core, "--no-publish")
        run("mail", "read", worker=True, contains=f".wg/specs/{follow_up}.md")
        assert "Try again" in (fixture.work / f".wg/specs/{follow_up}.md").read_text()
        run("host", "stop", fixture.core, "a")
        assert events() == [["start", dispatch], ["stop", dispatch]]

        run("done", fixture.core, "a", "--failed", "Worker stopped")
        run("claim", fixture.core, "a", "review", "--send", "--agent", "claude", "--work-file", response)
        task_job = row()["mail_job"]
        assert task_job != follow_up
        check_spec(task_job)
        run("mail", "read", worker=True)
        run("mail", "done", "Review failed.", worker=True)
        failure, = [message for message in messages("worker_done") if message["body"]["job"] == task_job]
        failed_done = ("done", fixture.core, "a", "--failed", "Review failed.", "--mail", failure["id"])
        run(*failed_done)
        interrupt_completion_record(failure)
        run(*failed_done)
        assert row()["state"] == "failed"
        assert read(handled)[failure["id"]]["state"] == "done"

        # A claim never takes the result of the current job: it stays free for wg done.
        run("claim", fixture.core, "a", "review", "--send", "--agent", "claude", "--work-file", response)
        run("next", fixture.core, "--no-publish")
        run("mail", "read", worker=True)
        run("mail", "done", "Review complete.", worker=True)
        live_job = row()["mail_job"]
        result, = [message for message in messages("worker_done") if message["body"]["job"] == live_job]
        refused = ("claim", fixture.core, "a", "dispatch", "--send", "--work-file", response,
                   "--mail", result["id"])
        # A binding from an earlier attempt stays.
        state = read(handled)
        state[result["id"]] = {"effect": "claim", "state": "acting"}
        write(handled, state)
        run(*refused, code=1, contains="a job is live")
        assert read(handled)[result["id"]] == {"effect": "claim", "state": "acting"}
        state = read(handled)
        del state[result["id"]]
        write(handled, state)
        run(*refused, code=2, contains="is the result of the current job")
        assert result["id"] not in read(handled)
        run("done", fixture.core, "a", "--failed", "Review incomplete.", "--mail", result["id"])
        assert read(handled)[result["id"]] == {"effect": "done", "state": "done"}
        assert sum(f"<!-- wg:msg:{failure['id']} -->" in c["body"] for c in service.comments) == 1

    assert not service.errors, service.errors


if __name__ == "__main__":
    with TemporaryDirectory() as folder, fixture_service() as (env, _):
        test_mail(Path(folder).resolve(), Path(sys.argv[1]).resolve(), env)

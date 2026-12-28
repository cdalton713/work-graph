"""Run a herdr worker on another machine: a second home and clone behind a stand-in for ssh."""

import fcntl
from io import BytesIO
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from unittest.mock import patch

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from host_mail import MailService
from orca_trace import CONTRACT, Fixture, page, read, stage_binary, write
from services import Handler, fixture_service

GIT = "/usr/bin/git"
LABEL, ALIAS = "box-b", "boxb"
PR_URL = "https://example.invalid/pr/7"
ORIGIN = "git@example.invalid:owner/app.git"
BRANCH = "wg/sample-local-00-a"


def herdr(root, *argv):
    """Answer with the shapes of herdr 0.9.5. The machine and the local session have separate agents."""
    path = root / "herdr.json"
    state = read(path)
    if argv[:2] == ("--machine", LABEL):
        place = "remote"
    else:
        assert argv[:2] == ("--session", "wg-fixture"), argv
        place = "local"
    noun, verb, *args = argv[2:]
    side = state[place]
    with (root / "herdr-calls.jsonl").open("a") as log:
        print(json.dumps([place, noun, verb, *args]), file=log)
    if place == "remote" and state.get("down"):
        captures = read(HERE.parent / "fakes/herdr/0.9.5/captures.json")["captures"]
        print(captures["machine-unreachable"]["output"], file=sys.stderr)
        return 1

    def option(name):
        return args[args.index(name) + 1]

    def result(**fields):
        write(path, state)
        print(json.dumps({"result": fields}))
        return 0

    op = noun, verb
    if op == ("session", "list"):
        print(json.dumps({"sessions": [{"name": "wg-fixture", "running": True}]}))
        return 0
    if op == ("machine", "list"):
        print(json.dumps([{"id": "m1", "label": LABEL, "target": "boxb.example.invalid",
                           "session": "main", "enabled": True, "selected": False}]))
        return 0
    if op == ("worktree", "list"):
        return result(source={"repo_key": "/remote/app/.git"}, worktrees=[
            {"path": space["cwd"], "branch": BRANCH, "open_workspace_id": key,
             "is_linked_worktree": True} for key, space in side["workspaces"].items()])
    if op == ("workspace", "create"):
        key = f"w{len(side['workspaces']) + 1}"
        side["workspaces"][key] = {"cwd": option("--cwd")}
        return result(workspace={"workspace_id": key})
    if place == "remote" and noun == "agent" and verb in ("list", "get") and state.pop("finish_in_lookup", None):
        # The worker completes its job and exits just before herdr answers.
        side["agents"] = []
        env = read(root / "remote-env.json")
        subprocess.run(["wg", "mail", "done", "Completed."], env=env, cwd=root / "remote-home/code/sample-local-00-a",
                       check=True, stdout=subprocess.DEVNULL)
    if op == ("agent", "list"):
        return result(agents=side["agents"])
    if op == ("agent", "get"):
        for agent in side["agents"]:
            if agent["name"] == args[0]:
                return result(agent=agent)
        print(json.dumps({"error": {"code": "agent_not_found", "message": "Agent not found"}}), file=sys.stderr)
        return 1
    if op == ("tab", "list"):
        return result(tabs=side["tabs"])
    if op == ("pane", "list"):
        return result(panes=[{"tab_id": tab["tab_id"], "pane_id": tab["pane"]} for tab in side["tabs"]])
    if op == ("tab", "create"):
        number = len(side["tabs"]) + 2
        workspace = option("--workspace")
        tab = {"tab_id": f"{workspace}:t{number}", "label": option("--label"), "number": number,
               "pane_count": 1, "pane": f"{workspace}:p{number}", "cwd": option("--cwd")}
        side["tabs"].append(tab)
        return result(tab=tab, root_pane={"pane_id": tab["pane"], "tab_id": tab["tab_id"]})
    if op == ("pane", "process-info"):
        tab, = (tab for tab in side["tabs"] if tab["pane"] == args[1])
        return result(process_info={"shell_pid": 1, "foreground_process_group_id": 1,
                                    "foreground_processes": [{"pid": 1, "cwd": tab["cwd"]}]})
    if op == ("agent", "start"):
        tab, = (tab for tab in side["tabs"] if tab["pane"] == option("--pane"))
        agent = {"name": args[0], "agent": option("--kind"), "agent_status": "idle", "interactive_ready": True,
                 "cwd": tab["cwd"], "pane_id": tab["pane"], "tab_id": tab["tab_id"],
                 "terminal_id": "term1", "workspace_id": tab["tab_id"].split(":")[0]}
        side["agents"].append(agent)
        return result(agent=agent)
    if op == ("agent", "prompt"):
        return result()
    raise AssertionError(argv)


def ssh(root, *argv):
    """Run the command as the other machine. `ssh.json` can break the connection."""
    alias, command = argv[argv.index("--") + 1:]
    options = argv[:argv.index("--")]
    assert "BatchMode=yes" in options and "ConnectTimeout=10" in options, options
    assert alias in (ALIAS, "boxb.example.invalid"), alias
    mode = read(root / "ssh.json")
    with (root / "ssh.log").open("a") as log:
        print(command, file=log)
    # wg must hold no mail lock of the coordinator during an SSH command.
    lock = root / "sample-core/.wg/mail.lock"
    if lock.exists():
        with lock.open() as file:
            fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
    if mode.get("down"):
        print("ssh: connect to host boxb port 22: Operation timed out", file=sys.stderr)
        return 255
    if command == "hostname":
        print("box-b" if alias == ALIAS else mode.get("herdr_host", "box-b"))
        return 0
    if command == "wg mail version" and "protocol" in mode:
        print(mode["protocol"])
        return 0
    result = subprocess.run(["/bin/sh", "-c", command], env=read(root / "remote-env.json"),
                            cwd=root / "remote-home", input=sys.stdin.read(), capture_output=True, text=True)
    lost = mode.get("lose") and command.startswith(mode["lose"])
    if lost:
        write(root / "ssh.json", {})
        cut = mode.get("keep_lines")
        if cut is None:
            print("ssh: connection reset", file=sys.stderr)
            return 255
        print("".join(result.stdout.splitlines(True)[:cut]), end="")
        return 0
    print(result.stdout, end="")
    print(result.stderr, end="", file=sys.stderr)
    return result.returncode


def st(root, *argv):
    """Record the stax parent as `st branch track` does."""
    assert argv[:3] == ("branch", "track", "--parent"), argv
    branch = subprocess.check_output([GIT, "branch", "--show-current"], text=True).strip()
    blob = subprocess.check_output([GIT, "hash-object", "-w", "--stdin"], text=True,
                                   input=json.dumps({"parentBranchName": argv[3]})).strip()
    subprocess.run([GIT, "update-ref", f"refs/branch-metadata/{branch}", blob], check=True)
    return 0


def gh(root, *argv):
    """Serve PR #7 at the pushed head of the branch."""
    if argv[0] == "api" or argv[:2] == ("auth", "status"):
        print("" if "--jq" in argv else "fixture")
        return 0
    if argv[:2] == ("repo", "view"):
        return 1
    if argv[:2] == ("pr", "checks"):
        print(json.dumps([{"name": "test", "bucket": "pass"}]))
        return 0
    head = subprocess.check_output([GIT, "rev-parse", BRANCH], cwd=root / "origin.git", text=True).strip()
    commits = subprocess.check_output([GIT, "rev-list", f"main..{BRANCH}"], cwd=root / "origin.git", text=True)
    info = {"number": 7, "state": "OPEN", "baseRefName": "main", "headRefName": BRANCH, "headRefOid": head,
            "isDraft": False, "url": PR_URL, "commits": commits.split()}
    print(json.dumps([info] if argv[:2] == ("pr", "list") else info))
    return 0


class Linear(MailService):
    def post(self, h):
        raw = h.rfile.read(int(h.headers["Content-Length"]))
        h.rfile = BytesIO(raw)
        if "attachments(first:50" in json.loads(raw)["query"]:
            return h.reply({"data": {"issue": {"attachments": page([{"url": PR_URL}])}}})
        return super().post(h)


class Machines:
    def __init__(self, root, binary, settings):
        self.root = root
        self.fixture = fixture = Fixture(root, binary, {"name": "dispatch-fresh"}, settings,
                                         (HERE.parents[1] / CONTRACT).read_bytes())
        self.service = Linear(fixture)
        for name in ("ORCA_AGENT_SESSION_ID", "ORCA_CLI_COMMAND"):
            fixture.env.pop(name)
        gitconfig = root / "gitconfig"
        gitconfig.write_text(f'[url "{root}/origin.git"]\n\tinsteadOf = {ORIGIN}\n'
                             "[user]\n\tname = Fixture\n\temail = fixture@example.invalid\n")
        fixture.env.update(HERDR_ENV="1", HERDR_SESSION="wg-fixture", GIT_CONFIG_GLOBAL=str(gitconfig))
        for tool in ("gh", "herdr", "ssh"):
            self.tool(fixture.tools, tool)

        # The origin, and the clone of the other machine at a path of its own.
        self.git(root, "init", "-q", "--bare", "-b", "main", root / "origin.git")
        fixture.git("remote", "add", "origin", ORIGIN)
        fixture.git("push", "-q", "origin", "main")
        fixture.git("fetch", "-q", "origin")
        self.home, tools = root / "remote-home", root / "remote-bin"
        self.repo = self.home / "code/app"
        self.path = self.home / "code/sample-local-00-a"
        self.repo.parent.mkdir(parents=True)
        tools.mkdir()
        self.git(root, "clone", "-q", ORIGIN, self.repo)
        (self.repo / "orca.yaml").write_text('scripts:\n  setup: echo ran >> "$HOME/setup-runs"\n')
        self.git(self.repo, "add", "orca.yaml")
        self.git(self.repo, "commit", "-qm", "add a setup script")
        self.git(self.repo, "push", "-q", "origin", "main")
        fixture.git("fetch", "-q", "origin")
        install = root / "remote-install"
        for resource in ("skills/work-graph/SKILL.md", "orca-plugin/orca-plugin.json"):
            path = install / resource
            path.parent.mkdir(parents=True)
            path.touch()
        stage_binary(binary, install / "wg")
        (tools / "wg").symlink_to(install / "wg")
        self.tool(tools, "st")
        config = self.home / "config.json"
        self.remote_env = {
            key: value for key, value in fixture.env.items()
            if key not in ("HERDR_ENV", "HERDR_SESSION")
        } | {"HOME": str(self.home), "PATH": f"{tools}:/usr/bin:/bin", "WG_CONFIG": str(config)}
        write(root / "remote-env.json", self.remote_env)
        write(config, {"human": "Human", "github_user": "fixture",
                       "worker_settings": {"codex": {"features": {"worker": False}}},
                       "workspaces": [{"id": "default", "team": "EX"}]})
        write(root / "ssh.json", {})
        write(root / "herdr.json", {place: {"agents": [], "tabs": [], "workspaces": {}}
                                    for place in ("local", "remote")})

        # A task in place of the spike of the fixture, placed by the plan.
        plan = fixture.plan
        plan["effort"]["agents"] = {"worker": {"machine": LABEL}}
        plan["effort"]["test"] = ["/bin/test", "-f", "done.txt"]
        plan["nodes"][0].update(kind="task", lane="local", owns=["done.txt"])
        write(fixture.core / ".wg/plan.json", plan)
        self.keymap = fixture.core / ".wg/keymap.json"
        km = read(self.keymap)
        km["run"]["nodes"] = {}
        write(self.keymap, km)
        self.config = Path(fixture.env["WG_CONFIG"])
        write(self.config, dict(read(self.config), branch_prefix="wg/",
                                herdr_machines={LABEL: {"ssh": ALIAS, "repo": str(self.repo)}}))

    def tool(self, folder, name):
        path = folder / name
        path.unlink(missing_ok=True)
        path.write_text(f"#!{sys.executable} -B\nimport sys\nfrom pathlib import Path\n"
                        f"sys.path.insert(0, {str(HERE)!r})\nimport herdr_remote\n"
                        f"raise SystemExit(herdr_remote.{name}(Path({str(self.root)!r}), *sys.argv[1:]))\n")
        path.chmod(0o755)

    def git(self, cwd, *args):
        return subprocess.check_output([GIT, *args], cwd=cwd, text=True, env=self.fixture.env).strip()

    def wg(self, *args, code=0, contains=None):
        result = subprocess.run([self.fixture.launcher, *args], env=self.fixture.env, text=True,
                                cwd=self.fixture.core, capture_output=True, timeout=60)
        output = result.stdout + result.stderr
        assert result.returncode == code, (args, result.returncode, output)
        assert contains is None or contains in output, (args, contains, output)
        return output

    def worker(self, *args, code=0, contains=None):
        """A command of the worker, in its worktree on the other machine."""
        result = subprocess.run(["wg", *args], env=self.remote_env, text=True, cwd=self.path,
                                capture_output=True, timeout=30)
        output = result.stdout + result.stderr
        assert result.returncode == code, (args, result.returncode, output)
        assert contains is None or contains in output, (args, contains, output)
        return output

    def pass_(self, contains=None):
        return self.wg("agents", "--once", contains=contains)

    def row(self):
        return read(self.keymap)["run"].get("hosted", {}).get("herdr", {}).get("nodes", {}).get("a")

    def ssh_calls(self, clear=True):
        log = self.root / "ssh.log"
        calls = log.read_text().splitlines() if log.exists() else []
        if clear:
            log.unlink(missing_ok=True)
        return calls

    def herdr_calls(self, *start):
        calls = [json.loads(line) for line in (self.root / "herdr-calls.jsonl").read_text().splitlines()]
        return [call for call in calls if tuple(call[:len(start)]) == start]

    def link(self, **mode):
        """Set the state of the connection, for ssh and for herdr."""
        write(self.root / "ssh.json", mode)
        state = read(self.root / "herdr.json")
        state["down"] = mode.get("down", False)
        write(self.root / "herdr.json", state)

    def messages(self, folder, kind):
        found = [read(path) for path in (self.fixture.core / ".wg/mail" / folder).glob("*.json")]
        return [message for message in found if message.get("type") == kind]

    def exit_agent(self):
        state = read(self.root / "herdr.json")
        state["remote"]["agents"] = []
        write(self.root / "herdr.json", state)


def check_refusals(box):
    """Nothing is written before the machine is admitted."""
    before = box.keymap.read_bytes()
    orca = subprocess.run([box.fixture.launcher, "dispatch", box.fixture.core, "a", "--run"],
                          env={key: value for key, value in box.fixture.env.items() if not key.startswith("HERDR")}
                          | {"ORCA_AGENT_SESSION_ID": "session"},
                          cwd=box.fixture.core, capture_output=True, text=True, timeout=60)
    assert orca.returncode == 2 and "only a herdr effort" in orca.stderr, orca
    dispatch = ("dispatch", box.fixture.core, "a", "--run")
    box.wg(*dispatch, "--machine", "other", code=2, contains="other")
    box.link(down=True)
    box.wg(*dispatch, code=2, contains="wg mail version")
    box.link(protocol="9")
    box.wg(*dispatch, code=2, contains="install the same wg on both")
    box.link()
    assert box.keymap.read_bytes() == before
    config = read(box.config)
    for bad, reason in (
            ({"herdr_machines": {LABEL: {"ssh": ALIAS, "repo": "code/app"}}}, "repo"),
            ({"herdr_machines": {LABEL: {"ssh": "-oProxyCommand=x", "repo": "/code/app"}}}, "ssh"),
            ({"agents": {"worker": {"machine": LABEL}}}, "machine")):
        write(box.config, dict(config, **bad))
        box.wg(*dispatch, code=2, contains=reason)
    write(box.config, config)
    assert box.keymap.read_bytes() == before
    box.ssh_calls()


def check_start(box):
    dispatch = ("dispatch", box.fixture.core, "a", "--run")
    # The base must be on the origin.
    tip = box.git(box.root / "origin.git", "rev-parse", "main")
    box.git(box.root / "origin.git", "update-ref", "-d", "refs/heads/main")
    box.git(box.repo, "update-ref", "-d", "refs/remotes/origin/main")
    box.wg(*dispatch, code=2, contains="origin/main is missing: push main")
    assert not box.path.exists()
    box.git(box.root / "origin.git", "update-ref", "refs/heads/main", tip)

    # The connection breaks after the machine prepared the worktree.
    box.link(lose="wg host prepare-worker")
    box.wg(*dispatch, code=2, contains="not confirmed")
    assert box.path.is_dir() and box.row()["step"] == "prepare", box.row()
    assert not box.herdr_calls("remote", "agent", "start")
    dispatched = box.row()["dispatch"]
    box.wg(*dispatch, contains="started a")
    row = box.row()
    assert (row["dispatch"], row["state"], row["machine"]) == (dispatched, "running", LABEL)
    assert row["path"] == str(box.path.resolve()) and "worktree" not in row
    assert (row["binding"]["herdr_machine"], row["binding"]["herdr_session"]) == (LABEL, "main")
    start, = box.herdr_calls("remote", "agent", "start")
    assert f'projects={{{json.dumps(row["path"])}={{trust_level="trusted"}}}}' in start
    assert start[-1].startswith("wg: new job")
    assert not box.herdr_calls("local", "agent", "start") and not box.herdr_calls("local", "workspace", "create")
    assert box.git(box.path, "branch", "--show-current") == BRANCH
    assert not box.git(box.path, "status", "--porcelain")
    assert not (box.fixture.root / "sample-local-00-a").exists()
    assert (box.home / "setup-runs").read_text() == "ran\n", "the retry repeated the setup"
    # The settings are those of the other machine.
    assert "worker = false" in (box.path / ".codex/config.toml").read_text()

    # The spec and the plan commands name paths of the other machine.
    box.worker("mail", "read", contains=f".wg/specs/{dispatched}.md")
    spec = (box.path / f".wg/specs/{dispatched}.md").read_text()
    copy = box.path.resolve() / ".wg/plan"
    assert str(copy) in spec and str(box.fixture.core) not in spec and "wg move" not in spec
    assert (copy / ".wg/specs/a.md").is_file()
    box.ssh_calls()


def check_mail(box):
    core = box.fixture.core
    box.pass_()
    assert [call.split()[2] for call in box.ssh_calls()] == ["export", "ack"]
    accepted, = box.messages("in", "accepted")
    state = read(box.root / "herdr.json")
    state["local"]["agents"] = [{
        "name": "wgc-0123456789", "agent": "claude", "agent_status": "idle", "interactive_ready": True,
        "cwd": str(core), "pane_id": "w1:p1", "tab_id": "w1:t1", "terminal_id": "term0", "workspace_id": "w1"}]
    write(box.root / "herdr.json", state)
    assert accepted["dispatch"] == box.row()["dispatch"]

    # The connection breaks while the worker asks. The question waits on its machine.
    box.link(down=True)
    box.worker("mail", "ask", "Can I proceed?")
    box.pass_(contains=f"herdr machine {LABEL}: wg mail export")
    assert not box.messages("in", "question") and not box.herdr_calls("local", "agent", "prompt")
    box.ssh_calls()
    calls = len(box.herdr_calls("remote"))
    steps = box.wg("next", core, "--no-publish")
    assert f"machine {LABEL}: wg mail export failed" in steps and "last contact" in steps, steps
    assert f"wg dispatch {core} a --run" not in steps
    assert not box.ssh_calls() and len(box.herdr_calls("remote")) == calls, "wg next contacted the machine"
    # Without an answer from the machine, wg starts no second worker.
    box.wg("dispatch", core, "a", "--run", code=2, contains="wg mail export")
    assert len(box.herdr_calls("remote", "agent", "start")) == 1

    # A reply that stops early is an error, and what arrived stays unacknowledged or repeats.
    box.link(lose="wg mail export", keep_lines=0)
    box.pass_(contains="the reply is incomplete")
    assert not box.messages("in", "question")
    # The ack reply is lost, so the next export repeats nothing new and no message doubles.
    box.link(lose="wg mail ack")
    box.pass_(contains="wg mail ack")
    box.link(lose="wg mail export", keep_lines=1)
    box.pass_()
    box.pass_()
    question, = box.messages("in", "question")
    assert box.herdr_calls("local", "agent", "prompt"), "the question did not wake the coordinator"
    assert question["body"]["text"] == "Can I proceed?"
    box.wg("next", core, "--no-publish", contains=f"--mail {question['id']}")

    # The answer: the machine saves it, and its confirmation is lost.
    answer = box.root / "answer"
    answer.write_text("Proceed.")
    box.wg("mail", "reply", core, question["id"], "--body-file", answer)
    box.link(lose="wg mail import")
    box.pass_(contains="not confirmed")
    assert box.messages("out", "reply")
    box.pass_()
    assert not box.messages("out", "reply")
    output = box.worker("mail", "read", contains="Proceed.")
    assert output.count("Proceed.") == 1
    assert "Proceed." not in box.worker("mail", "read")
    box.pass_()


def check_restart(box):
    core = box.fixture.core
    box.exit_agent()
    box.pass_()
    steps = box.wg("next", core, "--no-publish")
    assert f"wg dispatch {core} a --run" in steps, steps
    first = box.row()["mail_job"]
    box.wg("dispatch", core, "a", "--run")
    row = box.row()
    assert row["state"] == "running" and row["mail_job"] != first
    assert len(box.herdr_calls("remote", "agent", "start")) == 2
    box.worker("mail", "read", contains=f".wg/specs/{row['mail_job']}.md")
    box.pass_()
    assert f"wg dispatch {core} a --run" not in box.wg("next", core, "--no-publish")


def finish(box):
    (box.path / "done.txt").write_text("done\n")
    box.git(box.path, "add", "done.txt")
    box.git(box.path, "commit", "-qm", "add a file")
    box.git(box.path, "push", "-q", "origin", BRANCH)
    head = box.git(box.path, "rev-parse", "HEAD")
    plan = box.path / ".wg/plan"
    box.worker("evidence", plan, "a")
    box.worker("mail", "done", "PR #7 is open.")
    box.pass_()
    return head


def check_done(box):
    core = box.fixture.core
    head = finish(box)
    done, = box.messages("in", "worker_done")
    box.wg("next", core, "--no-publish", contains=f"wg done {core} a --mail {done['id']}")
    box.wg("done", core, "a", "--mail", done["id"])
    row = box.row()
    assert row["receipt"] == {"head": head, "clean": True}, row
    output = box.wg("verify", core, "a")
    assert "ok head" in output and f" on {LABEL}" in output and "ok tests" in output, output

    # A push after the receipt fails: the receipt no longer describes the PR.
    (box.path / "done.txt").write_text("more\n")
    box.git(box.path, "commit", "-qam", "change the file")
    box.git(box.path, "push", "-q", "origin", BRANCH)
    box.wg("verify", core, "a", code=1, contains="is not at")
    box.ssh_calls()


def check_follow_up(box):
    core = box.fixture.core
    work = box.root / "review-work"
    work.write_text("Fix the review comment.\n")
    box.wg("claim", core, "a", "review", "--send", "--work-file", work)
    job = box.row()["mail_job"]
    # The machine saves the job, the confirmation is lost, and the worker still reads it once.
    box.link(lose="wg mail import")
    box.pass_(contains="not confirmed")
    box.pass_()
    box.worker("mail", "read", contains=f".wg/specs/{job}.md")
    assert "Fix the review comment." in (box.path / f".wg/specs/{job}.md").read_text()
    assert job not in box.worker("mail", "read")


def check_interrupted(box):
    """An interrupted claim or restart never loses a result that waits on the other machine."""
    core = box.fixture.core
    dispatch = ("dispatch", core, "a", "--run")
    work = box.root / "review-work"

    def interrupt(**fields):
        km = read(box.keymap)
        km["run"]["hosted"]["herdr"]["nodes"]["a"].update(state="starting", **fields)
        write(box.keymap, km)

    def result_of(job):
        message, = (item for item in box.messages("in", "worker_done") if item["body"]["job"] == job)
        return message["id"]

    def starts():
        return len(box.herdr_calls("remote", "agent", "start"))

    def adopted(job, before):
        row = box.row()
        assert starts() == before, "a finished job started again"
        assert (row["mail_job"], row["state"], row["step"]) == (job, "running", "receipt-done"), row
        return ("done", core, "a", "--failed", "Try again.", "--mail", result_of(job))

    # A restart stops after its agent starts. Both jobs are finished, their results wait on the
    # other machine, and the new agent is blocked. Only the result of the new job counts.
    old = box.row()
    box.exit_agent()
    box.wg(*dispatch)
    new = box.row()
    assert new["mail_job"] != old["mail_job"]
    interrupt(step="restart-agent", mail_job=old["mail_job"], binding=old["binding"], restart_spec=str(work))
    box.worker("mail", "done", "Old result.")
    box.worker("mail", "read", contains=new["mail_job"])
    box.worker("mail", "done", "New result.")
    box.pass_()
    steps = box.wg("next", core, "--no-publish", "--all")
    pending, = (line for line in steps.splitlines() if f"--mail {result_of(new['mail_job'])}" in line)
    assert f"wg dispatch {core} a --run" in pending, steps
    assert f"wg done {core} a --mail" not in steps, steps
    box.wg("done", core, "a", "--mail", result_of(old["mail_job"]), code=2, contains="from an earlier job")
    state = read(box.root / "herdr.json")
    state["remote"]["agents"][0]["agent_status"] = "blocked"
    write(box.root / "herdr.json", state)
    before = starts()
    box.wg(*dispatch)
    settle = adopted(new["mail_job"], before)
    assert box.row()["binding"] == new["binding"]
    box.wg(*settle)

    # A claim stops before its job is current. The worker finishes before the resume, or while
    # the resume looks for the agent. The next exchange brings the result.
    for during in (False, True):
        state = read(box.root / "herdr.json")
        state["remote"]["agents"][0]["agent_status"] = "idle"
        write(box.root / "herdr.json", state)
        old_job = box.row()["mail_job"]
        claim = ("claim", core, "a", "review", "--send", "--work-file", work)
        box.wg(*claim)
        job = box.row()["mail_job"]
        interrupt(step="claim", mail_job=old_job)
        box.pass_()
        box.worker("mail", "read", contains=job)
        agents = read(box.root / "herdr.json")["remote"]["agents"]
        if during:
            write(box.root / "herdr.json", dict(read(box.root / "herdr.json"), finish_in_lookup=True))
        else:
            box.worker("mail", "done", "Complete.")
            box.exit_agent()
        before = starts()
        box.wg(*(dispatch if during else claim))
        box.wg(*adopted(job, before))
        state = read(box.root / "herdr.json")
        state["remote"]["agents"] = agents
        write(box.root / "herdr.json", state)

    # The first start of a worker stops before it is recorded, and the worker finishes.
    box.wg(*claim)
    name = box.row()["dispatch"]
    worker = box.path / ".wg/worker.json"
    write(worker, dict(read(worker), job=name))
    for folder in (box.path / ".wg/mail/sent", core / ".wg/mail/in"):
        for path in folder.glob("*.json"):
            if read(path)["type"] == "worker_done":
                path.unlink()
    (core / ".wg/mail/handled.json").unlink()
    interrupt(step="agent", mail_start=name, mail_job=name, mail_pending=None, mail_settled=None)
    box.worker("mail", "done", "Complete.")
    box.exit_agent()
    before = starts()
    box.wg("done", core, "a", "--dispatch", name, code=2, contains="is not recorded")
    box.wg(*dispatch)
    box.wg(*adopted(name, before))


def check_cleanup(box):
    """wg removes no worktree on another machine. It says where the worktree is."""
    core = box.fixture.core
    box.service.status = {"name": "Done", "type": "completed"}
    warning = f"worktree {box.row()['path']} is on {LABEL}"
    box.wg("cleanup", core, code=1, contains=warning)
    assert box.path.is_dir() and "worktree_removed" not in box.row()
    box.wg("run", "set", core, "a", "worktree_removed=yes")
    assert warning not in box.wg("cleanup", core)


def check_doctor(box):
    line = f"herdr machine {LABEL}: "
    box_line = lambda output: next(text for text in output.splitlines() if line in text)

    def doctor():
        result = subprocess.run([box.fixture.launcher, "doctor"], env=box.fixture.env, text=True,
                                cwd=box.fixture.core, capture_output=True, timeout=60)
        return box_line(result.stdout + result.stderr)

    assert doctor().startswith("ok")
    box.link(protocol="9")
    assert doctor().startswith("FAIL")
    box.link(down=True)
    assert doctor().startswith("warn")
    box.link(herdr_host="box-c")
    assert "box-c" in doctor()
    box.link()


def check(root, binary, settings):
    box = Machines(root, binary, settings)
    with patch.object(Handler, "do_POST", lambda h: box.service.post(h)):
        for step in (check_refusals, check_start, check_mail, check_restart, check_done,
                     check_follow_up, check_interrupted, check_doctor, check_cleanup):
            print(step.__name__, flush=True)
            step(box)
    assert not box.service.errors, box.service.errors


if __name__ == "__main__":
    with TemporaryDirectory() as temp, fixture_service() as (env, _):
        check(Path(temp).resolve(), Path(sys.argv[1]).resolve(), env)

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
        if state.pop("lose_workspace", None):
            write(path, state)
            print("connection lost", file=sys.stderr)
            return 1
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
        if state.pop("lose_start", None):
            # The agent reads its job, finishes it and exits. The start reply never arrives.
            write(path, state)
            for command in (("read",), ("done", "First result.")):
                subprocess.run(["wg", "mail", *command], env=read(root / "remote-env.json"), cwd=tab["cwd"],
                               check=True, stdout=subprocess.DEVNULL)
            print("connection lost", file=sys.stderr)
            return 1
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
    # wg must hold no lock of the effort during an SSH command: not the job lock, not the mail lock.
    for name in ("specs", "mail/mail.lock"):
        lock = root / "sample-core/.wg" / name
        if lock.exists():
            file = os.open(lock, os.O_RDONLY)
            try:
                fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                with (root / "locks.txt").open("a") as log:
                    print(name, command, file=log)
            finally:
                os.close(file)
    if mode.get("down"):
        print("ssh: connect to host boxb port 22: Operation timed out", file=sys.stderr)
        return 255
    if command == "hostname":
        print("box-b" if alias == ALIAS else mode.get("herdr_host", "box-b"))
        return 0
    if command == "wg mail version" and "protocol" in mode:
        print(mode["protocol"])
        return 0
    if mode.get("cut") and command.startswith(mode["cut"]):
        # The connection breaks before the machine runs the command.
        write(root / "ssh.json", {})
        print("ssh: connection reset", file=sys.stderr)
        return 255
    data = sys.stdin.read()
    if command == "wg host prepare-worker" and "wait" in mode:
        data = json.dumps(dict(json.loads(data), wait=mode["wait"]))
    if command == mode.get("at", "wg host prepare-worker") and (during := mode.get("during")):
        # Another command of the coordinator runs before the machine does this one.
        write(root / "ssh.json", {key: value for key, value in mode.items() if key not in ("at", "during")})
        subprocess.run(during, env=read(root / "local-env.json"), cwd=root / "sample-core",
                       check=True, stdout=subprocess.DEVNULL, timeout=20)
    result = subprocess.run(["/bin/sh", "-c", command], env=read(root / "remote-env.json"),
                            cwd=root / "remote-home", input=data, capture_output=True, text=True)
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
        write(root / "local-env.json", fixture.env)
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

    def fake(self, **state):
        """Set a flag of the fake herdr."""
        write(self.root / "herdr.json", dict(read(self.root / "herdr.json"), **state))

    def starts(self):
        return len(self.herdr_calls("remote", "agent", "start"))

    def dispatch(self, *flags, code=0, contains=None):
        return self.wg("dispatch", self.fixture.core, "a", "--run", *flags, code=code, contains=contains)

    def send(self, subject, text):
        """Queue a follow-up with the text of a file that does not stay."""
        body = self.root / "follow-up"
        body.write_text(text)
        self.wg("mail", "send", self.fixture.core, "a", "--subject", subject, "--body-file", body)
        body.unlink()
        return self.row()["mail_job"]

    def settle(self):
        self.wg("done", self.fixture.core, "a", "--failed", "Try again.")

    def reply(self, question, text):
        body = self.root / "answer"
        body.write_text(text)
        self.wg("mail", "reply", self.fixture.core, question["id"], "--body-file", body)

    def nudge_is_due(self):
        write(self.fixture.core / f".wg/mail/nudged_at-{self.row()['dispatch']}.json", 0)

    def prompts(self, place):
        return len(self.herdr_calls(place, "agent", "prompt"))

    def coordinator(self):
        state = read(self.root / "herdr.json")
        state["local"]["agents"] = [{
            "name": "wgc-0123456789", "agent": "claude", "agent_status": "idle", "interactive_ready": True,
            "cwd": str(self.fixture.core), "pane_id": "w1:p1", "tab_id": "w1:t1", "terminal_id": "term0",
            "workspace_id": "w1"}]
        write(self.root / "herdr.json", state)

    def effort_files(self):
        """Every file of the effort, and the folders of `.wg`."""
        core = self.fixture.core
        files = {path: path.read_bytes() for path in core.iterdir() if path.is_file()}
        folder = core / ".wg"
        return files | {path: path.read_bytes() if path.is_file() else None for path in folder.rglob("*")}

    def messages(self, folder, kind):
        found = [read(path) for path in (self.fixture.core / ".wg/mail" / folder).glob("*.json")]
        return [message for message in found if message.get("type") == kind]

    def exit_agent(self):
        state = read(self.root / "herdr.json")
        state["remote"]["agents"] = []
        write(self.root / "herdr.json", state)


def check_refusals(box):
    """Nothing is written before the machine is admitted."""
    before = box.effort_files()
    dispatch = ("dispatch", box.fixture.core, "a", "--run")
    box.wg(*dispatch, "--machine", "other", code=2, contains="other")
    box.link(down=True)
    box.wg(*dispatch, code=2, contains="wg mail version")
    box.link(protocol="9")
    box.wg(*dispatch, code=2, contains="install the same wg on both")
    box.link()
    after = box.effort_files()
    assert after == before, sorted(map(str, after.keys() ^ before.keys()))
    config = read(box.config)
    for bad, reason in (
            ({"herdr_machines": {LABEL: {"ssh": ALIAS, "repo": "code/app"}}}, "repo"),
            ({"herdr_machines": {LABEL: {"ssh": "-oProxyCommand=x", "repo": "/code/app"}}}, "ssh"),
            ({"agents": {"worker": {"machine": LABEL}}}, "machine")):
        write(box.config, dict(config, **bad))
        box.wg(*dispatch, code=2, contains=reason)
    write(box.config, config)
    assert box.effort_files() == before
    rows = box.keymap.read_bytes()
    orca = subprocess.run([box.fixture.launcher, "dispatch", box.fixture.core, "a", "--run"],
                          env={key: value for key, value in box.fixture.env.items() if not key.startswith("HERDR")}
                          | {"ORCA_AGENT_SESSION_ID": "session"},
                          cwd=box.fixture.core, capture_output=True, text=True, timeout=60)
    assert orca.returncode == 2 and "only a herdr effort" in orca.stderr, orca
    assert box.keymap.read_bytes() == rows
    box.ssh_calls()


def check_start(box):
    dispatch = ("dispatch", box.fixture.core, "a", "--run")
    # The base must be on the origin now. The clone still has the ref of an earlier fetch.
    tip = box.git(box.root / "origin.git", "rev-parse", "main")
    box.git(box.root / "origin.git", "update-ref", "-d", "refs/heads/main")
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
    box.coordinator()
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
    # The connection breaks before the machine runs the ack. The question is on both machines, and
    # the next export repeats its ID.
    box.link(cut="wg mail ack")
    box.pass_(contains="wg mail ack")
    question, = box.messages("in", "question")
    waiting = box.path / f".wg/mail/out/{question['id']}.json"
    assert waiting.is_file()
    # Then only the ack reply is lost, so the export after it repeats nothing.
    box.link(lose="wg mail ack")
    box.pass_(contains="wg mail ack")
    assert not waiting.exists()
    box.pass_()
    assert [message["id"] for message in box.messages("in", "question")] == [question["id"]]
    assert box.prompts("local") == 1, "one question wakes the coordinator one time"
    assert question["body"]["text"] == "Can I proceed?"
    box.wg("next", core, "--no-publish", contains=f"--mail {question['id']}")

    # The answer: the machine saves it, and its confirmation is lost.
    answer = box.root / "answer"
    answer.write_text("Proceed.")
    box.wg("mail", "reply", core, question["id"], "--body-file", answer)
    # The connection breaks, or the reply arrives without a line for the message.
    for lost in ({}, {"keep_lines": 0}):
        box.link(lose="wg mail import", **lost)
        box.pass_(contains="not confirmed")
        assert box.messages("out", "reply")
        steps = box.wg("next", core, "--no-publish", "--all")
        assert f"machine {LABEL}: wg mail import failed" in steps and "not confirmed" in steps, steps
    box.pass_()
    assert not box.messages("out", "reply")
    assert "import failed" not in box.wg("next", core, "--no-publish", "--all")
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


def check_locks(box):
    """No SSH call of all commands before this check held a lock of the effort."""
    log = box.root / "locks.txt"
    assert not log.exists(), log.read_text()


def lost_start_reply(box):
    """The first agent finishes and exits, and its start reply is lost. It never starts again."""
    box.fake(lose_start=True)
    box.dispatch(code=2)
    row = box.row()
    assert (row["state"], row["step"], box.starts()) == ("starting", "agent", 1), row
    box.link(down=True)
    box.dispatch(code=2)
    assert box.starts() == 1, "a worker started without an answer from its machine"
    box.link()
    box.dispatch()
    row = box.row()
    assert box.starts() == 1, "the finished job started again"
    assert (row["state"], row["mail_job"], row["step"]) == ("running", row["dispatch"], "receipt-done"), row
    done, = box.messages("in", "worker_done")
    assert done["body"]["job"] == row["dispatch"] and done["body"]["text"] == "First result."
    box.wg("done", box.fixture.core, "a", "--failed", "Try again.", "--mail", done["id"])


def unreadable_outbox(box):
    """A result that cannot be read is an error. It never looks like an empty outbox."""
    box.dispatch()
    box.worker("mail", "read")
    box.pass_()
    box.worker("mail", "done", "Complete.")
    result, = (path for path in (box.path / ".wg/mail/out").glob("*.json") if read(path)["type"] == "worker_done")
    job, original = box.row()["mail_job"], result.read_bytes()
    box.exit_agent()

    def refused():
        output = box.worker("mail", "export", "--worktree", box.path)
        rows = [json.loads(line) for line in output.splitlines() if line.startswith("{")]
        assert "count" not in rows[-1] and str(result) in rows[-1]["error"], rows
        box.dispatch(code=2, contains=result.name)
        assert (box.starts(), box.row()["mail_job"]) == (1, job), "the job started again"
        box.pass_(contains=result.name)
        steps = box.wg("next", box.fixture.core, "--no-publish", "--all")
        assert f"machine {LABEL}: wg mail export failed" in steps and "a --run" not in steps, steps

    result.chmod(0)
    refused()
    result.chmod(0o600)
    result.write_bytes(original[:20])
    refused()
    result.write_bytes(original)
    box.pass_()
    done, = box.messages("in", "worker_done")
    box.wg("done", box.fixture.core, "a", "--failed", "Try again.", "--mail", done["id"])


def cancelled_jobs(box):
    """A job that was closed while the machine was away never reaches or wakes the worker."""
    box.coordinator()
    box.dispatch()
    box.worker("mail", "read")
    box.worker("mail", "ask", "Which part?")
    box.pass_()
    question, = box.messages("in", "question")
    box.settle()
    box.link(down=True)
    old = box.send("First request", "Open the original document.")
    box.settle()
    new = box.send("Second request", "Read the new draft.")
    assert (box.row()["mail_settled"], box.row()["mail_job"]) == (old, new)
    box.reply(question, "Part two.")
    box.link()
    box.pass_()
    output = box.worker("mail", "read", contains=f".wg/specs/{new}.md")
    assert old not in output and "Part two." in output, output
    assert read(box.path / ".wg/worker.json")["job"] == new
    assert not (box.path / f".wg/specs/{old}.md").exists()
    box.pass_()

    # The closed job is the only mail. Nothing wakes the worker, now or later.
    box.settle()
    box.link(down=True)
    box.send("Third request", "Close the document.")
    box.settle()
    box.link()
    before = box.prompts("remote")
    for _ in range(2):
        box.nudge_is_due()
        box.pass_()
    assert box.prompts("remote") == before, "a closed job woke the worker"
    # A job that is closed after its delivery does not wake the worker when other mail goes there.
    box.send("Fourth request", "Open the last page.")
    box.pass_()
    box.settle()
    box.link(down=True)
    box.send("Fifth request", "Print the last page.")
    box.settle()
    box.link()
    before = box.prompts("remote")
    box.nudge_is_due()
    box.pass_()
    assert box.prompts("remote") == before, "a closed job woke the worker"
    assert not box.messages("out", "follow_up")


def cancelled_import(box):
    """A job that is closed while the machine saves it never reaches the worker."""
    core = box.fixture.core
    box.coordinator()
    box.dispatch()
    box.worker("mail", "read")
    box.settle()
    cancel = [str(box.fixture.launcher), "done", str(core), "a", "--failed", "Try again."]
    instructions = "Read the new draft."

    def closed(prompts=0):
        """One replacement arrives, the closed job does not, and one result settles the work."""
        old = box.row()["mail_settled"]
        before = box.prompts("remote")
        box.nudge_is_due()
        box.pass_()
        assert box.prompts("remote") == before, "a closed job woke the worker"
        assert old not in box.worker("mail", "read")
        new = box.send("Request", instructions)
        box.nudge_is_due()
        box.pass_()
        output = box.worker("mail", "read", contains=f".wg/specs/{new}.md")
        assert old not in output, output
        box.worker("mail", "done", "Completed.")
        box.pass_()
        jobs = [message["body"]["job"] for message in box.messages("in", "worker_done")]
        assert old not in jobs and jobs.count(new) == 1, jobs
        box.settle()

    # The coordinator closes the job after the sender selected it and before the machine has it.
    box.send("Request", instructions)
    box.link(at="wg mail import", during=cancel)
    box.pass_()
    closed()
    # The same, and the confirmation of the import is lost too.
    box.send("Request", instructions)
    box.link(at="wg mail import", during=cancel, lose="wg mail import")
    box.pass_()
    closed()
    # The machine has the job, the confirmation is lost, and then the coordinator closes the job.
    box.send("Request", instructions)
    box.link(lose="wg mail import")
    box.pass_()
    box.settle()
    closed()
    # The job is delivered and not read yet.
    box.send("Request", instructions)
    box.pass_()
    box.settle()
    closed()


def cancelled_reply(box):
    """Other mail does not wake the worker while a closed job can still be unread there."""
    core = box.fixture.core
    box.coordinator()
    box.dispatch()
    box.worker("mail", "read")
    box.worker("mail", "ask", "Which part?")
    box.pass_()
    question, = box.messages("in", "question")
    box.settle()
    old = box.send("Request", "Read the new draft.")
    box.reply(question, "Part two.")
    before = box.prompts("remote")
    # The machine has both messages, but the retraction of the closed job does not arrive.
    box.link(at="wg mail import", lose="wg mail import",
             during=[str(box.fixture.launcher), "done", str(core), "a", "--failed", "Try again."])
    box.nudge_is_due()
    box.pass_()
    assert box.prompts("remote") == before, "the worker woke with a closed job in its inbox"
    box.nudge_is_due()
    box.pass_()
    assert box.prompts("remote") == before + 1
    output = box.worker("mail", "read", contains="Part two.")
    assert old not in output, output


def restart_spec(box):
    """A replacement worker gets the exact text of its job, and never the text of another job."""
    box.dispatch()
    box.worker("mail", "read")
    box.pass_()
    box.settle()
    old = box.send("Narrow follow-up", "Check section 22 only.")
    box.pass_()
    box.worker("mail", "read", contains=old)
    box.pass_()
    box.exit_agent()
    box.dispatch()
    new = box.row()["mail_job"]
    assert new != old and box.starts() == 2
    box.worker("mail", "read", contains=new)
    text = [(box.path / f".wg/specs/{job}.md").read_text() for job in (old, new)]
    assert "Check section 22 only." in text[1] and text[0] == text[1], text[1]

    # Without the spec of this job, wg starts nothing.
    box.pass_()
    box.exit_agent()
    (box.fixture.core / f".wg/mail/specs/{new}.md").unlink()
    box.dispatch(code=2, contains="the saved job spec is missing")
    assert box.starts() == 2 and box.row()["mail_job"] == new


def base_checks(box):
    """Only the base that origin has now can admit a new or an existing worktree."""
    origin = box.root / "origin.git"
    tip, old = (box.git(origin, "rev-parse", ref) for ref in ("main", "main~1"))
    # The branch exists one commit behind the base. A retry must not accept its worktree.
    box.git(box.repo, "branch", BRANCH, old)
    for _ in range(2):
        box.dispatch(code=2, contains=f"{BRANCH} does not contain origin/main")
    assert not box.path.exists() and not box.starts()
    box.git(box.repo, "worktree", "add", "-q", box.path, BRANCH)
    box.dispatch(code=2, contains=f"{BRANCH} does not contain origin/main")
    box.git(box.repo, "worktree", "remove", box.path)
    box.git(box.repo, "branch", "-D", BRANCH)

    # The clone is on main and one commit behind origin. The first task of a stack starts from
    # origin/main, and wg does not move the branch of the user.
    box.git(box.repo, "reset", "-q", "--hard", old)
    box.git(box.repo, "update-ref", "refs/remotes/origin/main", old)
    box.link(lose="wg host prepare-worker")
    box.dispatch(code=2, contains="not confirmed")
    # Origin moves on after the base was accepted. The same dispatch goes on with that base.
    later = box.git(origin, "commit-tree", f"{tip}^{{tree}}", "-p", tip, "-m", "a later commit")
    box.git(origin, "update-ref", "refs/heads/main", later)
    box.dispatch()
    assert box.git(box.path, "rev-parse", "HEAD") == tip
    assert box.git(box.repo, "rev-parse", "main") == old
    assert box.starts() == 1


def one_preparation(box):
    """A retry finds the same preparation through a link in the configured path."""
    alias = box.home / "alias"
    alias.symlink_to(box.repo.parent, target_is_directory=True)
    config = read(box.config)
    config["herdr_machines"][LABEL]["repo"] = str(alias / box.repo.name)
    write(box.config, config)
    # The setup takes longer than each call. The machine goes on, and the command asks again.
    (box.home / "code/app/orca.yaml").write_text(
        'scripts:\n  setup: sleep 2; echo ran >> "$HOME/setup-runs"\n')
    box.git(box.repo, "commit", "-qam", "use a slow setup")
    box.git(box.repo, "push", "-q", "origin", "main")
    box.link(wait=1)
    box.fake(lose_workspace=True)
    box.dispatch(code=2)
    assert (box.row()["step"], box.row()["path"]) == ("workspace", str(box.path.resolve())), box.row()
    assert box.ssh_calls().count("wg host prepare-worker") > 1
    box.dispatch()
    assert (box.home / "setup-runs").read_text() == "ran\n", "the retry repeated the setup"
    assert box.starts() == 1 and len(box.herdr_calls("remote", "workspace", "create")) == 1
    assert "wg host prepare-worker" not in box.ssh_calls()


def command_during_call(box):
    """Another command of the effort runs during the SSH call. The start then records nothing."""
    core = box.fixture.core
    box.link(during=[str(box.fixture.launcher), "run", "set", str(core), "a", "state=failed"])
    box.dispatch(code=2, contains="another command changed the job")
    row = box.row()
    assert row["state"] == "failed" and row["step"] == "prepare" and not box.starts(), row


def path_during_call(box):
    """A path that another command saved during the preparation stays, and no agent starts."""
    core, other = box.fixture.core, box.path.with_name("another-worktree")
    box.link(during=[str(box.fixture.launcher), "run", "set", str(core), "a", f"path={other}"])
    box.dispatch(code=2, contains="another command changed the job")
    row = box.row()
    assert row["path"] == str(other) and row["step"] == "prepare" and not box.starts(), row


def missing_worktree(box):
    """One worktree that is gone does not keep a prompt from another worker."""
    box.coordinator()
    box.dispatch()
    box.worker("mail", "read")
    box.worker("mail", "ask", "Continue?")
    box.pass_()
    question, = box.messages("in", "question")
    box.reply(question, "Continue.")
    km = read(box.keymap)
    gone = str(box.home / "gone")
    rows = km["run"]["hosted"]["herdr"]["nodes"]
    rows["b"] = dict(rows["a"], path=gone, dispatch="wg-abcdabcd1234", mail_job="wg-abcdabcd1234")
    write(box.keymap, km)
    box.nudge_is_due()
    box.pass_(contains=f"herdr machine {LABEL}: wg mail export: {gone}")
    assert box.messages("sent", "reply") and box.prompts("remote") == 1
    machine = read(box.fixture.home / ".local/state/work-graph/agents-herdr.json")["machines"][LABEL]
    assert list(machine["worktrees"]) == [gone], machine


SEQUENCE = (check_refusals, check_start, check_mail, check_restart, check_done, check_follow_up,
            check_interrupted, check_doctor, check_cleanup)
PARTS = {part.__name__: (part,) for part in (
    lost_start_reply, unreadable_outbox, cancelled_jobs, cancelled_import, cancelled_reply, restart_spec, base_checks,
    one_preparation, command_during_call, path_during_call, missing_worktree)} | {"sequence": SEQUENCE}


def check(root, binary, settings, part):
    box = Machines(root, binary, settings)
    with patch.object(Handler, "do_POST", lambda h: box.service.post(h)):
        for step in (*PARTS[part], check_locks):
            print(step.__name__, flush=True)
            step(box)
    assert not box.service.errors, box.service.errors


if __name__ == "__main__":
    with TemporaryDirectory() as temp, fixture_service() as (env, _):
        check(Path(temp).resolve(), Path(sys.argv[1]).resolve(), env, sys.argv[2])

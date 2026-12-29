"""Run a herdr worker on another machine: a second home and clone behind a stand-in for ssh."""

from contextlib import ExitStack
from datetime import datetime, timezone
import fcntl
from functools import partial
import hashlib
from io import BytesIO
import json
import os
from pathlib import Path
import subprocess
import sys
import time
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
NO_ACCESS = "git on that machine cannot read origin in an SSH session"
SECRET = "SAMPLETOKEN"
SECRET_ORIGIN = f"https://{SECRET}@example.invalid/owner/app.git?key={SECRET}"
BRANCH = "wg/sample-local-00-a"
PROMPT = "wg: new job (work-graph worker protocol). Run wg mail read."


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
    if place == "remote" and [noun, verb] == state.get("at"):
        # Another command of the coordinator runs before the machine does this one.
        run = state["during"]
        del state["at"], state["during"]
        write(path, state)
        run_during(root, run)

    if place == "remote" and [noun, verb] == state.get("slow"):
        del state["slow"]
        write(path, state)
        time.sleep(6)

    def option(name):
        return args[args.index(name) + 1]

    def lost():
        print("connection lost", file=sys.stderr)
        return 1

    def addressed():
        """The agent with this name, or the agent in this pane."""
        return next((agent for agent in side["agents"] if args[0] in (agent["name"], agent["pane_id"])), None)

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
        return result(source={"repo_key": side.get("repo_key", "/remote/app/.git")}, worktrees=[
            {"path": space["cwd"], "branch": space.get("branch", BRANCH), "open_workspace_id": key,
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
        if state.get("lose_prompt") == "unready" and any(agent["name"] == args[0] for agent in side["agents"]):
            # The agent runs, but no call after its start gets an answer.
            del state["lose_prompt"]
            write(path, state)
            return lost()
        if agent := addressed():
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
        # herdr drops the name when a first turn from the command line passes the start limit.
        assert not args[-1].startswith("wg: "), args
        agent = {"name": args[0], "agent": option("--kind"), "agent_status": "idle", "interactive_ready": True,
                 "cwd": tab["cwd"], "pane_id": tab["pane"], "tab_id": tab["tab_id"],
                 "terminal_id": f"term-{tab['pane']}", "workspace_id": tab["tab_id"].split(":")[0]}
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
        agent = addressed()
        assert agent, args
        fault = state.pop("lose_prompt", None) if args[1] == PROMPT else None
        if fault != "before":
            agent["completion_seq"] = (agent.get("completion_seq") or 0) + 1
        if fault:
            write(path, state)
            return lost()
        return result()
    if op == ("agent", "send-keys"):
        agent = addressed()
        assert agent, args
        # Claude needs two keys, and a second call to another machine comes too late.
        keys = agent["keys"] = len(args[1:]) + (agent.get("keys", 0) if place == "local" else 0)
        if agent["agent"] != "claude" or keys > 1:
            side["agents"].remove(agent)
        return result()
    raise AssertionError(argv)


def run_during(root, command):
    """Run a command of the coordinator in the middle of a remote call, and save its result."""
    result = subprocess.run(command, env=read(root / "local-env.json"), cwd=root / "sample-core",
                            capture_output=True, text=True, timeout=40)
    write(root / "during.json", [result.returncode, result.stdout + result.stderr])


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
    data = sys.stdin.read()
    if command == "wg mail import":
        (root / "last-import").write_text(data)
    if command == "wg host prepare-worker" and "raw_error" in mode:
        print(mode["raw_error"], file=sys.stderr)
        return 2
    if mode.get("cut") and command.startswith(mode["cut"]):
        # The connection breaks before the machine runs the command.
        write(root / "ssh.json", {})
        print("ssh: connection reset", file=sys.stderr)
        return 255
    if command == "wg host prepare-worker" and "wait" in mode:
        data = json.dumps(dict(json.loads(data), wait=mode["wait"]))
    if command == mode.get("at", "wg host prepare-worker") and (during := mode.get("during")):
        # Another command of the coordinator runs before the machine does this one.
        write(root / "ssh.json", {key: value for key, value in mode.items() if key not in ("at", "during")})
        run_during(root, during)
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

    def worker(self, *args, code=0, contains=None, stdin=None, cwd=None):
        """A command of the worker, in its worktree on the other machine."""
        result = subprocess.run(["wg", *args], env=self.remote_env, text=True, cwd=cwd or self.path,
                                capture_output=True, timeout=30, input=stdin)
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

    def during(self, code=0, contains=""):
        """Check the result of the command that ran in the middle of the last remote call."""
        file = self.root / "during.json"
        actual, output = read(file)
        file.unlink()
        assert actual == code and contains in output, (actual, output)
        return output

    def set(self, field):
        self.wg("run", "set", self.fixture.core, "a", field)

    def starts(self, place="remote"):
        return len(self.herdr_calls(place, "agent", "start"))

    def dispatch(self, *flags, code=0, contains=None):
        return self.wg("dispatch", self.fixture.core, "a", "--run", *flags, code=code, contains=contains)

    def send(self, subject, text, *flags):
        """Queue a follow-up with the text of a file that does not stay."""
        body = self.root / "follow-up"
        body.write_text(text)
        self.wg("mail", "send", self.fixture.core, "a", "--subject", subject, "--body-file", body, *flags)
        body.unlink()
        return self.row()["mail_job"]

    def settle(self):
        self.wg("done", self.fixture.core, "a", "--failed", "Try again.")

    def reply(self, question, text):
        body = self.root / "answer"
        body.write_text(text)
        self.wg("mail", "reply", self.fixture.core, question["id"], "--body-file", body)

    def localize(self):
        """Run the worker of this plan on this computer, in a worktree that herdr lists."""
        write(self.config, {key: value for key, value in read(self.config).items() if key != "herdr_machines"})
        plan = read(self.fixture.core / ".wg/plan.json")
        del plan["effort"]["agents"]
        write(self.fixture.core / ".wg/plan.json", plan)
        path = self.root / self.path.name
        self.fixture.git("worktree", "add", "-qb", BRANCH, str(path), "origin/main")
        self.tool(self.fixture.tools, "st")
        state = read(self.root / "herdr.json")
        state["local"].update(repo_key=str(self.root / "work/.git"), workspaces={
            "w1": {"cwd": str(self.fixture.core), "branch": "wg/sample-core"}, "w2": {"cwd": str(path)}})
        write(self.root / "herdr.json", state)

    def change_worker(self, place, **fields):
        """Change what herdr says about the agent that started last."""
        state = read(self.root / "herdr.json")
        state[place]["agents"][-1].update(fields)
        write(self.root / "herdr.json", state)
        return state[place]["agents"][-1]

    def nudge_is_due(self):
        write(self.fixture.core / f".wg/mail/nudged_at-{self.row()['dispatch']}.json", 0)

    def prompts(self, place):
        """The wakes for new mail, without the first prompt of a start."""
        return sum(call[4].startswith("wg: new mail") for call in self.herdr_calls(place, "agent", "prompt"))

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
    for version, repair in (("9", "update wg on this computer"), ("1", "update wg on that machine")):
        box.link(protocol=version)
        refused = box.wg(*dispatch, code=2, contains=repair)
        assert f"machine {LABEL}" in refused, refused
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
    assert "--" in start, start
    prompt, = box.herdr_calls("remote", "agent", "prompt")
    assert prompt[3:] == [dispatched, PROMPT]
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
    # git in an SSH session has no login for the origin. Nothing asks for one.
    for address in ("ext::false", SECRET_ORIGIN):
        box.git(box.repo, "remote", "set-url", "origin", address)
        failed = doctor()
        assert failed.startswith("FAIL") and NO_ACCESS in failed and "deploy key" in failed, failed
        assert SECRET not in failed, failed
    box.git(box.repo, "remote", "set-url", "origin", ORIGIN)
    # Without the clone, a key is no repair.
    moved = box.repo.with_name("moved")
    box.repo.rename(moved)
    failed = doctor()
    assert failed.startswith("FAIL") and "is not a clone" in failed and "`repo`" in failed, failed
    assert "deploy key" not in failed, failed
    moved.rename(box.repo)
    assert doctor().startswith("ok")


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
    new = box.send("Second request", "Read the new draft.", "--unconfirmed")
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
    box.send("Fifth request", "Print the last page.", "--unconfirmed")
    box.settle()
    box.link()
    before = box.prompts("remote")
    box.nudge_is_due()
    box.pass_()
    assert box.prompts("remote") == before, "a closed job woke the worker"
    assert not box.messages("out", "follow_up")


def dropped_name(box):
    """herdr can drop the name of an agent that goes on. The worker still runs, so nothing starts another one."""
    core = box.fixture.core
    box.coordinator()
    box.dispatch()
    assert box.herdr_calls("remote", "agent", "prompt")[0][3:] == [box.row()["dispatch"], PROMPT]
    state = read(box.root / "herdr.json")
    agent, = state["remote"]["agents"]
    agent["name"] = None
    write(box.root / "herdr.json", state)
    box.pass_()
    steps = box.wg("next", core, "--no-publish")
    assert "worker exited" not in steps and "wait worker" in steps, steps
    box.dispatch()
    assert box.starts() == 1
    # The worker gets its wake in its pane, and only after a completed turn.
    box.worker("mail", "read")
    box.pass_()
    box.settle()
    box.pass_()
    box.send("Request", "Read the new draft.")
    box.nudge_is_due()
    before = box.prompts("remote")
    seq = agent["completion_seq"]
    box.change_worker("remote", completion_seq=None, interactive_ready=None)
    box.pass_()
    assert box.prompts("remote") == before
    box.change_worker("remote", completion_seq=seq)
    box.pass_()
    assert box.prompts("remote") == before + 1
    assert box.herdr_calls("remote", "agent", "prompt")[-1][3] == agent["pane_id"]
    # Without the agent, the same command starts the job again. A new SSH connection of herdr can
    # need more than 5 seconds.
    box.exit_agent()
    box.fake(slow=["agent", "list"])
    box.pass_()
    box.wg("next", core, "--no-publish", contains="the herdr worker exited: run wg dispatch")
    assert "slow" not in read(box.root / "herdr.json")


def replaced_worker(box, place):
    """Another agent in the pane of the worker is not the worker. It gets no prompt and no stop,
    and the job starts again in a free pane."""
    core = box.fixture.core
    box.coordinator()
    box.dispatch()
    row = box.row()
    calls = lambda verb: len(box.herdr_calls(place, "agent", verb))
    other = box.change_worker(place, name=None, agent="claude", cwd=str(box.home), completion_seq=4)
    box.pass_()
    box.wg("next", core, "--no-publish", contains="the herdr worker exited: run wg dispatch")
    sent = calls("prompt")
    box.wg("host", "stop", core, "a")
    assert (calls("prompt"), calls("send-keys")) == (sent, 0)
    box.set("state=running")
    box.dispatch()
    agents = read(box.root / "herdr.json")[place]["agents"]
    new = agents[-1]
    assert other in agents and new["name"] == row["dispatch"], agents
    assert new["pane_id"] != other["pane_id"] and box.starts(place) == 2, agents
    assert box.row()["binding"]["pane"] == new["pane_id"]
    box.pass_()
    box.wg("next", core, "--no-publish", contains="wait worker")


def older_worker(box, place):
    """A worker that an older release started has no saved identity. Its pane, agent kind and worktree
    show whether it goes on. When they are not clear, it gets no wake and no other worker starts."""
    core = box.fixture.core
    dispatch = ("dispatch", core, "a", "--run")

    def forget():
        km = read(box.keymap)
        km["run"]["hosted"]["herdr"]["nodes"]["a"]["binding"].pop("identity", None)
        write(box.keymap, km)

    def step(text):
        steps = box.wg("next", core, "--no-publish")
        assert "worker exited" not in steps and "wait worker" in steps and text in steps, steps

    box.coordinator()
    box.dispatch()
    row = box.row()
    identity, job = row["binding"]["identity"], row["mail_job"]
    own = box.change_worker(place, name=None, agent_status="working", interactive_ready=None, completion_seq=None).copy()
    forget()
    if place == "remote":
        file = box.fixture.home / ".local/state/work-graph/agents-herdr.json"
        write(file, {"machines": {LABEL: {
            "contact": datetime.now(timezone.utc).isoformat(), "agents": [[row["dispatch"], own["pane_id"]]]}}})
        step("its agents are not known")
    box.pass_()
    assert box.row()["binding"]["identity"] == identity, box.row()
    step("dispatch=")
    # The direct check has the same result, and it saves the identity too.
    forget()
    box.dispatch()
    assert box.row()["binding"]["identity"] == identity and box.row()["mail_job"] == job, box.row()
    # The worker had a turn, and its job is not read.
    due = box.fixture.core / f".wg/mail/nudged_at-{row['dispatch']}.json" if place == "remote" else (
        Path(row["path"]) / ".wg/mail/nudged_at.json")
    box.change_worker(place, agent_status="done", completion_seq=1)
    for other in ({"agent": "claude"}, {"cwd": str(box.home)}, {"name": "other"}, {"agent": None}):
        forget()
        box.change_worker(place, **other)
        write(due, 0)
        box.pass_()
        step("possibly not the worker")
        box.wg(*dispatch, code=2, contains="possibly not the worker")
        assert (box.prompts(place), box.starts(place)) == (0, 1), other
        assert "identity" not in box.row()["binding"] and box.row()["mail_job"] == job, box.row()
        box.change_worker(place, **own | {"agent_status": "done", "completion_seq": 1})
    box.pass_()
    assert box.prompts(place) == 1 and box.herdr_calls(place, "agent", "prompt")[-1][3] == own["pane_id"]
    # Without an agent in the pane, the job starts again.
    forget()
    state = read(box.root / "herdr.json")
    state[place]["agents"].pop()
    write(box.root / "herdr.json", state)
    box.pass_()
    box.wg("next", core, "--no-publish", contains="the herdr worker exited: run wg dispatch")
    box.dispatch()
    assert box.starts(place) == 2


def older_worker_stop(box, place):
    """`wg host stop` and a claim with another model or agent end the worker that an older release
    started, also after herdr dropped its name. When it is not clear, both refuse."""
    core = box.fixture.core
    work = box.root / "next-work"
    work.write_text("Check the next change.")
    stops = lambda: len(box.herdr_calls(place, "agent", "send-keys"))
    workers = lambda: [agent for agent in read(box.root / "herdr.json")[place]["agents"]
                       if agent["name"] != "wgc-0123456789"]

    def older():
        """The identity is not saved, and herdr dropped the name."""
        km = read(box.keymap)
        km["run"]["hosted"]["herdr"]["nodes"]["a"]["binding"].pop("identity", None)
        write(box.keymap, km)
        return box.change_worker(place, name=None, interactive_ready=None)

    box.coordinator()
    box.dispatch()
    # The trust call of a Claude start on another machine holds a lock, which `check_locks` refuses.
    for flags in (("--model", "other"), ("--agent", "claude"))[:2 if place == "local" else 1]:
        own = older()
        claim = ("claim", core, "a", "dispatch", "--send", *flags, "--work-file", work)
        box.settle()
        box.pass_()
        # A sender pass saves the identity also after the job closed.
        assert box.row()["binding"]["identity"]["terminal_id"] == own["terminal_id"], box.row()
        for other in ({"agent": "gemini"}, {"cwd": str(box.home)}):
            older()
            before, sent, row = workers(), stops(), box.row()
            box.change_worker(place, **other)
            for command in (("host", "stop", core, "a"), claim):
                box.wg(*command, code=2, contains="possibly not the worker")
            assert (len(workers()), stops(), box.row()) == (len(before), sent, row), other
            box.change_worker(place, **own)
        # The claim itself stops the worker, and only then starts the other one.
        sent = stops()
        box.wg(*claim)
        new, = workers()
        assert stops() > sent and new["pane_id"] != own["pane_id"], (own, new)
        assert box.row()["dispatch"] == new["name"] and box.row()["state"] == "running", box.row()
    older()
    box.wg("host", "stop", core, "a")
    assert not workers()


def lost_first_prompt(box, place):
    """A dispatch after a lost reply sends the first prompt when the agent had none, and only then."""
    box.coordinator()
    prompts = lambda: [call[4] for call in box.herdr_calls(place, "agent", "prompt")].count(PROMPT)
    restart, lines, starts = False, 0, 0
    # The connection breaks after the start, before the prompt, or after it. herdr then has the turn.
    for fault, tries in (("unready", 1), ("before", 2), ("after", 1), ("before", 2)):
        box.fake(lose_prompt=fault)
        box.dispatch(code=2)
        lines, starts = lines + tries, starts + 1
        step = "restart-agent" if restart else "agent"
        assert (box.row()["state"], box.row()["step"]) == ("starting", step), box.row()
        for _ in range(2):
            box.dispatch()
        assert (prompts(), box.starts(place)) == (lines, starts), (fault, restart)
        assert box.row()["state"] == "running"
        agent = box.change_worker(place)
        assert agent["completion_seq"] == 1, (fault, agent)
        # A restart uses the other recovery.
        state = read(box.root / "herdr.json")
        state[place]["agents"].pop()
        write(box.root / "herdr.json", state)
        restart = True


def stop_nameless(box, place):
    """`wg host stop` stops the worker also after herdr dropped its name."""
    box.coordinator()
    box.dispatch()
    box.change_worker(place, name=None)
    box.wg("host", "stop", box.fixture.core, "a")
    agents = read(box.root / "herdr.json")[place]["agents"]
    assert all(agent["name"] == "wgc-0123456789" for agent in agents), agents


def stop_claude(box):
    """`wg host stop` stops a Claude worker on another machine."""
    box.coordinator()
    box.dispatch()
    state = read(box.root / "herdr.json")
    state["remote"]["agents"][0]["agent"] = "claude"
    write(box.root / "herdr.json", state)
    box.wg("host", "stop", box.fixture.core, "a")
    assert not read(box.root / "herdr.json")["remote"]["agents"]


def close_without_coordinator(box):
    """The machine confirms a close also when the coordinator finished its turn or is gone."""
    box.coordinator()
    box.dispatch()
    for agents in ("done", None):
        state = read(box.root / "herdr.json")
        if agents:
            state["local"]["agents"][0]["agent_status"] = agents
        else:
            state["local"]["agents"] = []
        write(box.root / "herdr.json", state)
        box.link(down=True)
        box.settle()
        refused = box.wg("mail", "send", box.fixture.core, "a", "--subject", "Request", "--body-file", __file__, code=2)
        assert "has not confirmed that job" in refused
        box.link()
        box.pass_()
        box.send("Request", "Read the new draft.")


def closed_offline(box):
    """A job that closes while its machine is away blocks other work until the machine confirms
    the close. The worker can read its mail at any time, because an earlier prompt can wait."""
    core = box.fixture.core
    refused = f"{LABEL} has not confirmed that job"
    done_failed = "done", core, "a", "--failed", "Try again."
    body = box.root / "work-file"
    body.write_text("Read the new draft.")
    send = "mail", "send", core, "a", "--subject", "Request", "--body-file", body
    claim = "claim", core, "a", "dispatch", "--send", "--work-file", body
    box.coordinator()
    box.dispatch()

    def blocked(job):
        """Nothing gives the node other work, and nothing is recorded."""
        before = box.row(), box.messages("out", "follow_up")
        for command in (send, claim, ("dispatch", core, "a", "--run")):
            output = box.wg(*command, code=2, contains=f"{refused} {job} is closed; try again after the next contact")
            assert "--unconfirmed" in output
        assert (box.row(), box.messages("out", "follow_up")) == before

    def finish(job):
        """The worker does this one job, and its result settles the work."""
        box.pass_()
        output = box.worker("mail", "read", contains=f".wg/specs/{job}.md")
        assert output.count("Job ") == 1, output
        box.worker("mail", "done", "Completed.")
        box.pass_()
        done, = (message for message in box.messages("in", "worker_done") if message["body"]["job"] == job)
        box.wg(*done_failed, "--mail", done["id"])

    # The start saved the first job on the machine directly, so only the row names it. A state that
    # a person set closes no job, so that job blocks other work too.
    first = box.row()["mail_job"]
    box.set("state=failed")
    blocked(first)

    # Only a command from herdr for a herdr row can meet this refusal. The same row in the Orca
    # store, or a command from Orca, gets the answer for a node that has a row.
    km = read(box.keymap)
    orca_row = read(box.keymap)
    orca_row["run"]["nodes"]["a"] = dict(orca_row["run"].pop("hosted")["herdr"]["nodes"]["a"], host="herdr")
    for state, env in ((km, {"HERDR_ENV": ""}), (orca_row, {})):
        write(box.keymap, state)
        with patch.dict(box.fixture.env, env):
            box.wg("dispatch", core, "a", code=1, contains="node already claimed")
    # No sender delivers mail for a row of the Orca store, so a follow-up for it is refused.
    full = dict(orca_row["run"]["nodes"]["a"], mail_settled=first)
    assert {"host", "machine", "mail_job"} <= full.keys()
    for fields in (full, {field: full[field] for field in full if not field.startswith("mail_")}):
        orca_row["run"]["nodes"]["a"] = fields
        write(box.keymap, orca_row)
        before = read(box.keymap), box.messages("out", "follow_up")
        box.wg(*send, code=2, contains="a: no worker of this host")
        assert (read(box.keymap), box.messages("out", "follow_up")) == before
    write(box.keymap, km)
    box.set("state=running")
    box.link(down=True)
    box.wg(*done_failed)
    blocked(first)
    new = box.send("Request", "Read the new draft.", "--unconfirmed")
    box.link()
    finish(new)

    # The worker reads the closed job while SSH is down. It gets no second job with the same work.
    old = box.send("Request", "Read the new draft.")
    box.nudge_is_due()
    box.pass_()
    assert box.prompts("remote") and (box.path / f".wg/mail/in/{old}.json").exists()
    box.link(down=True)
    box.pass_()
    box.wg(*done_failed)
    assert box.row()["mail_settled"] == old
    blocked(old)
    box.pass_()
    blocked(old)
    box.worker("mail", "read", contains=old)
    box.worker("mail", "done", "Completed.")
    box.link()
    blocked(old)
    box.pass_()
    done = [message["body"]["job"] for message in box.messages("in", "worker_done")]
    assert done.count(old) == 1 and not box.messages("out", "follow_up"), done
    # The machine confirmed that the worker had read it. New work goes there, as to a local worker.
    finish(box.send("Request", "Read the next draft."))

    # The machine confirms the close of an unread job. Only the replacement reaches the worker.
    for broken in (None, "cut", "lose"):
        old = box.send("Request", "Read the new draft.")
        if broken:
            box.link(**{broken: "wg mail import"})
        box.pass_()
        box.link(down=True)
        box.wg(*done_failed)
        blocked(old)
        box.link()
        box.pass_()
        finish(box.send("Request", "Read the new draft."))
        assert old not in (message["body"]["job"] for message in box.messages("in", "worker_done"))

    # The job closes while its import runs. The answer of the import does not confirm the close.
    old = box.send("Request", "Read the new draft.")
    box.link(at="wg mail import", during=[str(box.fixture.launcher), *map(str, done_failed)])
    box.pass_()
    box.during()
    blocked(old)
    box.pass_()
    finish(box.send("Request", "Read the new draft."))

    # Two jobs close in one outage. The machine closes both, and the worker gets the third one.
    box.send("Request", "Read the new draft.")
    box.pass_()
    box.link(down=True)
    for _ in range(2):
        box.wg(*done_failed)
        new = box.send("Request", "Read the new draft.", "--unconfirmed")
    box.link()
    finish(new)

    # The machine does not come back. The coordinator decides, and wg says what can happen.
    for command in (send, claim):
        old = box.send("Request", "Read the new draft.")
        box.pass_()
        box.link(down=True)
        box.wg(*done_failed)
        # The claim also needs the agent list of the machine, so its repeat completes it.
        box.wg(*command, "--unconfirmed", code=0 if command is send else 2, contains="its worker can still do it")
        if command is send:
            box.worker("mail", "read", contains=old)
        box.link()
        if command is claim:
            box.wg(*claim)
        new = box.row()["mail_job"]
        assert new != old
        box.pass_()
        finish(new)


def read_before_close(box):
    """The confirmation of a close says when the worker had read the job after the last export."""
    box.coordinator()
    box.dispatch()
    box.worker("mail", "read")
    box.pass_()
    box.settle()
    old = box.send("Request", "Read the new draft.")
    box.pass_()
    box.settle()
    read_now = ["/bin/sh", "-c", 'cd "$0" && exec /usr/bin/env -i HOME="$1" PATH="$2" WG_CONFIG="$3" wg mail read',
                str(box.path), str(box.home), box.remote_env["PATH"], box.remote_env["WG_CONFIG"]]
    box.link(at="wg mail import", during=read_now)
    output = box.pass_()
    box.during(contains=old)
    assert f"the worker had read job {old} before it was closed" in output, output
    new = box.send("Request", "Read the new draft.")
    box.pass_()
    box.worker("mail", "read", contains=new)

    # An unread job closes without that warning.
    box.pass_()
    box.settle()
    old = box.send("Request", "Read the new draft.")
    box.pass_()
    box.settle()
    assert "before it was closed" not in box.pass_()


def closed_unread(box):
    """A job that is closed after its delivery and before the read never reaches the worker."""
    core = box.fixture.core
    box.coordinator()
    box.dispatch()
    box.worker("mail", "read")
    box.worker("mail", "ask", "Which part?")
    box.pass_()
    question, = box.messages("in", "question")
    box.settle()
    old = box.send("Request", "Read the new draft.")
    box.pass_()
    # The job closes while the machine saves other mail. That mail does not wake the worker yet.
    box.reply(question, "Part two.")
    before = box.prompts("remote")
    box.link(at="wg mail import", during=[str(box.fixture.launcher), "done", str(core), "a", "--failed", "Try again."])
    box.nudge_is_due()
    box.pass_()
    box.during()
    assert box.messages("sent", "reply")
    assert box.prompts("remote") == before, "the worker woke with a closed job in its inbox"
    box.pass_()
    assert box.prompts("remote") == before + 1
    output = box.worker("mail", "read", contains="Part two.")
    assert old not in output, output


def late_import(box):
    """An import that arrives late closes only the jobs that it names, and brings back no job."""
    core = box.fixture.core
    wg = str(box.fixture.launcher)
    body = box.root / "replacement"
    body.write_text("Read the new draft.")
    replace = ["/bin/sh", "-ec", '"$0" mail send "$1" a --subject Request --body-file "$2" --unconfirmed; "$0" dispatch "$1" a --run',
               wg, str(core), str(body)]
    box.coordinator()
    box.dispatch()
    box.worker("mail", "read")
    box.pass_()
    # The close notice waits while the replacement is sent. The worker is live, or restarts.
    for restarts in (False, True):
        box.settle()
        old = box.send("Request", "Read the draft.")
        box.pass_()
        box.settle()
        if restarts:
            box.exit_agent()
        starts = box.starts()
        box.link(at="wg mail import", during=replace)
        box.pass_()
        box.during()
        new = box.row()["mail_job"]
        assert new != old and box.starts() == starts + restarts
        box.pass_()
        output = box.worker("mail", "read", contains=f".wg/specs/{new}.md")
        assert old not in output, output
        box.pass_()

    # The first import of a job reaches the machine after its replacement.
    box.settle()
    old = box.send("Request", "Read the draft.")
    box.link(cut="wg mail import")
    box.pass_()
    late = (box.root / "last-import").read_text()
    assert old in late
    box.pass_()
    box.settle()
    box.pass_()
    new = box.send("Request", "Read the new draft.")
    box.pass_()
    assert "error" not in box.worker("mail", "import", stdin=late)
    output = box.worker("mail", "read", contains=f".wg/specs/{new}.md")
    assert old not in output, output

    # It reaches the machine after the notice that closed the job, which the machine never had.
    box.pass_()
    box.settle()
    old = box.send("Request", "Read the draft.")
    box.link(cut="wg mail import")
    box.pass_()
    late = (box.root / "last-import").read_text()
    box.settle()
    box.pass_()
    assert old in late and "error" not in box.worker("mail", "import", stdin=late)
    assert old not in box.worker("mail", "read")
    assert not (box.path / f".wg/specs/{old}.md").exists()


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
    # git there has the right address, but it cannot read it.
    hidden = box.root / "hidden.git"
    origin.rename(hidden)
    refused = box.dispatch(code=2, contains=NO_ACCESS)
    assert "deploy key" in refused and not box.path.exists() and not box.starts()
    hidden.rename(origin)
    # No output, record or log shows a token from the address of origin.
    box.git(box.repo, "remote", "set-url", "origin", SECRET_ORIGIN)
    refused = box.dispatch(code=2, contains=NO_ACCESS)
    records = [path for path in (box.home / ".local/state/work-graph/prepare").iterdir() if path.is_file()]
    assert any(NO_ACCESS in path.read_text() for path in records), records
    assert not any(SECRET in text for text in (refused, *(path.read_text() for path in records)))
    # The two addresses of a mismatch stay out too, also without a scheme.
    other = f"https://example.invalid/owner/{SECRET}.git"
    box.git(box.repo, "remote", "set-url", "origin", other)
    refused = box.dispatch(code=2, contains="is a clone of another repository")
    assert SECRET.lower() not in refused.lower() and "owner/app" not in refused, refused
    assert not any(SECRET.lower() in path.read_text().lower() for path in records)
    # The error text of a wg that failed in another way does not reach the output.
    box.link(raw_error=f"fatal: could not read Password for 'https://{SECRET}@example.invalid'")
    assert SECRET not in box.dispatch(code=2, contains="run wg doctor")
    box.link()
    box.git(box.repo, "remote", "set-url", "origin", ORIGIN)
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


def other_version(box):
    """Two versions of wg do no preparation together, in both directions, and a worker that runs keeps its mail."""
    # The check of release 0.10.0 passes only for the number 1.
    assert box.worker("mail", "version", cwd=box.home).strip() != "1"
    prepare = "host", "prepare-worker"
    refused = box.worker(*prepare, code=2, stdin=json.dumps({"protocol": 1}), cwd=box.home)
    assert "install the same wg on both machines" in refused
    records = box.home / ".local/state/work-graph/prepare"
    assert not records.exists()

    # An update between two tries of a dispatch.
    box.link(cut="wg host prepare-worker")
    box.dispatch(code=2)
    box.ssh_calls()
    box.link(protocol="1")
    refused = box.dispatch(code=2, contains="update wg on that machine")
    assert f"machine {LABEL}" in refused and "wg host prepare-worker" not in box.ssh_calls()
    assert not records.exists() and not box.starts()
    box.link()
    box.dispatch()

    # An update while the worker runs. Its mail goes on.
    box.worker("mail", "read")
    box.link(protocol="1")
    box.pass_()
    box.settle()
    box.pass_()
    job = box.send("Request", "Read the new draft.")
    box.pass_()
    box.worker("mail", "read", contains=f".wg/specs/{job}.md")
    message = read(box.path / f".wg/mail/in/{job}.json")
    assert message["body"]["protocol"] == 1, message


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


def reserved_row(box):
    """Another command changes the path or the state while the machine works. The change stays,
    and the start stops before it uses the old value."""
    other = str(box.path.with_name("another-worktree"))
    set_ = lambda field: [str(box.fixture.launcher), "run", "set", str(box.fixture.core), "a", field]

    def changed(starts, *steps):
        """Change the path during the first step, and the state during the second one. Then put
        the row back."""
        for step, field, value in zip(steps, ("path", "state"), (other, "failed")):
            before = box.row()
            if step == "prepare":
                box.link(during=set_(f"{field}={value}"))
            else:
                box.fake(at=step.split(), during=set_(f"{field}={value}"))
            box.dispatch(code=2, contains="another command changed the job")
            box.during()
            row = box.row()
            assert row[field] == value and box.starts() == starts, (step, field, row, box.starts())
            # The first refusal can come after the steps before this one.
            if before is None or before["step"] != row["step"]:
                before = dict(row, path=str(box.path), state="starting")
            else:
                assert row == dict(before, **{field: value}), (step, row, before)
            box.set(f"{field}={before[field]}")

    changed(0, "prepare", "prepare")
    changed(0, "workspace create", "worktree list")
    assert box.row()["step"] == "workspace" and "agent_name" not in (box.row()["binding"] or {})
    # The agent can start before the change is seen. The next dispatch adopts it.
    for field, value in (("state", "failed"), ("path", other)):
        box.fake(at=["agent", "start"], during=set_(f"{field}={value}"))
        box.dispatch(code=2, contains="another command changed the job")
        box.during()
        assert box.row()[field] == value and box.row()["step"] == "agent" and box.starts() == 1, box.row()
        box.set(f"{field}={dict(state='starting', path=box.path)[field]}")
        if field == "state":
            box.exit_agent()
            write(box.root / "herdr-calls.jsonl", [])
    box.dispatch()
    assert (box.row()["state"], box.starts()) == ("running", 1)

    # The restart looks for the agent first.
    box.worker("mail", "read")
    box.pass_()
    box.exit_agent()
    changed(1, "agent list", "agent list")
    # The repeat of an interrupted restart looks for the agent that the first one started.
    box.fake(at=["agent", "start"], during=set_("state=failed"))
    box.dispatch(code=2, contains="another command changed the job")
    box.during()
    assert (box.row()["state"], box.row()["step"]) == ("failed", "restart-agent"), box.row()
    box.set("state=starting")
    box.exit_agent()
    changed(2, "agent get", "agent get")
    box.dispatch()
    job = box.row()["mail_job"]
    assert (box.row()["state"], box.starts()) == ("running", 3)
    box.worker("mail", "read", contains=job)

    # The next job of a live worker, and of a worker that another model replaces.
    work = box.root / "work-file"
    work.write_text("Read the new draft.")
    for step, flags in (("list", ()), ("send-keys", ("--model", "other"))):
        box.pass_()
        box.settle()
        old = box.row()
        box.fake(at=["agent", step], during=set_("state=failed"))
        box.wg("claim", box.fixture.core, "a", "dispatch", "--send", "--work-file", work, *flags,
               code=2, contains="another command changed the job")
        box.during()
        row = box.row()
        assert (row["state"], row["mail_job"], box.starts()) == ("failed", old["mail_job"], 3), row
        assert "mail_pending" not in row and not box.messages("out", "follow_up"), row
        box.set("state=running")


def overlapping_dispatch(box):
    """A dispatch that lost its job to another one keeps the shared claim of the effort."""
    core = box.fixture.core
    km, plan = read(box.keymap), core / ".wg/plan.json"
    settings = {name: read(plan)["effort"].get(name) for name in ("workspace", "team", "slug")}
    km["collab"] = {"project": km["project"]["id"], "page": "https://page.invalid", "workspace": "shared:one",
                    "name": "Example", "version": 1, "settings": settings,
                    "plan_sha": hashlib.sha256(plan.read_bytes()).hexdigest()}
    write(box.keymap, km)
    claims = []

    def serve(h):
        if h.command == "PUT" and h.path.endswith("/plan"):
            h.rfile.read(int(h.headers["Content-Length"]))
            return h.reply({"version": int(h.headers["If-Match"].strip('"')) + 1})
        if h.path.endswith("/claims/a"):
            if h.command == "DELETE":
                claims.clear()
                h.send_response(204)
                return h.end_headers()
            action = "renewed" if claims else "claimed"
            claims[:] = [{"mine": True, "node": "a", "job": json.loads(h.rfile.read(int(h.headers["Content-Length"])))["job"]}]
            return h.reply({"action": action})
        if h.path.endswith("/claims"):
            return h.reply({"role": "collaborator", "claims": claims})
        return box.service.get(h) if h.command == "GET" else box.service.post(h)

    with ExitStack() as stack:
        for method in ("GET", "POST", "PUT", "DELETE"):
            stack.enter_context(patch.object(Handler, f"do_{method}", serve, create=True))
        # A dispatch that fails alone gives the claim back.
        box.link(lose="wg host prepare-worker")
        box.dispatch("--machine", LABEL, code=2, contains="released a: dispatch did not complete")
        assert not claims
        box.link(during=[str(box.fixture.launcher), "dispatch", str(core), "a", "--run"])
        box.dispatch(code=2, contains="another command changed the job")
        box.during()
        assert box.starts() == 1 and box.row()["state"] == "running" and len(claims) == 1, (box.row(), claims)
        box.worker("mail", "read")
        box.worker("mail", "done", "Completed.")
        with patch.object(box.service, "name", "agents"):
            box.pass_()
        done, = box.messages("in", "worker_done")
        box.wg("done", core, "a", "--failed", "Try again.", "--mail", done["id"])
        assert box.row()["mail_settled"] == done["body"]["job"]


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
    lost_start_reply, unreadable_outbox, cancelled_jobs, closed_offline, read_before_close, closed_unread, late_import, dropped_name, stop_claude,
    close_without_coordinator,
    restart_spec, base_checks, one_preparation, reserved_row, overlapping_dispatch, missing_worktree)} | {"sequence": SEQUENCE}
for part in (replaced_worker, older_worker, older_worker_stop, lost_first_prompt, stop_nameless):
    PARTS[part.__name__] = (partial(part, place="remote"),)
    PARTS[f"{part.__name__}_here"] = (Machines.localize, partial(part, place="local"))

PARTS["other_version"] = (other_version,)


def check(root, binary, settings, part):
    box = Machines(root, binary, settings)
    with patch.object(Handler, "do_POST", lambda h: box.service.post(h)):
        for step in (*PARTS[part], check_locks):
            print(getattr(step, "__name__", part), flush=True)
            step(box)
    assert not box.service.errors, box.service.errors


if __name__ == "__main__":
    with TemporaryDirectory() as temp, fixture_service() as (env, _):
        check(Path(temp).resolve(), Path(sys.argv[1]).resolve(), env, sys.argv[2])

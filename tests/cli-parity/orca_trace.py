#!/usr/bin/env python3
"""Compare native wg's Orca boundary with the pinned main baseline.

Linux also compares process execution and file syscalls made by wg. Inputs
come from local service fixtures and the cases adapted from jobs.py and
automation.py. Use a release-enabled build for the managed rollback case.

To re-record, copy this driver and its golden directory into a checkout of
BASE, build both binaries there, and pass --update. On Linux, add --strace.
CI supplies BASE binaries to capture the Linux system calls on the runner
that compares them. Standalone --strace runs use the checked-in system
calls. All runs compare the other fields with the checked-in snapshots.

A case with "reference": false and a "reason" changed on purpose after BASE: it
is compared with its checked-in record, without system calls. The run fails
when BASE holds that change, so a re-pin records the case again at BASE.

For an intentional candidate change, build the candidate and the pinned
BASE as CI does. Pass --update-candidate --strace --reference-binary and
name each affected --case. Review the output, file and syscall changes.
This records syscall changes relative to BASE for pinned cases and preserves
the BASE pin.
"""

import argparse
import base64
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, suppress
import difflib
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import signal
import shutil
import ssl
import struct
import subprocess
import sys
import tempfile
from threading import BoundedSemaphore
import time
from unittest.mock import patch

sys.dont_write_bytecode = True
from services import Handler, fixture_service

HERE = Path(__file__).resolve().parent
GOLDEN = HERE / "golden/orca"
REPO = HERE.parents[1]
CONTRACT = Path("skills/work-graph/contract.json")
# Assign tokens on first use. Prefixes are fixture-owned to avoid hiding arbitrary text.
IDS = re.compile(r"fixture-id-[a-z0-9-]+|(?i:[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})")
ISO = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|\+00:00)")
SCRATCH = re.compile(r"(?<=/)(?:\.tmp|\.update-)[A-Za-z0-9]{6}(?![A-Za-z0-9])")
SESSION = "orca_session_id:fixture-id-session"
ORCA_TOOLS = {"orca-override", "orca-path"}
SHORT_PROBE_CEILING = 33
LONG_PROBE_CEILING = 125
# A probe first replays the steps before the probed call. They are setup, not measurement. On macos-15-intel a
# replayed `wg dispatch` (about 1 s alone) went over the 20 s case limit while up to 4 probes replayed and about 25
# waited in their probed calls. A replay gets 3 times the case limit; a hang still fails, with the step's output.
PROBE_REPLAY_FACTOR = 3
RELEASE = "9.8.7"
RELEASE_FILES = {"wg": b"#!/bin/sh\nexit 0\n", "skills/work-graph/SKILL.md": b"",
                 "orca-plugin/orca-plugin.json": b"{}\n"}


def read(path):
    return json.loads(path.read_text())


def write(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n")


def digest(data):
    return hashlib.sha256(data).hexdigest()


def page(rows):
    return {"nodes": list(rows), "pageInfo": {"hasNextPage": False, "endCursor": None}}


class Normalize:
    def __init__(self, paths):
        self.paths = sorted(paths.items(), key=lambda item: -len(item[0]))
        self.ids = {}
        self.scratch = {}

    def __call__(self, value):
        if isinstance(value, dict):
            return {self(key): self(item) for key, item in value.items()}
        if isinstance(value, list):
            return [self(item) for item in value]
        if not isinstance(value, str):
            return value
        for original, replacement in self.paths:
            value = value.replace(original, replacement)
        value = ISO.sub("<TIME>", value)
        value = IDS.sub(lambda m: self.ids.setdefault(m[0], f"<ID{len(self.ids) + 1}>"), value)
        return SCRATCH.sub(
            lambda m: self.scratch.setdefault(m[0], f"<SCRATCH{len(self.scratch) + 1}>"), value
        )

    def card(self, body):
        # The saved card hash covers the markdown that wg sent to Linear.
        self.paths.append((digest(body.encode()), digest(self(body).encode())))


def tree(path, name, **fields):
    return dict(id="fixture-id-" + name, repoId="fixture-id-repo", path=str(path),
                branch="wg/sample-" + name, isMainWorktree=False, childWorktreeIds=[], **fields)


def tool(root, name, *argv):
    """Run inside the subprocess, through the same executable lookup as production."""
    root = Path(root)
    case = read(root / "scenario.json")
    args = list(argv)
    op = tuple(args[:2])
    body = args[args.index("--body-file") + 1] if "--body-file" in args else None
    stdin = sys.stdin.buffer.read() if name in ORCA_TOOLS else b""
    event = {"tool": name, "argv": args, "stdin": stdin.decode(errors="surrogateescape")}
    if body and body != "-":
        event["body_file"] = Path(body).read_text()
    calls = root / "calls.jsonl"
    index = os.environ.get("WG_TRACE_PROBE")
    delay = name in ORCA_TOOLS and index is not None and sum(
        json.loads(line)["tool"] in ORCA_TOOLS for line in calls.read_text().splitlines()
    ) == int(index)
    with calls.open("a") as log:
        print(json.dumps(event), file=log)
    if delay:
        started = process_start()
        ceiling = int(os.environ["WG_TRACE_CEILING"])
        write(root / "probe-start", [os.getpid(), started])
        (root / "probe-start").rename(root / "probe")
        time.sleep(max(0, started + ceiling - time.monotonic()))
        (root / "probe-finished").touch()
    if name == "git":
        os.execv("/usr/bin/git", ["git", *args])
    if name == "gh":
        if args[0] == "api" or op == ("auth", "status"):
            print("fixture")
            return 0
        if op == ("pr", "view"):
            print(json.dumps({"state": "MERGED", "baseRefName": "main",
                              "headRefOid": case["head"], "commits": [{}],
                              "url": "https://example.invalid/pr/1"}))
            return 0
        if op == ("repo", "view"):
            print("fixture repository lookup unavailable", file=sys.stderr)
            return 1
    if name == "st":
        return 0
    assert name in ORCA_TOOLS, (name, args)

    mode = case["name"]
    if args == ["--version"]:
        print("orca fixture")
        return 0
    plan, work, check = (root / part for part in ("sample-core", "work", "check"))
    core = tree(plan, "core", displayName="Old name")
    child = tree(work, "child", parentWorktreeId=core["id"])
    if mode.startswith("dispatch"):
        child["branch"] = "wg/sample-spike-a"
    if op == ("worktree", "list"):
        child_exists = mode != "dispatch-fresh" or (root / "child-created").exists()
        result = {"worktrees": [core, child] if child_exists else [core], "truncated": False}
    elif op == ("worktree", "show"):
        result = {"worktree": core}
    elif op == ("worktree", "create"):
        if mode == "join":
            subprocess.run(["/usr/bin/git", "worktree", "add", "-qb", "wg/sample-core",
                            plan], cwd=work, check=True)
            result = {"worktree": core}
        elif mode == "dispatch-fresh":
            (root / "child-created").touch()
            result = {"worktree": child}
        else:
            result = {"worktree": tree(check, "health")}
    elif op in (("worktree", "set"), ("worktree", "rm")):
        result = {}
    elif op == ("orchestration", "worker-start"):
        if mode == "dispatch-replay" and "--retry-request" not in args:
            print(json.dumps({"ok": False, "error": {"message": "lost reply", "data": {
                "recovery": {"orchestrationRequestId": "fixture-id-replay"}}}}))
            return 1
        if "--retry-request" in args:
            assert args[-1] == "fixture-id-replay", args
        if mode in {"dispatch-refused", "dispatch-ok-false", "dispatch-stop-unknown"}:
            code = "stop_unknown" if mode.endswith("stop-unknown") else "fixture_refused"
            print(json.dumps({"ok": False, "result": {}, "error": {
                "code": code, "message": code}}))
            return int(mode != "dispatch-ok-false")
        result = {"dispatchId": "fixture-id-dispatch", "taskId": "fixture-id-task",
                  "runId": "fixture-id-run", "workspace": child["id"]}
    elif op == ("orchestration", "inbox"):
        result = {"messages": [{"id": "fixture-id-ask", "type": "question", "subject": "Choose",
                                "from": "fixture-id-dispatch", "body": "Which option?"}]}
    elif op == ("orchestration", "reply"):
        result = {"message": {"id": "fixture-id-answer"}}
    elif op == ("orchestration", "send"):
        result = {"message": {"id": "fixture-id-sent"}, "dispatchId": "fixture-id-dispatch"}
    elif op == ("agent", "list"):
        if mode == "wake-timeout" and not delay:
            time.sleep(34)
            raise AssertionError("wg did not stop the timed Orca call")
        result = {"agents": [
            {"orcaSessionId": ident, "path": str(root / folder), "agent": "codex",
             "kind": "terminal", "state": "done", "updatedAt": int(time.time() * 1000),
             "worktreeId": "fixture-id-repo::" + str(root / folder), "paneKey": "tab:leaf"}
            for ident, folder in [(SESSION, "sample-core"), ("orca_session_id:fixture-id-two", "two-core"),
                                  ("orca_session_id:fixture-id-three", "three-core")]
        ] if mode == "agents" else []}
    elif op == ("terminal", "list"):
        result = {"terminals": [{"worktreeId": "fixture-id-repo::" + str(plan), "connected": True, "writable": True,
                                 "tabId": "tab", "leafId": "leaf", "handle": "fixture-id-terminal"}]}
    elif op == ("terminal", "read"):
        result = {"terminal": {"source": "screen", "tail": ["Ready for input"]}}
    elif op == ("agent", "installed"):
        result = {"agents": [{"id": "codex", "default": True}]}
    elif op == ("automations", "create"):
        result = {"automation": {"id": "fixture-id-schedule"}}
    elif op == ("automations", "show"):
        result = {"automation": {"enabled": False}}
    elif op == ("plugin", "list"):
        result = {"plugins": []}
    else:
        raise AssertionError(args)
    print(json.dumps({"ok": True, "result": result}))
    return 0


def ws_read(stream):
    first, second = stream.read(2)
    size = second & 127
    if size == 126:
        size = int.from_bytes(stream.read(2), "big")
    elif size == 127:
        size = int.from_bytes(stream.read(8), "big")
    mask = stream.read(4)
    body = bytes(byte ^ mask[i % 4] for i, byte in enumerate(stream.read(size)))
    assert first == 0x81, first
    return json.loads(body)


def ws_send(stream, value):
    data = json.dumps(value).encode()
    stream.write(b"\x81\x7e" + struct.pack("!H", len(data)) + data)
    stream.flush()


class Service:
    def __init__(self, fixture):
        self.fixture = fixture
        self.name = fixture.name
        self.status = {"name": "Done" if self.name == "cleanup" else "Ready", "type": "unstarted"}
        self.messages = []
        self.errors = []
        self.labels = []

    def get(self, h):
        if h.headers.get("Upgrade", "").lower() == "websocket":
            return self.websocket(h)
        if h.path == "/api/status":
            return h.reply({"human": "Human", "workspaces": [
                {"id": "shared:one", "role": "collaborator", "name": "Example",
                 "owner": "Owner", "projectId": "project"}]})
        if h.path.endswith("/claims"):
            return h.reply({"role": "collaborator", "claims": []})
        if h.path.endswith("/presence"):
            return h.reply({"waiting": 0})
        if h.path.endswith("/plan"):
            if self.name != "join" or h.headers.get("If-None-Match"):
                h.send_response(304)
                return h.end_headers()
            return h.reply({"version": 1, "writer": "Owner", "plan": self.fixture.plan,
                            "keymap": self.fixture.keymap})
        if h.path == "/healthz":
            return h.reply({"ok": True})
        if h.path == "/api/config":
            return h.reply({"auth": True, "contract": self.fixture.page_contract})
        return h.send_error(404)

    def websocket(self, h):
        h.close_connection = True
        h.protocol_version = "HTTP/1.1"
        accept = h.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        h.send_response(101)
        h.send_header("Upgrade", "websocket")
        h.send_header("Connection", "Upgrade")
        h.send_header("Sec-WebSocket-Accept", base64.b64encode(hashlib.sha1(accept.encode()).digest()).decode())
        h.end_headers()
        first = ws_read(h.rfile)
        if self.name == "next":
            assert first["type"] == "hello", first
            ws_send(h.wfile, {"v": 1, "type": "reply", "id": "fixture-id-page-ask",
                              "payload": {"key": "a", "issue": "EX-1", "ask": "fixture-id-ask",
                                          "body": "Reply for <plan>".replace("<plan>", str(self.fixture.core))}})
            return
        assert self.name == "agents" and first["type"] == "agents", first
        ids = [row["id"] for row in first["payload"]["agents"]]
        self.messages.append(ids)
        reply = {"v": 1, "type": "agent-reply", "project": {"id": first["project"]["id"]},
                 "payload": {"id": "fixture-id-page-reply", "body": "Review the changes."}}
        if SESSION in ids:
            reply["payload"]["agent"] = SESSION
        else:
            reply["type"] = "noop"
        ws_send(h.wfile, reply)
        if SESSION in ids:
            self.messages.append(ws_read(h.rfile)["payload"])
        elif h.rfile.peek(1):
            # A page refuses a `state` without `hello`. If it only drops the connection, wg must send the agents again.
            assert ws_read(h.rfile)["type"] == "state"
            reason = struct.pack("!H", 1008) + b"send hello first"
            h.wfile.write(bytes([0x88, len(reason)]) + reason)
            h.wfile.flush()

    def post(self, h):
        req = json.loads(h.rfile.read(int(h.headers["Content-Length"])))
        query, v = req["query"], req["variables"]
        states = page(dict(row, id=row["name"], name=row["name"].replace("{name}", "Human"))
                      for row in self.fixture.statuses)
        labels = page({"name": "agent:" + a, "id": a} for a in ("codex", "claude", "coordinator"))
        team = {"id": "team", "key": "EX", "states": states, "labels": labels}
        project = {"id": "project", "name": "Example", "teams": page([team]),
                   "issues": page([]), "labels": page([]),
                   "projectMilestones": page([{"id": "milestone", "name": "Build",
                                               "description": "target main · ship to ?"}])}
        issues = [{"id": row["id"], "identifier": row["identifier"], "state": self.status if key == "a"
                   else {"name": "Todo", "type": "unstarted"}, "labels": page(self.labels if key == "a" else []),
                   "relations": page([]), "project": {"id": "project"}, "team": team,
                   "title": "Add a file", "description": "Fixture issue"}
                  for key, row in self.fixture.keymap["nodes"].items()]
        if "issueUpdate(" in query:
            fields = v.get("i", {})
            if "stateId" in fields:
                self.status = next({"name": s["name"], "type": s["type"]}
                                   for s in states["nodes"] if s["id"] == fields["stateId"])
            if fields.get("addedLabelIds"):
                self.labels = [{"id": "codex", "name": "agent:codex"}]
            if fields.get("removedLabelIds"):
                self.labels = []
            data = {"issueUpdate": {"success": True, "issue": issues[0]}}
        elif "commentUpdate(" in query:
            self.fixture.normalize.card(v["i"]["body"])
            data = {"commentUpdate": {"success": True, "comment": {"id": "comment"}}}
        elif "commentCreate(" in query:
            self.fixture.normalize.card(v["i"]["body"])
            data = {"commentCreate": {"success": True, "comment": {"id": "comment"}}}
        elif "issueLabels(" in query:
            data = {"issueLabels": labels}
        elif "issueLabelCreate(" in query:
            data = {"issueLabelCreate": {"issueLabel": {"id": v["i"]["name"]}}}
        elif "attachmentLinkGitHubPR(" in query:
            data = {"attachmentLinkGitHubPR": {"success": True}}
        elif "attachmentCreate(" in query:
            data = {"attachmentCreate": {"success": True}}
        elif "issueRelationCreate(" in query:
            data = {"issueRelationCreate": {"success": True}}
        elif "issues(first:25" in query:
            data = {"issues": page(i for i in issues if i["id"] in v["ids"])}
            if "issue(id:$id)" in query:
                issue = next(i for i in issues if i["id"] == v["id"])
                data["issue"] = {"description": issue["description"], "project": {"labels": project["labels"]}}
        elif "issues(first:" in query and "project(" not in query:
            data = {"issues": page([])}
        elif "projectStatuses{" in query:
            data = {"projectStatuses": page([]), "project": {"status": {"type": "started"}}}
        elif "project(" in query or "teams(filter:" in query:
            data = {"project": project, "teams": page([team])}
        elif "team(id:" in query:
            data = {"team": team}
        elif "issue(id:" in query:
            issue = next(i for i in issues if v["id"] in (i["id"], i["identifier"]))
            data = {"issue": dict(issue, attachments=page([]))}
        elif "viewer" in query:
            data = {"viewer": {"id": "viewer"}}
        elif "organization{" in query:
            data = {"organization": {"subscription": {"type": "paid"}}}
        else:
            self.errors.append(query)
            return h.send_error(400)
        h.reply({"data": data})


def process_start():
    """Find the kernel's process start time on the monotonic clock."""
    if sys.platform == "linux":
        # /proc/self/stat field 22 gives the start time in ticks since boot.
        fields = Path("/proc/self/stat").read_text().rsplit(")", 1)[1].split()
        since_boot = int(fields[19]) / os.sysconf("SC_CLK_TCK")
        age = time.clock_gettime(time.CLOCK_BOOTTIME) - since_boot
    else:
        import ctypes as c

        # Darwin's proc_bsdinfo ends with a seconds/microseconds pair.
        class ProcBSDInfo(c.Structure):
            _fields_ = [("ids", c.c_uint32 * 12), ("names", c.c_char * 48),
                        ("tty", c.c_uint32 * 6), ("seconds", c.c_uint64), ("micros", c.c_uint64)]

        info = ProcBSDInfo()
        proc_pidtbsdinfo = 3
        size = c.CDLL(None).proc_pidinfo(os.getpid(), proc_pidtbsdinfo, 0, c.byref(info), c.sizeof(info))
        assert size == c.sizeof(info), "cannot read the Orca fixture process start"
        age = time.time() - info.seconds - info.micros / 1e6
    return time.monotonic() - age


def survival_class(ceiling):
    return f"none below {ceiling}s"


def timeout_class(elapsed):
    # Allow for process creation and the observer's polling interval.
    if 2.6 <= elapsed <= 3.9:
        return "3s"
    if 29.5 <= elapsed <= 31.0:
        return "30s"
    return f"{elapsed:.1f}s"


def measure_timeout(root, command, env, cwd, index, ceiling):
    """Observe when the selected Orca process exits or survives the probe."""
    env = env | {"WG_TRACE_PROBE": str(index), "WG_TRACE_CEILING": str(ceiling)}
    with subprocess.Popen(command, env=env, cwd=cwd, stdin=subprocess.DEVNULL,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                          start_new_session=True) as wg:
        if group := os.environ.get("WG_TRACE_GROUP_FILE"):
            # wg has its own session: the watchdog in probe_timeouts ends it too if it must kill the probe.
            Path(group).write_text(str(wg.pid))
        deadline = time.monotonic() + 50
        marker = root / "probe"
        try:
            while time.monotonic() < deadline:
                if marker.exists():
                    pid, started = read(marker)
                    if ready := os.environ.get("WG_TRACE_READY_FILE"):
                        Path(ready).touch()
                    break
                assert wg.poll() is None, "wg exited before the selected Orca call"
                time.sleep(.02)
            else:
                raise AssertionError("the selected Orca call did not start")
            deadline = started + ceiling + 15
            while time.monotonic() < deadline:
                if (root / "probe-finished").exists():
                    return survival_class(ceiling)
                try:
                    os.kill(pid, 0)
                except ProcessLookupError:
                    if (root / "probe-finished").exists():
                        return survival_class(ceiling)
                    return timeout_class(time.monotonic() - started)
                time.sleep(.02)
            raise AssertionError("the selected Orca call outlived the probe")
        finally:
            try:
                wg.wait(timeout=max(.1, deadline - time.monotonic()))
            except subprocess.TimeoutExpired:
                os.killpg(wg.pid, signal.SIGKILL)
                wg.wait()


def snapshot(directory, skip=()):
    result = {}
    for path in sorted(directory.rglob("*")):
        if any(part in skip for part in path.relative_to(directory).parts):
            continue
        if path.is_symlink():
            value = {"symlink": os.readlink(path)}
        elif path.is_file():
            data = path.read_bytes()
            try:
                value = data.decode()
            except UnicodeDecodeError:
                value = {"sha256": digest(data)}
        else:
            continue
        result[str(path)] = (path.lstat().st_mtime_ns, value)
    return result


def stage_binary(binary, destination):
    try:
        os.link(binary, destination)
    except OSError:
        shutil.copy2(binary, destination)


def managed_launcher(home, binary, env):
    version = subprocess.check_output([binary, "--version"], env=env, text=True).split()
    assert version[:2] == ["wg", RELEASE], (
        "build with WG_RELEASE_VERSION=9.8.7 WG_RELEASE_REPOSITORY=fixture/release"
    )
    target = version[2]
    signed = read(GOLDEN / "rollback-signatures.json")
    root = home / ".local/share/work-graph"
    active, previous = (Path("versions") / f"{value}-{target}" for value in (RELEASE, "9.8.6"))
    (root / active).mkdir(parents=True)
    stage_binary(binary, root / active / "wg")
    for file, content in RELEASE_FILES.items():
        path = root / previous / file
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
    (root / previous / "wg").chmod(0o755)
    manifest = {"schema": 1, "version": "9.8.6", "target": target, "commit": "a" * 40,
                "sha256": "b" * 64, "public_key": signed["public_key"],
                "files": {name: digest(data) for name, data in RELEASE_FILES.items()}}
    (root / previous / "manifest.json").write_bytes(json.dumps(manifest, sort_keys=True).encode())
    (root / previous / "manifest.sig").write_bytes(bytes.fromhex(signed[target]))
    (root / previous / "signer").write_text(signed["public_key"])
    (root / "current").symlink_to(active)
    (root / "previous").symlink_to(previous)
    launcher = home / ".local/bin/wg"
    launcher.parent.mkdir()
    launcher.symlink_to(root / "current/wg")
    return launcher, target


class Fixture:
    def __init__(self, root, binary, case, settings, contract):
        name = case["name"]
        self.root = root
        self.name = name
        self.page_contract = digest(contract)[:12]
        self.statuses = json.loads(contract)["setup"]["statuses"]
        self.core, self.home, self.work, self.tools, self.check, self.temp = (
            root / part for part in ("sample-core", "home", "work", "bin", "check", "temp")
        )
        for directory in (self.home, self.work, self.tools, self.check, self.temp):
            directory.mkdir()
        config = self.home / "config.json"
        self.env = dict(settings, HOME=str(self.home), PATH=str(self.tools), WG_CONFIG=str(config),
                        TMPDIR=str(self.temp), TZ="UTC", LC_ALL="C", WG_UPDATE="off",
                        PYTHONDONTWRITEBYTECODE="1",
                        GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null",
                        GIT_AUTHOR_DATE="2000-01-01T00:00:00Z",
                        GIT_COMMITTER_DATE="2000-01-01T00:00:00Z",
                        ORCA_AGENT_SESSION_ID=SESSION,
                        WG_DEFAULT_LINK_TOKEN="fixture-token", WG_LINK="off")
        if not case.get("orca_path"):
            self.env["ORCA_CLI_COMMAND"] = str(root / "override" / "orca")
        write(config, {"human": "Human", "github_user": "fixture",
                       "worker_settings": {"codex": {"features": {"worker": True}}},
                       "workspaces": [{"id": "default", "team": "EX", "page_url": "https://page.invalid"}],
                       "agent_replies": True})
        wrappers = {self.tools / executable: executable for executable in ("gh", "git", "st")}
        wrappers.update({self.tools / "orca": "orca-path", root / "override" / "orca": "orca-override"})
        for path, executable in wrappers.items():
            path.parent.mkdir(exist_ok=True)
            path.write_text(f"#!{sys.executable}\nimport sys\nsys.path.insert(0, {str(HERE)!r})\n"
                            "from orca_trace import tool\n"
                            f"raise SystemExit(tool({str(root)!r}, {executable!r}, *sys.argv[1:]))\n")
            path.chmod(0o755)
        if name == "update-rollback":
            self.launcher, target = managed_launcher(self.home, binary, self.env)
        else:
            target = None
            install = root / "install"
            for resource in ("skills/work-graph/SKILL.md", "orca-plugin/orca-plugin.json"):
                path = install / resource
                path.parent.mkdir(parents=True, exist_ok=True)
                path.touch()
            stage_binary(binary, install / "wg")
            self.launcher = self.tools / "wg"
            self.launcher.symlink_to(install / "wg")
        self.git("init", "-q", "-b", "main")
        self.git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                 "commit", "--allow-empty", "-qm", "base")
        head = self.git("rev-parse", "HEAD").strip()
        self.git("update-ref", "refs/remotes/origin/main", head)
        trunk = subprocess.check_output(["/usr/bin/git", "hash-object", "-w", "--stdin"],
                                        cwd=self.work, env=self.env, input=b"main").decode().strip()
        self.git("update-ref", "refs/stax/trunk", trunk)
        (self.work / ".git/info/exclude").write_text("\n/.codex/config.toml\n")
        self.git("switch", "-qc", "wg/sample-spike-a" if name.startswith("dispatch") else "wg/sample-child")
        write(root / "scenario.json", {"name": self.name, "head": head})
        self.plan = read(HERE / "fixture/.wg/plan.json")
        self.plan["effort"]["slug"] = "sample"
        self.keymap = read(HERE / "fixture/.wg/keymap.json")
        self.keymap["nodes"].update(merge={"id": "issue-merge", "identifier": "EX-2"},
                                    ship={"id": "issue-ship", "identifier": "EX-3"})
        self.keymap["run"] = {"effort": {}, "nodes": {}}
        if self.name.startswith("dispatch"):
            self.plan["nodes"][0]["kind"] = "spike"
            del self.plan["nodes"][0]["lane"]
            self.keymap["run"]["nodes"]["a"] = {
                "legacy.empty": "", "unknown:key": "kept", "run_id": "fixture-id-old-run"}
            self.keymap["run"]["effort"]["wave"] = "a"
        if self.name == "claim-send":
            (root / "work-file").write_text("Review the changes.\n")
        if self.name in WORKER_ROW_CASES:
            self.keymap["run"]["nodes"].setdefault("a", {}).update(
                branch="wg/sample-child", parent="main", lower="main", pr="1",
                dispatch="fixture-id-dispatch", agent="codex", path=str(self.work),
                worktree="fixture-id-child")
            self.keymap["run"]["nodes"]["a"].update(case.get("row", {}))
        if self.name == "next":
            self.env["WG_LINK"] = "on"
            self.keymap["run"]["nodes"]["a"].update(state="running", job="work", run_id="fixture-id-run")
        if "legacy" in case:
            rows = self.keymap["run"]["nodes"]
            rows["a"] = case["legacy"] | rows["a"]
        if self.name != "join":
            self.git("worktree", "add", "-qb", "wg/sample-core", str(self.core))
            self.save_effort(self.core)
        if self.name == "agents":
            self.env["WG_LINK"] = "on"
            self.save_effort(root / "two-core")
            self.save_effort(root / "three-core")
        self.plans = [self.core, root / "two-core", root / "three-core"]
        self.managed = self.home / ".local/share/work-graph" if target else None
        self.normalize = Normalize({
            str(self.home): "<HOME>", str(root): "<TMP>",
            str(HERE): "<HARNESS>", settings["SSL_CERT_FILE"]: "<CERT>",
            **{digest(os.fsencode(plan)): f"<PLAN_HASH{i}>" for i, plan in enumerate(self.plans, 1)},
            **({target: "<TARGET>"} if target else {}),
        })

    def git(self, *args):
        return subprocess.check_output(["/usr/bin/git", *args], cwd=self.work, text=True, env=self.env)

    def save_effort(self, directory):
        folder = directory / ".wg"
        folder.mkdir(parents=True)
        write(folder / "plan.json", self.plan)
        write(folder / "keymap.json", self.keymap)

    def files(self):
        files = {path: value for directory in [*self.plans, self.home / ".local/state/work-graph"]
                 for path, value in snapshot(directory).items()}
        if self.managed:
            files.update(snapshot(self.managed, skip=("versions",)))
        return files

    def run(self, args, limit, tracer, probe=None):
        log = self.root / "calls.jsonl"
        log.write_text("")
        prefix = self.root / "syscalls"
        before = self.files()
        argv = [str(self.launcher), *(arg.replace("{plan}", str(self.core))
                 .replace("{work}", str(self.work)).replace("{tmp}", str(self.root)) for arg in args)]
        if probe is not None:
            return measure_timeout(self.root, argv, self.env, self.work, *probe)
        command = ([tracer, "-ff", "-s", "131072", "-yy", "-e", "trace=%file,%process",
                    "-o", str(prefix)] if tracer else []) + argv
        proc = subprocess.run(command, env=self.env, cwd=self.work, stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=limit)
        calls = [json.loads(line) for line in log.read_text().splitlines()]
        processes = [{"tool": event["tool"], "argv": self.normalize(event["argv"])} for event in calls]
        orca = []
        for event in calls:
            if event["tool"] not in ORCA_TOOLS:
                continue
            call = {"argv": self.normalize(event["argv"]),
                    "stdin_sha256": digest(self.normalize(event["stdin"]).encode(errors="surrogateescape")),
                    "lookup": event["tool"]}
            if "body_file" in event:
                call["body_file_sha256"] = digest(self.normalize(event["body_file"]).encode())
            orca.append(call)
        after = self.files()
        files = {path: data for path, (_, data) in after.items() if after[path] != before.get(path)}
        files.update({path: None for path in before.keys() - after.keys()})
        wake_state = str(self.home / ".local/state/work-graph/wake.json")
        if files.get(wake_state):
            files[wake_state] = {key: ["<TIME>" for _ in starts]
                                 for key, starts in json.loads(files[wake_state]).items()}
        if self.managed:
            record = str(self.managed / "update-work")
            if files.get(record):
                scratch, _, _ = files[record].split()
                files[record] = f"{self.managed}/{scratch} <DEVICE> <INODE>"
        rows = {}
        for directory in self.plans:
            keymap = directory / ".wg/keymap.json"
            if keymap.exists():
                rows[str(directory)] = read(keymap).get("run", {})
        stdout = self.normalize(proc.stdout)
        if self.name == "doctor":
            stdout = re.sub(rf"(?m)^(ok page: https://page\.invalid, contract ){self.page_contract}$",
                            r"\g<1><CONTRACT>", stdout)
        tick_warning = ("warn tick: not installed (wg tick --install)" if sys.platform == "darwin"
                        else "warn tick: wg tick --install uses launchd (macOS); schedule wg tick another way")
        stdout = stdout.replace(tick_warning, "warn tick: not configured on this runner")
        trace = {"command": args, "exit": proc.returncode, "orca": orca, "processes": processes,
                 "stdout": stdout, "stderr": self.normalize(proc.stderr),
                 "files": self.normalize(dict(sorted(files.items()))), "run": self.normalize(rows)}
        if tracer:
            groups = syscall_trace(prefix, self.normalize, self.env["SSL_CERT_FILE"])
            trace["strace"] = case_syscalls(self.name, groups)
        return trace


# Dynamic loader and TLS discovery paths vary with the Linux image.
LOADER_DIRS = ("/usr/lib/", "/lib/", "/lib64/")
SYSTEM_PROBES = {
    "/etc/gnutls/config", "/etc/ld.so.cache", "/etc/ld.so.preload", "/etc/localtime",
    "/proc/self/maps", "/proc/sys/crypto/fips_enabled", "/etc/pki/tls/certs",
    "/etc/security/certificates", "/etc/ssl/cert.pem", "/etc/ssl/certs",
    "/etc/ssl/openssl.cnf", "/usr/local/share/ca-certificates", "/usr/local/share/certs",
    "/var/ssl", "/usr/local/ssl", "/usr/local/openssl", "/usr/local/etc/openssl", "/usr/lib/ssl",
    "/usr/local/share",
}
PATH_ARG = re.compile(r'"(?:[^"\\]|\\.)*"|(?<!AT_FDCWD)</[^<>]+>')
CALL = re.compile(r"^(\w+)\((.*)\)\s+=\s+(.+)$")
FORKS = {"clone", "clone3", "fork", "vfork"}


def syscall_trace(prefix, normalize, certificate):
    records = {}
    parents = {}
    for path in prefix.parent.glob(prefix.name + ".*"):
        pid = int(path.suffix[1:])
        records[pid] = [match.groups() for line in path.read_text().splitlines()
                        if (match := CALL.match(line))]
        for call, args, result in records[pid]:
            if call in FORKS and result.isdecimal():
                parents[int(result)] = (pid, "CLONE_THREAD" in args)
        path.unlink()
    root = prefix.parent
    main = min(records)
    # Named scratch files passed by argv remain visible. Capture buffers may be
    # anonymous O_TMPFILE files or named files that tempfile unlinks immediately.
    temp = str(root / "temp")
    passed_files = {part[1:-1] for calls in records.values() for call, args, _ in calls
                    if call in {"execve", "execveat"} for part in PATH_ARG.findall(args)
                    if part[1:-1].startswith(temp + "/")}
    owner = {}
    groups = []
    thread_events = []
    for pid, calls in sorted(records.items()):
        parent, thread = parents.get(pid, (main, False))
        # The first exec in the root process is wg itself. A fork below it
        # retains wg's file access only up to its first exec.
        external = owner.get(parent) if pid != main else None
        events = []
        for call, args, result in calls:
            if call in FORKS or call in {"exit", "exit_group", "wait4", "waitid"}:
                continue
            paths = [part[1:-1] for part in PATH_ARG.findall(args) if part[1:-1]]
            outcome = result.split()[1] if result.startswith("-1 ") else "ok"
            if call.startswith("execve"):
                # Git may exec its own implementation tools, which vary with
                # Git releases. Keep wg's exec and the fixture's entry to Git.
                if external != "/usr/bin/git":
                    events.append(f"{call} {json.dumps(normalize(paths), ensure_ascii=False)} {outcome}")
                if pid != main and outcome == "ok" and paths:
                    external = paths[0]
                continue
            if external:
                continue
            if call == "fstat" or "AT_EMPTY_PATH" in args and '""' in args:
                # Descriptor-only metadata calls do not access another path.
                continue
            paths = [p for p in paths if p != certificate and p not in SYSTEM_PROBES
                     and not p.startswith(LOADER_DIRS)
                     and not p.startswith(("/etc/ssl/certs/", "/usr/share/ca-certificates/"))
                     and not re.fullmatch(r"/proc/\d+/maps", p)]
            if not paths:
                continue
            if paths == [temp] and "O_TMPFILE" in args:
                continue
            if all(p not in passed_files and p.startswith(temp + "/") and
                   re.fullmatch(r"\.tmp[A-Za-z0-9]{6}|#\d+(?: \(deleted\))?", Path(p).name)
                   for p in paths):
                continue
            if (call in {"stat", "lstat", "newfstatat", "statx"}
                    and paths == [str(root / "home/.local/state/work-graph/hosts.json")]):
                continue
            # Open flags distinguish reads, probes and writes of the same path.
            flags = re.findall(r"\bO_[A-Z0-9_]+\b", args)
            suffix = " ".join([*flags, outcome])
            events.append(f"{call} {json.dumps(normalize(paths), ensure_ascii=False)} {suffix}")
        owner[pid] = external
        if thread and not external:
            thread_events.extend(events)
        elif events:
            groups.append(events)
    if thread_events:
        groups.append(sorted(thread_events))
    return groups


def case_syscalls(name, groups):
    if name == "update-rollback":
        return without_rollback_refresh(groups)
    if name == "doctor":
        # Doctor also checks for the optional agent CLIs in the fixture's PATH.
        probes = ['statx ["<TMP>/bin/claude"] ENOENT', 'statx ["<TMP>/bin/codex"] ENOENT']
        parent = groups[0]
        for start in range(len(parent)):
            end = start + len(probes)
            if parent[start:end] == probes:
                return [parent[:start] + parent[end:], *groups[1:]]
    return groups


def without_rollback_refresh(groups):
    # A successful rollback can launch a skill refresh after switching versions.
    # Match only its exact child and the parent's three stdio redirects.
    program = "<HOME>/.local/share/work-graph/current/wg"
    refresh = [f'execve {json.dumps([program, program, "--wg-skills-update"])} ok']
    redirects = ['openat ["/dev/null"] O_RDONLY O_CLOEXEC ok',
                 'openat ["/dev/null"] O_WRONLY O_CLOEXEC ok',
                 'openat ["/dev/null"] O_WRONLY O_CLOEXEC ok']
    count = len(redirects)
    if len(groups) > 1 and groups[-1] == refresh and groups[0][-count:] == redirects:
        return [groups[0][:-count], *groups[1:-1]]
    return groups


def run_case(case, binary, tracer, probe=None, *, contract):
    connect = Handler.do_CONNECT

    def connect_fixture(handler):
        try:
            connect(handler)
        except (ssl.SSLEOFError, BrokenPipeError, ConnectionResetError):
            # A cancelled request can close the disposable proxy before TLS.
            pass

    with tempfile.TemporaryDirectory() as tmp, fixture_service() as (settings, _):
        fixture = Fixture(Path(tmp).resolve(), binary, case, settings, contract)
        service = Service(fixture)
        with (
            patch.object(Handler, "do_CONNECT", connect_fixture),
            patch.object(Handler, "do_GET", lambda h: service.get(h)),
            patch.object(Handler, "do_POST", lambda h: service.post(h)),
        ):
            traces = []
            limit = case.get("limit", 20) * (PROBE_REPLAY_FACTOR if probe else 1)
            for step, args in enumerate(case["commands"]):
                if probe and step == probe[0]:
                    return fixture.run(args, None, None, probe=probe[1:])
                try:
                    traces.append(fixture.run(args, limit, tracer))
                except subprocess.TimeoutExpired as error:
                    replay = " (a replayed step before the probed call)" if probe else ""
                    # TimeoutExpired keeps bytes, even for text=True.
                    def tail(data):
                        return (data or b"").decode(errors="replace")[-2000:]
                    raise RuntimeError(f"{case['name']} step {step + 1}{replay}: wg {shlex.join(args)} did not exit in {limit:g} s; "
                                       f"stdout: {tail(error.stdout)!r}; stderr: {tail(error.stderr)!r}") from None
        assert not service.errors, service.errors
        calls = Counter(tuple(call["argv"][:2]) for trace in traces for call in trace["orca"])
        assert [trace["exit"] for trace in traces] == case["exit"], [
            (t["exit"], t["stdout"], t["stderr"]) for t in traces
        ]
        for command, count in case.get("orca", {}).items():
            assert calls[tuple(command.split())] == count, (case["name"], calls, command, count)
        if case["name"] == "agents":
            assert len(service.messages) == 4 and any(row.get("status") == "delivered"
                   for row in service.messages if isinstance(row, dict)), service.messages
        return traces


# `wg run set` keeps unknown fields, so an Orca row can have these fields with their own meaning.
# Only a stored herdr row places a worker with them. A case with a worker row must not change.
LEGACY_FIELDS = {"machine": "previous-office", "mail_job": "0123456789ab", "mail_settled": "ba9876543210"}
WORKER_ROW_CASES = {"cleanup", "move-merged", "doctor", "next", "claim-send"}
# A `host` field has older effects of its own, so compare these with a row that has only that field.
LEGACY_HOST_CASES = (
    ("dispatch-fresh", {}),
    ("dispatch-replay", {}),
    ("claim-send", {}),
    ("claim-send", {"commands": [["claim", "{plan}", "a", "review", "--work-file", "{tmp}/work-file"]], "orca": {}}),
    ("claim-send", {"commands": [["dispatch", "{plan}", "a", "--run"]], "exit": [1], "orca": {},
                    "row": {"state": "failed"}}),
    ("claim-send", {"commands": [["mail", "send", "{plan}", "a", "--subject", "Request", "--body-file",
                                  "{tmp}/work-file"]], "exit": [2], "orca": {}, "row": {"state": "failed"}}),
    # With a `host` field, `wg done` settles the `mail_job` of any row. The other fields do nothing.
    ("claim-send", {"commands": [["done", "{plan}", "a", "--dispatch", "fixture-id-dispatch"]], "exit": [1],
                    "orca": {}, "row": {"state": "running", "step": "receipt", "job": "work",
                                          "path": "../sample-core"},
                    "without": "mail_job"}),
    ("claim-send", {"commands": [["verify", "{plan}", "a"]], "exit": [1], "orca": {}}),
    ("next", {}),
)


def check_legacy_fields(runs, cases, contract):
    changed = []

    def compare(case, binary, expected, host):
        name = f"{case['name']} {case['commands'][0][0]}"
        fields = {field: value for field, value in LEGACY_FIELDS.items() if field != case.get("without")}
        legacy = run_case(dict(case, legacy=fields | host), binary, None, contract=contract)
        text = json.dumps(legacy, ensure_ascii=False)
        assert "previous-office" in text, f"{name}: the fixture has no legacy fields"
        # The fields stay in the saved rows, and nowhere else.
        for field, value in LEGACY_FIELDS.items():
            text = re.sub(rf' *\\"{field}\\": \\"{value}\\",\\n', "", text)
            text = re.sub(rf'\\?"{field}\\?": \\?"{value}\\?", ', "", text)
        changed.extend(difference(expected, json.loads(text), f"{name} with legacy fields {host}"))

    for name, binary, traces in runs:
        if name in WORKER_ROW_CASES:
            compare(cases[name], binary, [{key: value for key, value in trace.items() if key != "strace"}
                                          for trace in traces], {})
        for case, options in LEGACY_HOST_CASES:
            if case == name:
                case, host = cases[name] | options, {"host": "herdr"}
                compare(case, binary, run_case(dict(case, legacy=host), binary, None, contract=contract), host)
    if changed:
        raise SystemExit("".join(changed))


def probe_timeouts(runs, expected):
    limits = {(name, step, index): call["timeout_class"]
              for name, traces in expected.items()
              for step, trace in enumerate(traces) for index, call in enumerate(trace["orca"])}
    short, long = [], []
    for name, binary, traces in runs:
        for step, trace in enumerate(traces):
            for index, call in enumerate(trace["orca"]):
                if limits.get((name, step, index)) in {"3s", "30s"}:
                    short.append((name, binary, step, index, call, SHORT_PROBE_CEILING))
                else:
                    long.append((name, binary, step, index, call, LONG_PROBE_CEILING))

    # Concurrent fixture setup competes for CPU with the timed prefix commands.
    # Release the slot once the selected call starts so its stall still overlaps other probes.
    preparing = BoundedSemaphore(4)
    case_limits = {case["name"]: case.get("limit", 20) for case in read(GOLDEN / "cases.json")}

    def observe(task):
        name, binary, step, index, call, ceiling = task
        command = [sys.executable, __file__, "--binary", str(binary), "--probe",
                   name, str(step), str(index), str(ceiling)]
        where = f"{name} step {step + 1}, Orca call {index + 1}"
        # Setup (the fixture and the replayed steps) and the measurement each have their own deadline,
        # so a slow setup cannot cut off a valid measurement.
        setup = 60 + step * case_limits[name] * PROBE_REPLAY_FACTOR
        with tempfile.TemporaryDirectory() as tmp, ExitStack() as child:
            ready, group = Path(tmp) / "ready", Path(tmp) / "group"
            with preparing:
                deadline = time.monotonic() + setup
                # Its own process group: a timeout ends the probe with every process it started.
                process = child.enter_context(subprocess.Popen(
                    command, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                    env=os.environ | {"WG_TRACE_READY_FILE": str(ready), "WG_TRACE_GROUP_FILE": str(group)},
                    start_new_session=True,
                ))
                while not ready.exists() and process.poll() is None and time.monotonic() < deadline:
                    time.sleep(.02)
            phase, limit = ("setup", setup) if not ready.exists() and process.poll() is None else ("measurement", ceiling + 110)
            if phase == "measurement":
                deadline = time.monotonic() + limit
            try:
                stdout, stderr = process.communicate(timeout=max(0, deadline - time.monotonic()))
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                # The measured wg runs in its own session (measure_timeout).
                if measured := group.exists() and group.read_text().strip():
                    with suppress(ProcessLookupError):
                        os.killpg(int(measured), signal.SIGKILL)
                try:
                    _, stderr = process.communicate(timeout=5)
                except subprocess.TimeoutExpired as error:
                    stderr = (error.stderr or b"").decode(errors="replace")
                raise RuntimeError(f"{where}: the probe {phase} did not finish in {limit} s; stderr: {stderr[-2000:]}") from None
            if process.returncode:
                raise RuntimeError(f"{where}: {stderr}")
            call["timeout_class"] = stdout.strip()

    print(f"Measuring {len(short)} short and {len(long)} long Orca calls", flush=True)
    if long:
        # Give every long probe a worker so the 125 s waits overlap.
        with ThreadPoolExecutor(max_workers=len(long) + 3) as executor:
            checks = [executor.submit(long_timeout_self_test, limit) for limit in (None, 40, 100)]
            list(executor.map(observe, long))
            baseline, *changed = (check.result() for check in checks)
        assert baseline == survival_class(LONG_PROBE_CEILING), baseline
        for limit, result in zip((40, 100), changed):
            assert difference({"timeout_class": baseline}, {"timeout_class": result}, "timeout"), result
            assert abs(float(result.removesuffix("s")) - limit) < 2, result
    with ThreadPoolExecutor(max_workers=16) as executor:
        list(executor.map(observe, short))


def long_timeout_self_test(limit):
    """Put an actual 40 s or 100 s limit on the same fake Orca call."""
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        write(root / "scenario.json", {"name": "self-test"})
        (root / "calls.jsonl").touch()
        producer = """
import subprocess
import sys

try:
    subprocess.run(sys.argv[2:], timeout=int(sys.argv[1]) or None, check=True)
except subprocess.TimeoutExpired:
    pass
"""
        orca = "import sys; from orca_trace import tool; sys.exit(tool(sys.argv[1], 'orca-override', '--version'))"
        command = [sys.executable, "-c", producer, str(limit or 0), sys.executable, "-c", orca, str(root)]
        env = {"PYTHONPATH": str(HERE), "PYTHONDONTWRITEBYTECODE": "1"}
        return measure_timeout(root, command, env, root, 0, LONG_PROBE_CEILING)


# A file that the change which unpinned the cases added. BASE holds it once it is re-pinned
# at or after that change.
UNPINNED_BY = "cli/src/automation/waits.rs"


def check_unpinned(cases):
    """Fail when a case still skips the BASE comparison after BASE moved past its change."""
    unpinned = sorted(name for name, case in cases.items() if case.get("reference") is False)
    for name in unpinned:
        if not cases[name].get("reason"):
            raise SystemExit(f"{name}: a case with reference false needs a reason")
    if not unpinned:
        return
    base = (GOLDEN / "BASE").read_text().strip()
    found = subprocess.run(["git", "cat-file", "-e", f"{base}:{UNPINNED_BY}"], cwd=HERE,
                           capture_output=True)
    if found.returncode == 0:
        raise SystemExit("BASE holds the change that unpinned " + ", ".join(unpinned)
                         + ": record them again at BASE and remove their reference false")


def difference(expected, actual, name):
    if expected == actual:
        return []
    before, after = (json.dumps(value, indent=2, ensure_ascii=False).splitlines(True)
                     for value in (expected, actual))
    return list(difflib.unified_diff(before, after, fromfile=name, tofile="actual"))


def syscall_delta(before, after):
    """Record exact insertions and removals, independent of unchanged call positions."""
    def events(groups):
        return [event for group in groups for event in ["<process>", *group]]

    before, after = events(before), events(after)
    return [[before[a:b], after[c:d]] for tag, a, b, c, d in
            difflib.SequenceMatcher(None, before, after, autojunk=False).get_opcodes() if tag != "equal"]


def comparison_self_test(contract):
    """Run a small producer whose independent changes must fail comparison."""
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        program = root / "producer"
        program.write_text(f"#!{sys.executable}\n" + """
import os
from pathlib import Path
import subprocess
import sys

change = os.environ.get("TRACE_CHANGE")
orca = "orca" if change == "lookup" else os.environ["ORCA_CLI_COMMAND"]
argv = ["agent", "installed"] if change == "argv" else ["--version"]
try:
    subprocess.run([orca, *argv], input=b"changed" if change == "stdin" else b"",
                   stdout=subprocess.DEVNULL, check=True, timeout=1 if change == "timeout" else 3)
except subprocess.TimeoutExpired:
    pass
if change == "process":
    subprocess.run(["st", "--version"], check=True)
print("updated" if change == "output" else "ok")
if change == "stderr":
    print("updated", file=sys.stderr)
(Path(sys.argv[2]) / "result").write_text("changed" if change == "file" else "saved")
""")
        program.chmod(0o755)
        settings = {"SSL_CERT_FILE": str(root / "unused-cert")}
        fixture = Fixture(root, program, {"name": "self-test"}, settings, contract)
        args = ["self-test", "{plan}"]

        def trace(change, probe=None):
            (fixture.core / "result").unlink(missing_ok=True)
            fixture.env["TRACE_CHANGE"] = change
            return fixture.run(args, 12, None, probe=probe)

        expected = trace("")
        assert not difference(expected, trace(""), "unchanged")
        for change in ("argv", "stdin", "lookup", "output", "stderr", "file", "process"):
            assert difference(expected, trace(change), change), change
        original = trace("", probe=(0, SHORT_PROBE_CEILING))
        assert original == "3s", original
        (root / "probe").unlink()
        changed = trace("timeout", probe=(0, SHORT_PROBE_CEILING))
        assert difference({"timeout_class": original}, {"timeout_class": changed}, "timeout"), changed


def contract_self_test(contract):
    """Exercise two embedded contracts against the same trace expectation."""
    with tempfile.TemporaryDirectory() as tmp:
        program = Path(tmp).resolve() / "producer"
        case = {"name": "doctor", "commands": [["doctor"]], "exit": [0]}
        changed_contract = contract + b"\n"

        def trace(contract, argv):
            program.write_text(f"#!{sys.executable}\n" + f"""
import json
import os
import subprocess
from urllib.request import urlopen

page = "https://page.invalid"
with urlopen(page + "/api/config", timeout=5) as response:
    advertised = json.load(response)["contract"]
assert advertised == {digest(contract)[:12]!r}, advertised
subprocess.run([os.environ["ORCA_CLI_COMMAND"], *{argv!r}],
               stdout=subprocess.DEVNULL, check=True)
print(f"ok page: {{page}}, contract {{advertised}}")
""")
            program.chmod(0o755)
            return run_case(case, program, None, contract=contract)

        expected = trace(contract, ["--version"])
        assert not difference(expected, trace(changed_contract, ["--version"]), "contract only")
        assert difference(expected, trace(changed_contract, ["agent", "installed"]), "Orca argv")


def syscall_self_test():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        prefix = root / "trace"
        normalize = Normalize({str(root): "<TMP>"})
        marker = root / "home/.local/state/work-graph/hosts.json"
        wg = 'execve("/bin/wg", ["wg"], 0x0) = 0\n'
        start = "clone3({flags=CLONE_VFORK|CLONE_VM}, 88) = 20\n"
        stat = f'statx(AT_FDCWD, "{marker}", AT_STATX_SYNC_AS_STAT, STATX_ALL, 0x0) = -1 ENOENT\n'
        read_marker = f'openat(AT_FDCWD, "{marker}", O_RDONLY) = -1 ENOENT\n'
        wrapper = 'execve("/test/orca", ["orca"], 0x0) = 0\n'
        git = 'execve("/usr/bin/git", ["git"], 0x0) = 0\n'

        def trace(extra):
            prefix.with_suffix(".10").write_text(wg + start + stat + extra)
            prefix.with_suffix(".20").write_text(wrapper + "clone(child_stack=NULL, flags=SIGCHLD) = 30\n")
            prefix.with_suffix(".30").write_text(git + 'openat(AT_FDCWD, ".git/index", O_RDONLY) = 3\n')
            return syscall_trace(prefix, normalize, str(root / "cert"))

        expected = [['execve ["/bin/wg", "wg"] ok'],
                    ['execve ["/test/orca", "orca"] ok'], ['execve ["/usr/bin/git", "git"] ok']]
        assert trace("") == expected
        assert difference(expected, trace(read_marker), "host marker read")
        assert difference(expected, trace('execve("/Applications/Orca/bin/orca", ["orca"], 0x0) = 0\n'),
                          "absolute program")
        marker_delta = syscall_delta(expected, trace(read_marker))
        assert marker_delta == [[[], ['openat ["<TMP>/home/.local/state/work-graph/hosts.json"] O_RDONLY ENOENT']]]
        assert syscall_delta(expected, trace(read_marker * 2)) != marker_delta

        refresh = [expected[0] + ['openat ["/dev/null"] O_RDONLY O_CLOEXEC ok',
                                  'openat ["/dev/null"] O_WRONLY O_CLOEXEC ok',
                                  'openat ["/dev/null"] O_WRONLY O_CLOEXEC ok'],
                   ['execve ["<HOME>/.local/share/work-graph/current/wg", '
                    '"<HOME>/.local/share/work-graph/current/wg", "--wg-skills-update"] ok']]
        assert case_syscalls("update-rollback", refresh) == expected[:1]
        assert case_syscalls("update-rollback", [refresh[0], expected[1], refresh[1]]) == expected[:2]
        assert case_syscalls("update-rollback", [refresh[0], expected[1]]) == [refresh[0], expected[1]]

        probes = ['statx ["<TMP>/bin/claude"] ENOENT', 'statx ["<TMP>/bin/codex"] ENOENT']
        lookup = 'statx ["<TMP>/bin/orca"] ENOENT'
        assert case_syscalls("doctor", [expected[0] + probes, *expected[1:]]) == expected
        assert case_syscalls("doctor", [expected[0] + probes + [lookup], *expected[1:]]) == [
            expected[0] + [lookup], *expected[1:]
        ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=shutil.which("wg"))
    parser.add_argument("--managed-binary", type=Path, help="also check rollback with a release build")
    parser.add_argument("--reference-binary", type=Path, help="also compare a BASE build on this runner")
    parser.add_argument("--managed-reference-binary", type=Path)
    parser.add_argument("--strace", action="store_true")
    parser.add_argument("--update", action="store_true", help="record the pinned PR 1 baseline")
    parser.add_argument("--update-candidate", action="store_true", help="record intentional changes to selected cases")
    parser.add_argument("--case", action="append", help="run only the named case (repeatable)")
    parser.add_argument("--probe", nargs=4, metavar=("CASE", "STEP", "CALL", "CEILING"), help=argparse.SUPPRESS)
    options = parser.parse_args()
    if not options.binary:
        parser.error("provide --binary or install wg on PATH")
    if options.update_candidate and (options.update or not options.case or not options.reference_binary or not options.strace):
        parser.error("--update-candidate requires --case, --reference-binary and --strace")
    if options.update:
        head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=HERE, text=True).strip()
        if head != (GOLDEN / "BASE").read_text().strip():
            parser.error("--update is only for the commit pinned in BASE")
    tracer = shutil.which("strace") if options.strace else None
    if options.strace and tracer is None:
        parser.error("--strace requires strace")
    cases = {case["name"]: case for case in read(GOLDEN / "cases.json")}
    check_unpinned(cases)
    contract = (REPO / CONTRACT).read_bytes()
    if options.probe:
        name, *probe = options.probe
        print(run_case(cases[name], Path(options.binary).resolve(strict=True), None, tuple(map(int, probe)),
                       contract=contract))
        return 0
    if options.case and set(options.case) - cases.keys():
        parser.error("unknown case: " + ", ".join(sorted(set(options.case) - cases.keys())))
    if options.reference_binary and not (
        tracer and (not options.managed_binary or options.managed_reference_binary)
    ):
        parser.error("the reference comparison requires --strace and a matching managed build")
    if options.reference_binary or options.managed_reference_binary:
        base = (GOLDEN / "BASE").read_text().strip()
        reference_contract = subprocess.check_output(["git", "show", f"{base}:{CONTRACT}"], cwd=REPO)
    comparison_self_test(contract)
    contract_self_test(contract)
    if tracer:
        syscall_self_test()
    runs = []
    for name in options.case or cases:
        binary = options.managed_binary if cases[name].get("managed") else options.binary
        if binary is None:
            if options.case:
                parser.error(f"{name} requires --managed-binary")
            continue
        binary = Path(binary).resolve(strict=True)
        runs.append((name, binary, run_case(cases[name], binary, tracer, contract=contract)))
    check_legacy_fields(runs, cases, contract)
    expected_by_case = {}
    for name, _, _ in runs:
        target = GOLDEN / f"{name}.json"
        expected_by_case[name] = read(target) if target.exists() else []
    probe_timeouts(runs, expected_by_case)
    passed = True
    for name, _, actual in runs:
        target = GOLDEN / f"{name}.json"
        expected = expected_by_case[name]
        if options.update:
            if not tracer:
                for trace, old in zip(actual, expected):
                    if "strace" in old:
                        trace["strace"] = old["strace"]
            write(target, actual)
            continue
        pinned = cases[name].get("reference") is not False
        # A case that changed on purpose after BASE has no BASE system calls to match.
        if not pinned:
            for step in actual:
                step.pop("strace", None)
            if options.update_candidate:
                write(target, actual)
                continue
        reference = options.managed_reference_binary if cases[name].get("managed") else options.reference_binary
        baseline = expected
        if reference and pinned:
            baseline = run_case(cases[name], reference.resolve(strict=True), tracer, contract=reference_contract)
            if len(expected) != len(baseline):
                raise AssertionError(f"{name}: BASE and the checked-in record have different command counts")
        if options.update_candidate:
            for step, old, recorded in zip(actual, expected, baseline, strict=True):
                delta = syscall_delta(recorded["strace"], step["strace"])
                step["strace"] = old["strace"]
                if delta:
                    step["strace_delta"] = delta
            write(target, actual)
            continue
        for step, recorded, observed in zip(expected, baseline, actual, strict=True):
            if not tracer or not pinned:
                step.pop("strace", None)
                step.pop("strace_delta", None)
            elif "strace_delta" in step:
                observed["strace_delta"] = syscall_delta(recorded["strace"], observed.pop("strace"))
                step.pop("strace")
            else:
                step["strace"] = recorded["strace"]
        diff = difference(expected, actual, name)
        if diff:
            sys.stderr.writelines(diff)
            passed = False
        else:
            print(f"ok {name}", flush=True)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())

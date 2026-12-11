#!/usr/bin/env python3
"""Compare native wg's Orca boundary with the pinned main baseline.

Linux also compares process execution and file syscalls made by wg. Inputs
come from local service fixtures and the cases adapted from jobs.py and
automation.py. Use a release-enabled build for the managed rollback case.
"""

import argparse
import base64
from collections import Counter
import difflib
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from unittest.mock import patch

sys.dont_write_bytecode = True
from services import Handler, fixture_service

HERE = Path(__file__).resolve().parent
GOLDEN = HERE / "golden/orca"
CONTRACT = HERE.parents[1] / "skills/work-graph/contract.json"
# Assign tokens on first use. Prefixes are fixture-owned to avoid hiding arbitrary text.
IDS = re.compile(r"fixture-id-[a-z0-9-]+|(?i:[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})")
ISO = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|\+00:00)")
SCRATCH = re.compile(r"(?<=/)(?:\.tmp|\.update-)[A-Za-z0-9]{6}(?![A-Za-z0-9])")
SESSION = "orca_session_id:fixture-id-session"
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
    stdin = sys.stdin.buffer.read() if body == "-" else b""
    event = {"tool": name, "argv": args, "stdin": stdin.decode()}
    if body and body != "-":
        event["body_file"] = Path(body).read_text()
    with (root / "calls.jsonl").open("a") as log:
        print(json.dumps(event), file=log)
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
    assert name == "orca", (name, args)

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
        if mode == "wake-timeout":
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
            return h.reply({"auth": True, "contract": digest(CONTRACT.read_bytes())[:12]})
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

    def post(self, h):
        req = json.loads(h.rfile.read(int(h.headers["Content-Length"])))
        query, v = req["query"], req["variables"]
        contract = read(CONTRACT)
        states = page(dict(row, id=row["name"], name=row["name"].replace("{name}", "Human"))
                      for row in contract["setup"]["statuses"])
        labels = page({"name": "agent:" + a, "id": a} for a in ("codex", "claude", "coordinator"))
        team = {"id": "team", "key": "EX", "states": states, "labels": labels}
        project = {"id": "project", "name": "Example", "teams": page([team]),
                   "issues": page([]), "labels": page([]),
                   "projectMilestones": page([{"id": "milestone", "name": "Build"}])}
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
        elif "issueRelationCreate(" in query:
            data = {"issueRelationCreate": {"success": True}}
        elif "issues(first:25" in query:
            data = {"issues": page(i for i in issues if i["id"] in v["ids"])}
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


def timeout_class(args, argv):
    if argv[:2] == ["orchestration", "send"] and args[0] == "agents":
        return "3s"
    if argv[:2] == ["orchestration", "reply"] or (
        args[0] in {"agents", "next", "wake", "health", "autostart", "doctor"}
    ):
        return "30s"
    return "unbounded"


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
    shutil.copy2(binary, root / active / "wg")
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
    def __init__(self, root, binary, name, settings):
        self.root = root
        self.name = name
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
                        ORCA_CLI_COMMAND=str(self.tools / "orca"), ORCA_AGENT_SESSION_ID=SESSION,
                        WG_DEFAULT_LINK_TOKEN="fixture-token", WG_LINK="off")
        write(config, {"human": "Human", "github_user": "fixture",
                       "worker_settings": {"codex": {"features": {"worker": True}}},
                       "workspaces": [{"id": "default", "team": "EX", "page_url": "https://page.invalid"}],
                       "agent_replies": True})
        for executable in ["orca", "gh", "git", "st"]:
            path = self.tools / executable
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
            shutil.copy2(binary, install / "wg")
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
        if self.name in {"cleanup", "move-merged", "doctor", "next", "claim-send"}:
            self.keymap["run"]["nodes"].setdefault("a", {}).update(
                branch="wg/sample-child", parent="main", lower="main", pr="1",
                dispatch="fixture-id-dispatch", agent="codex", path=str(self.work),
                worktree="fixture-id-child")
        if self.name == "next":
            self.env["WG_LINK"] = "on"
            self.keymap["run"]["nodes"]["a"].update(state="running", job="work", run_id="fixture-id-run")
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
            digest(CONTRACT.read_bytes())[:12]: "<CONTRACT>",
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

    def run(self, args, limit, tracer):
        log = self.root / "calls.jsonl"
        log.write_text("")
        prefix = self.root / "syscalls"
        before = self.files()
        argv = [str(self.launcher), *(arg.replace("{plan}", str(self.core))
                 .replace("{work}", str(self.work)).replace("{tmp}", str(self.root)) for arg in args)]
        command = ([tracer, "-ff", "-s", "131072", "-yy", "-e", "trace=%file,%process",
                    "-o", str(prefix)] if tracer else []) + argv
        proc = subprocess.run(command, env=self.env, cwd=self.work, stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=limit)
        calls = [json.loads(line) for line in log.read_text().splitlines()]
        processes = [{"tool": event["tool"], "argv": self.normalize(event["argv"])} for event in calls]
        orca = []
        for event in calls:
            if event["tool"] != "orca":
                continue
            call = {"argv": self.normalize(event["argv"]),
                    "stdin_sha256": digest(self.normalize(event["stdin"]).encode()),
                    "timeout_class": timeout_class(args, event["argv"])}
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
        stdout = stdout.replace("warn tick: not installed (wg tick --install)",
                                "warn tick: not configured on this runner").replace(
            "warn tick: wg tick --install uses launchd (macOS); schedule wg tick another way",
            "warn tick: not configured on this runner")
        trace = {"command": args, "exit": proc.returncode, "orca": orca, "processes": processes,
                 "stdout": stdout, "stderr": self.normalize(proc.stderr),
                 "files": self.normalize(dict(sorted(files.items()))), "run": self.normalize(rows)}
        if tracer:
            trace["strace"] = syscall_trace(prefix, self.normalize)
        return trace


# Ignore interpreter/loader files that depend on the runner image. Keep all fixture
# paths, relative paths, and other absolute paths, including full-path Orca programs.
RUNTIME = (
    "/usr/lib/", "/usr/local/lib/python", "/lib/", "/lib64/", "/usr/share/", "/etc/ld.so",
    "/etc/localtime", "/etc/ssl/", "/usr/local/share/ca-certificates/", "/proc/self/maps",
)
PATH_ARG = re.compile(r'"(?:[^"\\]|\\.)*"|(?<!AT_FDCWD)</[^<>]+>')
CALL = re.compile(r"^(\w+)\((.*)\)\s+=\s+(.+)$")


def syscall_trace(prefix, normalize):
    groups = []
    for path in sorted(prefix.parent.glob(prefix.name + ".*"), key=lambda p: int(p.suffix[1:])):
        events = []
        fixture_tool = False
        for line in path.read_text().splitlines():
            match = CALL.match(line)
            if not match:
                continue
            call, args, result = match.groups()
            if call in {"clone", "clone3", "fork", "vfork", "exit", "exit_group", "wait4", "waitid"}:
                continue  # Thread and PID assignment vary. Executions are recorded by execve.
            paths = [part[1:-1] for part in PATH_ARG.findall(args) if part[1:-1]]
            outcome = result.split()[1] if result.startswith("-1 ") else "ok"
            if call.startswith("execve"):
                events.append(f"{call} {json.dumps(normalize(paths), ensure_ascii=False)} {outcome}")
                fixture_tool = fixture_tool or (paths and paths[0] in {
                    str(prefix.parent / "bin" / tool) for tool in ("git", "gh", "st", "orca")
                })
                continue
            # Fixture wrappers load Python and read their scenario and log files.
            # Their child exec calls still count, including any absolute paths.
            if fixture_tool:
                continue
            paths = [p for p in paths if not p.startswith(RUNTIME)
                     and not re.fullmatch(r"/proc/\d+/maps", p)]
            if not paths:
                continue
            if (call in {"stat", "lstat", "newfstatat", "statx"}
                    and paths == [str(prefix.parent / "home/.local/state/work-graph/hosts.json")]):
                continue
            # Open flags distinguish reads, probes and writes of the same path.
            flags = re.findall(r"\bO_[A-Z0-9_]+\b", args)
            suffix = " ".join([*flags, outcome])
            events.append(f"{call} {json.dumps(normalize(paths), ensure_ascii=False)} {suffix}")
        if events:
            groups.append(events)
        path.unlink()
    return groups


def run_case(case, binary, tracer):
    with tempfile.TemporaryDirectory() as tmp, fixture_service() as (settings, _):
        fixture = Fixture(Path(tmp).resolve(), binary, case["name"], settings)
        service = Service(fixture)
        with patch.object(Handler, "do_GET", lambda h: service.get(h)), patch.object(
            Handler, "do_POST", lambda h: service.post(h)
        ):
            traces = [fixture.run(args, case.get("limit", 20), tracer) for args in case["commands"]]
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=shutil.which("wg"))
    parser.add_argument("--managed-binary", type=Path, help="also check rollback with a release build")
    parser.add_argument("--strace", action="store_true")
    parser.add_argument("--update", action="store_true", help="record the pinned PR 1 baseline")
    parser.add_argument("--case", action="append", help="run only the named case (repeatable)")
    options = parser.parse_args()
    if not options.binary:
        parser.error("provide --binary or install wg on PATH")
    if options.update:
        head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=HERE, text=True).strip()
        if head != (GOLDEN / "BASE").read_text().strip():
            parser.error("--update is only for the commit pinned in BASE")
    tracer = shutil.which("strace") if options.strace else None
    if options.strace and tracer is None:
        parser.error("--strace requires strace")
    cases = {case["name"]: case for case in read(GOLDEN / "cases.json")}
    if options.case and set(options.case) - cases.keys():
        parser.error("unknown case: " + ", ".join(sorted(set(options.case) - cases.keys())))
    passed = True
    for name in options.case or cases:
        binary = options.binary
        if cases[name].get("managed"):
            if not options.managed_binary:
                if options.case:
                    parser.error(f"{name} requires --managed-binary")
                continue
            binary = options.managed_binary
        target = GOLDEN / f"{name}.json"
        actual = run_case(cases[name], Path(binary).resolve(strict=True), tracer)
        expected = read(target) if target.exists() else []
        if options.update:
            if not tracer:
                for trace, old in zip(actual, expected):
                    if "strace" in old:
                        trace["strace"] = old["strace"]
            write(target, actual)
            continue
        if not tracer:
            for step in expected:
                step.pop("strace", None)
        if expected != actual:
            before, after = (json.dumps(value, indent=2, ensure_ascii=False).splitlines(True)
                             for value in (expected, actual))
            sys.stderr.writelines(difflib.unified_diff(before, after, fromfile=name, tofile="actual"))
            passed = False
        else:
            print(f"ok {name}", flush=True)
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())

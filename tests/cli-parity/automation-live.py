"""Exercise scheduled commands through the native CLI and local TLS fixture."""
import base64
from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile
from unittest.mock import patch


def wgd(directory):
    """The .wg folder of the effort at `directory`, created for a fixture."""
    folder = Path(directory) / ".wg"
    folder.mkdir(parents=True, exist_ok=True)
    return folder

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from services import Handler, fixture_service


BIN = Path(sys.argv[1]).resolve()


def scenario(root, herdr=False):
    plan = root / "example-core"
    shutil.copytree(HERE / "fixture", plan)
    (wgd(plan) / "journal.jsonl").unlink()
    km = json.loads((wgd(plan) / "keymap.json").read_text())
    km["run"] = {"effort": {}, "nodes": {"a": {"path": str(root / "missing")}}}
    (wgd(plan) / "keymap.json").write_text(json.dumps(km))
    bin_dir = root / "bin"
    bin_dir.mkdir()
    (bin_dir / "git").symlink_to(shutil.which("git"))
    subprocess.run(["git","init","-q",str(plan)], check=True)
    for name in ("orca", "st", "gh"):
        tool = bin_dir / name
        tool.write_text('#!/bin/sh\nif [ "$1" = worktree ] && [ "$2" = set ]; then echo renamed >> "$HOME/rename-attempts"; fi\ncase "$1" in plugin) echo \'{"result":{"plugins":[]}}\';; agent) echo \'{"result":{"agents":[]}}\';; esac\n')
        tool.chmod(0o755)
    cfg = root / "config.json"
    cfg.write_text(json.dumps({"tick_roots": [str(root)], "workspaces": [{"id": "default", "team": "EX"}]}))
    config = json.loads(cfg.read_text())
    config["workspaces"][0]["page_url"] = "https://page.invalid"
    cfg.write_text(json.dumps(config))
    contract = hashlib.sha256((HERE.parents[1] / "skills/work-graph/contract.json").read_bytes()).hexdigest()[:12]
    devices = 1
    reads = []
    frames = []
    refuse_link = False
    reject_token = False
    def get(h):
        reads.append(h.path)
        assert h.headers.get("Authorization") == "Bearer diagnostic-token"
        if h.headers.get("Upgrade", "").lower() == "websocket":
            if refuse_link:
                return h.send_error(403)
            key = h.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
            h.protocol_version = "HTTP/1.1"
            h.send_response(101)
            h.send_header("Upgrade","websocket")
            h.send_header("Connection","Upgrade")
            h.send_header("Sec-WebSocket-Accept", base64.b64encode(hashlib.sha1(key.encode()).digest()).decode())
            h.end_headers()
            header = h.rfile.read(2)
            if header:
                frames.append(header[0] & 15)
            h.close_connection = True
            return
        if h.path == "/healthz":
            return h.reply({"ok": True})
        if h.path == "/api/config":
            return h.reply({"contract":contract, "auth":True})
        if h.path == "/api/status" and reject_token:
            return h.send_error(403)
        if h.path == "/api/status":
            return h.reply({"human":"Human"})
        if h.path == "/api/push/status?recipient=owner%40example.invalid":
            return h.reply({"enabled":True, "devices":devices})
        h.send_error(404)

    filed = []
    updates = []
    cards = []
    documents = []
    archived = []
    def page(rows):
        return {"nodes": list(rows), "pageInfo": {"hasNextPage": False, "endCursor": None}}


    def post(h):
        assert h.headers["Authorization"] == "fixture-key"
        req = json.loads(h.rfile.read(int(h.headers["Content-Length"])))
        q, v = req["query"], req["variables"]
        if "viewer" in q:
            data = {"viewer":{"id":"viewer"}}
        elif "issues(first:25" in q:
            data = {"issues": {"nodes": [{"id": i, "identifier": "EX-1", "state": {"type": "started", "name": "In Progress"},
                                         "labels": {"nodes": []}} for i in v["ids"]]}}
        elif "issues(first:50,filter:{labels:" in q:
            data = {"issues": page([])}
        elif "project(id:" in q and "issues(first:" in q:
            data = {"project": {"issues": page([])}}
        elif "commentCreate(" in q or "commentUpdate(" in q:
            op = "commentUpdate" if "commentUpdate(" in q else "commentCreate"
            cards.append(v["i"]["body"])
            data = {op: {"success": True, "comment": {"id": "card"}}}
        elif "documentCreate(" in q or "documentUpdate(" in q:
            op = "documentUpdate" if "documentUpdate(" in q else "documentCreate"
            documents.append(v["i"]["content"])
            data = {op: {"success": True, "document": {"id": "doc"}}}
        elif "document(id:" in q:
            data = {"document": {"content": documents[-1]}}
        elif "organization{" in q:
            data = {"organization": {"subscription": None}}
        elif "issues(first:100" in q:
            data = {"issues": page([{"id": "settled", "identifier": "EX-3"}] if not archived else [])}
        elif "issueArchive(" in q:
            archived.append(v["id"])
            data = {"issueArchive": {"success": True}}
        elif "teams(filter:" in q:
            data = {"teams": {"nodes": [{"id": "team", "states": {"nodes": [{"name": "Triage", "id": "triage"}]}}]}}
        elif "issueLabels(first:" in q:
            data = {"issueLabels":page([{"name":"agent:"+role, "id":role, "team":None} for role in ("codex","claude","coordinator")])}
        elif "team(id:" in q and "states(" in q:
            data = {"team":{"states":page([{"name":"Triage","id":"triage","type":"triage"}])}}
        elif "team(id:" in q:
            data = {"team": {"labels": {"nodes": [{"name": "health", "id": "label"}], "pageInfo": {"hasNextPage": False}}}}
        elif "issues(first:5," in q:
            data = {"issues": {"nodes": []}}
        elif "issueCreate(" in q:
            filed.append(v["i"])
            data = {"issueCreate": {"issue": {"id": "health-issue", "identifier": "EX-2"}}}
        elif "projectUpdateCreate(" in q:
            updates.append(v["i"])
            data = {"projectUpdateCreate": {"projectUpdate": {"id": "update", "url": "https://example.invalid/update"}}}
        elif "project(id:" in q and "labels(" in q:
            data = {"project": {"labels": {"nodes": []}}}
        else:
            raise AssertionError(q)
        h.reply({"data": data})

    with patch.object(Handler, "do_GET", get), patch.object(Handler, "do_POST", post), fixture_service() as (settings, _):
        env = dict(settings, HOME=str(root), PATH=str(bin_dir), WG_CONFIG=str(cfg),
                   ORCA_CLI_COMMAND=str(bin_dir / "orca"), WG_LINK="off", WG_DEFAULT_LINK_TOKEN="diagnostic-token")

        def run(*args, code=0, contains=None):
            proc = subprocess.run([BIN, *args], env=env, cwd=root, text=True, capture_output=True, timeout=30)
            assert proc.returncode == code, (args, proc.stdout, proc.stderr)
            if contains:
                assert contains in proc.stdout + proc.stderr, (args, proc.stdout, proc.stderr)
            return proc.stdout

        if herdr:
            config.update(health_agent="codex")
            cfg.write_text(json.dumps(config))
            check_herdr_duties(root, plan, cfg, env, run)
            return

        assert "start: no check yet" in run("health", plan, "--due")
        assert "last check was" in run("health", plan, "--due", code=1)
        report = root / "report"
        report.write_text('{"findings":[]}')
        assert f"FAIL worktree a: {root / 'missing'} does not exist" in run("doctor", plan, code=1)
        assert "health offTrack: 1 fault(s), 1 issue(s)" in run("health", plan, "--report", report)
        assert "health offTrack: 1 fault(s), 0 issue(s)" in run("health", plan, "--report", report)
        assert len(filed) == 1 and filed[0]["projectId"] == "project" and filed[0]["stateId"] == "triage"
        assert "wg-health-fault: doctor:worktree-a" in filed[0]["description"]
        assert "doctor:worktree-a (EX-2)" in updates[0]["body"]
        (root / "missing").mkdir()
        assert "ok worktrees: each path in the run rows exists" in run("doctor", plan)
        assert "health onTrack: 0 fault(s)" in run("health", plan, "--report", report)
        # Check a hosted fault on the same effort with healthy local tools.
        config["notify"] = [{"type":"page","to":"owner@example.invalid"}]
        cfg.write_text(json.dumps(config))
        assert "EX-1" in run("status", plan)
        env["WG_LINK"] = "on"
        out = run("doctor", plan)
        assert "ok page notices for default: 1 registered device(s)" in out
        assert "ok link: wss://page.invalid/api/link accepts a connection" in out and frames == [8], (out, frames)
        assert "diagnostic-token" not in out
        refuse_link = True
        reject_token = True
        original_contract, contract = contract, "other"
        out = run("doctor", plan, code=1)
        assert "FAIL link: link answered HTTP 403" in out
        assert "FAIL link token for https://page.invalid" in out
        assert "FAIL page contract: deploy the page (the server has other, wg has " in out and "diagnostic-token" not in out
        assert frames == [8]
        refuse_link = reject_token = False
        contract = original_contract
        env["WG_LINK"] = "off"
        settings_path = plan / ".claude/settings.local.json"
        assert not settings_path.exists()
        assert "a new session uses it" in run("doctor", plan, "--fix")
        assert not (root / "rename-attempts").exists()
        assert json.loads(settings_path.read_text())["autoCompactWindow"] == 250000
        devices = 0
        assert "FAIL page notices for default: register a device on the page" in run("doctor", plan, code=1)
        assert "health offTrack: 1 fault(s)" in run("health", plan, "--report", report)
        devices = 1
        assert "health onTrack: 0 fault(s)" in run("health", plan, "--report", report)
        assert "/api/push/status?recipient=owner%40example.invalid" in reads
        del config["notify"]
        cfg.write_text(json.dumps(config))
        row = json.loads((wgd(plan) / "keymap.json").read_text())["run"]["effort"]
        assert "health_started" not in row and "health_faults" not in row
        assert row["health_update"] == "https://example.invalid/update"
        keymap = json.loads((wgd(plan) / "keymap.json").read_text())
        for key in ("merge","ship"):
            keymap["nodes"][key] = {"id": key,"identifier": key}
        (wgd(plan) / "keymap.json").write_text(json.dumps(keymap))
        result = run("next", plan, "--no-publish")
        assert "phase 1: 1 task" in result and "do reconcile a EX-1: In Progress with no run row" in result, result
        assert not cards and not documents
        read_fd, write_fd = os.pipe()
        os.close(read_fd)
        with os.fdopen(write_fd, "wb") as closed_pipe:
            broken = subprocess.run([BIN, "next", plan, "--no-publish"], cwd=root, env=env,
                                    stdout=closed_pipe, stderr=subprocess.PIPE, timeout=30)
        assert broken.returncode == 101 and b"Broken pipe" in broken.stderr, broken
        assert run("watch", plan, "--wait", "--interval", ".1", "--no-publish") == result
        assert run("wake", plan).startswith("start: reconcile a EX-1")
        run("next", plan)
        assert len(cards) == 3 and len(documents) == 1
        assert "work-graph status" not in cards[0]
        run("tick", "--root", root, "--channel", "none")
        assert len(documents) == 2 and archived == ["settled"]
        assert len(cards) == 3
        assert (root / ".local/state/work-graph/tick.json").is_file()
        if len(sys.argv) > 2:
            keymap = json.loads((wgd(plan) / "keymap.json").read_text())
            keymap["run"]["nodes"]["a"].update(state="running", job="work", dispatch="d")
            (wgd(plan) / "keymap.json").write_text(json.dumps(keymap))
            env.update(WG_UI_URL=sys.argv[2], WG_LINK="on")
            settings = json.loads(cfg.read_text())
            settings["workspaces"][0]["page_url"] = sys.argv[2]
            cfg.write_text(json.dumps(settings))
            evidence = wgd(plan) / "evidence"
            evidence.mkdir(exist_ok=True)
            (evidence / "a.json").write_text(json.dumps({"sha":"1234567890", "exit":0}))
            result = run("next", plan, "--wait", "--no-publish", "--interval", "10")
            assert "do answer a EX-1: fixture answer" in result
            first = run("next", plan, "--all", "--no-publish")
            assert "do answer a EX-1: queued before refresh" in first, first
            assert "dispatch -" not in first
            waited = run("next", plan, "--wait", "--no-publish", "--interval", "10")
            assert waited.startswith("note replied a EX-1: acknowledged\n"), waited
            assert "do answer a EX-1: after reply" in waited, waited





def check_herdr_duties(root, plan, cfg, env, run):
    health = root / "example-health"
    health.mkdir()
    (root / "missing").mkdir()
    fake = root / "herdr"
    fake.write_text(f"#!{sys.executable}\nimport runpy\nrunpy.run_path({str(HERE / 'herdr-duty-fake.py')!r}, run_name='__main__')\n")
    fake.chmod(0o755)
    env.update(HERDR_ENV="1", HERDR_SESSION="duty", HERDR_CLI_COMMAND=str(fake), FIXTURE_HEALTH_WORKTREE=str(health))

    keymap = wgd(plan) / "keymap.json"
    km = json.loads(keymap.read_text())
    for key in ("merge", "ship"):
        km["nodes"][key] = {"id": key, "identifier": key}
    keymap.write_text(json.dumps(km))

    inbox = wgd(plan) / "mail/in"
    inbox.mkdir(parents=True)
    (inbox / "0123456789ab.json").write_text(json.dumps({
        "id": "0123456789ab", "type": "page_reply", "to": "coordinator",
        "from": "coordinator", "dispatch": "coordinator", "in_reply_to": None,
        "created_at": datetime.now(timezone.utc).isoformat(),
        "body": {"text": "Check the evidence.\r\n\nThen continue."},
    }))
    out = run("next", plan, "--no-publish")
    assert "warn sender: herdr sender has no heartbeat" in out, out
    assert "do answer @effort -: Check the evidence. Then continue." in out.splitlines(), out
    assert "Then continue." not in run("next", plan, "--no-publish")
    assert "replied to this coordinator" in run("explain", "answer")

    config = json.loads(cfg.read_text())
    cfg.write_text(json.dumps(config | {"tick_roots": [str(root / "elsewhere")]}))
    before = keymap.read_bytes()
    for command in ("autostart", "health"):
        run(command, plan, "--install", code=2, contains="requires an effort under tick_roots")
        assert keymap.read_bytes() == before
    assert not list((root / "Library/LaunchAgents").glob("*.plist"))
    cfg.write_text(json.dumps(config))

    for command in ("autostart", "health"):
        installed = run(command, plan, "--install")
        assert f"{command} on: herdr sender" in installed and "requires a running sender" in installed
        assert "/bin/launchctl bootstrap" in installed
        assert run(command, plan) == f"{command} on: herdr sender\n"
        assert run(command, plan, "--uninstall") == f"{command} off\n"
        assert run(command, plan) == f"{command} off\n"
    job, = (root / "Library/LaunchAgents").glob("*.plist")
    args = plistlib.loads(job.read_bytes())
    assert args["KeepAlive"] is True and args["ProgramArguments"][1:] == ["agents", "--host", "herdr", "--wait"]
    run("health", plan, "--install")
    state_dir = root / ".local/state/work-graph"
    state_path = state_dir / "agents-herdr.json"
    alias = root / "alias"
    alias.symlink_to(plan, target_is_directory=True)
    marker_path = state_dir / "hosts.json"
    marker = json.loads(marker_path.read_text())
    marker["hosts"]["herdr"]["plans"].append(str(alias))
    marker_path.write_text(json.dumps(marker))

    reviewer = wgd(plan) / "reviewers/wg-1234567890ab"
    reviewer_binding = wgd(reviewer) / "agent-binding.json"
    reviewer_binding.write_text("{")
    inventory = root / "herdr-inventory.json"
    coordinator = {"name": "wgc-1234567890", "cwd": str(plan), "pane_id": "w1:p1",
                   "agent": "codex", "agent_status": "idle", "interactive_ready": True}
    agents = [coordinator,
              dict(coordinator, name="manual", pane_id="w1:p2"),
              dict(coordinator, name=reviewer.name, cwd=str(reviewer), pane_id="w1:p3")]
    inventory.write_text(json.dumps(agents))

    def calls():
        return [json.loads(line) for line in (root / "herdr-duty-calls.jsonl").read_text().splitlines()]

    out = run("agents", "--once", contains="start: health in herdr session duty")
    row, = json.loads(out)
    assert row["role"] == "coordinator" and row["id"].endswith(":wgc-1234567890"), row
    launched = [args[:2] for args in calls()]
    assert launched.count(["server"]) == 1 and launched.count(["agent", "start"]) == 1
    assert launched.count(["agent", "prompt"]) == 1
    assert launched.index(["server"]) < launched.index(["agent", "start"])
    row = json.loads(keymap.read_text())["run"]["effort"]
    assert row["health_started"] and row["health_worktree"] == str(health)
    report = health / "report.json"
    report.write_text('{"findings":[]}')
    run("health", plan, "--report", report, contains="health onTrack: 0 fault(s)")
    assert json.loads(keymap.read_text())["run"]["effort"]["health_at"]
    run("health", plan, "--due", code=1, contains="the last check was")

    # Age the report without aging the last sender pass. A due health
    # report still waits for the sender's five-minute duty check.
    km = json.loads(keymap.read_text())
    km["run"]["effort"]["health_at"] = (datetime.now(timezone.utc) - timedelta(hours=25)).isoformat()
    keymap.write_text(json.dumps(km))
    inventory.write_text(json.dumps(agents + [dict(coordinator, name="wgc-0987654321", pane_id="w1:p4")]))
    assert json.loads(run("agents", "--once", contains=str(reviewer_binding))) == []
    assert sum(args[:2] == ["agent", "start"] for args in calls()) == 1
    state = json.loads(state_path.read_text())
    state["plans"][str(plan)]["health_automation"] -= 301
    state_path.write_text(json.dumps(state))
    run("agents", "--once", contains="start: health in herdr session duty")
    assert sum(args[:2] == ["agent", "start"] for args in calls()) == 2
    assert sum(args == ["server"] for args in calls()) == 1
    assert not (state_dir / "wake-reservations.json").exists()
    assert not (state_dir / "wake.json").exists()

    env["FIXTURE_SESSION_LIST_ERROR"] = "1"
    run("agents", "--once", code=2, contains="herdr session list failed")
    state = json.loads(state_path.read_text())
    assert "herdr session list failed" in state["session_list_error"]
    assert "warn sender: herdr session list failed" in run("next", plan, "--no-publish")
    del env["FIXTURE_SESSION_LIST_ERROR"]

    worker = root / "worker"
    worker.mkdir()
    worker_alias = root / "worker-alias"
    worker_alias.symlink_to(worker, target_is_directory=True)
    worker_name = "wg-abcdef012345"
    km = json.loads(keymap.read_text())
    km["run"]["hosted"]["herdr"]["nodes"] = {"a": {
        "state": "running", "dispatch": worker_name, "agent": "codex", "path": str(worker_alias),
        "binding": {"herdr_session": "duty", "agent_name": worker_name, "pane": "w1:p5"},
    }}
    keymap.write_text(json.dumps(km))
    inventory.write_text(json.dumps([dict(
        coordinator, name=worker_name, cwd=str(worker), pane_id="w1:p5", terminal_id="term5")]))
    worker_row, = json.loads(run("agents", "--once"))
    assert worker_row["id"].endswith(f":duty:{worker_name}"), worker_row
    assert (worker_row["role"], worker_row["key"], worker_row["issue"], worker_row["ready"]) == (
        "worker", "a", "EX-1", True,
    ), worker_row
    assert "warn sender: herdr session list failed" not in run("next", plan, "--no-publish")


with tempfile.TemporaryDirectory() as tmp:
    scenario(Path(tmp).resolve())
with tempfile.TemporaryDirectory() as tmp:
    scenario(Path(tmp).resolve(), herdr=True)

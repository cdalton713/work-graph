#!/usr/bin/env python3
"""Replay 0.9.5 responses, assigning test process paths and agent names."""

import atexit
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time


CALL_STARTED = time.monotonic()
CAPTURES = json.loads(Path(__file__).with_name("captures.json").read_text())["captures"]
HOME = Path(os.environ["HOME"])
ARGS = sys.argv[1:]
SCENARIO = os.environ["HERDR_FIXTURE"]
STATE = HOME / "fixture-state.json"
TRAIL = HOME / "fixture-calls.jsonl"
TARGET = ARGS[:2]
COMMAND = ARGS[2:4]
TAIL = ARGS[4:]
CODEX_DIALOG = SCENARIO == "codex-dialog"
COORDINATOR = SCENARIO.startswith("coordinator-")
CLAUDE_DOUBLE_INTERRUPT = os.environ.get("CLAUDE_DOUBLE_INTERRUPT")
if COORDINATOR:
    WORKER = "wgc-13579bdf02"
else:
    WORKER = "wg-fedcba987654" if CODEX_DIALOG else "wg-13579bdf0246"
AGENT_KIND = "codex" if CODEX_DIALOG else "claude"
TAB_CREATE = "tab-create-codex" if CODEX_DIALOG else "tab-create"
PANE = "w5:p3" if CODEX_DIALOG else "w5:p2"
CWD = "/fixture/worktree with spaces" if SCENARIO == "remote" else os.environ["FIXTURE_WORKTREE"]
if os.environ.get("RECOVERY_CASE"):
    WORKER = "wgc-" + hashlib.sha256(CWD.encode()).hexdigest()[:10]
if SCENARIO == "health-repeat":
    WORKER = "wgs-13579bdf02"
    CWD = str(HOME.resolve() / "health")


def respond(capture, update=None):
    record = CAPTURES[capture]
    output = record["output"]
    if update is not None:
        update(output)
    stream = sys.stderr if record["stream"] == "stderr" else sys.stdout
    print(output if isinstance(output, str) else json.dumps(output), file=stream)
    raise SystemExit(record["exit"])


def save():
    STATE.write_text(json.dumps(state))


def record_call_timing():
    state["last_call"] = {"start": CALL_STARTED, "end": time.monotonic()}
    save()


def reject(code, message):
    print(json.dumps({"error": {"code": code, "message": message}}), file=sys.stderr)
    raise SystemExit(1)


def option(name):
    return TAIL[TAIL.index(name) + 1]


def git(cwd, *args):
    return subprocess.check_output(["git", "-C", cwd, *args], text=True, stderr=subprocess.PIPE).strip()


state = json.loads(STATE.read_text()) if STATE.exists() else {}
pending_interrupt = state.get("pending_interrupt")
if CLAUDE_DOUBLE_INTERRUPT:
    atexit.register(record_call_timing)
    if pending_interrupt is not None:
        gap = CALL_STARTED - state["last_call"]["end"]
        pending_interrupt["max_idle_gap"] = max(pending_interrupt["max_idle_gap"], gap)

if ARGS == ["--version"]:
    print("herdr 0.9.5")
    raise SystemExit(0)

with TRAIL.open("a") as file:
    file.write(json.dumps(ARGS) + "\n")

agent = state.get("agent")

if COMMAND[0] == "worktree":
    verb = COMMAND[1]
    if verb in ("create", "open", "list"):
        cwd = option("--cwd")
        try:
            repo = Path(git(cwd, "rev-parse", "--path-format=absolute", "--git-common-dir")).parent
        except subprocess.CalledProcessError:
            reject("not_git_repository", "The source directory is not a Git repository")
        if verb in ("create", "open") and repo != Path(cwd):
            reject("linked_worktree_source", "New and open worktree actions start from the repo parent workspace")
        if verb == "list":
            def listed(reply):
                result = reply["result"]
                result["source"]["repo_key"] = str(repo / ".git")
                result["worktrees"] = state.get("worktrees", [])
            respond("worktrees", listed)
        if verb == "create":
            path, branch = option("--path"), option("--branch")
            git(repo, "worktree", "add", "-b", branch, path, option("--base"))

            def created(reply):
                result = reply["result"]
                tree = result["worktree"]
                tree.update(path=path, branch=branch)
                result["workspace"]["worktree"]["repo_key"] = str(repo / ".git")
                state.setdefault("worktrees", []).append(tree)
                save()
            respond("worktree-create", created)

if COMMAND == ["session", "list"]:
    if SCENARIO.startswith("wake-unreadable") or state.get("session_list") == "unreadable":
        print("unparseable reply")
        raise SystemExit(0)
    if state.get("session_list") == "connection-error":
        def unreachable(reply):
            for session in reply["sessions"]:
                session.update(running=False, connection_error="Permission denied")
        respond("sessions", unreachable)
    respond("sessions")

if COMMAND == ["agent", "list"] and (state.get("agent_list") == "unreadable"
                                    or state.pop("agent_list_fails_once", False)):
    save()
    print("unparseable reply")
    raise SystemExit(0)

if COMMAND == ["agent", "list"]:
    def agents(reply):
        example = CAPTURES["claude-retry"]["output"]["result"]["agent"]
        if SCENARIO == "wake-live":
            # A hand-opened agent can have a different name and unknown state.
            items = [dict(example, name="manual", cwd=CWD, agent_status="unknown")]
        else:
            items = [agent] if agent else []
        if os.environ.get("RECOVERY_CASE"):
            if TARGET == ["--session", "wg-other"]:
                items = []
            elif "extra_agent" in state:
                items.append(state["extra_agent"])
        if state.pop("stale_row", False):
            del state["agent"]
            save()
        reply["result"]["agents"] = items

    if SCENARIO == "malformed":
        print("unparseable reply")
        raise SystemExit(0)
    if SCENARIO == "unknown-state":
        def unknown(reply):
            reply["result"]["agents"] = [dict(
                CAPTURES["claude-retry"]["output"]["result"]["agent"], agent_status="unexpected"
            )]
        respond("agents", unknown)
    respond("agents", agents)

if COMMAND == ["tab", "list"]:
    def tabs(reply):
        rows = []
        if state.get("tab"):
            rows.append(dict(CAPTURES[TAB_CREATE]["output"]["result"]["tab"], label=WORKER))
        reply["result"]["tabs"] = rows
    respond("tabs", tabs)

if COMMAND == ["pane", "list"]:
    def panes(reply):
        reply["result"]["panes"] = [CAPTURES[TAB_CREATE]["output"]["result"]["root_pane"]]
    respond("panes", panes)

if COMMAND == ["tab", "create"]:
    assert not state.get("tab"), "created a duplicate tab"
    if SCENARIO == "remote":
        assert (HOME / "ssh-call").exists(), "remote trust must run before tab creation"
    elif not SCENARIO.startswith("codex"):
        config = json.loads((HOME / ".claude.json").read_text())
        assert config["projects"][CWD]["hasTrustDialogAccepted"] is True
        if SCENARIO == "trust-overwritten":
            assert (Path(CWD) / "setup-ran").exists()
            del config["projects"][CWD]["hasTrustDialogAccepted"]
            (HOME / ".claude.json").write_text(json.dumps(config))
    state["tab"] = True
    save()
    if SCENARIO == "lost":
        raise SystemExit(0)
    respond(TAB_CREATE)

if COMMAND == ["pane", "process-info"]:
    if state.get("fail_process_info"):
        reject("fixture_read_error", "process info unavailable")
    def pane_cwd(reply):
        info = reply["result"]["process_info"]
        info["foreground_processes"][0]["cwd"] = CWD
        if COORDINATOR and agent and "group" in state and not state.get("stale_row"):
            info["foreground_process_group_id"] = state["group"]
            info["foreground_processes"][0]["pid"] = state["group"]
        if state.get("no_group"):
            # herdr omits the group when the OS probe cannot read it.
            del info["foreground_process_group_id"]
    if CODEX_DIALOG:
        respond("codex-busy" if agent else "codex-shell", pane_cwd)
    respond("claude-exiting" if agent and not state.get("stale_row") else "claude-shell", pane_cwd)

if COMMAND == ["agent", "get"]:
    if agent and (not COORDINATOR or TAIL[0] in (agent.get("name"), PANE)):
        def get(reply):
            reply["result"]["agent"] = agent
        respond("agent-get", get)
    respond(f"{AGENT_KIND}-name-released")

if COMMAND == ["agent", "read"]:
    if SCENARIO in ("other-dialog", "coordinator-resume"):
        print("Allow the proposed command?")
        raise SystemExit(0)
    if CODEX_DIALOG and state.get("escaped"):
        respond("codex-after-escape")
    respond(f"{AGENT_KIND}-dialog")

if COMMAND == ["agent", "send-keys"]:
    if CLAUDE_DOUBLE_INTERRUPT and TAIL[1:] == ["ctrl+c"]:
        assert agent["agent"] == "claude"
        assert TAIL[0] == (PANE if COORDINATOR else WORKER)
        now = time.monotonic()
        if pending_interrupt is not None:
            elapsed = now - pending_interrupt["pressed_at"]
            assert elapsed >= 0.3, "second interrupt arrived before the settling delay"
            # The two-second wait between stop rounds falls in one idle gap.
            # After the 0.3-second settling delay, the gap allows about 1.6
            # seconds for one Python startup, regardless of intervening calls.
            # The live herdr check covers the real one-second window.
            assert pending_interrupt["max_idle_gap"] < 1.9, "second interrupt came only in a later stop round"
            del state["agent"]
            del state["pending_interrupt"]
        else:
            state["pending_interrupt"] = {"pressed_at": now, "max_idle_gap": 0.0}
        respond("claude-escape")
    if SCENARIO == "health-repeat":
        assert TAIL == [WORKER, "ctrl+c"]
        assert agent["agent_status"] in ("idle", "done")
        if agent["agent_status"] == "done" and not state.get("interrupted"):
            state["interrupted"] = True
            save()
            respond("claude-escape")
        del state["agent"]
        save()
        respond("claude-escape")
    if COORDINATOR:
        if TAIL == [WORKER, "ctrl+c"]:
            # wg stops a named coordinator that did not get its first prompt.
            assert agent["name"] == WORKER and SCENARIO in ("coordinator-prompt-lost", "coordinator-not-ready")
            del state["agent"]
            save()
            respond("claude-escape")
        if TAIL == [PANE, "ctrl+c"]:
            assert "name" not in agent
            del state["agent"]
            save()
            respond("claude-escape")
        assert TAIL == [WORKER, "esc"]
        if SCENARIO == "coordinator-stale-row":
            state["agent"].pop("name")
            state["stale_row"] = True
        else:
            del state["agent"]
        save()
        respond("claude-escape")
    if CODEX_DIALOG and TAIL == [WORKER, "esc"]:
        assert not state.get("escaped")
        state["escaped"] = True
        state["agent"] = CAPTURES["codex-retry"]["output"]["result"]["agent"]
        save()
        respond("codex-escape")
    assert TAIL == [WORKER, "ctrl+c" if CODEX_DIALOG else "esc"]
    assert state.get("escaped") if CODEX_DIALOG else SCENARIO == "trust"
    del state["agent"]
    save()
    respond("codex-ctrl-c" if CODEX_DIALOG else "claude-escape")

if COMMAND == ["agent", "prompt"]:
    assert TAIL == [WORKER, "first prompt"], TAIL
    assert agent and agent.get("name") == WORKER and agent.get("interactive_ready") is True
    assert agent["agent_status"] in ("idle", "done")
    if SCENARIO == "coordinator-prompt-lost" and not state.get("prompt_failed"):
        state["prompt_failed"] = True
        save()
        reject("agent_not_ready", "agent is not ready")
    if SCENARIO == "coordinator-prompt-failed":
        # herdr may have written part of the prompt before this failure.
        reject("agent_prompt_failed", "pty write failed")
    if SCENARIO == "coordinator-prompt-unconfirmed":
        # The reply is lost, and the agent starts a turn (maybe from other input).
        agent["agent_status"] = "working"
        save()
        raise SystemExit(0)
    if SCENARIO == "coordinator-prompt-unknown":
        # The reply is lost, and the agent shows no change yet.
        raise SystemExit(0)
    # The turn of the first prompt completes.
    agent["completion_seq"] = 1
    save()
    print(json.dumps({"id": "cli:agent:prompt", "result": {"agent": agent, "type": "agent_prompted"}}))
    raise SystemExit(0)

if COMMAND == ["agent", "start"] and state.get("reject_start"):
    # herdr checks the arguments before it starts a process.
    if state.pop("unreadable_after_reject", False):
        state["agent_list_fails_once"] = True
        save()
    reject(state["reject_start"], "agent argument is invalid")

if COMMAND == ["agent", "start"]:
    assert not agent, "started a second agent"
    assert TAIL[:8] == [WORKER, "--kind", TAIL[2], "--pane", PANE, "--timeout", "60000", "--"]
    # A start leaves the first prompt for `agent prompt` after readiness.
    assert "first prompt" not in TAIL
    assert TARGET == (["--machine", "remote"] if SCENARIO == "remote" else ["--session", "wg-fixture"])
    kind = TAIL[2]
    if kind == "codex":
        assert TAIL[8:10] == ["-c", f'projects={{{json.dumps(CWD)}={{trust_level="trusted"}}}}']
    elif SCENARIO != "remote":
        config = json.loads((HOME / ".claude.json").read_text())
        assert config["projects"][CWD]["hasTrustDialogAccepted"] is True
        if SCENARIO == "trust" and not state.get("retried"):
            config["projects"][CWD]["hasTrustDialogAccepted"] = False
            (HOME / ".claude.json").write_text(json.dumps(config))

    if (SCENARIO in ("trust", "codex-dialog") and not state.get("retried")) or SCENARIO == "other-dialog":
        state["retried"] = True
        state["agent"] = CAPTURES[f"{AGENT_KIND}-blocked-get"]["output"]["result"]["agent"]
        save()
        respond(f"{AGENT_KIND}-blocked")
    if COORDINATOR and not state.get("retried"):
        if SCENARIO == "coordinator-busy":
            state["agent"] = dict(CAPTURES["claude-retry"]["output"]["result"]["agent"], cwd=CWD)
            del state["agent"]["name"]
            del state["agent"]["interactive_ready"]
            save()
            reject("agent_pane_busy", "pane has a foreground process")
        state["retried"] = True
        state["group"] = 15856
        state["agent"] = dict(
            CAPTURES["claude-blocked-get"]["output"]["result"]["agent"],
            name=WORKER, cwd=CWD,
        )
        save()
        respond("claude-blocked")
    if COORDINATOR:
        state["group"] = state.get("group", 15856) + 1
        if SCENARIO in ("coordinator-name-lost", "coordinator-timeout", "coordinator-repeat-loss"):
            first_failure = not state.get("relaunch_failed")
            if first_failure or SCENARIO == "coordinator-repeat-loss":
                state["relaunch_failed"] = True
                replacement = dict(CAPTURES["claude-retry"]["output"]["result"]["agent"], cwd=CWD)
                replacement.pop("name")
                replacement.pop("interactive_ready")
                replacement["agent_status"] = "working" if first_failure else "done"
                state["agent"] = replacement
                save()
                if SCENARIO == "coordinator-timeout":
                    reject("timeout", "timed out waiting for agent startup")
                reject("agent_name_not_found", "named agent no longer owns the target terminal")
        def relaunched(reply):
            agent = reply["result"]["agent"]
            agent.update(cwd=CWD, name=WORKER)
            if SCENARIO == "coordinator-not-ready":
                del agent["interactive_ready"]
            if SCENARIO == "coordinator-record-error":
                state["fail_process_info"] = True
            state["agent"] = agent
            if SCENARIO == "coordinator-prompt-foreign":
                # Another process takes the pane before wg sends the prompt.
                state["agent"] = dict(agent, terminal_id="term_other")
            save()
        respond("claude-retry", relaunched)
    if SCENARIO == "health-repeat":
        def health_started(reply):
            state["agent"] = reply["result"]["agent"]
            state["agent"].update(name=WORKER, cwd=CWD)
            save()
        respond("claude-retry", health_started)
    state["agent"] = CAPTURES[f"{AGENT_KIND}-retry"]["output"]["result"]["agent"]
    save()
    if SCENARIO == "lost":
        raise SystemExit(0)
    respond(f"{AGENT_KIND}-retry")

raise SystemExit(f"Unexpected fixture command: {ARGS}")

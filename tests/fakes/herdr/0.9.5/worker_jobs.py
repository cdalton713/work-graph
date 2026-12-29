"""Replay herdr worker job traffic with a configurable workspace and agent."""

import json
import os
from pathlib import Path
import subprocess
import sys


home = Path(os.environ["HOME"])
path = home / "worker-state.json"
state = json.loads(path.read_text())
captures = json.loads(Path(__file__).with_name("captures.json").read_text())["captures"]
target, session, noun, verb, *args = sys.argv[1:]
assert (target, session) == ("--session", "wg-fixture")
with (home / "worker-calls.jsonl").open("a") as log:
    log.write(json.dumps(sys.argv[1:]) + "\n")
cwd = os.environ["FIXTURE_WORKTREE"]
agent = state.get("agent")
tabs = state["tabs"]

# A test can make the worker act while a command looks up its agent.
if noun == "agent" and verb in ("list", "get") and "during_lookup" in state:
    action = state.pop("during_lookup")
    state.pop("agent", None)
    path.write_text(json.dumps(state))
    if action == "finish":
        subprocess.run(["wg", "mail", "done", "Completed."], cwd=cwd, check=True,
                       stdout=subprocess.DEVNULL, timeout=20)
        agent = None
    elif "=" in action:
        # Another command of the coordinator changes the run row, and the agent is gone.
        subprocess.run([os.environ["FIXTURE_WG"], "run", "set", os.environ["FIXTURE_CORE"], "a", action],
                       check=True, stdout=subprocess.DEVNULL, timeout=20)
        agent = None


def result(**fields):
    print(json.dumps({"result": fields}))
    raise SystemExit(0)


if (noun, verb) == ("session", "list"):
    print(json.dumps(captures["sessions"]["output"]))
elif (noun, verb) == ("agent", "list"):
    if state.get("unreadable"):
        print("unreadable session")
        raise SystemExit(0)
    result(agents=[agent] if agent else [])
elif (noun, verb) == ("agent", "get"):
    if agent and args == [agent["name"]]:
        result(agent=agent)
    print(json.dumps({"error": {"code": "agent_not_found", "message": "Agent not found"}}), file=sys.stderr)
    raise SystemExit(1)
elif (noun, verb) == ("tab", "list"):
    assert args == ["--workspace", "w5"]
    result(tabs=[dict(tab_id=key, label=tab["label"], number=2, pane_count=2 if tab.get("split") else 1)
                 for key, tab in tabs.items()])
elif (noun, verb) == ("pane", "list"):
    assert args == ["--workspace", "w5"]
    result(panes=[dict(tab_id=key, pane_id=pane) for key, tab in tabs.items()
                  for pane in [tab["pane"]] + ["w5:p9"] * bool(tab.get("split"))])
elif (noun, verb) == ("tab", "create"):
    assert args[:4] == ["--workspace", "w5", "--cwd", cwd]
    key, pane = "w5:t3", "w5:p3"
    assert key not in tabs
    tabs[key] = {"label": args[args.index("--label") + 1], "pane": pane}
    path.write_text(json.dumps(state))
    result(tab={"tab_id": key}, root_pane={"pane_id": pane})
elif (noun, verb) == ("pane", "process-info"):
    busy = agent is not None or state.get("busy_pane") == args[1]
    group = 2 if busy else 1
    result(process_info={"shell_pid": 1, "foreground_process_group_id": group,
                         "foreground_processes": [{"pid": group, "cwd": cwd}]})
elif (noun, verb) == ("agent", "start"):
    assert agent is None
    assert args[1:4] == ["--kind", "codex", "--pane"]
    # herdr drops the name when a first turn from the command line passes the start limit.
    assert not args[-1].startswith("wg: "), args
    state["agent"] = dict(captures["codex-retry"]["output"]["result"]["agent"],
                          name=args[0], cwd=cwd, pane_id=args[4], workspace_id="w5")
    path.write_text(json.dumps(state))
    result(agent=state["agent"])
elif (noun, verb) == ("agent", "prompt"):
    assert agent and args[0] == agent["name"]
    result()
else:
    raise AssertionError(sys.argv)

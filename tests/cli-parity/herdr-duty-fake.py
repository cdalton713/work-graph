"""Serve recorded herdr response shapes for the scheduled duty fixture."""
import json
import os
from pathlib import Path
import sys

captures = json.loads(
    (Path(__file__).resolve().parents[1] / "fakes/herdr/0.9.5/captures.json").read_text()
)["captures"]
home = Path(os.environ["HOME"])
health = Path(os.environ["FIXTURE_HEALTH_WORKTREE"])
if sys.argv[1:] == ["--version"]:
    print("herdr 0.9.5")
    raise SystemExit(0)

target, session, *args = sys.argv[1:]
assert (target, session) == ("--session", "duty")
with (home / "herdr-duty-calls.jsonl").open("a") as output:
    print(json.dumps(args), file=output)
running = home / "herdr-running"
inventory = home / "herdr-inventory.json"
started = home / "herdr-started.json"


def respond(capture):
    record = captures[capture]
    print(json.dumps(record["output"]), file=sys.stderr if record["stream"] == "stderr" else sys.stdout)
    raise SystemExit(record["exit"])


match args[:2]:
    case ["server"]:
        assert not running.exists(), "started a second server"
        running.touch()
        raise SystemExit(0)
    case ["session", "list"]:
        if os.environ.get("FIXTURE_SESSION_LIST_ERROR"):
            print("fixture could not list sessions", file=sys.stderr)
            raise SystemExit(1)
        print(json.dumps({"sessions": [{"name": session, "running": running.exists()}]}))
    case ["worktree", "list"]:
        print(json.dumps({"result": {
            "source": {"repo_key": "fixture"},
            "worktrees": [{"path": str(health), "branch": "wg/example-health",
                           "is_linked_worktree": True, "open_workspace_id": "w5"}],
        }}))
    case ["agent", "list"]:
        agents = json.loads(inventory.read_text()) if running.exists() and inventory.is_file() else []
        print(json.dumps({"result": {"agents": agents}}))
    case ["agent", "get"]:
        if started.exists():
            print(started.read_text())
        else:
            respond("codex-name-released")
    case ["agent", "read"]:
        print("")
    case ["tab", "list"]:
        print(json.dumps({"result": {"tabs": []}}))
    case ["tab", "create"]:
        assert Path(args[args.index("--cwd") + 1]) == health
        respond("tab-create-codex")
    case ["pane", "process-info"]:
        record = captures["codex-shell"]["output"]
        record["result"]["process_info"]["foreground_processes"][0]["cwd"] = str(health)
        print(json.dumps(record))
    case ["agent", "start"]:
        assert running.exists()
        # The first prompt comes after readiness, with `agent prompt`.
        assert args[2].startswith("wgs-") and "--report <file>" not in args[-1]
        record = captures["codex-retry"]["output"]
        record["result"]["agent"].update(name=args[2], cwd=str(health))
        started.write_text(json.dumps(record))
        print(json.dumps(record))
    case ["agent", "prompt"]:
        assert args[2].startswith("wgs-") and "--report <file>" in args[3]
        started.unlink()
        print(json.dumps({"result": {}}))
    case _:
        raise SystemExit(f"unexpected herdr duty command {args!r}")

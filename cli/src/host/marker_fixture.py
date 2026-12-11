"""Run marker assertions with the loaded plans and service stubs used by Orca parity."""

import io
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "tests/cli-parity"))
from orca_trace import CONTRACT, GOLDEN, REPO, Service, page, read, run_case


original_post = Service.post


def post(service, handler):
    payload = handler.rfile.read(int(handler.headers["Content-Length"]))
    query = json.loads(payload)["query"]
    if "projectUpdateCreate(" in query:
        handler.reply({"data": {"projectUpdateCreate": {"projectUpdate": {"id": "update"}}}})
    elif "documentCreate(" in query:
        handler.reply({"data": {"documentCreate": {"success": True, "document": {"id": "report"}}}})
    elif "issueCreate(" in query:
        handler.reply({"data": {"issueCreate": {"issue": {"id": "health", "identifier": "EX-4"}}}})
    elif "team(id:" in query and "labels(" in query:
        handler.reply({"data": {"team": {"labels": page([{"id": "health", "name": "health"}])}}})
    else:
        handler.rfile = io.BytesIO(payload)
        original_post(service, handler)


def run(binary):
    contract = (REPO / CONTRACT).read_bytes()
    cases = {case["name"]: case for case in read(GOLDEN / "cases.json")}
    selected = [
        cases[name]
        for name in ("dispatch-fresh", "claim-send", "cleanup", "move-merged",
                     "load-rename", "next", "wake", "autostart", "agents", "doctor", "join")
    ]
    selected.extend([
        dict(cases["next"], commands=[["watch", "{plan}", "--all", "--no-publish"]]),
        dict(cases["health"], exit=[0, 0, 0],
             commands=[*cases["health"]["commands"], ["health", "{plan}", "--due"]],
             orca={**cases["health"]["orca"], "agent list": 1}),
        dict(cases["doctor"], commands=[["health", "{plan}", "--report", "{tmp}/report.json"]]),
        dict(cases["doctor"], commands=[["agents", "--uninstall"]]),
        dict(cases["next"], commands=[["tick", "--root", "{tmp}", "--channel", "none"]], orca={}),
    ])
    with TemporaryDirectory() as temp, patch.object(Service, "post", post):
        shim = Path(temp) / "wg"
        shim.write_text(
            f"#!{sys.executable}\n"
            "import os, sys, json\n"
            "from pathlib import Path\n"
            "args = sys.argv[1:]\n"
            "if '--report' in args:\n"
            "    Path(args[args.index('--report') + 1]).write_text('{\"findings\":[]}')\n"
            "os.environ['WG_MARKER_FIXTURE_ARGS'] = json.dumps(args)\n"
            f"binary = {str(binary)!r}\n"
            "os.execv(binary, [binary, '--exact', 'host::tests::marker_fixture_command', '--nocapture'])\n"
        )
        shim.chmod(0o755)
        for case in selected:
            run_case(case, shim, None, contract=contract)


if __name__ == "__main__":
    run(Path(sys.argv[1]).resolve())

"""Compare public coordinator decisions using one synthetic Linear, page and gh boundary."""

from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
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
from suite import REFERENCE

CANDIDATE = [str(Path(sys.argv[1]).resolve())]


def page(rows):
    return {"nodes": list(rows), "pageInfo": {"hasNextPage": False}}


def write(path, value):
    path.write_text(json.dumps(value))


GH = r"""
import json, os, re, sys
from pathlib import Path

root = Path(os.environ["HOME"])
data = json.loads((root / "prs").read_text())
args = sys.argv[1:]
with (root / "calls").open("a") as log:
    print(json.dumps(args), file=log)
if args[:2] == ["repo","view"]:
    result = {"owner":{"login":"fixture"},"name":"graph","url":"https://fixture.invalid/fixture/graph",
              "nameWithOwner":"fixture/graph"}
elif args[:2] == ["api","graphql"]:
    assert args[2:4] == ["--hostname","fixture.invalid"]
    query = next(arg for arg in args if arg.startswith("query="))
    assert query.count("{") == query.count("}")
    ids = re.findall(r"pr([0-9]+):\s*pullRequest\(", query)
    assert 1 <= len(ids) <= 50
    result = {"data":{"repository":{"pr"+n:data.get(n) for n in ids}}}
elif args[:2] in (["pr","view"], ["pr","checks"]):
    pr = data.get(args[2])
    if pr and args[1]=="checks" and pr.get("denied"):
        sys.exit("fixture access denied")
    if pr and args[1]=="checks" and pr.get("brokenChecks"):
        print("not valid JSON")
        sys.exit(0)
    if not pr:
        sys.exit("fixture read failed")
    result = (dict(pr,comments=pr["comments"]["nodes"],reviews=pr["reviews"]["nodes"])
              if args[1]=="view" else [{"name":"fallback","bucket":"pass"}])
else:
    sys.exit("unexpected gh arguments "+repr(args))
print(json.dumps(result))
"""


STATUSES = ("Todo", "Ready", "In Progress", "In Review", "Ready to Merge", "Merged", "Verifying", "Done")


class Services:
    def __init__(self, root, settings):
        self.root = root
        self.dir = root / "example-core"
        self.dir.mkdir()
        tools = root / "bin"
        tools.mkdir()
        gh = tools / "gh"
        gh.write_text(f"#!{sys.executable}\n" + GH)
        gh.chmod(0o755)
        agent = tools / "claude"
        agent.write_text('#!/bin/sh\necho run >> "$HOME/agent-runs"\n'
                         """cat "$HOME/agent-answer" 2>/dev/null || echo '{"met": true, "evidence": "approved"}'\n""")
        agent.chmod(0o755)
        orca = tools / "orca"
        orca.write_text("#!/bin/sh\nexit 1\n")
        orca.chmod(0o755)
        self.config = root / "config"
        write(
            self.config,
            {
                "human": "Operator",
                "page_url": "https://page.invalid",
                "agent_merge": ["fixture"],
                "workspaces": [
                    {"id": "default", "team": "EX", "page_url": "https://page.invalid"}
                ],
            },
        )
        self.env = dict(
            settings,
            HOME=str(root),
            PATH=str(tools),
            WG_CONFIG=str(self.config),
            ORCA_CLI_COMMAND=str(orca),
            WG_LINK="off",
            WG_DEFAULT_LINK_TOKEN="page-key",
        )
        self.reset()

    def reset(self):
        self.plan = {
            "effort": {"name": "Example", "workspace": "default", "team": "EX"},
            "phases": [{"key": "1", "target": "main", "name": "Build"}],
            "nodes": [],
            "edges": [],
        }
        self.km = {
            "project": {"id": "project"},
            "nodes": {},
            "run": {"effort": {}, "nodes": {}},
        }
        self.live = {}
        self.prs = {}
        self.claims = []
        self.role = "owner"
        self.refusals = {}
        self.claim_events = []
        self.triage = []
        self.docs = []
        self.cards = []
        self.triage_error = False
        self.moves = []
        self.autonomy_label = None
        self.plan_review_on = None
        self.project_labels = []  # besides the level labels, before them
        self.updates = []
        self.replies_refused = False

    def node(self, key, status="Ready", kind="task", labels=(), lane=None, **row):
        node = {"key": key, "kind": kind, "title": key, "phase": "1"}
        if kind == "task":
            node.update(lane=lane or key, owns=[key + "/*"])
        self.plan["nodes"].append(node)
        self.km["nodes"][key] = {"id": key, "identifier": "EX-" + key}
        if row:
            self.km["run"]["nodes"][key] = row
        self.live[key] = {
            "id": key,
            "team": {"id": "team"},
            "identifier": "EX-" + key,
            "title": key,
            "state": {
                "name": status,
                "type": "completed" if status == "Done" else "started",
            },
            "labels": page({"name": l} for l in labels),
        }

    def edge(self, upper, lower):
        self.plan["edges"].append({"from": upper, "to": lower})

    def pr(self, n, **overrides):
        pr = dict(
            state="OPEN",
            headRefOid="a" * 40,
            isDraft=False,
            baseRefName="main",
            mergeable="MERGEABLE",
            mergeCommit=None,
            reviews=page([]),
            comments=page([]),
            commits=page([{"commit": {"statusCheckRollup": None}}]),
        )
        self.prs[str(n)] = pr | overrides
        return {"pr": str(n), "code_done_head": "a" * 40}

    def share(self):
        self.km["collab"] = {
            "project": "project",
            "name": "Example",
            "workspace": "shared:test",
            "page": "https://page.invalid",
            "version": 1,
            "settings": self.plan["effort"].copy(),
            "plan_sha": hashlib.sha256(json.dumps(self.plan).encode()).hexdigest(),
        }

    def get(self, h):
        if h.path.endswith(("/plan", "/claims")):
            assert (
                h.headers["Authorization"] == "Bearer page-key"
                and h.headers["x-workspace"] == "shared:test"
            )
        if h.path.endswith("/plan"):
            h.send_response(304)
            h.end_headers()
        elif h.path.endswith("/claims"):
            h.reply({"role": self.role, "claims": self.claims})
        else:
            h.send_error(404)

    def update(self, h):
        assert (
            h.headers["Authorization"] == "Bearer page-key"
            and h.headers["x-workspace"] == "shared:test"
        )
        key = h.path.rsplit("/", 1)[1]
        if h.path.endswith("/plan"):
            payload = json.loads(h.rfile.read(int(h.headers["Content-Length"])))
            assert payload["keymap"]["project"]["id"] == "project"
            return h.reply({"version": 2})
        if h.command == "PUT":
            assert json.loads(h.rfile.read(int(h.headers["Content-Length"]))) == {
                "job": "work"
            }
        self.claim_events.append((h.command, key))
        status = self.refusals.get(key, 200)
        h.send_response(status)
        h.end_headers()
        payload = {"error": "claim lost"}
        if status == 409:
            payload["claim"] = {
                "holder": "Other",
                "job": "review",
                "leaseUntil": "tomorrow",
            }
        h.wfile.write(json.dumps(payload).encode())

    def post(self, h):
        assert h.headers["Authorization"] == "fixture-key"
        request = json.loads(h.rfile.read(int(h.headers["Content-Length"])))
        query = "".join(request["query"].split())
        v = request["variables"]
        if "issues(first:25" in query:
            result = {"issues": page(self.live[k] for k in v["ids"])}
        elif "labels:{some:" in query:
            result = {"issues": page(
                issue | {"comments": page([{"body": "old answer", "createdAt": "2026-01-01T00:00:00Z"}])}
                for issue in self.live.values() if any(l["name"] == v["n"] for l in issue["labels"]["nodes"])
            )}
        elif "project(id:" in query and "issues(first:" in query:
            if self.triage_error:
                return h.reply({"errors": [{"message": "fixture triage unavailable"}]})
            result = {"project": {"issues": page(self.triage)}}
        elif "project(id:" in query and "labels(first:" in query:
            effort = self.km["run"]["effort"]
            result = {
                "project": {
                    "name": "Example",
                    "projectUpdates": page(self.updates),
                    # Linear filters `marks` by name, so they come also when the first page of labels is full.
                    "marks": page(l for l in self.project_labels if l["name"] in ("paused", "on-hold")),
                    "labels": page(
                        [
                            {
                                "name": self.autonomy_label or effort.get("autonomy_seen", "standard"),
                                "parent": {"name": "autonomy"},
                            },
                            {
                                "name": "review:"
                                + effort.get("review_seen", "thorough"),
                                "parent": {"name": "review"},
                            },
                        ] + ([{"name": "plan-review:on", "parent": {"name": "plan-review"}}]
                             if (self.plan_review_on if self.plan_review_on is not None
                                 else effort.get("plan_review_seen") == "on") else [])
                        + [l for l in self.project_labels[:47]]
                    )
                }
            }
        elif "documentCreate(" in query:
            self.docs.append(v["i"]["content"])
            result = {"documentCreate": {"success": True, "document": {"id": "doc"}}}
        elif "issue(id:" in query and "comments(" in query:
            result = {"issue": {"comments": page([])}}
        elif "commentCreate(" in query:
            if v["i"].get("projectUpdateId") and self.replies_refused:
                return h.reply({"data": {"commentCreate": {"success": False}}})
            if update := v["i"].get("projectUpdateId"):
                next(u for u in self.updates if u["id"] == update)["comments"]["nodes"].append(
                    {"body": v["i"]["body"], "createdAt": "2026-01-02T00:00:00Z"})
            self.cards.append(v["i"]["body"])
            result = {"commentCreate": {"success": True, "comment": {"id": "card"}}}
        elif "team(id:" in query and "states(" in query:
            result = {"team": {"states": page({"id": name, "name": name} for name in STATUSES)}}
        elif "team(id:" in query and "labels(first:" in query:
            result = {"team": {"labels": page([])}}
        elif "teams(filter:" in query:
            states = page({"id": name, "name": name} for name in STATUSES)
            result = {"teams": page([{"id": "team", "states": states}])}
        elif "issueUpdate(" in query:
            fields = v.get("input") or v.get("i") or v
            self.moves.append((v["id"], fields.get("stateId")))
            if fields.get("stateId"):
                self.live[v["id"]]["state"] = {
                    "name": fields["stateId"],
                    "type": "completed" if fields["stateId"] == "Done" else "started",
                }
            result = {"issueUpdate": {"success": True, "issue": self.live[v["id"]]}}
        elif "organization{" in query:
            result = {"organization": {"subscription": {"type": "paid"}}}
        else:
            raise AssertionError(query)
        h.reply({"data": result})

    def execute(self, binary, args, code=0):
        write(wgd(self.dir) / "plan.json", self.plan)
        write(wgd(self.dir) / "keymap.json", self.km)
        write(self.root / "prs", self.prs)
        (self.root / "calls").write_text("")
        self.claim_events.clear()
        proc = subprocess.run(
            [*binary, *args],
            cwd=self.root,
            env=self.env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        assert proc.returncode == code, (binary, args, proc.stdout, proc.stderr)
        calls = [
            json.loads(line) for line in (self.root / "calls").read_text().splitlines()
        ]
        return proc, calls

    def compare(self, *options, expected=(), code=0):
        args = ["next", str(self.dir), "--all", "--no-publish", *options]
        ref, _ = self.execute(REFERENCE, args, code)
        events = self.claim_events.copy()
        actual, calls = self.execute(CANDIDATE, args, code)
        # The installed command in a suggested shell line differs between the two runtimes.
        assert actual.stdout == ref.stdout.replace(
            "python3 -I " + REFERENCE[-1] + " evidence", "wg evidence"
        ), (ref.stdout, actual.stdout, actual.stderr)
        assert self.claim_events == events, (events, self.claim_events)
        for line in expected:
            assert line in actual.stdout, (line, actual.stdout)
        return actual, calls


def decisions(f):
    f.node("ship", "Verifying", "ship-point")
    f.node("dispatch", lane="stack")
    f.node("stale", lane="stack")
    f.node("lower", "In Review", lane="stack", **(f.pr(1) | {"code_done_head": "old"}))
    f.edge("stale", "lower")
    f.edge("ship", "lower")
    f.node(
        "draft", "In Review", review_head="old", agent="codex", **f.pr(2, isDraft=True)
    )
    f.node(
        "reviewlimit",
        "In Review",
        review_head="old",
        review_round="2",
        **f.pr(3, isDraft=True),
    )
    f.node("undraft", "In Review", review="clean", **f.pr(4, isDraft=True))
    f.node("thorough", "In Review", **f.pr(5))
    f.node(
        "newreview",
        "In Review",
        merge_review="requested",
        **f.pr(6, reviews=page([{"body": "finding"}])),
    )
    f.node(
        "restack",
        "In Review",
        review="clean",
        gate="thorough",
        **f.pr(7, baseRefName="old"),
    )
    f.node(
        "merged", "In Review", **f.pr(8, state="MERGED", mergeCommit={"oid": "b" * 40})
    )
    f.node("closed", "In Review", **f.pr(9, state="CLOSED"))
    failed = {
        "__typename": "CheckRun",
        "name": "test",
        "status": "COMPLETED",
        "conclusion": "FAILURE",
        "startedAt": "2020",
    }
    passed = dict(failed, conclusion="SUCCESS", startedAt="2021")

    def checks(*contexts):
        return page([{"commit": {"statusCheckRollup": {"contexts": page(contexts)}}}])

    f.node("ci", "In Review", gate="thorough", **f.pr(10, commits=checks(failed)))
    f.node(
        "rerun",
        "In Review",
        gate="thorough",
        **f.pr(11, commits=checks(failed, passed)),
    )
    f.node(
        "fallback",
        "In Review",
        gate="thorough",
        **f.pr(12, comments={"nodes": [], "pageInfo": {"hasNextPage": True}}),
    )
    f.node(
        "receipt",
        "In Progress",
        state="running",
        step="receipt",
        job="work",
        dispatch="dispatch-id",
    )
    f.node("unknown", "Unmapped")
    for i in range(13, 54):
        f.node(str(i), "In Review", gate="thorough", **f.pr(i))
    f.km["run"]["effort"]["wave"] = "dispatch,stale"
    f.triage = [
        {
            "id": "triage",
            "identifier": "EX-T",
            "title": "unexpected task",
            "state": {"name": "Triage"},
        }
    ]
    actual, calls = f.compare(
        expected=[
            "do dispatch dispatch",
            "wait below stale",
            "do review draft EX-draft: #2 round 1, agent claude",
            "wait human reviewlimit",
            "do undraft undraft",
            "do merge-review thorough",
            "read the new review",
            "do restack restack",
            "do merged merged",
            "do closed closed",
            "do verify ci",
            "do ask-merge rerun",
            "do ask-merge fallback",
            "no twin",
            "claim comment is not written",
            "note triage EX-T",
            "wait blockers ship",
        ]
    )
    batches = [a for a in calls if a[:2] == ["api", "graphql"]]
    assert len(batches) == 2 and len(calls) == 5, calls
    assert [(a[1], a[2]) for a in calls if a[0] == "pr"] == [
        ("view", "12"),
        ("checks", "12"),
    ]
    f.km["run"]["effort"]["autonomy_seen"] = "full"
    _, calls = f.compare(expected=["do merge rerun", "do triage EX-T"])
    assert sum(a[-1] == "nameWithOwner" for a in calls) == 1, calls

    f.reset()
    f.node("ship", "Verifying", "ship-point")
    f.node("idle")
    f.node("done", "Merged", pr="4")
    f.km["run"]["effort"]["wave"] = "obsolete"
    p, _ = f.compare(expected=["do wave: pick the next wave from idle"])
    assert "fixture read failed" in p.stderr
    f.node("broken", "In Review", pr="99")
    f.compare(code=2)
    f.triage_error = True
    f.node(
        "checks",
        "In Review",
        gate="thorough",
        **f.pr(
            100,
            reviews={"nodes": [], "pageInfo": {"hasNextPage": True}},
            brokenChecks=True,
        ),
    )
    p, _ = f.compare("--wait", expected=["do wave:", "do ask-merge checks"])
    assert (
        "fixture triage unavailable" in p.stderr and "fixture read failed" in p.stderr
    )

    f.reset()
    f.node("merge", "Ready", "merge-point")
    f.node("ship", "Ready", "ship-point")
    f.edge("ship", "merge")
    f.compare(expected=["do close merge"])
    f.live["merge"]["state"]["name"] = "Done"
    f.compare(expected=["do verifying ship"])
    f.live["ship"]["state"]["name"] = "Verifying"
    f.compare(expected=["do ship ship"])
    f.node("landed", "Merged", **f.pr(1, state="MERGED", mergeCommit={"oid": "b" * 40}))
    f.compare(expected=["do full-suite ship"])
    full_suite(f)


def ship_done(f, binary):
    """The refusal of `wg move ship Done`: the guard stops the move before a write."""
    p, _ = f.execute(binary, ["move", str(f.dir), "ship", "Done"], 1)
    return p.stdout, p.stderr.replace("python3 -I " + REFERENCE[-1], "wg")


def full_suite(f):
    """A repo-wide run of the config test runner is valid in `wg next` and for the ship point."""
    tool = f.root / "bin" / "git"
    tool.symlink_to(shutil.which("git"))
    # The settings of the user's git do not reach the fixture.
    isolated = {"HOME": str(f.root), "PATH": str(f.root / "bin"), "GIT_CONFIG_NOSYSTEM": "1",
                "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null"}
    git = lambda *args: subprocess.run(
        [str(tool), "-C", str(f.dir), *args], check=True, capture_output=True, text=True, env=isolated
    ).stdout.strip()

    def waiting():
        f.live["ship"]["state"] = {"name": "Verifying", "type": "started"}
        f.live["landed"]["state"] = {"name": "Merged", "type": "started"}

    git("init", "-q")
    git("-c", "user.name=fixture", "-c", "user.email=fixture@fixture.invalid",
        "commit", "-q", "--allow-empty", "-m", "merged")
    sha = git("rev-parse", "HEAD")
    f.prs["1"]["mergeCommit"] = {"oid": sha}
    settings = json.loads(f.config.read_text())
    runner = {"run": ["runner", "run", "--"], "suite": [":test"], "options": ["--quiet"],
              "commit_marker": "commit ([0-9a-f]+)", "lint": ["runner", "lint"]}
    write(f.config, settings | {"test_runner": runner})
    evidence = wgd(f.dir) / "evidence"
    evidence.mkdir()
    record = {"sha": sha, "valid": True, "exit": 0, "scope": "full",
              "command": ["runner", "run", "--", ":test", "--quiet"]}
    try:
        write(evidence / "@full-1.json", record)
        p, _ = f.compare()
        assert "full-suite" not in p.stdout, p.stdout
        # The ship point accepts the record: the move runs, and the merged task of the phase closes.
        shipped = []
        for binary in (REFERENCE, CANDIDATE):
            waiting()
            f.moves.clear()
            p, _ = f.execute(binary, ["move", str(f.dir), "ship", "Done"])
            shipped.append((p.stdout, f.moves.copy()))
        assert shipped[0] == shipped[1], shipped
        assert shipped[1] == (
            "EX-ship: Verifying -> Done\nEX-landed: Merged -> Done\n",
            [("ship", "Done"), ("landed", "Done")],
        ), shipped
        waiting()
        # Both native paths need the full commit id. The reference accepts a short one that git can
        # resolve, so only the native command runs here.
        write(evidence / "@full-1.json", record | {"sha": sha[:12]})
        invalid = "the repo-wide test run of phase 1 is invalid"
        p, _ = f.execute(CANDIDATE, ["next", str(f.dir), "--all", "--no-publish"])
        assert "do full-suite ship EX-ship: " + invalid in p.stdout, p.stdout
        out, _ = ship_done(f, CANDIDATE)
        assert f"FAIL ship: {invalid}" in out and not f.moves[2:], (out, f.moves)
        # A failed run stops both paths with the exit status, which shows that each path took the
        # record as a run of the effort's test command.
        write(evidence / "@full-1.json", record | {"exit": 1, "log": "full.log"})
        failed = f"the repo-wide test run on {sha[:10]} failed (exit 1)"
        f.compare(expected=["do full-suite ship EX-ship: " + failed])
        outputs = [ship_done(f, binary) for binary in (REFERENCE, CANDIDATE)]
        assert outputs[0] == outputs[1] and f"FAIL ship: {failed}" in outputs[1][0], outputs
        write(evidence / "@full-1.json", record | {"command": ["runner", "run", "--", "a:test"]})
        f.compare(expected=["do full-suite ship EX-ship: " + invalid])
        outputs = [ship_done(f, binary) for binary in (REFERENCE, CANDIDATE)]
        assert outputs[0][0].replace(
            "python3 -I " + REFERENCE[-1] + " evidence", "wg evidence"
        ) == outputs[1][0] and f"FAIL ship: {invalid}" in outputs[1][0], outputs
    finally:
        write(f.config, settings)
        (evidence / "@full-1.json").unlink()
        tool.unlink()


def scheduled(f):
    f.reset()
    f.node("ship", "Ready", "ship-point")
    f.node("ready", "Ready to Merge", gate="thorough", **f.pr(1))
    f.node("other", "Ready to Merge")
    f.node("ask", "Ready", "decision")
    f.km["run"]["effort"]["autonomy_seen"] = "full"
    f.share()
    f.claims = [
        {
            "node": "other",
            "mine": False,
            "holder": "Another",
            "stale": False,
            "job": "work",
        }
    ]
    state = f.root / ".local/state/work-graph/tick.json"
    state.parent.mkdir(parents=True, exist_ok=True)
    for binary in [REFERENCE, CANDIDATE]:
        write(state, {})
        proc, _ = f.execute(
            binary, ["tick", "--root", str(f.root), "--channel", "none"]
        )
        record = json.loads(state.read_text())["default/project"]
        assert record["members"] == {
            "ask": {"issue": "EX-ask", "reason": "do ask: ask"}
        }, (record, proc.stderr)
    f.prs["1"]["comments"]["pageInfo"]["hasNextPage"] = True
    f.prs["1"]["denied"] = True
    proc, _ = f.execute(
        CANDIDATE, ["tick", "--root", str(f.root), "--channel", "none"], code=1
    )
    assert "fixture access denied" in proc.stdout and "EOF" not in proc.stdout, (
        proc.stdout
    )


def publication(f):
    f.reset()
    f.node("ship", "Ready", "ship-point")
    f.node(
        "a",
        "In Progress",
        job="work",
        state="running",
        dispatch="receipt-id",
        step="receipt",
    )
    f.node("b", "In Review", gate="thorough", **f.pr(7))
    f.km["run"]["effort"]["wave"] = "a,b"

    def run(binary):
        f.docs.clear()
        f.cards.clear()
        proc, _ = f.execute(binary, ["next", str(f.dir), "--all"])
        assert len(f.docs) == 1 and len(f.cards) == 3, (proc.stderr, f.docs, f.cards)
        doc = json.loads(f.docs[0].split("```json\n")[1].split("\n```")[0])
        for key in ["at", "ran"]:
            doc.pop(key)
        km = json.loads((wgd(f.dir) / "keymap.json").read_text())
        return proc.stdout, doc, list(f.cards), km["status_doc"]["sha"]

    expected = run(REFERENCE)
    actual = run(CANDIDATE)
    assert actual == expected, (actual, expected)
    assert any("receipt-id" in line["text"] for line in actual[1]["lines"])
    assert any("do ask-merge: #7" in card for card in actual[2])

    f.km["run"]["effort"]["reviewer_tokens"] = "127"
    journal = wgd(f.dir) / "journal.1.jsonl"
    journal.mkdir()
    try:
        for binary in (REFERENCE, CANDIDATE):
            f.docs.clear()
            proc, _ = f.execute(binary, ["next", str(f.dir), "--all"])
            assert proc.stderr.count("warn metrics:") == 1, proc.stderr
            assert len(f.docs) == 1, (proc.stderr, f.docs)
            doc = json.loads(f.docs[0].split("```json\n")[1].split("\n```")[0])
            assert doc["lines"][-1] == {
                "level": "note",
                "text": "metrics @effort -: nodes=0 asks=0 pr_rounds=0 pr_blocking=0 plan_blocking=0 "
                        "plan_notes=0 reviewer_jobs=0 reviewer_minutes=0 reviewer_tokens=0",
            }, doc
    finally:
        journal.rmdir()


def collaboration(f):
    f.reset()
    f.node("mine", "In Progress", state="running")
    f.node("other", "Ready to Merge")
    f.node("local", "In Review", labels=["agent:codex"], agent="codex")
    f.node("needs", "Needs Partner")
    f.node("free")
    f.node("done", "Done")
    f.node("ship", "Ready", "ship-point")
    f.km["run"]["effort"]["wave"] = "free"
    f.share()

    def claim(key, mine=True, **fields):
        return (
            dict(node=key, mine=mine, job="work", holder="Other", stale=False) | fields
        )

    f.claims = [claim("mine"), claim("other", False), claim("absent"), claim("done")]
    for status in [404, 409]:
        f.refusals["mine"] = status
        p, _ = f.compare(
            expected=[
                "do reconcile mine: claim lost",
                "do reconcile absent: this account holds a claim",
                "note human other: waits on Other",
                "do reconcile local: no claim",
                "note human needs: waits on Partner",
                "do dispatch free",
            ]
        )
        assert ("PUT", "mine") in f.claim_events and (
            "DELETE",
            "done",
        ) in f.claim_events
        if status == 409:
            assert "Other, job=review, lease ends tomorrow" in p.stdout
    f.refusals["mine"] = 503
    f.compare(expected=["wait claims page: the claims page answered HTTP 503"])
    f.refusals.clear()
    f.role = "collaborator"
    f.live["ship"]["state"]["name"] = "Needs Lead"
    f.claims[1].update(stale=True, leaseUntil="2999-01-01T00:00:00Z")
    f.compare(
        expected=[
            "note stale other: Other, lease ended 0s ago",
            "note human ship: waits on Lead",
        ]
    )
    f.live["ship"]["state"]["name"] = "Done"
    f.live["mine"]["state"]["name"] = "Done"
    f.claims = [claim("mine"), claim("done")]
    state = f.root / ".local/state/work-graph/tick.json"
    state.parent.mkdir(parents=True, exist_ok=True)
    write(state, {"default/project": {"complete": True}})
    f.execute(CANDIDATE, ["tick", "--root", str(f.root), "--channel", "none"])
    assert f.claim_events == [("DELETE", "mine"), ("DELETE", "done")], f.claim_events


def plan_review_decisions(f):
    f.reset()
    f.node("a", "Ready")
    f.node("ship", "Todo", "ship-point")
    f.edge("ship", "a")
    f.plan["effort"]["agents"] = {"reviewer": {"agent": "claude"}}
    f.km["run"]["effort"].update(plan_review_seen="on", wave="a")
    actual, _ = f.compare(expected=["do graph-review @effort round 1: 2 nodes, agent claude"])
    assert "do dispatch a" not in actual.stdout
    f.node("b", "Ready")
    f.km["run"]["effort"].update(wave="a,b", graph_review_cycle_state="running", graph_review_state="running",
                               graph_review_scope=["a"], graph_review_started_at="2999-01-01T00:00:00Z",
                               graph_review_dispatch="graph-worker")
    actual, _ = f.compare(expected=["wait plan-reviewer @effort: graph review round 1, dispatch graph-worker"])
    assert "do dispatch b" not in actual.stdout
    assert "do readiness-review" not in actual.stdout
    effort = f.km["run"]["effort"]
    started = effort.pop("graph_review_started_at")
    effort.update(graph_review_state="prepared", graph_review_step="start")
    actual, _ = f.compare(expected=["wait plan-reviewer @effort: graph review round 1, graph worker start has no receipt"])
    assert "do dispatch b" not in actual.stdout
    effort["graph_review_retry_request"] = "replay-graph"
    f.compare(expected=["do graph-review @effort: resume graph review round 1"])
    effort.pop("graph_review_retry_request")
    effort["graph_review_started_at"] = started
    f.km["run"]["effort"].update(graph_review_cycle_state="reported", graph_review_state="reported",
                               plan_finding_example={"kind": "graph", "severity": "blocking", "state": "fix", "nodes": ["a"]})
    actual, _ = f.compare(expected=[
        "do graph-review @effort round 2: 1 nodes, agent claude",
        "wait plan-reviewer @effort: graph review round 1 awaits completion",
    ])
    assert "do dispatch b" not in actual.stdout
    f.plan_review_on = False
    actual, _ = f.execute(CANDIDATE, ["next", str(f.dir), "--all", "--no-publish"])
    assert "do dispatch b" in actual.stdout
    f.km = json.loads((wgd(f.dir) / "keymap.json").read_text())
    f.node("older", "In Progress", job="dispatch", state="running", dispatch="old-worker")
    f.plan_review_on = True
    actual, _ = f.execute(CANDIDATE, ["next", str(f.dir), "--all", "--no-publish"])
    assert "set the plan review to on (was off)" in actual.stdout
    assert "do graph-review @effort round 1" in actual.stdout
    assert "wait worker older EX-older: job=dispatch dispatch=old-worker" in actual.stdout


def answers_of_open_waits_only(f):
    f.reset()
    f.node("ship", "Todo", "ship-point")
    f.node("live", "Todo", labels=["needs-operator", "answered"])
    for key, kind in (("dropped", "canceled"), ("copy", "duplicate")):
        f.node(key, "Closed", labels=["needs-operator", "answered"])
        f.live[key]["state"]["type"] = kind
    actual, _ = f.compare(expected=["do answer live EX-live: old answer"])
    assert actual.stdout.count("do answer") == 1, actual.stdout


def each_label_of_a_hold_stops_the_effort(f):
    def plain(name, parent=None):
        return {"name": name, "parent": parent}
    f.reset()
    f.node("ship", "Todo", "ship-point")
    f.node("a", "Ready")
    f.km["run"]["effort"]["wave"] = "a"
    actual, _ = f.compare(expected=["do dispatch a"])
    many = [plain(f"label {n}") for n in range(60)]
    for labels in ([plain("on-hold")], [plain("paused")], many + [plain("on-hold")], many + [plain("paused")]):
        f.km["run"]["effort"].pop("paused_seen", None)
        f.project_labels = labels
        actual, _ = f.compare(expected=["wait paused @effort -: Operator paused this effort on the page"])
        assert "\ndo " not in actual.stdout, actual.stdout
    # A child of a label group with that name is not a pause, as on the page.
    f.project_labels = [plain("paused", {"name": "state"}), plain("on-hold", {"name": "state"})]
    actual, _ = f.compare(expected=["do dispatch a"])
    assert "paused @effort" not in actual.stdout


def tick_checks_a_hold_once(f):
    state = f.root / ".local/state/work-graph/tick.json"
    runs = f.root / "agent-runs"
    for binary in (REFERENCE, CANDIDATE):
        f.reset()
        f.node("ship", "Todo", "ship-point")
        f.project_labels = [{"name": name, "parent": None} for name in ("on-hold", "paused")]
        f.updates = [{"id": "hold", "createdAt": "2026-01-01T00:00:00Z", "comments": page([]),
                      "body": "On hold. Waiting for: Partner review\n\nCheck every 24 h: Did the partner answer?"}]
        write(state, {})
        runs.unlink(missing_ok=True)
        tick = ["tick", "--root", str(f.root), "--channel", "none"]
        first, _ = f.execute(binary, tick)
        assert "; hold: check met" in first.stdout, (binary, first.stdout, first.stderr)
        second, _ = f.execute(binary, tick)
        assert "; hold: no check due" in second.stdout, (binary, second.stdout, second.stderr)
        assert runs.read_text() == "run\n"
        assert [c["body"] for c in f.updates[0]["comments"]["nodes"]] == ["Check met: approved"]
        shown, _ = f.execute(binary, ["hold", str(f.dir)])
        assert shown.stdout == ("hold ended: check met: approved; the effort waited for Partner review "
                                "and stays paused until Operator resumes it\n")


def tick_keeps_a_check_result_until_linear_has_it(f):
    state = f.root / ".local/state/work-graph/tick.json"
    runs, answer = f.root / "agent-runs", f.root / "agent-answer"
    tick = ["tick", "--root", str(f.root), "--channel", "none"]

    def reply(result, year):
        return {"body": f"Check {result}", "createdAt": f"{year}-01-02T00:00:00Z"}
    # The replies that Linear shows at the next tick, and the replies after it.
    for binary in (REFERENCE, CANDIDATE):
        for found, after in (([], ["Check met: approved"]),
                             ([reply("not met: no", 2025)], ["Check not met: no", "Check met: approved"]),
                             ([reply("met: approved", 2999)], ["Check met: approved"]),
                             ([reply("not met: withdrawn", 2999)], ["Check not met: withdrawn"])):
            f.reset()
            f.node("ship", "Todo", "ship-point")
            f.project_labels = [{"name": name, "parent": None} for name in ("on-hold", "paused")]
            f.updates = [{"id": "hold", "createdAt": "2026-01-01T00:00:00Z", "comments": page([]),
                          "body": "On hold. Waiting for: Partner review\n\nCheck every 24 h: Did the partner answer?"}]
            write(state, {})
            runs.unlink(missing_ok=True)
            answer.unlink(missing_ok=True)
            f.replies_refused = True
            for _ in range(2):
                refused, _ = f.execute(binary, tick)
                assert "Linear did not save the result of the hold check" in refused.stdout, (binary, refused.stdout)
            # The answer changes, but the kept result reaches Linear with no new check.
            answer.write_text('{"met": false, "evidence": "changed"}\n')
            f.replies_refused = False
            f.updates[0]["comments"] = page(found)
            f.execute(binary, tick)
            quiet, _ = f.execute(binary, tick)
            assert "; hold: no check due" in quiet.stdout, (binary, quiet.stdout, quiet.stderr)
            assert [c["body"] for c in f.updates[0]["comments"]["nodes"]] == after, (binary, found)
            assert runs.read_text() == "run\n"
    answer.unlink()


def tick_keeps_the_coordinator_level_change(f):
    f.reset()
    f.node("ship", "Todo", "ship-point")
    f.km["run"]["effort"]["autonomy_seen"] = "standard"
    f.autonomy_label = "full"
    f.execute(CANDIDATE, ["tick", "--root", str(f.root), "--channel", "none"])
    ticked = json.loads((wgd(f.dir) / "keymap.json").read_text())
    assert ticked["run"]["effort"]["autonomy_seen"] == "standard"
    f.km = ticked
    actual, _ = f.execute(CANDIDATE, ["next", str(f.dir), "--all", "--no-publish"])
    assert "do autonomy @effort -: Operator set the autonomy level to full (was standard)" in actual.stdout


with (
    tempfile.TemporaryDirectory() as tmp,
    fixture_service() as (settings, _),
    ExitStack() as stack,
):
    f = Services(Path(tmp).resolve(), settings)
    for method, handler in [
        ("GET", f.get),
        ("POST", f.post),
        ("PUT", f.update),
        ("DELETE", f.update),
    ]:
        stack.enter_context(
            patch.object(
                Handler, "do_" + method, lambda h, fn=handler: fn(h), create=True
            )
        )
    decisions(f)
    scheduled(f)
    publication(f)
    collaboration(f)
    plan_review_decisions(f)
    answers_of_open_waits_only(f)
    each_label_of_a_hold_stops_the_effort(f)
    tick_checks_a_hold_once(f)
    tick_keeps_a_check_result_until_linear_has_it(f)
    tick_keeps_the_coordinator_level_change(f)

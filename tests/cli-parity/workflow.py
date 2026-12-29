"""Run the workflow commands against the same independent synthetic issue store."""
import hashlib
import json
import os
from pathlib import Path
import re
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
from suite import help_flags, run_case


def page(values):
    return {"nodes": list(values), "pageInfo": {"hasNextPage": False, "endCursor": None}}


def scenario(binary, work):
    plan = json.loads((HERE / "fixture/.wg/plan.json").read_bytes())
    plan["effort"]["slug"] = "wf"
    plan["nodes"][0]["lane"] = "core"
    plan["nodes"].reverse()
    (wgd(work) / "plan.json").write_text(json.dumps(plan))
    subprocess.run(["git", "init", "-q", str(work)], check=True)
    states = {s: {"id": s, "name": s} for s in ("Todo", "Ready", "In Progress", "Done", "Merged")}
    issues = {}
    labels = {}
    groups = {}
    active_labels = set()
    links = {}
    updates = []
    milestones = {}
    archives = []
    mutations = []
    comments = []
    fail_relation_once = True
    claim_reads = []
    refused = set()
    crowd = []  # the first page of project labels, when it has no place for the labels of a hold
    archive_error = None
    paths = {k: work / k for k in ("clean", "dirty", "unrelated", "custom-coordinator-path")}
    for path in paths.values():
        path.mkdir()
        subprocess.run(["git", "init", "-q", str(path)], check=True)
    (paths["dirty"] / "pending").write_text("user data")
    trees = [{"id": k, "path": str(p), "isMainWorktree": False, "branch": k,
              "childWorktreeIds": []} for k, p in paths.items()]
    trees[-1]["branch"] = "refs/heads/wg/wf-core"
    inventory = work / "trees.json"
    inventory.write_text(json.dumps(trees))
    tool = work / "orca"
    tool.write_text(f"#!{sys.executable}\n" + """import json,os,sys
from pathlib import Path

f=Path(os.environ['TREES'])
if sys.argv[1:3]==['worktree','list']:
    print(json.dumps({'result':{'worktrees':json.loads(f.read_text()),'truncated':False}}))
elif sys.argv[1:3]==['worktree','rm']:
    key=sys.argv[4].removeprefix('id:')
    f.write_text(json.dumps([r for r in json.loads(f.read_text()) if r['id']!=key]))
    print('{"result":{}}')
elif sys.argv[1:3]==['agent','installed']:
    print('{"ok":true,"result":{"agents":[{"id":"claude"},{"id":"codex"}]}}')
elif sys.argv[1:3]==['orchestration','worker-start']:
    spec=Path(sys.argv[sys.argv.index('--spec-file')+1])
    assert spec.read_text().startswith("WG-PLAN-REVIEW ")
    recorded = f.parent / ".wg" / "fixture-review-start"
    if spec.stem == "plan-review-graph-1" and not recorded.exists():
        recorded.touch()
        print(json.dumps({"ok": False, "error": {"message": "receipt lost", "data": {
            "recovery": {"orchestrationRequestId": "replay-graph"}
        }}}))
    elif spec.stem == "plan-review-readiness-1-text":
        print(json.dumps({"ok": False, "error": {"message": "receipt unconfirmed"}}))
    else:
        if spec.stem == "plan-review-graph-1" and recorded.read_text() == "":
            assert sys.argv[sys.argv.index("--retry-request") + 1] == "replay-graph"
            recorded.write_text("replayed")
        print(json.dumps({'ok': True, 'result': {'dispatchId': spec.stem}}))
else:
    sys.exit(1)
""")
    tool.chmod(0o755)
    config = work / "config"
    config.write_text(json.dumps({"context_limit": 142000, "coordinator_settings": {"codex": {"features": {"example": True}}}, "workspaces": [{"id": "default", "team": "EX"}]}))
    plan_response = 304
    def get(h):
        if h.headers["Authorization"] != "Bearer page-key" or h.headers["x-workspace"] != "shared:test":
            return h.send_error(403)
        if h.path.endswith("/plan"):
            h.send_response(plan_response)
            h.end_headers()
        elif h.path.endswith("/claims"):
            claim_reads.append(h.path)
            h.reply({"role": "collaborator", "claims": [
                {"node": "a", "holder": "Another", "mine": False, "job": "work"}]})
        else:
            h.send_error(404)

    def post(h):
        nonlocal fail_relation_once
        assert h.headers["Authorization"] == "fixture-key"
        req = json.loads(h.rfile.read(int(h.headers["Content-Length"])))
        q = req["query"].replace(" ", "").replace("\n", "")
        v = req["variables"]
        if "projectLabels(first:" in q:
            assert v["f"] == {"team": {"id": {"eq": "team"}}}
            data = {"projectLabels": page(groups.values())}
        elif "projectLabelCreate(" in q:
            inp = v["i"]
            assert inp["teamId"] == "team"
            uid = str(len(groups) + 1)
            groups[uid] = {"id": uid, "name": inp["name"], "isGroup": inp.get("isGroup", False),
                           "parent": groups.get(inp.get("parentId")), "retiredAt": None}
            data = {"projectLabelCreate": {"projectLabel": {"id": uid}}}
        elif "projectUpdateCreate(" in q:
            assert v["i"]["projectId"] == "p" and v["i"]["health"] == "atRisk"
            updates.append({"id": str(len(updates)), "body": v["i"]["body"], "comments": page([]),
                            "createdAt": f"2026-01-0{len(updates) + 1}T00:00:00Z"})
            data = {"projectUpdateCreate": {"success": True}}
        elif "marks:labels(" in q:
            on = [groups[uid] for uid in active_labels]
            data = {"project": {"name": "Example", "labels": page(crowd or on), "projectUpdates": page(updates),
                                "marks": page(label for label in on if label["name"] in ("paused", "on-hold"))}}
        elif "labels(first:10,filter:{name:{eq:$n}})" in q:
            data = {"project": {"labels": page(groups[uid] for uid in active_labels if groups[uid]["name"] == v["n"])}}
        elif "project(id:" in q and "labels(first:" in q:
            data = {"project": {"labels": page(crowd or [groups[uid] for uid in active_labels])}}
        elif ("projectAddLabel(" in q or "projectRemoveLabel(" in q) and groups[v["l"]]["name"] in refused:
            data = {q.split("{")[1].split("(")[0]: {"success": False}}
        elif "projectRemoveLabel(" in q:
            active_labels.remove(v["l"])
            data = {"projectRemoveLabel": {"success": True}}
        elif "projectAddLabel(" in q:
            assert v["id"] == "p" and v["l"] in groups
            active_labels.add(v["l"])
            data = {"projectAddLabel": {"success": True}}
        elif "teams(filter:" in q:
            data = {"teams": page([{"id": "team", "states": page(states.values())}])}
        elif "team(id:" in q and "labels(" in q:
            data = {"team": {"labels": page(labels.values())}}
        elif "projects(first:" in q:
            project = {"id": "p", "name": "Example", "url": "https://example.invalid/p"}
            data = {"team": {"projects": page([project] if issues else [])}}
        elif "project(id:" in q and "issues(first:" in q:
            data = {"project": {"issues": page(issues.values())}}
        elif "project(id:" in q and "projectMilestones(first:" in q:
            data = {"project": {"projectMilestones": page(milestones.values())}}
        elif "issue(id:" in q and "comments(first:" in q:
            data = {"issue": {"comments": page([])}}
        elif "projectCreate(" in q:
            data = {"projectCreate": {"project": {"id": "p", "url": "https://example.invalid/p"}}}
        elif "projectMilestoneCreate(" in q:
            uid = "m" * (1 + mutations.count("projectMilestoneCreate"))
            milestones[uid] = {"id": uid, "name": v["i"]["name"], "description": v["i"]["description"]}
            data = {"projectMilestoneCreate": {"projectMilestone": {"id": uid}}}
        elif "projectMilestoneUpdate(" in q:
            milestones[v["id"]].update(v["i"])
            data = {"projectMilestoneUpdate": {"success": True}}
        elif "issueLabelCreate(" in q:
            name = v["i"]["name"]
            labels[name] = {"id": name, "name": name}
            data = {"issueLabelCreate": {"issueLabel": labels[name]}}
        elif "viewer{" in q:
            data = {"viewer": {"id": "viewer"}}
        elif "issueCreate(" in q:
            inp = v["i"]
            uid = str(len(issues) + 1)
            issues[uid] = {"id": uid, "identifier": "EX-" + uid, "title": inp["title"],
                           "state": {"name": inp["stateId"], "type": "unstarted"},
                           "team": {"id": "team"}, "projectMilestone": {"id": v["i"]["projectMilestoneId"]},
                           "project": {"id": "p"}, "sortOrder": 0, "archivedAt": None,
                           "labels": page([{"name": "agent:codex", "id": "agent"}])}
            data = {"issueCreate": {"issue": {"id": uid, "identifier": "EX-" + uid}}}
        elif "issues(first:25," in q:
            data = {"issues": page([dict(issues[uid], relations=page(
                {"id": a+b, "type": "blocks", "relatedIssue": {"id": b}}
                for a, b in links if a == uid)) for uid in v["ids"]])}
            if "issue(id:$id)" in q:
                data["issue"] = {"description": issues[v["id"]].get("description", "Test the change."),
                                 "project": {"labels": page(groups[uid] for uid in active_labels)}}
        elif "issue(id:" in q and "description" in q:
            data = {"issue": {"description": issues[v["id"]].get("description", "Test the change."),
                              "project": {"labels": page(groups[uid] for uid in active_labels)}}}
        elif "issues(first:$limit," in q:
            data = {"issues": page({"id": uid, "description": issues[uid].get("description", "Test the change.")} for uid in v["ids"])}
        elif "commentCreate(" in q:
            comments.append(v["i"]["body"])
            data = {"commentCreate": {"success": True, "comment": {"id": str(len(comments))}}}
        elif "commentUpdate(" in q:
            data = {"commentUpdate": {"success": True, "comment": {"id": v["id"]}}}
        elif "issueRelationCreate(" in q:
            pair = (v["i"]["issueId"], v["i"]["relatedIssueId"])
            assert pair not in links
            assert not any(issues[uid]["archivedAt"] for uid in pair), "Linear refuses a relation of an archived issue"
            links[pair] = True
            if fail_relation_once:
                fail_relation_once = False
                return h.reply({"errors": [{"message": "fixture interrupted after relation creation"}]})
            data = {"issueRelationCreate": {"success": True}}
        elif "issueUpdate(" in q:
            if ("update", v["id"]) in refused:
                return h.reply({"data": {"issueUpdate": {"success": False}}})
            issue = issues[v["id"]]
            if "o" in v:
                issue["sortOrder"] = v["o"]
            elif "projectMilestoneId" in v.get("i", {}):
                issue["projectMilestone"] = {"id": v["i"]["projectMilestoneId"]}
            else:
                state = v.get("s") or v["i"]["stateId"]
                issue["state"] = {"name": state, "type": "completed" if state == "Done" else "started"}
            data = {"issueUpdate": {"success": True}}
        elif "team(id:" in q and "states(" in q:
            data = {"team": {"states": page(states.values())}}
        elif "organization{" in q:
            data = {"organization": {"subscription": None}}
        elif "issues(first:100," in q:
            data = {"issues": page([i for i in issues.values() if i["state"]["name"] == "Done" and i["id"] not in archives])}
        elif "issueArchive(" in q:
            if ("archive", v["id"]) in refused:
                return h.reply({"data": {"issueArchive": {"success": False}}})
            if archive_error == v["id"]:
                return h.reply({"errors": [{"message": "fixture archive interruption"}]})
            archives.append(v["id"])
            data = {"issueArchive": {"success": True}}
        else:
            raise AssertionError(q)
        if "mutation" in q:
            mutations.append(next(iter(data)))
        h.reply({"data": data})
    outcomes = []
    with patch.object(Handler, "do_POST", post), patch.object(Handler, "do_GET", get), fixture_service() as (settings, _):
        env = dict(settings, HOME=str(work), PATH=os.defpath, WG_CONFIG=str(config),
                   ORCA_CLI_COMMAND=str(tool), TREES=str(inventory), WG_LINK="off", WG_LINK_TOKEN="page-key")
        def run(verb, *args, code=0):
            proc = subprocess.run([*binary, verb, str(work), *args], env=env, cwd=work,
                                  text=True, capture_output=True, timeout=20)
            assert proc.returncode == code, (verb, proc.stdout, proc.stderr)
            outcomes.append((verb, proc.stdout.replace(str(work), "effort"),
                             proc.stderr.replace(str(work), "effort")))
            return proc.stdout
        initial = run("load")
        assert "create project" in initial and not (wgd(work) / "keymap.json").exists()
        run("load", "--apply", code=2)
        # Both adapters surface the injected GraphQL failure; their transport diagnostics differ.
        interrupted = outcomes.pop()
        assert ": created" not in interrupted[1]
        assert len(links) == 1
        run("load", "--apply")
        assert json.loads((work / ".claude/settings.local.json").read_text())["autoCompactWindow"] == 142000
        assert (work / ".codex/config.toml").exists()
        assert len(links) == 2
        assert [i["title"] for i in sorted(issues.values(), key=lambda n: n["sortOrder"])] == ["Add a file", "Merge", "Ship"]
        before = list(mutations)
        run("load", "--apply")
        assert mutations == before
        # A renamed phase and a removed soak reach the milestone that exists.
        renamed = json.loads(json.dumps(plan))
        renamed["phases"][0].update(name="Build it", soak="24h")
        for phases in (renamed, plan):
            (wgd(work) / "plan.json").write_text(json.dumps(phases))
            before = list(mutations)
            phase = phases["phases"][0]
            assert f"update milestone '{phase['name']}'" in run("load")
            assert mutations == before
            run("load", "--apply")
            assert mutations == [*before, "projectMilestoneUpdate"]
            assert milestones["m"]["name"] == phase["name"]
            assert milestones["m"]["description"].endswith(" · soak 24h") == ("soak" in phase)
            milestones["m"]["description"] = milestones["m"]["description"].replace("target", "\\target")
            assert "no changes to nodes" in run("load")
        # Adoption and recovery match a milestone by its exact name, so the comparison is exact too.
        milestones["m"]["name"] += "\\"
        assert "update milestone" in run("load", "--apply") and milestones["m"]["name"] == phase["name"]
        (wgd(work) / "plan.json").write_text(json.dumps(plan | {"phases": [phase | {"soak": ""}, *plan["phases"][1:]]}))
        assert "no changes to nodes" in run("load")
        (wgd(work) / "plan.json").write_text(json.dumps(plan))
        # The keymap can miss a milestone that an interrupted load made. The next load finds it by its name.
        def milestone_ids(ids=None):
            km = json.loads((wgd(work) / "keymap.json").read_text())
            if ids is not None:
                km["milestones"] = ids
                (wgd(work) / "keymap.json").write_text(json.dumps(km))
            return km["milestones"]
        mapped = milestone_ids()
        milestone_ids({})
        before = list(mutations)
        assert f"map milestone '{phase['name']}' -> existing" in run("load") and milestone_ids() == {}
        run("load", "--apply")
        assert mutations == before and milestone_ids() == mapped
        milestone_ids({})
        milestones["copy"] = milestones["m"] | {"id": "copy"}
        run("load", "--apply", code=2)
        assert "2 milestones of the project have the name" in outcomes[-1][2]
        assert mutations == before and milestone_ids() == {}
        # A person deleted the mapped milestone: one load makes it again and moves the issues to it.
        milestones.clear()
        milestone_ids(mapped)
        for issue in issues.values():
            issue["projectMilestone"] = None
        assert "create milestone" in run("load", "--apply")
        assert mutations == [*before, "projectMilestoneCreate", *["issueUpdate"] * len(issues)]
        assert set(milestone_ids().values()) == {"mm"} == {i["projectMilestone"]["id"] for i in issues.values()}
        before = list(mutations)
        run("load", "--apply")
        assert mutations == before
        # A phase that gets another key takes its milestone with it, so a new phase can use the old key.
        files = {name: (wgd(work) / name).read_bytes() for name in ("keymap.json", "journal.jsonl", "plan.json")}
        saved = json.loads(json.dumps(issues)), dict(links)
        rekeyed = json.loads(json.dumps(plan))
        rekeyed["phases"][0]["key"] = "9"
        for node in rekeyed["nodes"]:
            node["phase"] = "9"
        (wgd(work) / "plan.json").write_text(json.dumps(rekeyed))
        run("load", "--apply")
        assert milestone_ids() == {"9": "mm"}
        rekeyed["phases"].insert(0, plan["phases"][0] | {"name": "Prepare"})
        rekeyed["nodes"] += [{"key": f"early-{kind}", "kind": f"{kind}-point", "phase": plan["phases"][0]["key"],
                              "title": f"Early {kind}"} for kind in ("merge", "ship")]
        rekeyed["edges"] += [{"from": "early-ship", "to": "early-merge"}, {"from": "a", "to": "early-ship"}]
        (wgd(work) / "plan.json").write_text(json.dumps(rekeyed))
        assert "create milestone 'Prepare'" in run("load", "--apply")
        assert milestone_ids() == {"9": "mm", plan["phases"][0]["key"]: "mmm"}
        assert [milestones[uid]["name"] for uid in ("mm", "mmm")] == [phase["name"], "Prepare"]
        assert {i["title"] for i in issues.values() if i["projectMilestone"]["id"] == "mmm"} == {"Early merge", "Early ship"}
        before = list(mutations)
        run("load", "--apply")
        assert mutations == before
        # Two phases with one milestone would overwrite each other, so the load stops before a write.
        milestone_ids(dict.fromkeys(milestone_ids(), "mm"))
        for args in ((), ("--apply",)):
            run("load", *args, code=2)
            assert "have the same milestone in keymap.json" in outcomes[-1][2]
        assert mutations == before
        del milestones["mmm"]
        for name, content in files.items():
            (wgd(work) / name).write_bytes(content)
        for held, value in zip((issues, links), saved):
            held.clear()
            held.update(value)
        # Linear refuses a relation of an archived issue. A closed one blocks nothing, so the load goes on.
        blocker = next(uid for uid, issue in issues.items() if issue["title"] == "Add a file")
        blocked = next(b for a, b in links if a == blocker)
        saved = dict(issues[blocker])
        issues[blocker].update(state={"name": "Done", "type": "completed"}, archivedAt="2026-01-01T00:00:00Z")
        del links[(blocker, blocked)]
        before = list(mutations)
        for args in ((), ("--apply",)):
            assert (f"relation EX-{blocker} blocks EX-{blocked}: skipped (EX-{blocker} is closed and archived)\n"
                    in run("load", *args))
        assert mutations == before
        # An archived issue that still waits for the human blocks its dependent, so the load does not call it closed.
        issues[blocker]["labels"] = page([{"name": "needs-human", "id": "wait"}])
        assert f"relation EX-{blocker} blocks EX-{blocked}: missing" in run("load")
        issues[blocker] = saved
        links[(blocker, blocked)] = True
        assert run("status").splitlines()[0].split("\t")[3] == "agent:codex"
        run("ready", "--apply")
        run("move", "a", "Merged", code=1)
        assert issues["3"]["state"]["name"] == "Ready"
        km = json.loads((wgd(work) / "keymap.json").read_text())
        km["collab"] = {"project": "p", "page": "https://page.invalid", "workspace": "shared:test",
                        "name": "Example", "version": 1, "settings": {"slug": "wf", "workspace": "default", "team": "EX"},
                        "plan_sha": hashlib.sha256((wgd(work) / "plan.json").read_bytes()).hexdigest()}
        (wgd(work) / "keymap.json").write_text(json.dumps(km))
        # Give the shared project the same scoped page identity on both implementations.
        conf = json.loads(config.read_text())
        conf["workspaces"][0]["page_url"] = "https://page.invalid"
        config.write_text(json.dumps(conf))
        env["WG_DEFAULT_LINK_TOKEN"] = "page-key"
        run("move", "a", "Ready to Merge", code=2)
        assert outcomes[-1][2] == "a: Another holds this node now\n" and claim_reads
        if len(binary) == 1:
            for plan_response in (429, 502):
                assert "EX-3" in run("status")
                assert "using the local copy" in outcomes.pop()[2]
                run("load", "--apply", code=2)
                assert "using the local copy" not in outcomes.pop()[2]
            for plan_response in (401, 403, 412, 404, 200):
                run("status", code=2)
                _, stdout, stderr = outcomes.pop()
                assert not stdout and stderr and "using the local copy" not in stderr
            plan_response = 304
        del km["collab"]
        (wgd(work) / "keymap.json").write_text(json.dumps(km))
        for verb, default, levels in [
                ("autonomy", "standard", ["full", "supervised", "standard"]),
                ("review-effort", "thorough", ["light", "standard", "thorough"]),
                ("plan-review", "off", ["on", "off"])]:
            title = verb.replace("-", " ")
            assert run(verb) == f"{title} {default}\n"
            for level in levels:
                run(verb, level)
                before = list(mutations)
                assert run(verb, level) == f"{title} {level}\n"
                assert run(verb) == f"{title} {level}\n"
                assert before == mutations
        assert {groups[uid]["name"] for uid in active_labels} == {"standard", "review:thorough"}
        # The page reads the hold update that wg writes; its body is in contract.json `hold`.
        before = set(active_labels)
        assert run("hold") == "not on hold\n" == run("hold", "--clear")
        first = "on hold: waits for Partner review"
        assert run("hold", "--waiting-for", " Partner   review ") == first + "\n"
        assert {groups[uid]["name"] for uid in active_labels - before} == {"on-hold", "paused"}
        contract = json.loads((HERE.parents[1] / "skills/work-graph/contract.json").read_bytes())
        sample = contract["hold"]["sample"]
        # The sample has a date that came, so the hold ended, as on the page.
        past = f"hold ended: {sample['until']} came; the effort waited for Partner review and stays paused until Human resumes it\n"
        text = f"{first} · until 2999-01-31 · check every {sample['every_hours']} h: {sample['check']}"
        assert run("hold", "--waiting-for", sample["waiting_for"], "--until", sample["until"], "--check", sample["check"],
                   "--every-hours", str(sample["every_hours"])) == past
        assert updates[-1]["body"] == sample["body"]
        updates[-1]["body"] = sample["body"].replace(sample["until"], "2999-01-31")
        assert run("hold") == text + "\n"
        updates[-1]["comments"] = page([{"body": "Check not met: no answer", "createdAt": "2026-01-03T00:00:00Z"}])
        assert run("hold") == text + " · last check not met: no answer\n"
        updates[-1]["comments"] = page([
            {"body": "Check not met: no answer", "createdAt": "2026-01-03T00:00:00Z"},
            {"body": "Check met: approved", "createdAt": "2026-01-04T00:00:00Z"},
            {"body": "a person writes", "createdAt": "2026-01-05T00:00:00Z"}])
        assert run("hold") == past.replace(sample["until"] + " came", "check met: approved")
        saved = list(updates)
        updates.clear()
        assert run("hold") == "on hold: Linear has no hold update\n"
        updates.extend(saved)
        assert run("hold", "--clear") == "hold ended; the effort is resumed\n"
        assert active_labels == before and len(updates) == 2

        def names():
            return {groups[uid]["name"] for uid in active_labels - before}
        # A change of the two labels that stops between them leaves the effort paused, and the same command ends it.
        for name, left in (("paused", set()), ("on-hold", {"paused"})):
            refused.add(name)
            run("hold", "--waiting-for", "x", code=2)
            assert "projectAddLabel" in outcomes.pop()[2] and names() == left
            refused.clear()
        run("hold", "--waiting-for", "x")
        for name, left in (("paused", {"paused", "on-hold"}), ("on-hold", {"on-hold"})):
            refused.add(name)
            run("hold", "--clear", code=2)
            assert "projectRemoveLabel" in outcomes.pop()[2] and names() == left
            refused.clear()
        # --clear also finds the labels behind a full first page, and it ends a pause that an old effort kept in its row.
        run("hold", "--waiting-for", "x")
        crowd.extend({"name": f"label {n}", "parent": None} for n in range(50))
        keymap = json.loads((wgd(work) / "keymap.json").read_text())
        keymap.setdefault("run", {}).setdefault("effort", {})["paused"] = "yes"
        (wgd(work) / "keymap.json").write_text(json.dumps(keymap))
        for args in (("--until", "2999-01-02"), ("--check", "xyz"), ("--every-hours", "5")):
            run("hold", "--clear", *args, code=2)
            outcomes.pop()
        assert names() == {"paused", "on-hold"}
        # The old pause ends before the last label, so a stop between the two does not hide the hold.
        refused.add("on-hold")
        run("hold", "--clear", code=2)
        assert "projectRemoveLabel" in outcomes.pop()[2] and names() == {"on-hold"}
        assert "paused" not in json.loads((wgd(work) / "keymap.json").read_text())["run"]["effort"]
        refused.clear()
        assert run("hold", "--clear") == "hold ended; the effort is resumed\n"
        assert not names() and "paused" not in json.loads((wgd(work) / "keymap.json").read_text())["run"]["effort"]
        crowd.clear()
        made = len(updates)
        for args in (("--waiting-for", "x", "--until", "2999- 1-02"), ("--until", "2026-01-31"), ("--waiting-for", " "), ("--waiting-for", "x", "--until", "2026-02-30"),
                     ("--waiting-for", "x", "--every-hours", "5"), ("--waiting-for", "x", "--clear"),
                     ("--waiting-for", "x", "--check", "y", "--every-hours", "337")):
            run("hold", *args, code=2)
            outcomes.pop()  # the two argument parsers word their errors differently
        assert active_labels == before and len(updates) == made
        run("approve", "a", "--quote", "go ahead")
        assert comments[-1].endswith('Their words: "go ahead"')
        for key in ("dirty", "clean"):
            km = json.loads((wgd(work) / "keymap.json").read_bytes())
            km.setdefault("run", {}).setdefault("nodes", {}).setdefault("a", {})["worktree"] = key
            (wgd(work) / "keymap.json").write_text(json.dumps(km))
            run("move", "a", "Done", "--force", "fixture")
        assert sorted(r["id"] for r in json.loads(inventory.read_text())) == ["custom-coordinator-path", "dirty", "unrelated"]
        assert (paths["dirty"] / "pending").read_text() == "user data"
        assert archives == ["3"]
        run("archive", "--apply")
        km = json.loads((wgd(work) / "keymap.json").read_bytes())
        km["nodes"]["old"] = km["nodes"].pop("a")
        (wgd(work) / "keymap.json").write_text(json.dumps(km))
        stdout = run("load", "--apply", code=2)
        assert "orphan old -> EX-3" in stdout and "conflict a: EX-3" in stdout
        assert not outcomes[-1][2]
        del km["project"]
        (wgd(work) / "keymap.json").write_text(json.dumps(km))
        stdout = run("load", "--adopt")
        assert stdout.startswith("orphan old -> EX-3\n") and "adopted a -> EX-3" in stdout
        if len(binary) == 1:
            # Exercise native safeguards that deliberately exceed the Python reference.
            original = (wgd(work) / "keymap.json").read_bytes()
            saved_journal = (wgd(work) / "journal.jsonl").read_bytes()
            km = json.loads(original)
            km["run"]["nodes"]["a"] = {"path": str(paths["custom-coordinator-path"])}
            (wgd(work) / "keymap.json").write_text(json.dumps(km))
            run("move", "a", "Done", "--force", "fixture")
            assert "removed worktree" not in outcomes.pop()[1]
            assert not json.loads((wgd(work) / "keymap.json").read_bytes())["run"]["nodes"]["a"].get("worktree_removed")
            assert sorted(r["id"] for r in json.loads(inventory.read_text())) == ["custom-coordinator-path", "dirty", "unrelated"]
            issues["3"]["state"] = {"name": "Todo", "type": "unstarted"}
            issues["2"]["state"]["name"] = "Ready"
            refused.add(("update", "3"))
            run("ready", "--apply")
            _, _, message = outcomes.pop()
            assert "EX-3: state update failed" in message and "moved EX-3" not in message
            assert issues["2"]["state"]["name"] == "Todo"
            for issue in issues.values():
                issue["state"]["name"] = "Done"
            archives.clear()
            refused.add(("archive", "2"))
            archive_error = "3"
            run("archive", "--apply")
            _, summary, warnings = outcomes.pop()
            assert archives == ["1"] and summary.endswith(": EX-1\n")
            assert "refused to archive EX-2" in warnings and "fixture archive interruption" in warnings
            refused.clear()
            archive_error = None
            (wgd(work) / "keymap.json").write_bytes(original)
            (wgd(work) / "journal.jsonl").write_bytes(saved_journal)
            before = len(outcomes)
            subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                            "commit", "--no-verify", "--allow-empty", "-qm", "Fixture"], cwd=work, check=True)
            subprocess.run(["git", "update-ref", "refs/remotes/origin/main", "HEAD"], cwd=work, check=True)
            (wgd(work) / "PLAN.md").write_text("# Fixture\n")
            keymap_path = wgd(work) / "keymap.json"
            km = json.loads(original)
            km["run"]["effort"]["wave"] = "a"
            km["run"]["nodes"]["a"] = {}
            issue = issues[km["nodes"]["a"]["id"]]
            issue["state"] = {"name": "Ready", "type": "unstarted"}
            issue["labels"] = page([])
            keymap_path.write_text(json.dumps(km))
            run("plan-review", "on")
            # The page changes labels before the coordinator reads them with wg next.
            standard_label = next(uid for uid, label in groups.items() if label["name"] == "standard")
            supervised_label = next(uid for uid, label in groups.items() if label["name"] == "supervised")
            active_labels.remove(standard_label)
            active_labels.add(supervised_label)
            km = json.loads(keymap_path.read_bytes())
            km["run"]["effort"].update(plan_review_seen="off", autonomy_seen="standard")
            keymap_path.write_text(json.dumps(km))
            before_starts = list(mutations)
            run("plan-review", "start", "graph", "--run", code=1)
            pending = json.loads(keymap_path.read_bytes())["run"]["effort"]
            assert pending["graph_review_retry_request"] == "replay-graph"
            assert "reviewer_jobs" not in pending
            assert pending["plan_review_seen"] == "off" and pending["autonomy_seen"] == "standard"
            run("plan-review", "reset-start", "graph", "graph", code=2)
            assert "no unconfirmed reviewer start to reset" in outcomes[-1][2]
            run("plan-review", "start", "graph", "--run")
            assert before_starts == mutations, mutations
            graph = json.loads(keymap_path.read_bytes())["run"]["effort"]
            assert graph["graph_review_dispatch"] == "plan-review-graph-1"
            assert graph["reviewer_jobs"] == 1
            assert "graph_review_retry_request" not in graph
            denied = run("dispatch", "a", code=1)
            assert "plan-reviewer @effort: graph review" in denied, denied
            scope = graph["graph_review_scope"]
            report = wgd(work) / "evidence" / "plan-review" / "graph-1.json"
            content = {"kind": "graph", "part": "graph", "round": 1, "scope": scope, "covered": scope, "findings": []}
            args = ("result", "graph", "--dispatch", graph["graph_review_dispatch"], "--report", str(report))
            report.write_text(json.dumps(content))
            run("plan-review", *args[:3], "wrong-dispatch", *args[4:], code=2)
            assert "does not match a running dispatch" in outcomes[-1][2]
            report.write_text(json.dumps(content | {"covered": scope[1:]}))
            run("plan-review", *args, code=2)
            assert "does not cover" in outcomes[-1][2]
            report.write_text(json.dumps(content))
            spec = wgd(work) / "specs" / "plan-review-graph-1.md"
            body = spec.read_bytes()
            spec.write_bytes(body + b"changed")
            run("plan-review", *args, code=2)
            assert "spec changed" in outcomes[-1][2]
            spec.write_bytes(body)
            changed = work / "extra"
            changed.write_text("reviewer changed the checkout")
            run("plan-review", *args, code=2)
            assert "worktree or plan changed" in outcomes[-1][2]
            changed.unlink()
            (wgd(work) / "PLAN.md").write_text("# Revised fixture\n")
            run("plan-review", *args, code=2)
            assert "worktree or plan changed" in outcomes[-1][2]
            run("load", "--apply")
            run("plan-review", *args)
            effort = json.loads(keymap_path.read_bytes())["run"]["effort"]
            assert effort["graph_review_state"] == "clean"
            assert effort["plan_review_seen"] == "off" and effort["autonomy_seen"] == "standard"
            active_labels.remove(supervised_label)
            active_labels.add(standard_label)
            run("plan-review")
            denied = run("dispatch", "a", code=1)
            assert "readiness-review @effort" in denied, denied
            before_starts = list(mutations)
            run("plan-review", "start", "readiness", "--run", code=1)
            run("started", "@effort", "part=text", "dispatch=manually-recorded")
            assert before_starts == mutations, mutations
            for attempt in ("retry", "fallback"):
                current = json.loads(keymap_path.read_bytes())
                current["run"]["effort"]["readiness_text_started_at"] = "2000-01-01T00:00:00Z"
                keymap_path.write_text(json.dumps(current))
                run("plan-review", "start", "readiness", "--run", f"--{attempt}")
            assert before_starts == mutations, mutations
            for part, suffix in [("code", ""), ("text", "-text")]:
                path = report.with_name(f"readiness-1{suffix}.json")
                path.write_text(json.dumps({"kind": "readiness", "part": part, "round": 1,
                                            "scope": ["a"], "covered": ["a"], "findings": []}))
                attempt = "-fallback" if part == "text" else ""
                run("plan-review", "result", "readiness", "--dispatch", f"plan-review-readiness-1{suffix}{attempt}", "--report", str(path))
                current = json.loads(keymap_path.read_bytes())["run"]
                assert bool(current["nodes"]["a"].get("readiness_seen")) == (part == "text")
            assert current["effort"]["readiness_review_state"] == "clean"
            assert current["effort"]["reviewer_jobs"] == 5
            assert current["effort"]["reviewer_retries"] == current["effort"]["reviewer_fallbacks"] == 1
            assert current["nodes"]["a"]["readiness_review_state"] == "clean (degraded)"
            assert "readiness review: clean (degraded)" in run("status")
            plan_path = wgd(work) / "plan.json"
            previous_plan = plan_path.read_bytes()
            next_plan = json.loads(previous_plan)
            next(n for n in next_plan["nodes"] if n["key"] == "a")["acceptance"] = "Changed acceptance"
            plan_path.write_text(json.dumps(next_plan))
            assert "plan inputs changed" in run("dispatch", "a", code=1)
            plan_path.write_bytes(previous_plan)
            run("autonomy", "supervised")
            assert "approve the graph and readiness review" in run("dispatch", "a", code=1)
            run("autonomy", "standard")
            issue["description"] = "Changed after the review."
            assert "the description changed after the readiness review" in run("dispatch", "a", code=1)
            assert "readiness_seen" not in json.loads(keymap_path.read_bytes())["run"]["nodes"]["a"]

            def graph_report(findings, code=0):
                effort = json.loads(keymap_path.read_bytes())["run"]["effort"]
                round_num = effort["graph_review_round"]
                scope = effort["graph_review_scope"]
                path = report.with_name(f"graph-{round_num}.json")
                path.write_text(json.dumps({"kind": "graph", "part": "graph", "round": round_num,
                                            "scope": scope, "covered": scope, "findings": findings}))
                run("plan-review", "result", "graph", "--dispatch", effort["graph_review_dispatch"], "--report", str(path), code=code)
                return json.loads(keymap_path.read_bytes())["run"]["effort"]

            def expire_graph():
                km = json.loads(keymap_path.read_bytes())
                km["run"]["effort"]["graph_review_started_at"] = "2000-01-01T00:00:00Z"
                keymap_path.write_text(json.dumps(km))

            def finding(name, round1=None, verdict=None):
                return {"id": name, "nodes": ["a"], "severity": "blocking", "type": "edge",
                        "finding": "Check the edge", "fix": "Clarify the dependency",
                        "round1_id": round1, "verdict": verdict}

            next_plan = json.loads(previous_plan)
            next_plan["phases"][0]["soak"] = "1h"
            plan_path.write_text(json.dumps(next_plan))
            run("load", "--apply")
            run("plan-review", "start", "graph")
            km = json.loads(keymap_path.read_bytes())
            snapshot = km["run"]["effort"]["graph_review_snapshot"]
            km["run"]["effort"]["graph_review_step"] = "start"
            keymap_path.write_text(json.dumps(km))
            run("plan-review", "start", "graph", "--run", code=2)
            assert "no known outcome" in outcomes[-1][2]
            (work / "reset-note").touch()
            run("plan-review", "reset-start", "graph", "graph")
            reset = json.loads(keymap_path.read_bytes())["run"]["effort"]
            assert (reset["graph_review_step"], reset["graph_review_attempt"]) == ("spec", "first")
            assert reset["graph_review_snapshot"]["status"] != snapshot["status"]
            run("plan-review", "start", "graph", "--run")
            (work / "retry-note").touch()
            first = graph_report([], code=2)
            assert "worktree or plan changed" in outcomes[-1][2]
            expire_graph()
            run("plan-review", "start", "graph", "--run", "--retry")
            retry = json.loads(keymap_path.read_bytes())["run"]["effort"]
            assert retry["graph_review_snapshot"]["status"] != first["graph_review_snapshot"]["status"]
            subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                            "commit", "--no-verify", "--allow-empty", "-qm", "Changed head"], cwd=work, check=True)
            graph_report([], code=2)
            assert "worktree or plan changed" in outcomes[-1][2]
            expire_graph()
            active_labels.remove(standard_label)
            active_labels.add(supervised_label)
            run("plan-review", "start", "graph", "--run", "--fallback", code=2)
            assert "no reviewer is eligible" in outcomes[-1][2]
            assert json.loads(keymap_path.read_bytes())["run"]["effort"]["autonomy_seen"] == "standard"
            active_labels.remove(supervised_label)
            active_labels.add(standard_label)
            run("plan-review", "start", "graph", "--run", "--fallback")
            effort = graph_report([finding(name) for name in ("fix", "contest", "escalate")])
            assert effort["graph_review_snapshot"]["head"] != retry["graph_review_snapshot"]["head"]
            assert effort["graph_review_degraded"] is True
            cycle = effort["graph_review_cycle"]
            ids = {name: f"graph-{cycle}-graph-{name}" for name in ("fix", "contest", "escalate")}
            run("plan-review", "settle", ids["escalate"], "escalate", "--note", "Get a decision", code=2)
            assert "add and load a decision node" in outcomes[-1][2]
            next_plan["nodes"].append({"key": "choice", "kind": "decision", "phase": "1", "title": "Choose the dependency"})
            next_plan["edges"].append({"from": "a", "to": "choice"})
            plan_path.write_text(json.dumps(next_plan))
            run("load", "--apply")
            for name, reason in (("fix", "Added the dependency"), ("contest", "The existing chain suffices"),
                                 ("escalate", "The decision node records the choice")):
                run("plan-review", "settle", ids[name], name, "--note", reason)
            run("plan-review", "start", "graph", "--run")
            effort = graph_report([finding("still-open", ids["fix"], "still open"),
                                   finding("resolved", ids["contest"], "contest holds")])
            assert effort["graph_review_scope"] == ["a"]
            run("plan-review", "settle", ids["fix"], "contest", "--note", "Contest again", code=2)
            assert "round 2 findings must be fixed or escalated" in outcomes[-1][2]
            run("plan-review", "settle", ids["fix"], "fix", "--note", "Verified the correction")
            capped = json.loads(keymap_path.read_bytes())["run"]
            assert capped["effort"]["graph_review_state"] == "capped"
            assert capped["effort"]["graph_review_degraded"] is True
            assert capped["nodes"]["a"]["graph_review_state"] == "capped (degraded)"
            run("plan-review", "start", "graph", "--run")
            effort = graph_report([finding("decision")])
            run("plan-review", "settle", f"graph-{effort['graph_review_cycle']}-graph-decision", "escalate",
                "--note", "Let the loaded decision block it")
            assert json.loads(keymap_path.read_bytes())["run"]["effort"]["graph_review_state"] == "escalated"

            next_plan["phases"][0]["soak"] = "2h"
            plan_path.write_text(json.dumps(next_plan))
            run("load", "--apply")
            run("plan-review", "start", "graph", "--run")
            next_plan["nodes"].append({"key": "new", "kind": "task", "phase": "1", "lane": "core",
                                       "title": "New task", "acceptance": "A task added during review"})
            next_plan["edges"].append({"from": "merge", "to": "new"})
            plan_path.write_text(json.dumps(next_plan))
            run("load", "--apply")
            loaded = json.loads(keymap_path.read_bytes())
            assert "new" not in loaded["run"]["effort"]["graph_review_scope"]
            loaded["run"]["effort"]["wave"] = "a,new"
            keymap_path.write_text(json.dumps(loaded))
            new_issue = issues[loaded["nodes"]["new"]["id"]]
            new_issue["state"] = {"name": "Ready", "type": "unstarted"}
            new_issue["labels"] = page([])
            denied = run("dispatch", "new", code=1)
            assert "plan-reviewer @effort: graph review" in denied, denied

            run("plan-review", "off")
            assert "readiness_review_state" not in json.loads(keymap_path.read_bytes())["run"]["effort"]
            herdr = wgd(work) / "herdr"
            herdr.write_text(f"#!{sys.executable}\n" + """import json, sys
from pathlib import Path

root = Path.cwd().resolve()
state = root / '.wg/herdr-fixture.json'
command = sys.argv[3:5]
args = sys.argv[5:]
result = {}
if command == ['worktree', 'list']:
    result = {'source': {'repo_key': 'repo'}, 'worktrees': [{'path': str(root),
              'is_linked_worktree': True, 'open_workspace_id': 'workspace'}]}
elif command == ['tab', 'list']:
    result['tabs'] = [{'label': json.loads(state.read_text())['name'], 'tab_id': 'tab',
                      'number': 2, 'pane_count': 1}] if state.exists() else []
elif command == ['tab', 'create']:
    name = args[args.index('--label') + 1]
    cwd = Path(args[args.index('--cwd') + 1])
    assert cwd == root / '.wg/reviewers' / name
    worker = json.loads((cwd / '.wg/worker.json').read_text())
    assert worker['dispatch'] == name and worker['host'] == 'herdr'
    assert len(list((cwd / '.wg/mail/in').glob('*.json'))) == 1
    state.write_text(json.dumps({'name': name, 'cwd': str(cwd)}))
    result = {'tab': {'tab_id': 'tab'}, 'root_pane': {'pane_id': 'pane'}}
elif command == ['pane', 'list']:
    result['panes'] = [{'tab_id': 'tab', 'pane_id': 'pane'}]
elif command == ['pane', 'process-info']:
    cwd = json.loads(state.read_text())['cwd']
    result['process_info'] = {'shell_pid': 1, 'foreground_process_group_id': 1,
                              'foreground_processes': [{'pid': 1, 'cwd': cwd}]}
elif command in (['agent', 'get'], ['agent', 'list']):
    saved = json.loads(state.read_text()) if state.exists() else {}
    agent = dict(saved, pane_id='pane', agent_status='working')
    if saved.get('checked') and not saved.get('prompted'):
        agent.update(agent_status='idle', interactive_ready=True)
    if command[1] == 'list':
        result['agents'] = [agent] if saved.get('started') else []
    elif saved.get('started'):
        assert args[0] == saved['name']
        if not saved.get('checked'):
            state.write_text(json.dumps(dict(saved, checked=True)))
            agent.update(agent_status='unknown', launch_pending=True)
        result['agent'] = agent
    else:
        print(json.dumps({'error': {'code': 'agent_not_found', 'message': 'No agent'}}), file=sys.stderr)
        sys.exit(1)
elif command == ['agent', 'start']:
    saved = json.loads(state.read_text())
    assert not saved.get('started') and args[:3] == [saved['name'], '--kind', 'claude']
    assert 'wg mail read' not in args[-1]
    state.write_text(json.dumps(dict(saved, started=True)))
    result['agent'] = dict(saved, pane_id='pane', agent_status='unknown', launch_pending=True)
elif command == ['agent', 'prompt']:
    saved = json.loads(state.read_text())
    assert not saved.get('prompted') and args[0] == saved['name']
    assert args[1].startswith('WG-PLAN-REVIEW\\n') and 'wg mail read' in args[1]
    state.write_text(json.dumps(dict(saved, prompted=True)))
else:
    raise AssertionError(command)
print(json.dumps({'result': result}))
""")
            herdr.chmod(0o755)
            claude = wgd(work) / "claude"
            claude.write_text("#!/bin/sh\nexit 0\n")
            claude.chmod(0o755)
            env.update(HOME=str(wgd(work)), HERDR_ENV="1", HERDR_CLI_COMMAND=str(herdr),
                       CLAUDE_CONFIG_DIR=str(wgd(work)), PATH=str(wgd(work)) + os.pathsep + os.defpath)
            run("plan-review", "on")
            before_herdr = list(mutations)
            printed = run("plan-review", "start", "graph")
            assert "start graph --run" in printed
            run("plan-review", "start", "graph", "--run", code=2)
            assert "startup is pending" in outcomes[-1][2], outcomes[-1]
            reserved = json.loads(keymap_path.read_bytes())["run"]["effort"]["graph_review_mail_start"]
            assert f"started @effort dispatch={reserved}" in run("plan-review", "start", "graph", "--run")
            # The agent of the interrupted start gets its first prompt one time.
            assert json.loads((wgd(work) / "herdr-fixture.json").read_text())["prompted"]
            assert before_herdr == mutations
            assert graph_report([])["graph_review_state"] == "clean"
            run("plan-review", "off")
            if (wgd(work) / "journal.1.jsonl").exists():
                (wgd(work) / "journal.1.jsonl").unlink()
            keymap_path.write_bytes(original)
            plan_path.write_bytes(previous_plan)
            (wgd(work) / "journal.jsonl").write_bytes(saved_journal)
            del outcomes[before:]
    def stable(value):
        if isinstance(value, dict):
            return {k: stable(v) for k, v in value.items() if k != "time"}
        if isinstance(value, list):
            return [stable(v) for v in value]
        if isinstance(value, str):
            return re.sub(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z", "TIME", value)
        return value
    outcomes.append(("keymap", stable(json.loads((wgd(work) / "keymap.json").read_text()))))
    outcomes.append(("journal", stable([json.loads(s) for s in (wgd(work) / "journal.jsonl").read_text().splitlines()])))
    return outcomes


candidate = str(Path(sys.argv[1]).resolve())
frozen = json.loads((HERE / "expected.json").read_bytes())
verbs = {"status", "load", "ready", "approve", "move", "archive", "autonomy", "review-effort", "hold"}
# Both parsers indent option definitions. The flag set catches omissions and additions.
for indent in ("  ", "      "):
    definition = indent + "--apply  apply changes (see --ignored)"
    assert help_flags(definition) == ["--apply"]
    assert help_flags("") != ["--apply"]
    assert help_flags(definition + "\n" + indent + "--extra") != ["--apply"]
for verb in sorted(verbs):
    result = run_case([candidate], [verb, "--help"])
    assert result["exit"] == 0 and not result["files"] and not result["stderr"], (verb, result)
    assert help_flags(result["stdout"]) == frozen[f"{verb} --help"], (verb, result)
cases = [case for case in frozen if case.removeprefix("service | ").split()[0] in verbs
         and not case.endswith(" --help")]
assert len(cases) == 10
for case in cases:
    result = run_case([candidate], case.removeprefix("service | ").split(), case.startswith("service | "))
    assert result == frozen[case], (case, result, frozen[case])

with tempfile.TemporaryDirectory() as root:
    results = []
    for name, binary in [("reference", [sys.executable, "-I", str(HERE / "reference/wg.py")]),
                         ("candidate", [str(Path(sys.argv[1]).resolve())])]:
        work = Path(root) / name
        work.mkdir()
        results.append(scenario(binary, work))
    for a,b in zip(*results, strict=True):
        assert a == b, (a,b)

"""Exercise hosted admission and the older release with the Orca fixture services."""
import contextlib
import fcntl
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from orca_trace import CONTRACT, GOLDEN, REPO, Fixture, Handler, Service, fixture_service, read, write

LEGACY_VERSION = "0.5.0"


@contextlib.contextmanager
def effort(binary, name):
    case = next(case for case in read(GOLDEN / "cases.json") if case["name"] == name)
    contract = (REPO / CONTRACT).read_bytes()
    with tempfile.TemporaryDirectory() as root, fixture_service() as (settings, _):
        fixture = Fixture(Path(root).resolve(), binary, case, settings, contract)
        service = Service(fixture)
        with patch.object(Handler, "do_GET", lambda h: service.get(h)), patch.object(
            Handler, "do_POST", lambda h: service.post(h)
        ):
            yield fixture, service
        assert not service.errors, service.errors


def race(binary):
    with effort(binary, "dispatch-fresh") as (fixture, _):
        folder = fixture.core / ".wg"
        specs = folder / "specs"
        specs.mkdir()
        argv = [fixture.launcher, "dispatch", fixture.core, "a"]
        (fixture.root / "calls.jsonl").touch()
        lock = os.open(specs, os.O_RDONLY)
        try:
            fcntl.flock(lock, fcntl.LOCK_EX)
            with (
                subprocess.Popen(argv, cwd=fixture.work, env=fixture.env, text=True,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE) as orca,
                subprocess.Popen(argv, cwd=fixture.work, env=dict(fixture.env, WG_TEST_HOST="1"),
                                 text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as hosted,
            ):
                try:
                    for job in (orca, hosted):
                        try:
                            job.wait(timeout=0.2)
                        except subprocess.TimeoutExpired:
                            continue
                        raise AssertionError(job.communicate())
                finally:
                    fcntl.flock(lock, fcntl.LOCK_UN)
                results = []
                for job in (orca, hosted):
                    try:
                        output = job.communicate(timeout=20)
                    except subprocess.TimeoutExpired:
                        job.kill()
                        raise
                    results.append((output, job.returncode))
        finally:
            os.close(lock)
        assert sorted(code for _, code in results) == [0, 2], results
        error = next(stderr for (_, stderr), code in results if code == 2)
        assert "open work on " in error and "(row a)" in error, results
        run = read(folder / "keymap.json")["run"]
        if results[0][1] == 0:
            assert run["nodes"]["a"]["state"] == "creating" and "hosted" not in run
        else:
            assert run["hosted"]["testhost"]["nodes"]["a"]["state"] == "creating", run
            assert "state" not in run["nodes"]["a"], run


def old_binary(binary):
    assert subprocess.check_output([binary, "--version"], text=True).split()[:2] == ["wg", LEGACY_VERSION]
    for name in ("dispatch-fresh", "cleanup"):
        with effort(binary, name) as (fixture, service):
            folder = fixture.core / ".wg"
            run = fixture.keymap["run"]
            row = run["nodes"].pop("a")
            row.update(state="running", binding={"agent_name": "fixture"})
            run["hosted"] = {"fixture": {"nodes": {"a": row}, "effort": {}}}
            write(folder / "keymap.json", fixture.keymap)
            original = (folder / "keymap.json").read_bytes()
            if name == "dispatch-fresh":
                service.status = {"name": "In Progress", "type": "started"}
                service.labels = [{"id": "codex", "name": "agent:codex"}]
                trace = fixture.run(["dispatch", "{plan}", "a"], 20, None)
                assert trace["exit"] == 1 and "already claimed" in trace["stdout"], trace
            else:
                trace = fixture.run(["cleanup", "{plan}"], 20, None)
                assert trace["exit"] == 0 and not any(call["argv"][:2] == ["worktree", "rm"]
                                                      for call in trace["orca"]), trace
            assert (folder / "keymap.json").read_bytes() == original

            records = [
                {"kind": "hosted-generation", "hosts": ["fixture"]},
                {"kind": "baseline", "time": "2026-01-01", "key": "@baseline", "changes": {},
                 "run": {"nodes": {}, "effort": {"wave": "a"}}},
                {"kind": "hosted-baseline", "host": "fixture", "nodes": {"a": row}, "effort": {}},
                {"kind": "hosted", "host": "fixture", "key": "a", "row": row},
            ]
            (folder / "journal.jsonl").write_text("".join(json.dumps(rec) + "\n" for rec in records))
            trace = fixture.run(["run", "rebuild", "{plan}"], 20, None)
            assert trace["exit"] == 0 and "@effort\twave=a" in trace["stdout"], trace
            assert "fixture/" not in trace["stdout"], trace


def legacy_rows(binary):
    fields = {"host": "fixture", "binding": "legacy note", "legacy.empty": "", "unknown:key": "kept"}
    for name, args in [
        ("dispatch-fresh", ["dispatch", "{plan}", "a", "--run"]),
        ("claim-send", ["claim", "{plan}", "a", "review", "--send", "--work-file", "{tmp}/work-file"]),
        ("claim-send", ["run", "set", "{plan}", "a", "host=updated", "binding=updated note"]),
    ]:
        with effort(binary, name) as (fixture, _):
            folder = fixture.core / ".wg"
            stored = folder / "keymap.json"
            fixture.keymap["run"]["nodes"]["a"].update(fields)
            write(stored, fixture.keymap)
            trace = fixture.run(args, 20, None)
            assert trace["exit"] == 0, trace
            expected = fields if args[0] != "run" else dict(fields, host="updated", binding="updated note")
            run = read(stored)["run"]
            assert "hosted" not in run, run
            assert {key: run["nodes"]["a"][key] for key in expected} == expected, run
            records = (json.loads(line) for line in (folder / "journal.jsonl").read_text().splitlines())
            assert all(not entry["kind"].startswith("hosted") for entry in records)


def rollback(binary, legacy, manifest, signature):
    version, target = subprocess.check_output([binary, "--version"], text=True).split()[1:]
    info = read(manifest)
    assert (info["version"], info["target"]) == (LEGACY_VERSION, target), info
    with tempfile.TemporaryDirectory() as directory:
        home = Path(directory)
        root = home / ".local/share/work-graph"
        current = Path(f"versions/{version}-{target}")
        previous = Path(f"versions/{LEGACY_VERSION}-{target}")
        (root / current).mkdir(parents=True)
        shutil.copy2(binary, root / current / "wg")
        shutil.copytree(legacy, root / previous)
        shutil.copy2(manifest, root / previous / "manifest.json")
        shutil.copy2(signature, root / previous / "manifest.sig")
        (root / previous / "signer").write_text(info["public_key"])
        (root / "current").symlink_to(current)
        (root / "previous").symlink_to(previous)
        launcher = home / ".local/bin/wg"
        launcher.parent.mkdir()
        launcher.symlink_to(root / "current/wg")
        marker = home / ".local/state/work-graph/hosts.json"
        marker.parent.mkdir(parents=True)
        plan = home / "effort"
        folder = plan / ".wg"
        folder.mkdir(parents=True)
        write(folder / "plan.json", {"nodes": [], "effort": {}})
        write(folder / "keymap.json", {"run": {"hosted": {"fixture": {
            "nodes": {"a": {"state": "running"}}
        }}}})
        write(marker, {"version": 1, "hosts": {"fixture": {"plans": [str(plan)], "sessions": {}}}})
        proc = subprocess.run([launcher, "update", "rollback"], text=True, capture_output=True,
                              env=dict(os.environ, HOME=str(home), WG_UPDATE="off"), timeout=20)
        assert proc.returncode == 1 and "cannot roll back below 0.6.0" in proc.stderr, proc
        assert "fixture (row a)" in proc.stderr, proc
        assert not (root / "update-hold").exists()
        assert (root / "current").readlink() == current
        assert (root / "previous").readlink() == previous


if __name__ == "__main__":
    mode, *paths = sys.argv[1:]
    trials = {"race": race, "older": old_binary, "rollback": rollback, "legacy-rows": legacy_rows}
    trials[mode](*(Path(p).resolve() for p in paths))

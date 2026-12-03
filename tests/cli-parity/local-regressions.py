"""Run the reference and preview in separate, private copies of a synthetic effort."""
import hashlib
import json
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile


def wgd(directory):
    """The .wg folder of the effort at `directory`, created for a fixture."""
    folder = Path(directory) / ".wg"
    folder.mkdir(parents=True, exist_ok=True)
    return folder


HERE = Path(__file__).resolve().parent
SCRIPT = HERE / "reference/wg.py"
BINARY = Path(sys.argv[1]).resolve()


def write(path, data):
    path.write_text(json.dumps(data))


def snapshot(root):
    result = {}
    for path in sorted(root.iterdir()):
        if path.is_file():
            data = path.read_bytes()
            if path.name == "journal.jsonl":
                data = re.sub(rb'("time": ")\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ', rb'\1<time>', data)
            result[path.name] = (stat.S_IMODE(path.stat().st_mode), data)
    return result


class Pair:
    def __init__(self, root):
        self.dirs = [root / "reference", root / "native"]
        for directory in self.dirs:
            shutil.copytree(HERE / "fixture", directory)
        self.bin = root / "bin"
        self.bin.mkdir()
        gh = self.bin / "gh"
        gh.write_text("""#!/bin/sh
echo "$@" >> calls
case "$5" in
headRefOid) echo '{"headRefOid":"abc"}' ;;
reviews,comments) echo '{"reviews":[{"body":"checked"}],"comments":[{"body":"@claude-thorough"}]}' ;;
*) exit 1 ;;
esac
""")
        gh.chmod(0o755)
        git = self.bin / "git"
        git.write_text("#!/bin/sh\necho 'src/[note'\n")
        git.chmod(0o755)

    def observe(self, args, *, reference):
        root = self.dirs[0 if reference else 1]
        command = [sys.executable, "-I", str(SCRIPT)] if reference else [str(BINARY)]
        result = subprocess.run(
            [*command, *args], cwd=root, capture_output=True,
            env={"PATH": str(self.bin), "HOME": str(root), "WG_CONFIG": "config",
                 "COLUMNS": "80", "NO_COLOR": "1", "LC_ALL": "C", "WG_LINK": "off"},
        )
        stderr = result.stderr
        if stderr.startswith(b"usage: "):
            # argparse wraps the synopsis differently across interpreter versions.
            stderr = re.sub(rb"\n[ \t]+", b" ", stderr)
        return result.returncode, result.stdout, stderr, snapshot(root)

    def compare(self, *args):
        expected = self.observe(args, reference=True)
        actual = self.observe(args, reference=False)
        for field, a, b in zip(("exit", "stdout", "stderr", "files"), expected, actual):
            assert a == b, (args, field, a, b)

    def journal(self, entries):
        for root in self.dirs:
            (wgd(root) / "journal.jsonl").write_text("".join(json.dumps(e) + "\n" for e in entries))


def input_cases(pair):
    for s in ["2026-01-01T09:00Z", "20260101T0900+00", "2026-W01-4 09Z",
              "20260101T090000,123456789Z", "bogus", "2026-01-01", "2026-01-01T10:00+01:00"]:
        pair.compare("run", "set", ".", "merge", "soak_until=" + s)
    for d in pair.dirs:
        shutil.copyfile(HERE / "fixture/.wg/journal.jsonl", wgd(d) / "journal.jsonl")
    for s in ["2026-01-01T09:00", " 2h", "1d12h ", "20260101", "bogus"]:
        pair.compare("log", ".", "--since=" + s)
    pair.compare("log", ".", "--tim")
    pair.compare("log", ".", "-n", "0")
    pair.compare("log", ".", "-n", "oops")
    canonical = ("log", ".", "a", "-n", "1")
    interleaved = ("log", ".", "-n", "1", "a")
    expected = pair.observe(canonical, reference=True)
    assert expected[0] == 0 and expected[1]
    assert pair.observe(canonical, reference=False) == expected
    assert pair.observe(interleaved, reference=False) == expected

    # argparse support for this ordering varies across Python installations.
    reference = pair.observe(interleaved, reference=True)
    if reference[0] == 0:
        assert reference == expected
    else:
        assert reference[0] == 2 and b"unrecognized arguments: a" in reference[2]
    pair.compare("log", ".", "a", "-n", "1", "extra")
    pair.compare("run", "set", ".", "merge", "invalid")


def review_cases(pair):
    def change(*fields):
        pair.compare("run", "set", ".", "merge", *fields)

    pair.compare("run", "set", ".", "@effort", "review_seen=standard")
    change("pr=7", "patch=one", "code_done_head=old", "review_dispatch=job")
    change("review=clean")
    change("code_done_head=abc", "patch=two", "review=accepted")
    change("code_done_head=abc", "review=accepted")
    change("merge_review=requested")
    change("merge_review=clean")
    change("merge_review=requested")
    change("merge_review=requested")
    change("thorough_count=bogus", "merge_review=requested")
    pair.compare("run", "reset", ".", "merge")


def unicode_keymap_hashes(pair):
    for root in pair.dirs:
        path = wgd(root) / "keymap.json"
        data = json.loads(path.read_bytes())
        data["extra"]["label"] = "café 🎨"
        path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")

    for args in (("set", ".", "merge", "note=résumé 📝"), ("reset", ".", "merge")):
        pair.compare("run", *args)
        files = [(wgd(root) / "keymap.json").read_bytes() for root in pair.dirs]
        assert files[0] == files[1]
        assert hashlib.sha256(files[0]).digest() == hashlib.sha256(files[1]).digest()
        assert files[0].isascii()
        result = json.loads(files[0])
        assert result["extra"]["label"] == "café 🎨"
        if args[0] == "set":
            assert result["run"]["nodes"]["merge"]["note"] == "résumé 📝"
        else:
            assert "merge" not in result["run"]["nodes"]


def graph_cases(pair):
    for d in pair.dirs:
        p = json.loads((wgd(d) / "plan.json").read_text())
        p["phases"] *= 2
        p["nodes"][0].update(title=5, owns=["src/[note"], issue="it's")
        p["effort"]["agents"] = {"worker": {"model": "a\u200bb"}}
        write(wgd(d) / "plan.json", p)
    pair.compare("check", ".")
    pair.compare("owns", "diff", ".", "a", "main")
    for d in pair.dirs:
        write(d / "config", {"human": "It's"})
    pair.compare("check", ".")


def rebuild_cases(pair):
    def baseline(rows):
        return {"kind": "baseline", "run": rows, "changes": {}, "time": "2020-01-01"}
    for d in pair.dirs:
        p = json.loads((wgd(d) / "plan.json").read_text())
        p["nodes"][0]["key"] = "1"
        write(wgd(d) / "plan.json", p)
    pair.journal([baseline({"effort": {"a": "b"}, "nodes": {"1": {"state": "go"}}, "extra": True})])
    pair.compare("run", "rebuild", ".", "--apply")
    pair.journal([baseline({"nodes": {"1": "x"}}), {"time": "2020-01-02", "key": "1", "changes": {"x": [None, 1]}}])
    pair.compare("run", "rebuild", ".", "--apply")
    pair.journal([
        {"time": "2020-01-02", "key": "1", "changes": {"job":[None,"dispatch"],"started_at":[None,""]}},
        {"time": "2020-01-03", "key": "1", "changes": {"started_at":["","yes"]}},
        {"time": "2020-01-02", "key": "1", "changes": {"code_done_head":[None,"abc"],"other":[[],{"k":None}]}},
    ])
    pair.compare("log", ".", "--times")
    pair.compare("log", ".")


def effort_files(root):
    return {str(p.relative_to(root)): p.read_bytes() for p in sorted(root.rglob("*")) if p.is_file()}


def refused(pair, names):
    """Both runtimes refuse each name as a plan directory with the same result, and change no file."""
    before = [effort_files(root) for root in pair.dirs]
    for name in names:
        for args in (("check", name), ("usage", name), ("run", "show", name),
                     ("run", "set", name, "merge", "note=x"), ("doctor", name)):
            seen = []
            for reference, root in zip((True, False), pair.dirs):
                code, out, err, _ = pair.observe(args, reference=reference)
                seen.append((code, out, err.replace(str(root.resolve()).encode(), b"<root>")))
            assert seen[0] == seen[1], (args, seen)
            assert seen[0][0] == 2 and b"is the work-graph folder of an effort" in seen[0][2], (args, seen)
            assert [effort_files(root) for root in pair.dirs] == before, args


def folder_cases(pair):
    """The .wg folder is not a plan directory: wg refuses it, moves no file, and leaves .gitignore."""
    for root in pair.dirs:
        (root / ".git").mkdir()
        (root / "alias").symlink_to(".wg")
    names = [".wg", "alias", "alias/../.wg/."]
    if (pair.dirs[0] / ".WG").is_dir():  # a file system that ignores case
        names.append(".WG")
    refused(pair, names)


def linked_folder_cases(pair):
    """The .wg folder is a link to another folder: a path through the link is still the .wg folder."""
    for root in pair.dirs:
        (root / ".git").mkdir()
        (root / "storage").mkdir()
        (root / ".wg").rename(root / "storage/data")
        (root / ".wg").symlink_to("storage/data")
        (root / "storage/data/child").mkdir()
    refused(pair, [".wg", ".wg/child/..", ".wg/child/../."])


def link_chain_cases(pair):
    """Each link on the way is followed one step at a time, so a chain that goes through .wg is found."""
    for root in pair.dirs:
        (root / ".git").mkdir()
        (root / "storage").mkdir()
        (root / "links").mkdir()
        (root / ".wg").rename(root / "storage/data")
        (root / ".wg").symlink_to("storage/data")
        (root / "storage/data/child").mkdir()
        (root / "links/alias").symlink_to("../.wg")
        (root / "inner").symlink_to(".wg/child")
        (root / "loop").symlink_to("loop")
    refused(pair, ["links/alias", "inner/..", "links/../inner/../child/.."])
    # A path that does not resolve is not the folder: both runtimes report the path.
    before = [effort_files(root) for root in pair.dirs]
    for name in ("loop", ".wg/no-such-child/..", "missing"):
        for args in (("check", name), ("run", "show", name), ("usage", name)):
            results = [pair.observe(args, reference=reference) for reference in (True, False)]
            if name != "loop":  # the two runtimes word the system error for a loop of links differently
                assert results[0] == results[1], (args, results)
            for code, out, err, _ in results:
                assert code == 2 and not out and err.count(b"\n") == 1, (args, code, out, err)
                assert b"work-graph folder" not in err and b"Traceback" not in err, (args, err)
    assert [effort_files(root) for root in pair.dirs] == before


def stray_git_cases(pair):
    """An entry with the name .git in the .wg folder does not make the folder a worktree."""
    for kind in ("file", "folder", "link"):
        for root in pair.dirs:
            entry = root / ".wg/.git"
            if entry.is_symlink() or entry.is_file():
                entry.unlink()
            elif entry.is_dir():
                entry.rmdir()
            if kind == "file":
                entry.write_text("not a git file")
            elif kind == "folder":
                entry.mkdir()
            else:
                entry.symlink_to("missing")
        refused(pair, [".wg"])


def real_git(pair):
    """Replace the git stand-in with git, and return a runner that ignores the user's git settings."""
    (pair.bin / "git").unlink()
    (pair.bin / "git").symlink_to(shutil.which("git"))

    def git(root, *args):
        env = {"HOME": str(root), "PATH": str(pair.bin), "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"}
        subprocess.run(["git", "-c", "user.name=fixture", "-c", "user.email=fixture@fixture.invalid", *args],
                       cwd=root, env=env, check=True, capture_output=True)
    return git


def worktree_named_as_the_folder(pair):
    """A worktree root can have the name .wg: git says that it is one, so it is a plan directory. The .wg
    folder of a linked worktree stays the .wg folder."""
    git = real_git(pair)
    for root in pair.dirs:
        (root / "main").mkdir()
        git(root / "main", "init", "-q")
        git(root / "main", "commit", "-q", "--allow-empty", "-m", "first")
        (root / "nest").mkdir()
        git(root / "main", "worktree", "add", "-q", "-b", "named", "../nest/.wg")
        git(root / "main", "worktree", "add", "-q", "../linked")
        shutil.copytree(root / ".wg", root / "linked/.wg")
        (root / ".wg").rename(root / "nest/.wg/.wg")
    refused(pair, ["linked/.wg"])
    for args in (("check", "nest/.wg"), ("run", "show", "nest/.wg")):
        expected = pair.observe(args, reference=True)
        assert expected == pair.observe(args, reference=False), args
        assert b"work-graph folder" not in expected[2] and expected[0] != 2, expected
    # Its effort files of an older wg still move into its own .wg folder.
    for root in pair.dirs:
        for name in ("plan.json", "keymap.json"):
            (root / "nest/.wg/.wg" / name).rename(root / "nest/.wg" / name)
    pair.compare("run", "show", "nest/.wg")
    assert all((root / "nest/.wg/.wg/plan.json").is_file() for root in pair.dirs)


CASES = (folder_cases, linked_folder_cases, link_chain_cases, stray_git_cases, worktree_named_as_the_folder, input_cases, review_cases,
         unicode_keymap_hashes, graph_cases, rebuild_cases)
for check in CASES:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        check(Pair(root))

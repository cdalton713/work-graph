from __future__ import annotations

import importlib.util
import os
import subprocess
import sys
import tempfile
import unittest
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch


SCRIPT_PATH = Path(__file__).with_name("pr_threads.py")
SPEC = importlib.util.spec_from_file_location("pr_threads", SCRIPT_PATH)
if SPEC is None or SPEC.loader is None:
    raise RuntimeError(f"Could not load {SCRIPT_PATH}")
pr_threads = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = pr_threads
SPEC.loader.exec_module(pr_threads)


class PrThreadsTest(unittest.TestCase):
    @contextmanager
    def logins(self, *, actor: str, env: str = "", config: str | None = None):
        """`gh` is logged in as `actor`. `config` is the output of `wg config`; None means that wg is not on PATH."""

        def run(command: list[str], **_: object) -> str:
            if command[0] == "gh":
                return f"{actor}\n"
            self.assertEqual(command, ["wg", "config"])
            if config is None:
                raise FileNotFoundError("wg")
            return config

        with (
            patch.dict(os.environ, {pr_threads.LOGIN_ENV: env, "WG_CONFIG": "/absent/config.json"}),
            patch.object(pr_threads, "run", side_effect=run) as mock,
        ):
            yield mock

    def test_require_actor_reads_authenticated_github_account(self) -> None:
        with self.logins(actor="fixture-user") as run:
            self.assertEqual(pr_threads.require_actor(pr_threads.expected_actor()), "fixture-user")
        self.assertEqual(run.call_args.args, (["gh", "api", "user", "--jq", ".login"],))

    def test_require_actor_rejects_missing_login(self) -> None:
        with self.logins(actor=""):
            with self.assertRaisesRegex(RuntimeError, "authenticated login"):
                pr_threads.require_actor(pr_threads.expected_actor())

    def test_require_actor_compares_the_login_with_the_required_one(self) -> None:
        for name, settings in {
            "wg config": {"config": '{"config": {"github_user": "Fixture-User"}}'},
            "environment": {"env": "fixture-user"},
            "environment before wg config": {"env": "fixture-user", "config": '{"config": {"github_user": "other"}}'},
        }.items():
            with self.subTest(name):
                with self.logins(actor="fixture-user", **settings):
                    self.assertEqual(pr_threads.require_actor(pr_threads.expected_actor()), "fixture-user")
                with self.logins(actor="wrong-user", **settings):
                    with self.assertRaisesRegex(RuntimeError, "(?i)as fixture-user; .* as wrong-user"):
                        pr_threads.require_actor(pr_threads.expected_actor())

    def test_require_actor_accepts_each_login_without_a_setting(self) -> None:
        for config in (None, '{"config": {}}', '{"config": {"github_user": null}}'):
            with self.subTest(config), self.logins(actor="fixture-user", config=config):
                self.assertEqual(pr_threads.require_actor(pr_threads.expected_actor()), "fixture-user")

    def test_a_wg_config_error_does_not_skip_the_check(self) -> None:
        with self.logins(actor="fixture-user", config="invalid"):
            with self.assertRaisesRegex(RuntimeError, pr_threads.LOGIN_ENV):
                pr_threads.require_actor(pr_threads.expected_actor())

    def test_without_wg_on_path_the_config_file_gives_the_login(self) -> None:
        with tempfile.TemporaryDirectory() as home:
            chosen = Path(home, "chosen.json")
            default = Path(home, ".config/work-graph/config.json")
            default.parent.mkdir(parents=True)
            default.write_text('{"github_user": "default-user"}')
            for name, text, expected in (
                ("the file of WG_CONFIG", '{"github_user": "fixture-user"}', "fixture-user"),
                ("no setting", '{"human": "Ada"}', None),
                ("no file", None, None),
                ("no WG_CONFIG", "", "default-user"),
            ):
                chosen.unlink(missing_ok=True)
                if text:
                    chosen.write_text(text)
                setting = {"WG_CONFIG": "" if text == "" else str(chosen), "HOME": home}
                with self.subTest(name), self.logins(actor="wrong-user"), patch.dict(os.environ, setting):
                    self.assertEqual(pr_threads.expected_actor(), expected)
            for name, write in (
                ("invalid JSON", lambda: chosen.write_text("{")),
                ("not an object", lambda: chosen.write_text("[]")),
                ("not text", lambda: chosen.write_text('{"github_user": 7}')),
                ("not a file", lambda: (chosen.unlink(), chosen.mkdir())),
            ):
                write()
                setting = {"WG_CONFIG": str(chosen)}
                with self.subTest(name), self.logins(actor="fixture-user"), patch.dict(os.environ, setting):
                    with self.assertRaisesRegex(RuntimeError, pr_threads.LOGIN_ENV):
                        pr_threads.expected_actor()

    def test_a_login_that_changes_between_two_threads_stops_the_next_write(self) -> None:
        for switch, written in ((0, []), (1, ["t1"]), (2, ["t1", "t2"])):
            with self.subTest(switch=switch), tempfile.TemporaryDirectory() as folder:
                root = Path(folder)
                (root / "config.json").write_text('{"github_user": "fixture-user"}')
                # The login changes after `switch` writes. The first check comes before the read of the threads.
                gh = root / "gh"
                gh.write_text(f"""#!{sys.executable}
import json, sys
from pathlib import Path
root, args = Path({str(root)!r}), sys.argv[1:]
log = root / "writes"
writes = log.read_text().split() if log.exists() else []
if args[:2] == ["api", "user"]:
    print("wrong-user" if (root / "read").exists() and len(writes) >= {switch} else "fixture-user")
elif args[:2] == ["pr", "view"]:
    print(json.dumps({{"number": 1, "url": "https://github.com/o/r/pull/1", "headRefOid": "abc", "state": "OPEN"}}))
elif "resolveReviewThread" in sys.stdin.read():
    thread = next(a for a in args if a.startswith("threadId=")).partition("=")[2]
    log.write_text(" ".join([*writes, thread]))
    print(json.dumps({{"data": {{"resolveReviewThread": {{"thread": {{"id": thread, "isResolved": True}}}}}}}}))
else:
    (root / "read").touch()
    print(json.dumps({{"data": {{"repository": {{"pullRequest": {{"reviewThreads": {{
        "pageInfo": {{"hasNextPage": False, "endCursor": None}},
        "nodes": [{{"id": "t1", "isResolved": False}}, {{"id": "t2", "isResolved": False}}]}}}}}}}}}}))
""")
                gh.chmod(0o755)
                result = subprocess.run(
                    [sys.executable, str(SCRIPT_PATH), "resolve", "--expected-head-oid", "abc",
                     "--thread-id", "t1", "--thread-id", "t2"],
                    env={"PATH": str(root), "HOME": str(root), "WG_CONFIG": str(root / "config.json")},
                    capture_output=True, text=True)
                writes = root / "writes"
                self.assertEqual(writes.read_text().split() if writes.exists() else [], written, result.stderr)
                self.assertEqual(result.returncode, 0 if switch == 2 else 1, result.stderr)
                self.assertEqual("as fixture-user; it is authenticated as wrong-user" in result.stderr, switch < 2)

    def test_a_wrong_login_stops_the_command_before_other_github_calls(self) -> None:
        argv = ["pr_threads.py", "resolve", "--expected-head-oid", "abc", "--thread-id", "t1"]
        with self.logins(actor="wrong-user", env="fixture-user") as run, patch.object(sys, "argv", argv):
            with self.assertRaisesRegex(RuntimeError, "wrong-user"):
                pr_threads.main()
        run.assert_called_once_with(["gh", "api", "user", "--jq", ".login"])

    def test_fetch_threads_paginates_without_duplicate_pages(self) -> None:
        pages = [
            {
                "data": {
                    "repository": {
                        "pullRequest": {
                            "reviewThreads": {
                                "pageInfo": {"hasNextPage": True, "endCursor": "next"},
                                "nodes": [{"id": "thread-1"}],
                            }
                        }
                    }
                }
            },
            {
                "data": {
                    "repository": {
                        "pullRequest": {
                            "reviewThreads": {
                                "pageInfo": {"hasNextPage": False, "endCursor": None},
                                "nodes": [{"id": "thread-2"}],
                            }
                        }
                    }
                }
            },
        ]

        with patch.object(pr_threads, "graphql", side_effect=pages) as graphql:
            threads = pr_threads.fetch_threads("owner", "repo", 42)

        self.assertEqual([thread["id"] for thread in threads], ["thread-1", "thread-2"])
        self.assertIsNone(graphql.call_args_list[0].kwargs["cursor"])
        self.assertEqual(graphql.call_args_list[1].kwargs["cursor"], "next")

    def test_resolve_threads_refuses_when_remote_head_changed(self) -> None:
        pr = {
            "number": 42,
            "url": "https://github.com/owner/repo/pull/42",
            "headRefOid": "remote-sha",
            "state": "OPEN",
        }

        with patch.object(pr_threads, "resolve_pr", return_value=pr):
            with patch.object(pr_threads, "graphql") as graphql:
                with self.assertRaisesRegex(RuntimeError, "remote-sha"):
                    pr_threads.resolve_threads(
                        pr_ref="42",
                        repo="owner/repo",
                        expected_head_oid="local-sha",
                        thread_ids=["thread-1"],
                        login=None,
                    )

        graphql.assert_not_called()

    def test_resolve_threads_mutates_only_verified_unresolved_ids(self) -> None:
        pr = {
            "number": 42,
            "url": "https://github.com/owner/repo/pull/42",
            "headRefOid": "same-sha",
            "state": "OPEN",
        }
        threads = [
            {"id": "thread-1", "isResolved": False},
            {"id": "thread-2", "isResolved": True},
        ]
        mutation_result = {
            "data": {
                "resolveReviewThread": {
                    "thread": {"id": "thread-1", "isResolved": True}
                }
            }
        }

        with patch.object(pr_threads, "resolve_pr", return_value=pr):
            with patch.object(pr_threads, "fetch_threads", return_value=threads):
                with patch.object(pr_threads, "graphql", return_value=mutation_result) as graphql:
                    result = pr_threads.resolve_threads(
                        pr_ref="42",
                        repo="owner/repo",
                        expected_head_oid="same-sha",
                        thread_ids=["thread-1"],
                        login=None,
                    )

        self.assertEqual(result, [{"id": "thread-1", "isResolved": True}])
        self.assertEqual(graphql.call_count, 1)
        self.assertEqual(graphql.call_args.kwargs["threadId"], "thread-1")

    def test_parse_pr_location_uses_base_repository_url(self) -> None:
        owner, repo, number = pr_threads.parse_pr_location(
            "https://github.com/base-owner/base-repo/pull/123"
        )

        self.assertEqual((owner, repo, number), ("base-owner", "base-repo", 123))


if __name__ == "__main__":
    unittest.main()

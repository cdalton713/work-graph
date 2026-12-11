from __future__ import annotations

import importlib.util
import sys
import unittest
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
    def test_require_actor_reads_authenticated_github_account(self) -> None:
        with patch.object(pr_threads, "run", return_value="fixture-user\n") as run:
            self.assertEqual(pr_threads.require_actor(), "fixture-user")
        run.assert_called_once_with(["gh", "api", "user", "--jq", ".login"])

    def test_require_actor_rejects_missing_login(self) -> None:
        with patch.object(pr_threads, "run", return_value="\n"):
            with self.assertRaisesRegex(RuntimeError, "authenticated login"):
                pr_threads.require_actor()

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

#!/usr/bin/env python3
"""Fetch or resolve GitHub PR review threads with head-SHA safety checks."""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Any


LOGIN_ENV = "GH_REVIEW_LOOP_LOGIN"

THREAD_QUERY = """\
query($owner: String!, $repo: String!, $number: Int!, $cursor: String) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      reviewThreads(first: 100, after: $cursor) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id
          isResolved
          isOutdated
          path
          line
          diffSide
          startLine
          startDiffSide
          originalLine
          originalStartLine
          resolvedBy { login }
          comments(first: 100) {
            nodes {
              id
              body
              createdAt
              updatedAt
              url
              author { login }
            }
          }
        }
      }
    }
  }
}
"""

RESOLVE_MUTATION = """\
mutation($threadId: ID!) {
  resolveReviewThread(input: {threadId: $threadId}) {
    thread { id isResolved }
  }
}
"""


def run(command: list[str], *, stdin: str | None = None) -> str:
    result = subprocess.run(command, input=stdin, capture_output=True, text=True)
    if result.returncode != 0:
        detail = result.stderr.strip() or result.stdout.strip()
        raise RuntimeError(f"Command failed: {' '.join(command)}\n{detail}")
    return result.stdout


def run_json(command: list[str], *, stdin: str | None = None) -> dict[str, Any]:
    output = run(command, stdin=stdin)
    try:
        value = json.loads(output)
    except json.JSONDecodeError as error:
        raise RuntimeError(f"Command returned invalid JSON: {' '.join(command)}") from error
    if not isinstance(value, dict):
        raise RuntimeError(f"Command returned a non-object JSON value: {' '.join(command)}")
    return value


def expected_actor() -> str | None:
    """The login that the installation requires: the environment value, else `github_user` of the wg config."""
    if login := os.environ.get(LOGIN_ENV, "").strip():
        return login
    try:
        try:
            config = run_json(["wg", "config"])["config"]
        except FileNotFoundError:  # wg is not on PATH
            config = read_config()
        login = config.get("github_user")
        if login is not None and not isinstance(login, str):
            raise RuntimeError("github_user must be text")
    except (AttributeError, OSError, RuntimeError, ValueError) as error:
        raise RuntimeError(
            f"Could not read the required GitHub login; correct the wg config or set {LOGIN_ENV}\n{error}"
        ) from error
    return login or None


def read_config() -> dict[str, Any]:
    """The config file of wg. Without a file there is no setting; a file that cannot be read is an error."""
    path = Path(os.environ.get("WG_CONFIG") or "~/.config/work-graph/config.json").expanduser()
    try:
        config = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return {}
    if not isinstance(config, dict):
        raise RuntimeError(f"{path}: the config must be a JSON object")
    return config


def require_actor(expected: str | None) -> str:
    actor = run(["gh", "api", "user", "--jq", ".login"]).strip()
    if not actor:
        raise RuntimeError("GitHub CLI did not return the authenticated login")
    if expected and actor.casefold() != expected.casefold():
        raise RuntimeError(
            f"GitHub CLI must be authenticated as {expected}; it is authenticated as {actor}. "
            "Change the gh login, not the repository remotes"
        )
    return actor


def resolve_pr(pr_ref: str | None, repo: str | None) -> dict[str, Any]:
    command = [
        "gh",
        "pr",
        "view",
    ]
    if pr_ref:
        command.append(pr_ref)
    if repo:
        command.extend(["--repo", repo])
    command.extend(
        [
            "--json",
            "number,url,title,state,headRefName,headRefOid,baseRefName",
        ]
    )
    return run_json(command)


def parse_pr_location(url: str) -> tuple[str, str, int]:
    match = re.fullmatch(r"https://github\.com/([^/]+)/([^/]+)/pull/(\d+)(?:/.*)?", url)
    if match is None:
        raise RuntimeError(f"Could not parse GitHub pull request URL: {url}")
    owner, repo, number = match.groups()
    return owner, repo, int(number)


def graphql(query: str, **variables: str | int | None) -> dict[str, Any]:
    command = ["gh", "api", "graphql", "-F", "query=@-"]
    for name, value in variables.items():
        if value is not None:
            command.extend(["-F", f"{name}={value}"])
    payload = run_json(command, stdin=query)
    errors = payload.get("errors")
    if errors:
        raise RuntimeError(f"GitHub GraphQL errors: {json.dumps(errors)}")
    return payload


def fetch_threads(owner: str, repo: str, number: int) -> list[dict[str, Any]]:
    threads: list[dict[str, Any]] = []
    cursor: str | None = None

    while True:
        payload = graphql(
            THREAD_QUERY,
            owner=owner,
            repo=repo,
            number=number,
            cursor=cursor,
        )
        pull_request = payload["data"]["repository"]["pullRequest"]
        if pull_request is None:
            raise RuntimeError(f"Pull request not found: {owner}/{repo}#{number}")
        connection = pull_request["reviewThreads"]
        threads.extend(connection.get("nodes") or [])
        page_info = connection["pageInfo"]
        if not page_info["hasNextPage"]:
            return threads
        cursor = page_info["endCursor"]
        if not cursor:
            raise RuntimeError("GitHub reported another thread page without an end cursor")


def resolve_threads(
    *,
    pr_ref: str | None,
    repo: str | None,
    expected_head_oid: str,
    thread_ids: list[str],
    login: str | None,
) -> list[dict[str, Any]]:
    pr = resolve_pr(pr_ref, repo)
    remote_head_oid = str(pr["headRefOid"])
    if remote_head_oid != expected_head_oid:
        raise RuntimeError(
            "Refusing to resolve review threads because the PR head changed: "
            f"expected {expected_head_oid}, found {remote_head_oid}"
        )
    if pr["state"] != "OPEN":
        raise RuntimeError(f"Refusing to resolve threads on a {pr['state']} pull request")

    owner, repo_name, number = parse_pr_location(str(pr["url"]))
    current_threads = {thread["id"]: thread for thread in fetch_threads(owner, repo_name, number)}
    requested_ids = list(dict.fromkeys(thread_ids))
    if not requested_ids:
        raise RuntimeError("At least one --thread-id is required")

    for thread_id in requested_ids:
        thread = current_threads.get(thread_id)
        if thread is None:
            raise RuntimeError(f"Review thread does not belong to this pull request: {thread_id}")
        if thread.get("isResolved"):
            raise RuntimeError(f"Review thread is already resolved: {thread_id}")

    resolved: list[dict[str, Any]] = []
    for thread_id in requested_ids:
        if login:  # another process can change the gh login between two writes
            require_actor(login)
        payload = graphql(RESOLVE_MUTATION, threadId=thread_id)
        thread = payload["data"]["resolveReviewThread"]["thread"]
        if not thread.get("isResolved"):
            raise RuntimeError(f"GitHub did not resolve review thread: {thread_id}")
        resolved.append(thread)
    return resolved


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)

    fetch_parser = subparsers.add_parser("fetch", help="Fetch all review threads")
    fetch_parser.add_argument("--pr", help="PR number or URL; defaults to the current branch PR")
    fetch_parser.add_argument("--repo", help="OWNER/REPO when the PR is not inferred locally")

    resolve_parser = subparsers.add_parser("resolve", help="Resolve verified review threads")
    resolve_parser.add_argument("--pr", help="PR number or URL; defaults to the current branch PR")
    resolve_parser.add_argument("--repo", help="OWNER/REPO when the PR is not inferred locally")
    resolve_parser.add_argument("--expected-head-oid", required=True)
    resolve_parser.add_argument("--thread-id", action="append", required=True)
    return parser


def main() -> None:
    args = build_parser().parse_args()
    login = expected_actor()
    require_actor(login)
    if args.command == "fetch":
        pr = resolve_pr(args.pr, args.repo)
        owner, repo, number = parse_pr_location(str(pr["url"]))
        result = {
            "pull_request": pr,
            "review_threads": fetch_threads(owner, repo, number),
        }
    else:
        result = {
            "resolved_threads": resolve_threads(
                pr_ref=args.pr,
                repo=args.repo,
                expected_head_oid=args.expected_head_oid,
                thread_ids=args.thread_id,
                login=login,
            )
        }
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    try:
        main()
    except (KeyError, RuntimeError) as error:
        print(f"error: {error}", file=sys.stderr)
        raise SystemExit(1) from error

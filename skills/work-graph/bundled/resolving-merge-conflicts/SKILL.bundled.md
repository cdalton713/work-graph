---
name: resolving-merge-conflicts
description: Resolve an in-progress Git merge, rebase, cherry-pick, or stacked-branch conflict from the intent of both sides. Use when Git reports conflicted paths or an operation stops for conflict resolution.
license: MIT
metadata:
  source: https://github.com/mattpocock/skills
  source-commit: 8b78b531ab965735c5dc74f6f7a219e1e37326df
  adaptation: Preserves repository rebase recovery and dirty-worktree safety rules.
---

# Resolving Merge Conflicts

Resolve conflicts from intent, not from marker text alone. Preserve both sides
when their contracts are compatible. Do not invent new behavior to make the
merge pass.

## 1. Record the Git State

Before editing:

1. Identify the active operation and current branch or detached state.
2. List conflicted paths and unmerged stages.
3. Read repository instructions for worktrees, stacks, rebases, backups, and
   verification.
4. Inspect operation metadata and any required backup refs before continuation
   or recovery.
5. Separate pre-existing user changes from conflict changes.

Do not run reset, restore, checkout-overwrite, clean, or another destructive
recovery command unless the user explicitly authorizes that exact action.

## 2. Find Both Primary Sources

For each conflict, establish why each side changed:

- inspect the commits and their messages;
- read the source issue, pull request, spec, or ADR when available;
- inspect callers and tests that depend on each contract;
- compare the complete logical change, not only the conflicting lines.

If one side is generated output, resolve the source and regenerate through the
project command instead of hand-merging the generated file.

## 3. Resolve One Intent at a Time

For each hunk:

1. State the intent of the current side.
2. State the intent of the incoming side.
3. Decide whether both intents can coexist under the target operation.
4. Apply the smallest coherent result that preserves the compatible contracts.
5. Remove all conflict markers and stage only the resolved path or authored
   hunk.

When the intents are incompatible and the operation goal does not select one,
stop and ask the user. Do not choose from line age, branch position, or visual
size.

## 4. Verify Before Continuation

Run the checks required by repository instructions. At minimum:

- confirm that no conflict markers or unmerged paths remain;
- run diagnostics or syntax checks on resolved files;
- run the focused tests for both preserved intents;
- run broader checks required before the next commit or push.

Fix only failures caused by the resolution. Report unrelated failures without
reverting user changes.

## 5. Continue or Recover Safely

Continue the merge, rebase, or cherry-pick only after the current resolution is
verified. For stacked branches, follow the stack tool and backup-ref rules from
repository instructions.

Aborting can be correct when the operation started from the wrong base, the
backup evidence does not match, or the user asks to stop. Use only the recovery
method that repository instructions and operation metadata show is lossless.
Never assume that a tool-specific abort command knows about every in-progress
Git operation.

After completion, show the resulting branch state, commits, and verification.

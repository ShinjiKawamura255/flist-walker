---
name: flistwalker-pr-lifecycle
description: FlistWalker の編集前の作業場所とブランチの確認、PR の開始・継続、stacked 変更、rebase auto-merge、マージ後の同期・整理に使う。
---

# FlistWalker PR Lifecycle

## Before editing or changing branches

Record `git worktree list --porcelain`, paths, ownership, HEADs, status and the base or parent. Fetch required refs. Run one [read-only preflight](../../scripts/agent_worktree_preflight.py) from the repository root under [Managed Worktree Modes](../../docs/AI_DEVELOPMENT.md#managed-worktree-modes). Stop on failure. Do not repair state automatically or switch, reset, clean, commit in or delete a branch owned elsewhere.

- Read only, clean detached HEAD allowed — `python3 scripts/agent_worktree_preflight.py review`
- From clean `master == origin/master`, create the unused task branch here after PASS — `python3 scripts/agent_worktree_preflight.py new-change --base-ref origin/master --target-branch codex/<topic>`
- Continue on this worktree's local branch at the verified PR head — `python3 scripts/agent_worktree_preflight.py continue-pr --head-ref origin/<head-branch>`
- At the verified parent head, record the old-parent SHA before creating an unused child — `python3 scripts/agent_worktree_preflight.py stacked-change --parent-ref origin/<parent-branch> --target-branch codex/<topic>`

Continue edits within the same owned task without repeating a clean-start check. For stacked work follow the [stacked rebase contract](../../docs/AI_DEVELOPMENT.md#stacked-rebase-contract) after parent merge. Verify patch equivalence, replay only `old-parent..<task-head>`, abort on conflict, revalidate and independently review the replay.

## Requested PR workflow

Stop at the requested local deliverable unless the user requested the PR workflow. Check [authority](../../docs/AI_DEVELOPMENT.md#authority-matrix), identities, validation and required independent review before pushing.

1. For verification evidence, use [public evidence hygiene](../../docs/PUBLIC_EVIDENCE.md). Inspect the exact staged contents, nested archive members and commit metadata; run the check before committing/pushing. Use the [versioned pre-push hook](../../docs/PUBLIC_EVIDENCE.md#install-the-local-pre-push-hook) when no conflicting hook is configured. A successful CI check does not make an earlier unsafe push private. Never include private raw diagnostics in PR text or attachments.
2. Use the [PR template](../../.github/pull_request_template.md) to record objective, non-goals, acceptance, exact range, selected VM IDs, evidence, review, risks, and external mutations.
3. Commit and push only task-owned changes. Confirm the PR base is `master` and the head name is the recorded branch.
4. Follow [macOS PR validation](../../docs/CI_OPERATIONS.md#macos-pr-validation) before registration. For a heavy same-repository owner PR, require a clean local Mac PASS for the current full PR head. Record the result in the PR. Stop on missing, failed or stale evidence. Disable existing auto-merge before updating a registered head.
5. Recheck the current PR head and register `gh pr merge <number> --auto --rebase --delete-branch --match-head-commit <verified-head-sha>` exactly once per verified head and read back the result. This prescribed flag and the repository auto-delete setting are the allowed server-side post-merge cleanup path; do not use manual `git push --delete`. Do not use merge, squash, admin bypass, or direct `master` push.

## Confirm Merge And Clean Up
1. Treat `gh pr view <number> --json state,mergedAt,baseRefName,headRefName,url` as authoritative. Require `MERGED`, a non-null `mergedAt`, base `master`, and exact head identity.
2. Fetch refs. Never mutate another worktree to synchronize local `master`; owner-worktree synchronization is a separate clean-state operation. GitHub merge completion does not depend on local cleanup.
3. Delete a local feature branch only when it is not checked out by any worktree and is fully merged or proven patch-equivalent to synchronized `origin/master`. Prefer normal deletion.
4. If rebase rewriting is the only reason normal deletion fails, use forced local deletion only after the exact PR, patch-equivalence, no-merge-commit, unused-worktree, non-`master`, and clean-state checks in [CI Operations](../../docs/CI_OPERATIONS.md). Remote cleanup remains the prescribed PR flag/repository auto-delete's responsibility.

Never use `git reset --hard`, `git clean`, rebase/merge on local `master`, or subject-only matching for cleanup.

## Completion Report
Report mode/preflight result, PR identity and merge state, selected validation, worktree ownership, task commit range, synchronization/cleanup performed or deferred, and any stop reason.

---
name: flistwalker-change-review
description: FlistWalker の並行処理、action認可、updater、release、CI/security、worktree/PR運用など高リスクな差分を、実装agentとは独立したread-only reviewerとしてmerge前またはplan-driven checkpointでレビューするときに使う。
---

# FlistWalker Change Review

Use an [independent reviewer](../../docs/AI_DEVELOPMENT.md#independent-review) at required plan-driven checkpoints and for changes affecting any of these boundaries.

- UI responsiveness, bounded workers, request IDs, cancellation, shutdown, cache or reclaimer ownership
- Path and action authorization, command execution, disclosure, updater trust, transactions or recovery
- Trusted CI policy, dependencies, audit, release assets, signing, tags or publication
- Worktree ownership, branch and PR lifecycle, rebase replay, cleanup or other Git safety rules

The reviewer must be independent from the implementation owner. Read only. Never edit, commit, switch branches, push, merge, publish, rerun external actions or change settings. The owner resolves findings.

## Procedure
1. Fix the review identity: base ref/SHA, head ref/SHA, commit range, changed files, and whether the checkout is clean. Account for any uncommitted changes explicitly by recording the exact diff under review. Stop if the range is ambiguous.
2. Run `python3 scripts/validate_change.py --base <base> --plan` or inspect equivalent saved output. Use the [index](../../docs/INDEX.md) to read the selected VM details and affected contracts or operations rules.
3. Review behavior and boundaries before style:
   - required invariants and backward compatibility;
   - stale/cancel/failure/rollback paths;
   - tests that would fail for the reported defect or unsafe transition;
   - missing contract-to-test links, required trace updates, OSS, GUI, platform or release evidence;
   - validation weakening, ignored failures, hidden external mutation, or evidence that is local/transient only.
4. Compare claimed evidence with actual commands/artifacts. Mark unavailable manual/platform checks `NOT RUN`; never infer PASS from an adjacent axis.
5. Return all findings in one pass. Record the reviewed range and the disposition of each finding. Blocking or major findings stop the checkpoint. Fix minor findings or record why they are accepted.

## Focused re-review

Compare the remediation with the reviewed diff. If only the reported findings were addressed, check the fixes and regressions they could introduce. Review the full final diff after a rebase, scope change or unrelated edits. Recheck identity and affected evidence in either case.

## Findings
Use `blocking`, `major`, or `minor` and include all fields:

```text
Severity:
Evidence: <file:line, diff hunk, command, or artifact>
Impact:
Recommended Fix:
Residual Risk:
```

## Stop Conditions
- Base/head identity or the reviewed diff changed during review.
- The requested review requires secrets, user data, external application launch, publication, or repository-setting mutation.
- A required artifact is missing and no safe local substitute exists.
- A blocking or major finding remains unresolved at a required checkpoint.

## Completion Report
Report review range, independence/prior involvement, selected VM IDs, findings with disposition status, evidence checked, `NOT RUN` items, and residual risk. State explicitly if there are no findings. Never report GO with incomplete scope or required evidence.

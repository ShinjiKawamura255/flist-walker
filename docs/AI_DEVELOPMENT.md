# AI Development Operations

## Purpose

This repository is maintained primarily through AI-driven changes. This document owns managed-worktree modes, durable evidence rules, validation routing, PR handoff, independent review triggers, and external-action boundaries. Product behavior and test intent remain in the SDD documents.

## Source-Of-Truth Order

1. The current user request, issue, or PR defines task scope.
2. `AGENTS.md` defines project invariants, required workflows, and prohibited actions.
3. `docs/INDEX.md` routes to the owning product, design, validation, release, or CI document.
4. Git/GitHub provides live branch, commit, PR, check, tag, and release state.
5. Historical documents provide context only and never reopen completed work.

When sources disagree, stop at the first conflict that could change scope, safety, compatibility, or external state. Do not repair shared Git state by assumption.

## Managed Worktree Modes

Run `python3 scripts/agent_worktree_preflight.py <mode> ...` before edits or branch mutation.

| Mode | Use | Required identity | Mutation boundary |
| --- | --- | --- | --- |
| `review` | Read-only diagnosis or review | Clean checkout; detached HEAD allowed | No branch, commit, push, merge, or cleanup operation |
| `new-change` | New independent work | Clean current `master`; `HEAD == origin/master`; unused target branch | Create and use the target branch only in the current worktree |
| `continue-pr` | Continue an existing PR | `HEAD == verified PR head`; local head branch owned by this worktree | Never commit detached or update a branch owned by another worktree |
| `stacked-change` | Work that intentionally depends on an open parent PR | `HEAD == verified parent head`; unused child branch; recorded old-parent SHA | After parent merge, replay only `old-parent..<task-head>` and revalidate |

The preflight is read-only and returns a stop reason instead of changing Git state. After a mode passes, continuing edits within that same owned task is not a new task start. Apply the relevant preflight before starting a different task or mode and before branch mutation; do not repeat a clean-only start check solely because the owned task has uncommitted edits. A failed preflight remains a stop. Fetching refs does not authorize switching, resetting, cleaning, deleting, or committing in another worktree.

### Stacked Rebase Contract

Before replaying a stacked change:

1. Require the parent PR to be `MERGED` into `master` and read back its exact base/head identity.
2. Fetch refs and verify parent patch equivalence on `origin/master`; rebase merge means old parent SHAs need not be ancestors.
3. Record the immutable old-parent SHA and pre-replay task head. Replay only `old-parent..<task-head>` with `rebase --onto` or an equivalent exact-range operation.
4. Capture the other worktree's path, branch, HEAD, and clean status before and after. They must remain unchanged.
5. Abort on conflict. Update the task plan before resolving a conflict or changing the replay boundary.
6. Rerun integration validation and independent final review against the post-replay diff.

## Validation Routing

Use one deterministic entrypoint before choosing commands manually:

```text
python3 scripts/validate_change.py --base origin/master --plan
python3 scripts/validate_change.py --base origin/master --quick
python3 scripts/validate_change.py --base origin/master --full
```

- `--plan` classifies committed and worktree changes and prints every selected intent checklist and VM detail.
- `--quick` runs repository-contract checks and agent-tooling unit tests when applicable.
- `--full` is an explicitly broad local helper: it adds format, Rust regression and clippy for non-doc VM IDs. It is not the mandatory scope; documentation can select VM-005/006/009. Use `--plan` and their text-only branches for such changes instead of calling `--full` solely from the VM list.
- Platform, GUI, release, security, and external evidence remain governed by the selected checklist and VM detail. A local command never upgrades `NOT RUN` evidence from another axis.
- Unknown non-document paths fail closed to the general application validation class; every `scripts/` change also selects the agent/CI workflow class, while release/build/update/signing-like names additionally select release validation.

`scripts/validation-rules.json` owns mechanical path-to-VM routing and the checklist/detail pointers emitted for each VM. The [Validation Matrix](testplan/validation-matrix.md#change-type-checklist) owns intent-dependent supplemental checks; `docs/testplan/validation/` owns the VM baseline, conditional/manual requirements, and evidence interpretation. Validation-policy text changes select VM-009 and require focused `python3 -m unittest scripts.tests.test_validate_change scripts.tests.test_check_repo_contract`, repository contract, reference/diff review and independent review of release-gate changes. Product, coverage, platform and native runs are not required for text alone; implementation/workflow/trusted-policy changes retain their applicable full VM checks. [Release Validation Selection](testplan/release-validation.md) owns release evidence reuse.

### Local Validation And CI Disposition

Prefer eligible local results as the primary technical evidence for locally reproducible product checks. Reuse equivalent completed evidence instead of repeating a check solely to obtain another local or CI result. Record the following in the existing PR work packet; do not create a parallel validation process.

- Establish equivalence per check and evidence axis: tested commit/tree, any working-tree or diagnostic patch, artifact identity, OS/target, toolchain/dependencies/features/profile, fixtures/environment, parallelism/load, exact tests, assertions and deadlines. Review relevant differences and their effect on the changed contract. A focused subset, instrumented copy, headless test or different OS certifies only its demonstrated scope; it does not establish full-suite, unmodified-source or native equivalence.
- Retain required-environment evidence for CI orchestration/permissions and artifact-specific packaging, distribution and update paths. Local functional PASS does not certify a different build artifact or CI-only operation. Release evidence selection and unresolved-defect handling remain governed by [Release Validation Selection](testplan/release-validation.md).
- Preserve each original result and identity. A startup/tool/session failure leaves the unexecuted product check `NOT RUN`; an executed assertion failure remains `FAIL`, with cause `UNKNOWN` until supported. Review source identity, affected callers/shared resources and failure impact before judging relevance. Record the locally covered scope, the change disposition and any separately tracked unresolved issue; a small diff or successful subset alone does not prove independence. Retrieve existing failure evidence first; repeat only when a new observation or recovery condition can distinguish a stated hypothesis, not until green.
- Keep technical assessment separate from enforced merge/release requirements. Local PASS never rewrites CI FAIL, automatically skips `CI Gate` / `CI Policy Guardian`, accepts a product defect, or waives a selected gate. Preserve failed thresholds and expected results. Record remaining limitations and any explicit scope-specific acceptance using the existing evidence/release rules.

## Durable Evidence And Current State

- `docs/CURRENT_STATUS.md` does not claim that the current HEAD passed a historical run.
- Do not cite ignored `rust/target/`, `dist/`, temporary, or `.local.*` files as durable evidence.
- Follow [public evidence hygiene](PUBLIC_EVIDENCE.md) before any Git or GitHub upload. Do not copy entire raw run JSON, arbitrary environment dumps, or original archives just to prove a result.
- Store sanitized release evidence under `docs/releases/evidence/<version>/`; use the PR body or an exact Actions run URL for ordinary change evidence.
- Verify recorded commit SHAs resolve. Prefer PR, tag, and run identities across rebase boundaries.
- Include `PASS`, `FAIL`, or `NOT RUN` with the reason and approval/environment condition needed to run a missing check.

## PR Work Packet

Use `.github/pull_request_template.md`. Select checks from the [validation routing](#validation-routing), then apply [release evidence reuse](testplan/release-validation.md#evidence-reuse) when applicable. Link durable evidence rather than copying the same judgment across records; retain original results and identity. A PR must preserve enough context for a fresh reviewer to reconstruct the task without chat history:

- objective, non-goals, and observable acceptance criteria;
- for product behavior, name the [affected use cases](testplan/validation-matrix.md#product-use-cases) or new journey under Acceptance criteria, state when the outcome must hold, and match each to a result or gap under Validation evidence;
- exact base/head or old-parent/task range;
- responsibility and source-of-truth documents;
- selected VM IDs and executed evidence;
- docs/trace/OSS/GUI/platform impact;
- independent review findings and dispositions when required;
- rollback boundary, residual risk, and every external-state mutation.

## Independent Review

Use `skills/flistwalker-change-review/` for plan-driven required checkpoints and changes to bounded concurrency, action authorization, updater trust/transactions, release, immutable CI policy, security, or worktree/rebase safety.

The reviewer is read-only and independent from the implementation owner. Blocking and major findings stop the checkpoint. Minor findings are fixed or accepted with a recorded reason. Review the final post-rebase diff, not a pre-replay branch snapshot. For remediation, follow the [focused re-review scope](../skills/flistwalker-change-review/SKILL.md) in the change-review skill.

## Authority Matrix

| Action | Authority |
| --- | --- |
| Read files, inspect diffs, run safe local tests | Allowed within the task |
| Edit task-scoped files, create a task branch, create required commits | Allowed for an implementation request after preflight |
| Push task branch, create PR, register the prescribed rebase auto-merge and server-side post-merge branch cleanup | Allowed only as part of the requested PR workflow and after identity/validation checks |
| Launch external applications, exercise native Open/Reveal, send sensitive data | Requires explicit approval for the exact action/session |
| Change repository settings or immutable trusted CI policy | Requires the controlled rollout and explicit approval in `docs/CI_OPERATIONS.md` |
| Create/push tags or publish/edit/delete a release | Requires an explicit release task and release skills/preflight |
| Reset, clean, force-push `master`, manually delete remote branches, admin-bypass gates | Prohibited |

## Immutable CI Activation Boundary

Repository-contract and validation tools can be developed and run locally in an ordinary PR. Adding them to `.github/workflows/` or changing `scripts/check_ci_policy.py` is an immutable trusted-policy structural change. Perform that activation only through the controlled rollout in [CI_OPERATIONS.md](CI_OPERATIONS.md), including snapshot, independent review, exact-head CI evidence, temporary required-check handling, immediate restoration, read-back, and protected-route proof.

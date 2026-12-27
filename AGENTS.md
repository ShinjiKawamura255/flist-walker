# AGENTS.md for FlistWalker

This file is the concise project policy entrypoint. The current user request has highest priority; this file overrides broader workspace guidance when they conflict.

## 1. Purpose And Scope

- Build a Rust GUI/CLI/TUI that provides fast fuzzy file/folder search and safe open/execute actions comparable to `fzf --walker`.
- Maintain `FileList.txt` / `filelist.txt` root-only priority loading, separate File/Folder walkers, fzf-compatible query operators, highlighting, filtering, multi-select, and batch actions.
- Support Windows, macOS, and Linux. Keep the WSL/Linux and PowerShell Windows GNU build paths.
- Maintain SDD/TDD under `docs/`. Do not restore the retired Python prototype, optimize for network drives, or add an installer without an explicit scope change.

## 2. Critical Runtime Invariants

- Never block the UI thread with indexing, search, preview, kind resolution, action execution, updater work, FileList creation, heavy payload destruction, or other unbounded I/O/computation.
- Long operations use bounded workers and visible status. Input, cursor movement, and scrolling remain responsive while they run.
- Correlate asynchronous work by request identity. Ignore stale responses and never let them roll UI, tab, or resource state backward.
- Preserve query contracts for `'`, `!`, `^`, `$`, regex/plain matching, ranking, highlighting, and GUI/CLI/TUI consistency.
- Invoke external commands with argument arrays rather than shell expansion. Revalidate action targets immediately before OS interaction and fail closed on unresolved paths.

### Development Preferences In Practice

Use these preferences for relevant choices within the requested change. The runtime invariants above and existing specifications remain mandatory. This section does not require new features, blanket optimization, repository-wide rearrangement, or an extra review for every task.

- **Keep operation nonblocking, fast, and correct across asynchronous work.** Improve avoidable scans, copies and waits
  in the touched search/index/preview path; use relevant measurements when claiming a speedup and retain existing
  performance gates and resource bounds. Prefer bounded/coalesced work with clear request/tab/path ownership over
  spawning more tasks. When index/search/sort results are reapplied to the same tab/path, preserve confirmed preview
  pages and scroll position while rechecking; reflect actual changes/deletions and let explicit Reload restart from the
  beginning. Follow the existing row-selection policy for a changed query instead of chasing the previous path ([GUI
  specification](docs/spec/gui-behavior.md), [result reducer](rust/src/app/result_reducer.rs)). Cancellation, failure
  and closed-tab results must respect the same ownership.
- **Keep behavior consistent and files and responsibilities organized.** Preserve shared query semantics across
  GUI/CLI/TUI and shared action availability for pointer and keyboard. Put additions in the existing owner modules and
  matching test area; keep generated output separate from source. For example, [result
  policy](rust/src/app/result_policy.rs) owns decisions without I/O/dispatch, while orchestration and effects belong to
  their [architecture owners](docs/ARCHITECTURE.md). Improve a touched boundary when useful; do not move unrelated files
  or introduce a general framework just for symmetry.
- **Reduce interaction steps and provide rich keyboard paths.** Prefer frequent search → select → preview/action flows
  without repeated input or lost context, with discoverable keys, cancellation and focus return. Preserve `Tab` /
  `Shift+Tab` PIN behavior; use the existing platform-primary preview-focus route rather than repurposing PIN keys.
  Respect IME/modal boundaries, platform key conventions and intentional selection resets. Fewer steps never waive
  action-target revalidation or other required safeguards ([GUI specification](docs/spec/gui-behavior.md)).

## 3. Documentation And Validation

- Start at `docs/INDEX.md`. Use `docs/CURRENT_STATUS.md` for durable posture and `docs/AI_DEVELOPMENT.md` for worktree, evidence, authority, PR handoff, and independent-review policy.
- Follow [What to update](docs/INDEX.md#what-to-update). For ordinary behavior, link the specification to a test or manual check. Preserve existing IDs and keep full FR/NFR/CON → SP → DES → TC tracing for critical contracts in the [contract map](docs/requirements/traceability.md). Update only affected documents.
- For changes affecting how people use the product, select the [affected user journeys](docs/testplan/validation-matrix.md#product-use-cases) before implementation and reconcile them against the final diff. Keep their outcomes in the existing PR evidence.
- Use TDD for behavior changes: focused failing test, implementation, green, refactor, then required regressions. Document why TDD is inapplicable for docs-only or mechanical changes.
- Before completion, run `python3 scripts/validate_change.py --base <base> --plan` and follow every selected intent checklist and VM detail. Rust implementation changes require at least `cargo test` unless the VM requires a stronger command.
- Use [public evidence hygiene](docs/PUBLIC_EVIDENCE.md) before committing or sharing review, performance, GUI, or release evidence. Run the local public evidence checker for changed documentation/evidence, install the versioned pre-push hook in the owned checkout without replacing other hooks, and inspect any additional PR/release text, images, or attachments. Do not commit private identifier lists.
- Point-in-time evidence belongs in the PR, exact CI run, versioned release evidence, or retained history. Do not treat ignored `rust/target/`, `dist/`, temporary, or `.local.*` files as durable current truth.

## 4. Change Guardrails

- Update indexer tests first when changing FileList case, priority, or root-only detection.
- Run both ignored VM-003 indexing performance guards when changing `rust/src/indexer/`, `rust/src/app/index_worker.rs`, or related indexing coordination; read the selected VM-003 detail for additional conditional gates.
- Dependency, Cargo, workflow, updater, or packaging changes must keep `THIRD_PARTY_NOTICES.txt`, license sidecars, `docs/OSS_COMPLIANCE.md`, and related release docs consistent.
- Never place development/manual-test update override names in README, public release docs/templates, release text, or user-facing CLI/GUI help. The forbidden-name list is owned by the release preflight.
- Do not weaken tests, skip validation, hide warnings, broaden refactors, or change specs only to make a failing check pass.

## 5. Release And CI

- `docs/RELEASE.md` owns release assets and publication; `docs/testplan/release-validation.md` owns change-triggered checks and evidence reuse. Routine releases do not require full native evaluation. Use `skills/flistwalker-release-preflight/` before tag/release/publish and `skills/flistwalker-release-notes/` for CHANGELOG or release text.
- `docs/CI_OPERATIONS.md` owns CI pins, trusted-policy rollout, branch protection, canary/audit response, rollback, and proof-PR requirements.
- Required PR checks are `CI Gate` and `CI Policy Guardian`. Do not use `pull_request_target` outside the read-only trusted guardian, execute PR code there, weaken permissions, or bypass required checks.
- Do not create/push tags or publish/edit/delete a release unless the user explicitly requested that release operation and all release gates are complete.

## 6. Git, Worktrees, And External State

- Never push directly to `master`. Use a machine PR with rebase auto-merge; merge and squash commits are disabled.
- Before editing or branch mutation, use `skills/flistwalker-pr-lifecycle/` and its read-only worktree preflight. Never switch, reset, clean, commit in, or delete a branch owned by another worktree.
- A stacked change records its old-parent SHA and, after the parent merges, replays only task-owned commits onto updated `origin/master`; rerun validation and independent review after replay.
- Do not include pre-existing or unrelated changes in a commit. Do not use `git reset --hard`, manual remote branch deletion, `master` force push, or admin bypass. The prescribed PR command and repository auto-delete setting may perform server-side post-merge cleanup.
- Repository-setting changes, immutable CI rollout, external application launch, sensitive-data transmission, tag/release publication, and destructive operations require the exact authority defined in `docs/AI_DEVELOPMENT.md`.

## 7. Project-Local Skills

- `skills/flistwalker-pr-lifecycle/`: worktree mode, PR creation, rebase auto-merge, merge confirmation, and safe owner-worktree cleanup.
- `skills/flistwalker-change-review/`: independent read-only review for high-risk changes and plan-driven checkpoints.
- `skills/flistwalker-release-preflight/`: release readiness gate.
- `skills/flistwalker-release-notes/`: release-range evidence and public release text.

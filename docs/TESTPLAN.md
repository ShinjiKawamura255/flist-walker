# TESTPLAN

Use [the change checklist](testplan/validation-matrix.md#change-type-checklist) and the VM details selected by `python3 scripts/validate_change.py --base <base> --plan`. The [maintenance rules](INDEX.md#what-to-update) determine which records to update.

## Document Map
| Topic | Content |
| --- | --- |
| [Test Strategy and Levels](testplan/strategy-levels.md) | Scope, priority, unit/integration/manual/perf/sec levels |
| [Test Cases](testplan/test-cases.md) | TC ID table and related SP mapping |
| [Indexing Contention](testplan/indexing-contention.md) | Real-worker paired release observations and normal correctness guards |
| [Validation Matrix and Runner Commands](testplan/validation-matrix.md) | Change-type checklist, VM routing, and commands |
| [Release Validation Selection](testplan/release-validation.md) | Every-release gates, change-triggered checks and evidence reuse |
| [Validation Details](testplan/validation/) | Per-VM required, conditional, platform, and manual checks |
| [Regression Guards](testplan/regression-guards.md) | Defect-specific behavior, related tests, and future-change rules |
| [Manual Regression and Traceability](testplan/manual-regression-traceability.md) | Environment, manual self-update, diagnostics trace smoke, structural GUI smoke, platform evidence and regression guards |

## Change-Type Checklist

Start with the observable outcome. Prefer a regression test that exercises it through the normal entrypoint. For asynchronous GUI actions, observe the next frame and delivery of the response. Use source checks for architectural constraints that cannot be established by the outcome alone.

## ID Ordering
ID-bearing tables and normative sections SHOULD be kept in ascending ID order to make later insertions predictable. Suffix IDs such as `TC-003A` SHOULD be placed immediately after their parent ID. History, release notes, regression guards, and narrative examples MAY use chronological, risk, or topic order when that is clearer than numeric order.

## Validation Matrix

[Validation matrix and commands](testplan/validation-matrix.md) owns required and conditional runs. Apply every selected checklist and detail, including intent-specific checks.

## Docs-only Validation
For documentation-only restructuring, apply VM-001:
- review affected doc diff;
- scan ID/reference consistency with `rg`;
- confirm local Markdown links resolve;
- confirm the top-level SDD/TDD files link to the detail topic files.

## Action Authorization Verification
- TC-050 is the automated contract for the UI `Reject` / `Defer` precheck, lexical-or-resolved root worker preauthorization, immediate per-target recheck, fail-closed resolution handling, recording-executor call count, display/execution path separation, and partial completion.
- TC-051 adds Unix symlink-root and linked-target coverage, Windows link/junction-root/path-form coverage, plus the environment-dependent real-UNC evidence in [Manual Regression and Traceability](testplan/manual-regression-traceability.md#action-authorization-platform-evidence-tc-050--tc-051).
- An unavailable Windows junction or real-UNC environment is recorded as `not run`; it is not equivalent to passing evidence.

## Bounded Worker Scheduling Verification
- TC-150 through TC-153 fix the action/kind/index capacity arithmetic, accepted-only non-blocking dispatch, `Full`/`Disconnected` settlement, stale-before-I/O cancellation, RAII load accounting, lock boundaries, named worker ownership, 250ms shutdown budget, and structured load/correlation trace.
- Apply VM-002 to action/kind/runtime scheduling and VM-003 to index scheduling; TC-149 remains the independent background-index snapshot regression guard.

## Tab Ownership Transfer Verification
- TC-154 retains the allocation-preserving active/inactive ownership transfer and release-mode transition ceiling. TC-203 through TC-211 define startup precedence, explicit lifecycle/last-good snapshots, Active+Warm scheduling, ordered bounded request mailboxes, common live/closed LRU, engagement-qualified Recent Inactive retention, bounded reclaimer, and repeated native switching coverage.
- Apply VM-002 with focused tab owner tests; use both non-sparse and deliberately sparse fixtures for pointer/capacity identity, retain computed results across activation, and run the release-mode tab-transition latency fixture when the activation hot path changes.
- `tab_contract::query_payload_swap_preserves_every_tab_field_and_allocation_but_keeps_global_state` checks the canonical query payload, including Unicode/history/error fields, while keeping debounce and kill buffer app-global. `result_parity` compares active/background rows, ranking, counts, selection, errors and pending metadata across both sort scopes. `rust/tests/architecture_boundaries.rs` guards shared persistence and result-policy dependencies.

## Shared Persistence Verification

- TC-167/168 storage tests live in `rust/src/persistence/worker/tests.rs`; GUI restore and dialog tests remain in `app/tests/`.
- Preserve complete-document deserialization, malformed known-field fallback, unknown-field merge, public API round trips, test settings isolation, and the child-process writer's nonzero executed-test count when moving storage code.
- TC-167 also rejects unreadable/invalid/non-object merge bases before either settings file is written, retains queued history until repair, and verifies actual rollback after an earlier write succeeds. Fault tests cover failure before replacement and after replacement, including failure of both restore attempts with all original/rollback errors retained.
- Apply VM-008 to `rust/src/persistence/` changes and VM-002 when changing GUI save/restore adapters.

## GUI Evidence Axes
- `docs/GUI-TESTPLAN.md` is the procedure owner for GSM-001..013. Its report records Deterministic, Native interaction, and Liveness independently; process liveness and headless tests do not imply native interaction PASS.
- `scripts/gui-deterministic-scenarios.tsv` is the canonical nonzero owner-test inventory used by both platform wrappers.
- Headful smoke MUST launch only a fresh BaseDir-owned staged executable with isolated settings, the exact binary/ignore/sample allowlist, and no `.flistwalker-update*` artifact. External actions, clipboard mutation, network update checks, and live updater activation are not validation defaults.
- Windows `-ScriptedQueryProbe` extends the staged headful smoke with PID-bound visible-window responsiveness, Unicode query initialization, and isolated trace verification. It is not physical input focus, IME composition, Copy Path, Open/Reveal, or multi-display evidence.
- Apply VM-006 after changing the GUI plan/template, deterministic wrappers/inventory, fixture, or headful scripts; select its text/coverage/tooling branch. Plan/template text alone requires reference and selection review, not coverage or native execution.
- Routine releases use [Release Validation Selection](testplan/release-validation.md); required affected axes and prior evidence are reconciled rather than rerunning every GSM flow.

## Traceability (excerpt)

Use the [Contract map](requirements/traceability.md) for cross-document IDs. For routine changes follow the [maintenance rules](INDEX.md#what-to-update).

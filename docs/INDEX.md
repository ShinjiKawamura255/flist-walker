# Documentation Index

Choose the [change type](#choose-by-change-type) and read the relevant sections. For product usage start with [README](../README.md) or [日本語版](../README-ja.md).

## Start Here

- [Current status](CURRENT_STATUS.md) and [active work](TASKS.md) separate current constraints from completed work.
- [Agent policy](../AGENTS.md) and [development operations](AI_DEVELOPMENT.md) cover worktree checks, authority, review and PR evidence.
- [Structure](STRUCTURE.md), [architecture overview](ARCHITECTURE_OVERVIEW.md) and [module owners](ARCHITECTURE.md) locate the code.

## What to update

| Change | Minimum record |
| --- | --- |
| Restore specified behavior | Reproduce it with a failing test. Fix the implementation and run the required regressions. Update prose only if it was missing or misleading. |
| Change ordinary behavior | Describe the observable outcome and its boundary in the owning specification. Link to the test file and test name, or an existing manual check. An existing case can carry this link. |
| Change an important contract | Keep the full requirement → specification → design → verification path in the [contract map](requirements/traceability.md). Update only affected owners. |
| Refactor without changing behavior | Preserve tests. Update design when ownership, a constraint or its rationale changes. |

Use full tracing for execution and update safety, persisted formats and compatibility, async ownership and recovery, resource and performance limits, release and CI gates, and explicit acceptance obligations. Preserve existing IDs and links. Routine changes need no new chain of IDs or duplicate test steps. Keep run outcomes with the PR or release evidence.

## Find The Answer

Use [SDD and validation](#sdd-and-validation) for product contracts and [operations](#operations-reference-and-records) for procedures. Run `python3 scripts/validate_change.py --base <base> --plan` and follow each selected checklist and detail. Document scope does not narrow validation.

## Choose By Change Type

| Change | Read before editing | Validate with |
| --- | --- | --- |
| Documentation only | The owning document from this index | VM-001 [checklist](testplan/validation-matrix.md#docs-only-or-sddtdd-document-updates) · [detail](testplan/validation/vm-001.md) |
| Search syntax, matching, ranking, or actions | [Search, Actions, CLI Specification](spec/search-actions-cli.md), [Architecture Overview](ARCHITECTURE_OVERVIEW.md) | VM-004 [checklist](testplan/validation-matrix.md#search-or-query-contract-changes) · [detail](testplan/validation/vm-004.md) |
| FileList, walker, indexing, or performance | [Indexing and Performance Specification](spec/indexing-performance.md), [ARCHITECTURE.md](ARCHITECTURE.md) | VM-003 [checklist](testplan/validation-matrix.md#indexing-filelist-walker-or-kind-resolution-changes) · [detail](testplan/validation/vm-003.md) |
| GUI behavior, input, tabs, sessions, or responsiveness | [GUI Behavior Specification](spec/gui-behavior.md), [ARCHITECTURE.md](ARCHITECTURE.md), [GUI-TESTPLAN.md](GUI-TESTPLAN.md) | VM-002 [GUI checklist](testplan/validation-matrix.md#gui-orchestration-rendering-input-tabs-or-session-changes) · [worker checklist](testplan/validation-matrix.md#bounded-worker-scheduling-or-shutdown-changes) · [detail](testplan/validation/vm-002.md) |
| Runtime configuration or startup bootstrap | [Operations and Runtime Specification](spec/operations-release-config.md), [Detailed Module Design](detailed-design/module-design.md) | VM-008 [checklist](testplan/validation-matrix.md#runtime-config-settings-or-startup-bootstrap-changes) · [detail](testplan/validation/vm-008.md) |
| Build, updater, packaging, or release | [RELEASE.md](RELEASE.md), [OSS_COMPLIANCE.md](OSS_COMPLIANCE.md), project-local release skills | VM-005 [checklist](testplan/validation-matrix.md#cli-build-release-updater-or-oss-packaging-changes) · [detail](testplan/validation/vm-005.md) |
| CI workflow, runner/tool pin, branch gate, or machine PR operation | [CI_OPERATIONS.md](CI_OPERATIONS.md), [Operations and Runtime Specification](spec/operations-release-config.md) | VM-009 [checklist](testplan/validation-matrix.md#ci-reliability-version-pins-security-audit-or-merge-policy-changes) · [detail](testplan/validation/vm-009.md) |
| GUI validation docs or smoke tooling | [GUI-TESTPLAN.md](GUI-TESTPLAN.md), [GUI-TESTREPORT.template.md](GUI-TESTREPORT.template.md) | VM-006 [checklist](testplan/validation-matrix.md#ci-coverage-gui-validation-docs-or-smoke-script-changes) · [detail](testplan/validation/vm-006.md) |
| Support or issue templates | [SUPPORT.md](SUPPORT.md) | VM-007 [checklist](testplan/validation-matrix.md#supportability-docs-templates-or-diagnostics-wording) · [detail](testplan/validation/vm-007.md) |
| Stateful endurance harness or soak workflow | [TESTPLAN.md](TESTPLAN.md), [CI_OPERATIONS.md](CI_OPERATIONS.md) | VM-010 [checklist](testplan/validation-matrix.md#stateful-endurance-harness-or-scheduled-soak-changes) · [detail](testplan/validation/vm-010.md) |

## Architecture And Design Layers

[Architecture](ARCHITECTURE.md) identifies owners and thread boundaries. [Design](DESIGN.md) records decisions. Consult [detailed design](DETAILED_DESIGN.md) for interactions and failure paths.

## SDD And Validation

[Contract map](requirements/traceability.md) connects existing IDs. [Test cases](testplan/test-cases.md) identify verification intent. [Validation matrix](testplan/validation-matrix.md) owns commands and applicability.

| Responsibility | Entry point | Topic directory |
| --- | --- | --- |
| Requirements and acceptance criteria | [REQUIREMENTS.md](REQUIREMENTS.md) | [requirements/](requirements/) |
| Normative behavior | [SPEC.md](SPEC.md) | [spec/](spec/) |
| Design decisions and trade-offs | [DESIGN.md](DESIGN.md) | [design/](design/) |
| Test intent, cases, and validation routing | [TESTPLAN.md](TESTPLAN.md) | [testplan/](testplan/) |

## Operations, Reference, And Records

| Need | Document or collection |
| --- | --- |
| Release procedure and asset rules | [RELEASE.md](RELEASE.md) |
| Release failure response | [RELEASE_INCIDENT_RUNBOOK.md](RELEASE_INCIDENT_RUNBOOK.md) |
| Ambiguous local updater recovery | [UPDATER_RECOVERY.md](UPDATER_RECOVERY.md) |
| OSS licenses, notices, and audit posture | [OSS_COMPLIANCE.md](OSS_COMPLIANCE.md) |
| CI, machine PR, canary, and pin update operation | [CI_OPERATIONS.md](CI_OPERATIONS.md) |
| Support and issue-report guidance | [SUPPORT.md](SUPPORT.md) |
| Active-task boundary and task routing | [TASKS.md](TASKS.md) |
| Public verification evidence and privacy | [PUBLIC_EVIDENCE.md](PUBLIC_EVIDENCE.md) |
| Completed maintenance history | [history/INDEX.md](history/INDEX.md) |
| Release records, rejected candidates, and evidence | [releases/INDEX.md](releases/INDEX.md) |
| Sanitized native GUI residual results | [gui-test-results/2026-08-20-native-residuals.md](gui-test-results/2026-08-20-native-residuals.md) |
| Windows query characters missing during rapid PostMessage input | [Diagnosis and when to investigate again](gui-test-results/2026-12-28-windows-posted-input.md) |

## Ownership Rules

[Release validation](testplan/release-validation.md) governs selection and reuse. [Indexing contention](testplan/indexing-contention.md) owns the measurement procedure. Consult [calibration](history/indexing-v10-accepted-2026-10-27/measurement-diagnosis.md), [previous calibration](history/indexing-speed-gate-2026-10-05.md), [hosted observations](history/indexing-perf-hosted-2026-10-05.md), [CI rollouts](history/ci-rollouts.md) and [Windows evidence](gui-test-results/2026-09-06-windows-validation.md) for historical results only.

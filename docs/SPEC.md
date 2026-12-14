# SPEC

This file is the entry point for FlistWalker specifications. Detailed SP content is split by topic under `docs/spec/`. Each topic file keeps its MUST/SHOULD clauses, preconditions, postconditions, edge/error cases, and regression guards.

## Document Map
| Topic | SP IDs |
| --- | --- |
| [Indexing and Performance Specification](spec/indexing-performance.md) | SP-001, SP-002, SP-007, SP-021 |
| [Search, Actions, CLI, Errors, and Testability Specification](spec/search-actions-cli.md) | SP-003, SP-004, SP-005, SP-006, SP-008, SP-009, SP-019, SP-020, SP-023 |
| [GUI Behavior Specification](spec/gui-behavior.md) | SP-010, SP-011, SP-013, SP-022, SP-025, SP-026, SP-027 |
| [Operations, Release, and Runtime Configuration Specification](spec/operations-release-config.md) | SP-012, SP-014, SP-015, SP-016, SP-017, SP-018, SP-024 |

## Update Rule

Describe observable behavior in the owning topic. Use a stable section or an existing SP for related changes. Update this map when adding a new SP.

## Traceability (excerpt)

Use the [Contract map](requirements/traceability.md) for cross-document IDs. For routine changes follow the [maintenance rules](INDEX.md#what-to-update).

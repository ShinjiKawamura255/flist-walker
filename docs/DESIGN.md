# DESIGN

This file is the entry point for FlistWalker design. Detailed DES content is split by topic under `docs/design/`.

## Document Map
| Topic | Content |
| --- | --- |
| [Architecture Overview](design/architecture-overview.md) | DES-001 through DES-005, DES-009, DES-010, and DES-012 through DES-019 responsibilities and implementation locations |
| [Flows, Data Model, and API Contract](design/flows-data-api.md) | Main flows, data model, Rust API contract, DES-020 through DES-022 and DES-024 through DES-029 |
| [Non-functional Runtime Design](design/nonfunctional-runtime.md) | DES-006, DES-007, DES-008, DES-011, DES-023, and runtime policies |
| [Operations, Trade-offs, and Traceability](design/operations-traceability.md) | Error handling, migration/rollback, trade-offs, rollback boundaries |

## Architecture Summary

Use [Architecture](ARCHITECTURE.md) to find the current owner. Record a design decision when changing state ownership, constraints, recovery or a trade-off that the implementation alone cannot explain. [Detailed design](DETAILED_DESIGN.md) covers selected interactions across modules.

## Traceability (excerpt)

Use the [Contract map](requirements/traceability.md) for cross-document IDs. For routine changes follow the [maintenance rules](INDEX.md#what-to-update).

<a id="top"></a>

# Detailed Design Overview and Scope

## 1. Overview

GUI, CLI and TUI share the FileList and walker sources, query semantics and action checks. The GUI delegates expensive work to bounded workers so input remains responsive. The design sections explain ownership, failure handling and trade-offs across these boundaries.

## 2. Index

### Core Implementation Map

Use [top-level modules](../ARCHITECTURE.md#top-level-modules) to find an owner and [module design](module-design.md) for its constraints. [Threading](../ARCHITECTURE.md#threading-model) and [control flow](control-flow.md) describe how requests cross owners.

### Terms

| Term | Meaning |
| --- | --- |
| Candidate | A filesystem path exposed as a searchable `Entry`. |
| FileList source | A candidate source loaded from `FileList.txt` / `filelist.txt`. |
| Walker source | A candidate source collected by recursive filesystem traversal. |
| Active tab | The tab currently projected into `AppRuntimeState`. |
| Background tab | A tab held as `AppTabState`, with responses routed without mutating the active tab state. |
| request_id | Monotonic request identifier used to reject stale worker responses. |
| epoch | Kind resolver generation identifier used to prevent old metadata updates from corrupting current cache state. |

[[↑ Back to Top]](#top)

## 3. Audience and Reading Guide

Choose the [relevant section](../DETAILED_DESIGN.md#document-map) for the change. When moving state between owners, check [data lifetimes](data-design.md) and [trade-offs](testing-traceability.md#trade-offs). Use the [validation matrix](../testplan/validation-matrix.md) to select checks.

## 4. Scope

[Product scope](../requirements/product-scope.md#scope) defines supported features and exclusions. [Design contracts](../DESIGN.md) own the normative decisions.

[[↑ Back to Top]](#top)

<a id="top"></a>

# Testing, Trade-offs, and Traceability

## 11. Test Strategy

Select checks through [TESTPLAN](../TESTPLAN.md) and the [current matrix](../testplan/validation-matrix.md). Use [app tests](../../rust/src/app/tests) for worker routing and UI state transitions, [integration tests](../../rust/tests) for public commands, and [GUI evidence](../GUI-TESTPLAN.md) for native behavior. Keep updater exercises in the [private sandbox](../testplan/validation/vm-005.md).

[[↑ Back to Top]](#top)

## 12. Trade-offs and Extension Points

### Trade-offs

- FileList indexing favors throughput over early perfect kind classification. This keeps startup responsive but requires deferred kind resolution and unknown-kind UI handling.
- FileList line-only parsing favors Windows/WSL practical compatibility for `\` separated lists over strict POSIX literal-backslash disambiguation during the initial stream. Later kind resolution can refine metadata without slowing the fast path.
- Root containment is action-time rather than index-time. This preserves FileList compatibility and speed while placing security enforcement at the execution boundary.
- GUI state is split into many owner modules. This increases file count but reduces accidental cross-feature mutation in a large egui app.
- Background tabs compact display-oriented caches to reduce memory pressure, trading some activation work for better long-session behavior.
- Search uses a hybrid fuzzy/literal/regex model. This preserves fzf-like behavior for plain tokens while still allowing regex syntax when requested.
- Self-update is platform-specific and conservative. Windows/Linux can auto-apply after verification; macOS is manual-only to avoid unsupported replacement/notarization assumptions.
- CI coverage/audit gates add runtime cost to CI, but they protect release-target OS behavior, dependency hygiene, and architectural test coverage from silent drift.

### Extension Points

- New search operators should start in [query.rs](../../rust/src/query.rs), then update search ranking and UI highlight together.
- New candidate metadata should be added as a deferred worker/cache path unless it is proven safe for the index fast path.
- New GUI features should define state ownership first: runtime active state, tab snapshot state, feature bundle state, or cache state.
- New worker flows should add request/response types in [app/worker/protocol.rs](../../rust/src/app/worker/protocol.rs), channel wiring in [app/worker/bus.rs](../../rust/src/app/worker/bus.rs), and ownership tests under [app/tests](../../rust/src/app/tests).
- New public environment variables require README/support/release documentation review; dev/test overrides should stay out of public docs.

[[↑ Back to Top]](#top)

## 13. Open Questions

No unresolved in-scope open questions remain for this detailed design document.

Out-of-scope follow-up candidates:

- Whether to add generated diagrams to release documentation.
- Whether macOS notarization should become a release publish gate after signing infrastructure is ready.

[[↑ Back to Top]](#top)

## 14. Traceability Summary

Use the [contract map](../requirements/traceability.md) for IDs and [test cases](../testplan/test-cases.md) for expected behavior. These section numbers locate the design rationale.

| Area | Detailed design sections |
| --- | --- |
| FileList priority and creation | 6.3, 6.4, 6.11, 7.4, 8.2, 8.3, 9 |
| Walker indexing | 6.3, 6.4, 8.2 |
| Search and highlight | 6.5, 8.1 |
| Action execution | 6.12, 8.4, 10 |
| CLI contract | 6.1, 8.1 |
| GUI operation and responsiveness | 6.6 through 6.10, 7.4, 8.1, 9 |
| GUI regression plan and Window/IME stability | 6.8, 6.9, 10, 11 |
| CI / Release security hygiene | 10, 11 |
| PowerShell Windows GNU build | 10, 11 |
| Self-update | 6.13, 8.5, 10 |
| Diagnostics and supportability | 6.9, 10, 11 |
| Non-functional performance/reliability/testability | 9, 10, 11, 12 |

[[↑ Back to Top]](#top)

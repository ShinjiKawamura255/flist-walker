# Windows query characters missing during rapid PostMessage input

2026-12-28 · [FlistWalker v0.41.0](https://github.com/ShinjiKawamura255/flist-walker/tree/fc14b571f56ac8591e6b805a75f82b37cba767a1) · Rust 1.97.1 · Windows GNU x86_64 · winit 0.30.13 · egui-winit and egui 0.35.0

**The order of posted key messages explains the missing letters in the automated test.**
When a key release was already queued ahead of the character, winit finished the press
without text. The diagnostic window received every character from Windows. Some reached
winit too late to be associated with their press.

## When to investigate again

- **Same posted input, same input stack and symptom.** Cite this diagnosis for rapid
  `PostMessage` key-down/up pairs losing letters while paced controls pass. Record any
  required test result as observed. Repeating the timing sweep alone adds no evidence
  about physical typing.
- **Physical keyboard, IME or a different input method.** These paths remain **NOT RUN**
  in this investigation. For a new report, compare direct typing and IME commit separately
  with a focused query field, first idle and then during a scan. Use synthetic search terms
  and compare expected, displayed and saved text.
- **Different evidence.** Reopen the affected step if paced controls fail, the Windows
  input adapter or relevant dependency changes, or complete text events reach the widget
  but the query is wrong. Compare message order, winit press text, egui text events and
  the resulting query in the same trial. A physical key alone cannot recover the intended
  text reliably across layouts, modifiers and IME composition.

This follow-up preserves the [v0.40.0](../releases/v0.40.0.md) and
[v0.41.0](../releases/v0.41.0.md#desktop-results-and-deviation) rapid-input **FAIL**
observations. The v0.41.0 exception applies only to that release and input method.

## Product GUI comparison

The same locally built v0.41.0 executable used for Windows release validation
(`ee484c468dc811163a6b05918bec70571ad96e0cbd880d5dc14ef5b4c0aead04`) ran with
isolated settings and synthetic data on the C drive. Each condition targeted only the
test window and posted unmodified key presses and releases for `needle` and `zeta`
three times each. The two delay columns give requested waits. Zero means no deliberate wait.

| Press to release | Release to next press | Median press interval | Exact queries | Characters retained |
| ---: | ---: | ---: | ---: | ---: |
| 5 ms | 5 ms | 11.02 ms | 0/6 | 19/30 |
| 0 ms | 110 ms | 110.54 ms | 0/6 | 15/30 |
| 110 ms | 0 ms | 110.40 ms | 6/6 | 30/30 |
| 55 ms | 110 ms | 165.78 ms | 6/6 | 30/30 |

At nearly identical 110 ms intervals, moving the wait from after release to before
release changed the result from zero to six exact queries. The passing waits establish
no minimum safe delay. These 24 trials are separate from the original release tests.

## Where text was lost

[PostMessage](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-postmessagew)
queues the key without waiting for the receiver to process it.
[TranslateMessage](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-translatemessage)
queues the character. A release already posted can precede that character.
[Microsoft describes why posted input differs from physical input](https://devblogs.microsoft.com/oldnewthing/20250319-00/?p=110979).

A separate hidden window linked the same Windows release build of winit. It recorded
the message order and resulting keyboard events for both words, three repetitions per
condition. Windows generated all 210 expected `WM_CHAR` messages across 42 trials.

| Controlled message delivery | Characters emitted by winit | Presses without text |
| --- | ---: | ---: |
| Process press and character before posting release | 30/30 | 0 |
| Queue each press and release together before translation | 0/30 | 30 |
| Post release just after translation, before dispatching the press | 30/30 | 0 |
| Process the preceding release with the next press | 30/30 | 0 |
| Queue all presses and releases before translation | 0/30 | 30 |
| Post every 5 ms, request 0.2 ms waits between queue drains | 30/30 | 0 |
| Post every 5 ms, request 16 ms waits between queue drains | 12/30 | 23 |

For all 127 presses followed immediately by `WM_CHAR`, winit supplied text. For all
83 followed by `WM_KEYUP`, it supplied none. Late characters could be dropped or
combined on a later press. For example, `KeyA` carried `ta` in one delayed trial.
The queue drain waits were diagnostic settings. Only the diagnostic window recorded
the message order directly. The product comparison supports the same explanation.

### Source and widget cross-check

- In winit 0.30.13, `src/platform_impl/windows/event_loop.rs:408–419` translates
  before dispatch. In `keyboard.rs:115–154, 168–176, 537–549, 587–629, 866–871`,
  the next keyboard message determines whether to wait for character data. An ordinary
  letter finalized early has `text=None` and an unidentified logical key.
- In egui-winit 0.35.0, `src/lib.rs:984–1046` can still emit a key event from the
  physical key. Neither text nor a printable logical key is available to emit
  `Event::Text` in this case.
- On macOS, 328 headless cases exercised the focused [query field](https://github.com/ShinjiKawamura255/flist-walker/blob/v0.41.0/rust/src/app/render_panels/top_panel.rs#L486-L586)
  with the v0.41.0 application sources. All 52 complete inputs survived frame grouping.
  The other 276 cases retained exactly the supplied text. Keeping all key presses and
  releases but withholding selected text events reproduced `ned`, `nedl`, `ze` and `ta`.
  This isolates the widget path from Windows message delivery.

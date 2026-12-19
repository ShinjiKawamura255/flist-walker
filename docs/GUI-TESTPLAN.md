# GUI TESTPLAN

## Scope
- Target version: current working build unless a release candidate is specified.
- Screens/flows: startup, indexing, search, preview, selection, actions, sorting, FileList dialogs, tabs, theme, responsiveness.
- Priority: release-critical manual smoke gate for VM-002 / VM-006 and TC-010 / TC-011 / TC-099.

## Ownership
- Owner: release operator or the engineer changing GUI/app orchestration.
- Frequency:
  - at change time for selected affected flows; reconcile evidence before publishing using [Release Validation Selection](testplan/release-validation.md)
  - after changes covered by VM-002 that affect render, dialog, focus, tab, search result, preview, or FileList GUI flows
  - after structural refactoring that touches GUI-adjacent app orchestration
- Evidence location: `rust/target/gui-smoke/evidence/` (transient and Git-ignored).
- Evidence rule: release-candidate and VM-002 GUI-adjacent checks must record a dated local report with environment and separate Deterministic, Native interaction, and Liveness statuses for every required `GSM-*` case. Use `docs/GUI-TESTREPORT.template.md`; a PASS on one axis never implies PASS on another. Do not commit GUI test screenshots or copy them into `docs/`; ordinary durable evidence is the sanitized PR summary or an exact Actions run URL. A screenshot may be committed only when the user explicitly requests an image artifact and its durable location and redaction scope are agreed before capture. Chat-only confirmation is acceptable only for exploratory development smoke and must not be used as release-candidate evidence.
- Evidence history is append-only. A later residual run adds a dated addendum or a new result record; it does not rewrite the status or reason observed by an earlier run.
- A release plan MUST select the execution profile and enumerate prerequisite-gated axes before the first native launch. Do not discover missing devices, handlers, clipboard state, signing material, or operator authority one axis at a time during the session.
- Fixture command: `scripts/gui-smoke-fixture.sh`.
- Deterministic scenario commands:
  - Linux/macOS/WSL: `scripts/gui-deterministic-scenarios.sh`
  - Windows: `powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\gui-deterministic-scenarios.ps1`
- Headful automation smoke:
  - Linux/macOS/WSLg liveness: `scripts/gui-headful-smoke.sh --duration 10`
  - macOS native interaction preparation: `python3 scripts/gui-macos-dev-app.py` (does not launch).
  - Windows: `powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\gui-headful-smoke.ps1 -DurationSeconds 10`
  - Windows scripted query probe: `powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\gui-headful-smoke.ps1 -DurationSeconds 10 -ScriptedQueryProbe`

## Environment Matrix
| Environment | Required When | Notes |
| --- | --- | --- |
| Linux desktop or WSLg | routine development smoke | Validates default developer path and fixture script. |
| Windows 11 | affected shared GUI behavior or Windows-specific changes | Run only selected input/IME/geometry/action/update axes; unrelated residuals are not mandatory. |
| macOS | affected shared GUI behavior or macOS-specific changes | Run only selected command-key/rendering/bundle/launch axes. |

## Layout Regression Checks And Before/After Comparison

The engineer changing the UI owns this check at change time. Use the existing
`surface-dialog-theme` group and normal `cargo test`; no separate screenshot CI
or full native matrix is required for a local layout change.

1. Run the affected geometry tests from `rust/`:
   `cargo test --locked --lib render_tests::text_geometry` and
   `cargo test --locked --lib regression_narrow_results_header_and_rows`.
   The first includes the top toolbar's reading order, same-row baselines,
   glyph/clip containment and filter → query → action separation at 640/1200pt,
   light/dark and 100/125/200% scale. Existing tests cover Results alignment,
   Root and selectable-row font metrics. Run owner tests for other touched
   regions (for example `tab_drag` or `settings_dialog`). These are paint-output
   checks, not proof of native rasterization, IME or OS DPI behavior.
2. For a rendered appearance change, compare the base and candidate's **changed
   region plus its neighbors**, starting with 1200×800 and 640×400 client points,
   the same fixture/query/selection/Preview state, OS, scale and theme. Keep the
   full client view as context. Check placement, wrapping, row/control heights,
   baselines, overlap and clipped text, including adjacent unchanged regions.
   A test/docs-only change with no rendered difference records this axis
   `NOT RUN — no production rendering change`; it does not need a native launch.
3. Obtain the base in an owned checkout using the PR lifecycle preflight; never
   switch or reset another task's worktree. Record both source SHAs/dirty diff,
   executable hashes and conditions in the existing local report. In each owned
   checkout run `cargo build --locked --bin flistwalker` from `rust/`, then from
   its root run `scripts/gui-headful-smoke.sh --no-build --duration 120 --base-dir
   <absolute-comparison-dir>`. Use a single comparison directory below the
   candidate's ignored `rust/target/gui-smoke/` for identical fixture paths; run
   the two versions sequentially. On Windows use the existing
   `gui-headful-smoke.ps1 -NoBuild -DurationSeconds 120 -BaseDir <path>`.
   The PowerShell wrapper stages the executable reported by Cargo's build JSON.
   With `-NoBuild` it uses Cargo metadata. Keep the build's `CARGO_TARGET_DIR`
   and set `CARGO_BUILD_TARGET` to the same target triple if the build used
   `--target` or `build.target`. Staging and reports stay under `-BaseDir`.
   The wrappers stage an owned executable, isolate settings, disable self-update
   and stop their process. Resize and capture the selected cases during that
   window using the available native capture tool. Record the actual client
   size/scale; an unavailable condition remains NOT RUN.
4. Name local captures `before-<case>` / `after-<case>`, view them side by side,
   and describe every observed difference as intended or a defect. Keep captures
   and the existing report in the ignored evidence directory; retain a sanitized
   comparison result in the PR. Do not commit screenshots or create a second
   report for the same run. Follow the existing native safety gates and record
   owned process/file cleanup; keep evidence needed for review.

For a local widget change select only the affected conditions. Shared layout,
font or egui/eframe changes widen the selection to Root/filter/query/actions,
tabs, Results/Preview and dialog footers, both themes and supported scales
(100/125/150/200%); use the affected native OS/font/backend axes. This trigger
widens the scope, not a requirement to repeat unrelated action/update tests.

A geometry failure is a defect until an intentional UI contract change or an
incorrect oracle is established. Never update expected order, tolerances or
reference captures merely to turn a failure green. Explain any intentional
expectation change and its specification/design basis in the PR; reviewers
inspect it alongside the implementation and before/after evidence.

## Execution Profiles And Session Preflight

| Profile | Required evidence | Use |
| --- | --- | --- |
| Change-focused candidate | Selected changed/regression-sensitive GSM subflows, affected deterministic checks and native axes; eligible earlier evidence plus current identity | Default release/PR scope; no automatic full matrix or all-group rerun |
| Platform certification | Full applicable matrix for a broad affected platform/backend/architecture scope | Concrete broad-impact reason or explicit user request |
| Residual addendum | Selected unresolved axes, retaining earlier results and valid unaffected evidence | Close a specific gap; may reconcile a changed binary through the reuse rules |

- Before launch, freeze the exact source SHA, executable path/hash, fixture/profile paths, selected profile, affected `GSM-*` rows, and required cleanup.
- Build one prerequisite table for the selected axes (native OS, relevant display/DPI, IME, UNC, handler, clipboard, loopback/signing, scale or restart conditions). Mark required conditions available/unavailable; omit unselected conditions.
- Batch all unavailable release-required axes into one proposed release deviation. Approval is release/version specific and preserves each axis as `NOT RUN`; it does not make the evidence PASS.
- A new binary/source requires [impact reconciliation](testplan/release-validation.md#evidence-reuse), not blanket invalidation of native evidence. Retain original tested identity; artifact-specific and affected checks need new evidence. Select required axes before enumerating prerequisites; unselected residuals do not require deviation approval.

## Test Data
1. Run `scripts/gui-smoke-fixture.sh`. It copies the checked-in UTF-8 fixture, validates its hash manifest and expected FileList entries, and preserves an existing local report.
2. Use the printed fixture root as the GUI root.
3. For macOS native interaction use the fixed development app described below. Use a headful smoke script for scripted liveness launch. It stages a disposable executable plus ignore/sample files under `rust/target/gui-smoke/runs/`, isolates settings, rejects adjacent updater artifacts, and launches only that staged copy.
4. Store local notes, screenshots, and logs only under `rust/target/gui-smoke/evidence/`; do not stage or commit them. Do not store user configuration content or unmasked UNC names.
5. For GSM-012, create `column-colors.csv` and `column-colors.tsv` in the disposable fixture copy. Save both as UTF-8 with these four logical records, using commas for CSV and tabs for TSV: `first,,third,c3,c4,c5,c6,c7,ninth,tenth`, `next,,last`, `1,"two\nlines",after` (the `\n` inside the quoted field is an actual newline), and `2,"a,b and ""quote""",tail` (the comma inside the quoted field becomes a tab in TSV). Turn off `Use FileList` while selecting these added files so Walker can discover them, then restore the prior source setting. Do not add these files to the checked-in fixture or its hash manifest.

## Fixed macOS Development App

Use the existing non-protected checkout for repeated native development checks. Run `python3 scripts/gui-macos-dev-app.py` to build and prepare `rust/target/gui-smoke/FlistWalker Development.app`; `--no-build` reuses the existing debug executable. The app name and dedicated Bundle ID `local.flistwalker.development` stay fixed across tasks. They are separate from the distributed app identity. Do not create task/date-specific bundles or place apps, fixtures, profiles, or logs under Documents/Desktop/Downloads.

Preparation never launches the app. It prints an argument-safe launch command and saves binary/source identity under `rust/target/gui-smoke/evidence/`. Before an explicitly authorized native session, stop the previously owned development process, review the printed fixture and profile paths, then run that command with output redirected to a quoted path under the same evidence directory. Use the printed command rather than Finder/open, which would omit the isolated HOME and fixture arguments. The dedicated `profile/` retains only development settings so an authorized restart can test persistence; never import the normal user profile. Keep root/browse/Open/Reveal confined to owned fixtures and their separate authorization gates.

A stable name, path, and Bundle ID reduce avoidable identity changes but do not guarantee permission retention after a binary/signature update. Preparation copies the built signature without re-signing and never changes TCC. On a new Computer Use or macOS permission request, stop native input and report the exact requested action/target; continue deterministic checks. Do not reuse the production identity, change TCC, or grant access to protected personal folders to complete a smoke check. Shared-desktop contention also keeps native input NOT RUN.

## Pass / Fail Policy
- Each `GSM-*` row has three independent axes: Deterministic, Native interaction, and Liveness. Each axis records `PASS`, `FAIL`, `SKIPPED`, or `NOT RUN`, plus reason, evidence, and reproduction procedure.
- PASS: selected required subflows/axes are satisfied by fresh PASS, eligible earlier PASS (`REUSE`), or an OS-inapplicable SKIPPED. This means the selected scope passed, not full matrix certification. Overall cannot be PASS when a selected required native axis remains NOT RUN.
- FAIL: any product behavior mismatch, UI freeze, stale dialog, wrong action target, broken selection, or missing evidence for a required case.
- SKIPPED: allowed only for environment-specific cases that cannot apply to the current OS, and the reason must be recorded.
- NOT RUN: the axis was not executed. The report must state the exact unmet prerequisite or scope reason and what automated coverage, if any, partially covers it. It never means PASS.
- Release outcome is separate from axis status: `PASS` has no required `FAIL` or `NOT RUN`; `ACCEPTED WITH DEVIATION` keeps every formal status and records exact version, approver decision, workaround or substitute evidence, and follow-up; `BLOCKED` forbids publication. A release-required `FAIL` or `NOT RUN` is `BLOCKED` until an explicit version-scoped deviation is approved.
- Collect the complete candidate or tagged-run log before requesting a warning decision. Present one inventory per exact run, with counts, source, impact, downstream validation and follow-up; never request approval once per duplicate log line. Candidate dispositions do not carry to the tagged run.
- Flake policy: manual GUI smoke may be retried once for clear environment/display instability. Repeated tool/environment errors remain NOT RUN and tool debt, not product FAIL. Repeated observed product mismatches remain FAIL; record the actual layer and do not repeat unlock requests when the user reports an unlocked device.

## Test Cases
| ID | Flow | Steps | Expected |
| --- | --- | --- | --- |
| GSM-001 | Startup and indexing | Launch with the fixture root, wait for indexing to settle, then clear a non-empty query and repeat an empty→non-empty result transition. | Result list appears, status is understandable, empty Results has no cursor, every non-empty Results state visibly selects a valid row by the next frame, and query input accepts typing immediately. |
| GSM-002 | Search and highlight | Search `alpha`, `'alpha`, `!old`, `^README`, `end$`, and `alpha|beta`. | Non-matches hide, operators behave consistently with CLI/unit contract, and highlights are visible on matched text. |
| GSM-003 | Preview and selection | Move current row with arrows, page keys, mouse selection, query reset, preset apply, history accept/cancel, tab switch/restore, and preview visibility toggle if available. With enough results to scroll, hold Down past the bottom edge, reverse with Up through the viewport and past its top edge, then reverse again. Repeat with query focus on/off, enabled Ctrl+N/P, a partially scrolled row, and a resized window; also jump with Home/End when query is unfocused and try moving beyond the first/last row. | For the first result click after native activation and again after explicit focus, compare holding the primary modifier through the click with releasing it immediately afterward; record each separately. With the modifier-click setting ON, Ctrl+click (macOS Command+click) toggles the existing PIN once and keeps the clicked row, including double-click and an index update between press/release; OFF restores ordinary click. Tab/Emacs and Shift+Enter/Shift+double-click keep their prior behavior; no Shift range selection is added. During indexing, same-target Preview and loaded pages stay visible; actual changes, deletion, target/query/tab changes and old responses do not retain stale content. Preview follows current row without blocking list movement; cursor remains visible for non-empty Results. The offset stays fixed while the destination row fits and moves only enough to reveal the full row at either edge; reversing direction does not pin the row to an edge. First/last row movement clamps without jumping. Programmatic query replacement leaves the text caret at the new query end; binary/unreadable placeholder is not shown for text fixture files. |
| GSM-004 | Open/copy action routing | Use TC-050/051 recording/authorization seams by default. Treat external open/reveal and Copy Path as separate native axes. Exercise external open/reveal only against fixture targets in a disposable owned handler/session that cannot update a real default application's MRU or reuse an existing window. Exercise Copy Path only through the clipboard safety gate below. | Deterministic evidence records resolved/display paths and backend call count without an OS action. Native PASS requires the axis-specific safety gate, intact spaces, exact target attribution, and a responsive GUI; one native axis never promotes the other. |
| GSM-005 | Sort modes | Switch `Score`, `Name`, `Modified`, and `Created`; type a query while date sorting is active. | Sorting changes order without losing input responsiveness; returning to `Score` produces a coherent ranked list. |
| GSM-006 | FileList and dialogs | See [scheduled updates](#scheduled-filelist-updates) and [creation](#creating-and-using-a-list) when affected. Confirm the fixture is loaded from `FileList.txt`; run Create File List and exercise confirm/cancel paths. | FileList source is visible, dialogs describe the action, cancel leaves state clean, and completion notice is understandable. |
| GSM-007 | Tabs | In Light and Dark, right-click a background tab. Check the full-width Protect tab button with a closed lock. Select a color and reopen the menu. Confirm nine equal cells in three rows and three columns, a single check and thick outline, and no active-tab change. Protect the tab. Verify the open lock beside Unprotect tab. Choose No color at bottom right and confirm only the color clears, then reapply a color. Check the lock replaces × and prevents middle-click closure. Activate the protected tab and verify Ctrl+W (Cmd+W on macOS) cannot close it. Reorder by dragging the title both quickly and slowly. Check the selected tab stays active and that moving the pointer after release does not change the drop position. Restart with tab restoration enabled, verify both color and protection follow that tab, then unprotect and close it. Set `Depth: ≤ 2`, create/reorder/close/restore tabs, and vary root/query/depth. With `restore_tabs_enabled`, prepare active/background saved intents covering Query empty/non-empty and FileList/Walker, exit cleanly, and restart the isolated profile. Separately, in one process activate Ready, Dormant, Evicted, Loading, Refreshing/Failed-with-last-good, closed-tab restore, and Recent Inactive cases. With a 500,000-entry A, switch A→small B→A within 30 seconds after editing A's query and confirm A is immediate; then repeat A→B→C with B visible for less than 2 seconds and no operation. Repeat rapid A→B→C→A while both workers are occupied and under forced reclaimer pressure. | Cross-process restore covers only persisted `SavedTabState`: root, query/history, source/filter, regex/case, depth, follow-links, accent, close protection, active tab, and tab order. It does not promise sort mode/scope, PIN, selection, results, preview, lifecycle, or heavy snapshots. In-process closed-tab/Recent-Inactive checks own those richer intent and snapshot contracts. Restored background tabs are Dormant until activation; Ready and protected Recent Inactive appear immediately without reindex; incidental B does not replace A as Recent Inactive; Dormant/Evicted shows `Indexing...` by the next frame; Warm activation promotes one generation; C cancels only one deterministic Warm; Refreshing/Failed keeps last-good Results. Closed lightweight intent restores at the original position with a new tab ID. Reclaim pressure and hard-limit eviction are visible without blocking input or creating a hidden heavy-owner backlog. |
| GSM-008 | Help, keyboard configuration, preset picker/editor, Named Root manager, dialog, and error handling | Open shortcut help from both `Help` and `F1`; verify the OS primary modifier, current Emacs setting, and preset/Named Root guidance, then close it with `F1`, `Esc`, enabled `Ctrl+G`, and `Close` while checking that background search/action state is unchanged. On Windows/Linux, first keep `ctrl_w_deletes_word_in_query=false` and confirm `Ctrl+W` closes a tab; then enable it together with Emacs keybindings and confirm focused normal/history search deletes exactly one previous word without closing the tab, unfocused input still closes the tab, and IME composition does neither. On macOS, confirm opted-in `Ctrl+W` edits focused search text while `Cmd+W` remains tab close, and confirm `Ctrl+B/F` moves the focused single-line cursor exactly one character. Open the GUI picker with `Ctrl+Shift+P` or `Cmd+Shift+P`, use `Add` to verify the current root/query/type/source/regex/case/ignore/sort initialize a new draft, save it, fuzzy-filter by name and optional Search text (for example, name `写真` and search text `syashin`), verify name matches precede search-text-only matches and duplicate search text finds both presets, clear the field and reload to confirm its removal, move selection with both `Up` / `Down` and enabled `Ctrl+P` / `Ctrl+N`, apply with `Enter`, `Ctrl+J`, and `Ctrl+M`, and cancel with `Esc` and `Ctrl+G`. In the normal query, history filter, preset filter, every preset editor text field, Named Root name/path, and saved-root add/edit fields, verify `Ctrl+A/E/B/F/H/D/K/Y/U` use the same cursor/delete/kill/yank behavior, including Unicode text and single-delete `Ctrl+H`. Disable Emacs keybindings once and confirm those Ctrl chords do not trigger application-owned navigation, apply, cancel, or text editing. Open the selected preset with `F2` and `Edit`, edit every pure-search field, verify root remains directly editable and can also be replaced through `Browse...`, cancel the folder picker once to confirm the typed value remains, then rename and save with the primary modifier plus Enter and `Save`. Delete the selected preset with the `Delete` button, cancel once with Esc, then confirm and verify the current tab is unchanged. From both the picker heading's `Manage named roots...` and the editor's `Manage...`, add an absolute root, verify path can be entered directly, selected through `Browse...`, or copied from `Use current root`, cancel the folder picker once without losing the typed value, rename/repath it, verify linked preset selection follows the rename, exercise `Ctrl+P` / `Ctrl+N` selection and `Ctrl+G` cancel, then exercise delete confirmation and verify the preset falls back to its snapshot. Verify nested Esc behavior, folder-picker failure, collision/relative-path/write errors retain the draft or confirmation, catalog mutations do not apply to the current tab, and the main panel has no preset control. Also open a fixture-local confirmation/cancel path. Use only injected/forced update-check and update-install failures; verify the install-failure modal blocks background tab/query/selection/action shortcuts and closes with its intended controls. Do not perform a network update check or launch the release hyperlink. | Help, keyboard configuration, picker/editor, and manager content match the current platform/configuration; shared Emacs navigation/accept/cancel and text editing follow the active surface and disabled settings, contextual `Ctrl+W` owns at most one action, and modal focus and close paths do not leak input to the background. Loading/error/empty/no-match/saving/deleting states are understandable, pure-search apply uses the selected preset, atomic preset add/replace/delete preserve current-tab state, catalog mutation preserves unknown fields and reference/fallback contracts, and confirmation/error dialog focus, default action, cancel action, and returned notice are clear without stale state. |
| GSM-009 | Theme visual pass | Select System, Dark and Light in Settings and save each without restarting. Change the OS theme while System is active, then confirm Dark/Light remain fixed across OS changes. Check light and dark theme, especially selected row fill, tab accent, highlight color, and disabled controls. | Contrast and selected/focused states remain readable; no obvious layout clipping in the main panels. |
| GSM-010 | Responsiveness | While indexing, mailbox data is Full, or reclamation is pending, type/backspace, move selection, scroll, and cancel dialogs. Repeat large FileList/Walker A→B→A within the Recent Inactive grace and A→B→C→A outside it, with empty/non-empty queries, stale terminal, refresh failure, close/restore, and record first-frame status, whether reindex began, visible pause, mailbox/reclaimer status, and total index time separately. | UI remains interactive; protected A returns without reindex, active mailbox progresses ahead of Warm without losing ordered data/control or terminal settlement; last-good Results remain visible during refresh/failure; tab/status changes appear by the next frame; no synchronous large drop or multi-second unexplained gap occurs. Headful process liveness alone is not Native interaction PASS. |
| GSM-011 | Maximum depth and presets | From `Depth: All`, apply depth `2`, reopen the popup, select `Unlimited`, and Apply. Confirm Cancel preserves the prior value and that the `Unlimited` checkbox and label are vertically centered. Then save/edit/apply presets with unlimited and limited depth, including applying an unlimited preset after a limited one. Switch tabs before and after applying each preset. | Walker and FileList show only candidates through the selected depth; `Unlimited` remains selected until Apply and restores `Depth: All`; the button always displays the active tab value; preset summaries/editor show depth; popup and editor checkbox rows are vertically centered; applying affects only the active tab and remains until explicitly changed; legacy presets without depth behave as `All`. |
| GSM-012 | Paged text preview and syntax colors | See [reading across tabs](#reading-across-tab-switches) when affected. Select a 601-line UTF-8 file, load two additional pages, switch tabs during a pending read, and reload. Select/copy Japanese and a long clipped line; compare copied text with the visible original. Check C, C++, HTML, the disposable CSV/TSV column-color fixtures, unsupported text, binary, empty, a body-read-denied file, a deleted selected file, a dangling link, and a changed file. Check available size/created/updated information, unavailable fields, link target labels, and Reload after an initial failure. In both themes, compare the same column across records, the column after an empty cell, the ninth column with the first, neutral delimiters, and the column after a quoted multiline field; also check quoted delimiters and doubled-quote escapes. Toggle `Color: on/off` once through the pointer path and once through the documented application-owned keyboard path. `Tab` / `Shift+Tab` remain global PIN commands and are not a focus-navigation substitute. | Initial 100 lines and then up to 500 per click appear once each; old text remains during loading/error; line numbers and decoration are absent from copied text; long-line clipping is explicit; a change detected during Load more requires explicit Reload. CSV/TSV keep column colors across records and quoted newlines, count empty cells, cycle after eight columns, and render delimiters neutrally without changing text. Quoted delimiters and escaped quotes stay in their field. Other syntax colors affect only supported files and do not execute HTML. Pointer and keyboard Color activation each change the same session state without changing text. If no documented reachable keyboard path exists, record keyboard activation as FAIL. Native focus, selection, scroll retention, and perceived responsiveness are recorded separately. |
| GSM-013 | Settings dialog and JSON route | In an isolated staged profile, open Settings; change each of the ten fields, cancel once, then save to verify immediate theme/key/history/monitor policy and the next Walker limit without restarting. Verify failed Save and Reload leave runtime values unchanged. Check checkbox/radio ink alignment, disabled children, wrapped labels and keyboard focus. Separately restart to verify persisted startup values. Toggle Restore previous tabs off and verify its indented Restore search queries child is disabled without losing its value. With two tabs containing different queries, save query restoration off and restart; verify roots, filters and the active tab restore with empty search boxes. Re-enable query restoration, enter queries, restart, and verify both restore. Exercise invalid numeric input, an oversized JSON file that leaves the original intact and keeps Open settings JSON available, reload with a dirty draft, and Open JSON while a draft is present; return to Settings without losing the draft. | Validation errors keep the draft and original bytes; Save reports success after persistence with the saved-and-applied notice visible at the beginning of a truncated footer; restart reflects saved values; the JSON action opens the isolated config with the existing service and does not silently discard the draft. Record keyboard focus, disabled states, and visual readability separately. With the current process Emacs setting enabled, check the Walker limit field uses the shared single-line editing keys; a newly saved setting applies when the dialog is reopened without restart. |

## Product scenarios

Select the affected parts of the [use cases](testplan/validation-matrix.md#product-use-cases) under the existing execution profiles. Use a disposable copy and isolated settings throughout. Record deterministic results separately from each native OS and window state observed.

### Scheduled FileList updates

GSM-006 / UC-006. Use a dedicated writable root with no ancestor or nested FileList. Enable auto-update on this PC. Repeat with the root change check off. Keep one writer, the loaded tab selected and the machine awake. Record the saved or checked time, interval and due time. Document any clock acceleration and set a bounded observation window with room for the scan.

1. Before the deadline, switch to another app and add a uniquely named matching file from outside the GUI. Leave the app idle through the deadline. Test obscured and minimized states separately where selected.
2. **Before restoring focus**, use a read-only observer to verify the new row in the on-disk list. A scan that starts only on return fails this check. Then confirm the result is searchable without a manual refresh. On an unchanged cycle check that the verification record advances without replacing the list.
3. For affected controls, repeat with auto-update off or indexing stopped before the deadline. Confirm no new scheduled write. Switching tabs must not apply a stale response to the new tab. Save the change-check setting in both directions with the response arriving while hidden when this path changes.

[TC-238](testplan/test-cases.md) covers [idle and hidden frames](../rust/src/app/filelist/shared.rs) and [settings responses](../rust/src/app/tests/settings_dialog.rs). Simulated visibility does not establish native delivery. If timing or window state cannot be established, record that axis as NOT RUN.

### Reading across tab switches

GSM-012 / UC-007. Use 601 short numbered lines. Load through line 600 in tab A and scroll to a distinctive line beyond 100. Visit B, return to A, refresh the index, switch to B during the refresh and return after completion. Without Reload or another Load more, verify the same path, loaded pages and reading position after revalidation. In a separate pass, wait for all reads to settle, replace the file at the same path with a different size and first line, then run Refresh Index. Verify revalidation shows the new first line without explicit Reload. See [preview regressions](../rust/src/app/tests/paged_preview.rs), including `ready_tab_return_revalidation_keeps_loaded_document` and `foreground_refresh_then_background_real_filelist_preserves_loaded_pages`.

### Creating and using a list

GSM-006 / UC-001. Load a generated list with saved FILE, DIR and LINK rows. Toggle Files and Folders with a query active. Verify links match their saved target type and unknown targets appear only with both checked. Refresh the index with one kind selected. Change a link target and run Update Now. Confirm membership changes while the label stays LINK. Load text without usable types and confirm both controls are checked and locked.

GSM-006 / UC-008. In a fresh root, let a complete Walker scan settle, then add a matching file. Under the [reuse conditions](spec/indexing-performance.md), compare creation directly with a separate run that uses Refresh Index before creation. Only the refreshed snapshot includes the addition. In each run compare the saved path count with the notice after successful automatic search, then verify matching results come from the saved list. See [TC-052](../rust/src/app/tests/index_pipeline/filelist_creation.rs), including `create_filelist_reuses_complete_walker_without_index_request`.

Check the outline warning against the Source text in both themes at 100%, 125% and 200%. With four warnings, check the visible paths. With nine or more, check collapsed reason counts, scrolling and copying all paths. On a disposable list, cancel a full update and verify the original bytes. Confirm it from the menu and again from the overwrite dialog with the same fixture reset between runs. Use the arrow keys to reach the full update checkbox and Space to toggle it, then confirm separately. Verify unobserved rows disappear, disk files survive and the next scheduled update retains unverified rows.

Repeat with an unreadable child and a readable sibling. Rebuild after removing a row from each and adding a file in the sibling. Verify the warning details, retention of only the unreadable subtree, and recovery on the next scan. With auto-update off, use `Update Now` on an unchanged list with an old cache. Verify FILE, DIR and LINK on visible rows without Refresh Index (TC-165, TC-241).

## Automation Boundary
- `scripts/gui-deterministic-scenarios.tsv` is the canonical group inventory consumed by both wrappers. They use `cargo test --locked --lib`, reject zero/under-count discovery, explicitly skip the ignored `measure_cjk_font_load_headless` and `perf_tc_154_tab_transition_coordinator_p95_stays_below_hard_ceiling` measurements without `--ignored`, and require zero unexpected ignored executions.
- Automated unit/headless coverage remains in Rust tests for render snapshots, `run_ui_frame`, shortcuts, tabs, dialogs, update commands, action authorization, worker bounds, stale routing, IME events, window geometry, and index pipeline state.
- The headless GUI surface snapshot MUST cover the visible app contract that can be asserted without opening a native window: active root, query text, filter toggles, maximum-depth label/state, ignore-list toggle, result sort mode, result count/current row target, pinned selection count, tab count/active tab, preview visibility/width, top actions, status line, and FileList/update dialog labels/buttons.
- When adding GUI controls whose state is visible without native platform interaction, add or update a headless snapshot assertion before relying on manual `GSM-*` smoke coverage.
- When adding GUI controls that require native platform interaction, update the relevant `GSM-*` case and the report template before accepting manual-only coverage.
- Headful automation is a changed-startup/backend/packaging candidate or nightly smoke check. It launches a fresh BaseDir-owned staged copy against the standard fixture, treats early process exit as FAIL, records the staged path/settings isolation/pre- and post-launch allowlist and `.flistwalker-update*` absence in `GUI-HEADFUL-SMOKE.local.md`, and then stops the process after the configured duration.
- On Windows, `-ScriptedQueryProbe` additionally launches the staged GUI with the fixed Unicode query `alpha 日本`, finds a visible top-level window by the staged process ID (not its title), checks responsiveness with `WM_NULL`, and requires the isolated window trace to report only the expected query shape. It never sends global keystrokes or changes the foreground window.
- The scripted query probe covers native launch, query initialization, and a responsive PID-bound window. It does not replace `GSM-*` manual checks for physical input focus, visual highlight quality, platform open behavior, IME conversion/composition, or window movement.
- Pull-request CI does not require native GUI launch unless a deterministic platform harness is explicitly added later.
- CI continues to own `cargo test`, clippy, coverage, audit, and performance gates.

## Native Residual Safety Gates
- Axis statuses remain `PASS`, `FAIL`, `SKIPPED`, or `NOT RUN`. Environment or authorization prerequisites are recorded as `NOT RUN — <exact prerequisite>`; `blocked` is workflow state, not a GUI axis status.
- Japanese literal text and Japanese IME composition are separate evidence. The Windows scripted query probe proves Unicode query initialization and a trace-only character-count assertion; it does not read query contents. Composition PASS additionally requires composition events plus identifier-only record/restore/read-back of a staged-window-scoped input profile and IME mode; otherwise composition remains NOT RUN.
- Multi-display PASS requires before/cross-display/return window coordinates and a responsive interaction after crossing. Alternate-DPI PASS additionally requires at least two observed display scale factors; two displays at one scale leave alternate DPI NOT RUN.
- Copy Path must not read pre-existing clipboard content. First check format count and sequence number only. If nonempty, leave it untouched and record NOT RUN. If empty, compare only the test-generated known fixture value in memory, emit no content, stop without clearing on an unexpected sequence change, otherwise clear and read back zero formats.
- External open/reveal requires a disposable owned handler/session. Without one, do not invoke the real default application, change associations, close a reused window, or promote deterministic routing to native PASS.
- Real UNC requires an existing, authorized, reachable fixture share. Do not create a share, enumerate unrelated network paths, or disclose an unmasked server/share name merely to remove NOT RUN.
- Updater/network native evidence uses only an isolated staged target and literal `127.0.0.1` or `::1` listener/feed/asset/redirect URLs. Record production-env absence, canonical staged path, pre/post target hash, updater-artifact count, timeout, process/server cleanup, and rollback. If signing material is absent, a 404/no-redirect failure-path PASS may coexist with signed apply/restart NOT RUN.
- User-settings persistence is exercised only under isolated `LOCALAPPDATA`/`APPDATA`/`USERPROFILE`. Record the isolated path class, a harmless state change, staged restart read-back, and zero use of the real profile.

## Deterministic Scenario Map
| GSM | Canonical group(s) | Deterministic claim | Native residual |
| --- | --- | --- | --- |
| GSM-001 | `surface-dialog-theme`, `bounded-index`, `stale-routing` | Startup surface, status, render frame, and latest index response state. | Native focus/typing and visible indexing still need direct observation. |
| GSM-002 | `surface-dialog-theme`, `stale-routing` plus VM-004 | Query/result/highlight surface and stale search rejection. | Visual highlight quality and actual typing remain native. |
| GSM-003 | `surface-dialog-theme`, `stale-routing` | Selection/preview state and render behavior, including full-frame bidirectional cursor scrolling, partial offsets, resize, and list-end clamps (TC-212). | Mouse/key feel and preview latency remain native. |
| GSM-004 | `action-guard`, `stale-routing` | Root confinement, recording-executor calls, display/execution paths, stale completion rejection. | External open/reveal remains NOT RUN without a disposable owned handler/session; Copy Path remains NOT RUN unless its clipboard safety gate passes. Real UNC is separate. |
| GSM-005 | `surface-dialog-theme`, `stale-routing` | Sort controls/result state and stale response behavior. | Perceived responsiveness while typing remains native. |
| GSM-006 | `surface-dialog-theme`, `bounded-index`, `stale-routing` | FileList/dialog command and latest-response state. | Visible source label and fixture-local dialog interaction remain native. |
| GSM-007 | `tab-ownership`, `background-routing`, `stale-routing` | Large payload ownership, tab identity, background response isolation; add-button adjacency and initial preview/kind requests. | Visible drag/reorder, overflowing-tab horizontal scroll, add button immediately after the last tab, fixed settings, full-root tooltip, and keyboard interaction remain native. With populated results, add a tab and wait without input: kind labels and the selected preview must appear. |
| GSM-008 | `surface-dialog-theme`, `shortcut-help`, `preset-picker`, `stale-routing` | Help/picker/editor/Named Root manager snapshots and content, nested modal command/input isolation, pure-search-only apply, atomic add/replace/delete requests, rename reference-follow/delete fallback/collision/unknown-field handling, cancel/failure state, stale response rejection. | Native picker/editor/manager typing and focus, keyboard selection visibility in long history/preset/root lists, list/combo layout, delete warning, error readability, and default-button behavior remain native. |
| GSM-009 | `surface-dialog-theme` | Stable light/dark color and surface contracts. | Contrast, clipping, and display rendering remain native. |
| GSM-010 | `bounded-action`, `bounded-kind`, `bounded-index`, `terminal-settlement`, `tab-ownership`, `background-routing`, `stale-routing` | Queue bounds, settlement, stale-before-I/O, ownership, and latest-response invariants. | Perceived interactivity during actual native input remains native. |
| GSM-011 | `surface-dialog-theme`, `preset-picker`, `tab-ownership`, `bounded-index` | Visible depth state, limited-to-unlimited state transition, preset compatibility, tab-local ownership, and depth-aware worker requests. | Popup/editor checkbox alignment, Apply/Cancel interaction feel, and clipping at narrow native widths remain native. |
| GSM-012 | `paged-preview`, `background-routing`, `tab-ownership` | Page boundaries, stale ownership, pure-text color toggle, and visible-row rendering are deterministic. | Native selection/copy, focus, scroll, and responsiveness remain native. |
| GSM-013 | `settings-dialog`, `surface-dialog-theme` | Draft/save/reload, validation, JSON routing, and modal input ownership are deterministic. | Native focus, visual validation, isolated restart, and owned JSON editor opening remain native. |

The `ime-window-geometry` group is cross-cutting evidence for GSM-001/002/007/010. It proves composition-event ownership and geometry normalization deterministically; Japanese IME, DPI scaling, and multi-display movement remain separate native evidence.

## Risks
- Manual evidence can be skipped under time pressure.
  - Mitigation: release candidates require a generated local report or a report based on `docs/GUI-TESTREPORT.template.md` to be filled with environment, `GSM-*` status, and evidence paths before publish.
- Environment-specific behavior may be under-tested on non-release changes.
  - Mitigation: selected shared GUI changes require affected Windows/macOS evidence; platform-specific changes require that platform. Reuse eligible change-time evidence under Release Validation Selection.

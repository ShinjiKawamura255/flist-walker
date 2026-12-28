# FlistWalker

FlistWalker is a Rust GUI/CLI tool that provides an `fzf --walker`-style experience for fast fuzzy searching of files and folders, then opening or executing the selected result.

- Display name: `FlistWalker`
- GitHub repository: `flist-walker`
- Universal binary: `flistwalker` (`FlistWalker.exe` on Windows release assets), providing the GUI on Windows and GUI/batch CLI/TUI on Linux and macOS
- Fast CLI-only binary: `fw` (`fw.exe` on Windows), the supported Windows CLI/TUI/update entrypoint and the short CLI path on every platform

Language docs:

- Japanese: [README-ja.md](README-ja.md)
- Support: [docs/SUPPORT.md](docs/SUPPORT.md)
- Documentation index: [docs/INDEX.md](docs/INDEX.md)
- Project status for maintainers: [docs/CURRENT_STATUS.md](docs/CURRENT_STATUS.md)

## Features

- Multi-tab workspace
- FileList priority loading from the repository root only: `FileList.txt` / `filelist.txt`
- Literal and fuzzy searches match Japanese kana with either combined or separate voicing marks. Regex uses the original spelling.
- Fast file and folder indexing plus search
- FZF-compatible query operators: exact match (`'`), exclusion (`!`), prefix (`^`), suffix (`$`)
- Highlighted matches, hide-non-matches mode, and pinned multi-selection
- Preview panel with on-demand file skipping, paged selectable text and line numbers, plus session-only syntax colors for Rust, Python, JavaScript, TypeScript, JSON, TOML, YAML, Markdown, shell, PowerShell, C, C++, and HTML. Use `Load more` to read another page, `Reload preview` to start over, and `Color: on/off` to change the display without changing copied text.
- Saved roots and default root support
- Shared search history across tabs
- `File List...` → `Create File List` to generate a list from the current root
- Global and per-root ignore lists
- Runtime config and session file support under `%LocalAppData%\flistwalker\` on Windows, or under `~/.flistwalker/` on Linux/macOS

The GUI shows the age of the current snapshot in `Source`. Hover over it for the source path, UTC acquisition time and scope. By default, while the app and tab are active, FlistWalker checks the loaded list about every five seconds for changes and for a higher-priority list in the root. Choose `Refresh Index` in the notice to reload while keeping the query, filters, sort order and selection if the path still exists. These checks exclude child lists and changes elsewhere in the tree. Disable them in `Settings` → `Search` (`filelist_auto_check_enabled`).

Open `Index...` and choose `Refresh Index` to retry the current tab, `Stop Indexing` to stop its indexing, or `Stop All Indexing` to stop every tab. The last committed results remain available. An explicit refresh resumes only that tab; new tabs also stay paused after a global stop. An unavailable server can still fail to load. If the OS cannot terminate old work and the process budget is exhausted, the application reports the failure instead of spawning unlimited replacements.

The current list remains searchable during creation. Canceling the overwrite keeps it intact. The GUI saves readable entries even if a subfolder denies access. During a rebuild or update, it keeps previous rows under that folder and applies additions and deletions elsewhere. Open `File List...` → `View details` to inspect or copy the paths and reasons. After access returns, the next scan checks them again.

### Saving a FileList

In the GUI, choose `File List...` → `Create File List` and select a format.

- Choose `Include FileList.txt` to save both the text list and the cache.
- Choose `Cache only` to save just `FileList.cache` and the search bitmaps in `FileList.heatmap`. Keep `FileList.cache` as it holds the list itself. Search and updates still work without `FileList.heatmap`.

The text list takes priority. `Source: FileList.txt (cached)` means FlistWalker loaded the text list through a verified cache. `Source: FileList.txt` means it read the text directly. When the text is absent and the cache serves as the list itself, the GUI shows `Source: FileList.cache`.

**To remove the text list and keep only the cache**, choose `Cache only...` in the overwrite dialog. Check the path and select `Save cache and delete text`. FlistWalker deletes the text list only after saving the cache. Existing references in parent lists still work. You cannot switch if the scan has warnings or the root contains multiple text lists.

### Automatic FileList updates

Both formats store `AutoUpdate` and `UpdateInterval` in the list. All PCs using that list share these settings.

When an update is due, any PC with write access and the list open in the selected GUI tab can update it after verification. Only one PC scans at a time.

**This includes lists created with `AutoUpdate=true` in older versions.** FlistWalker ignores previous per-PC permissions and intervals. Update all PCs together because older versions still use their local settings.

Load the existing list with `Use FileList` and open `File List...`. Select `Check FileList settings` if needed. If you see `Review FileList before enabling updates`, select it and wait for the check to finish. Choose `Enable auto-update` in the same menu. This saves settings without rescanning the folder or replacing the listed paths. Turning it off here stops auto-update for everyone and keeps the interval.

In `Create File List`, select `Enable auto-update on creation` when choosing how to save the list. It starts off for new lists. With `Cache only`, scheduled updates and `Update Now` update `FileList.cache` and `FileList.heatmap` without creating `FileList.txt`.

Rebuilding preserves the auto-update settings. The checkbox starts checked if auto-update is on. When overwriting a text list, the label is `Enable auto-update`. Clear it and save to turn off auto-update for everyone using the saved list and keep the interval. Canceling leaves the list and its settings unchanged.

Switching from `Cache only` to `Include FileList.txt` saves the same entries and settings in both files. FlistWalker keeps the cache in sync with the text list when you save auto-update settings, overwrite the list, or run a scheduled update, `Update Now` or `Full update...`. This includes scans that find no changes. If FlistWalker cannot safely sync an existing cache, it stops the save.

If you edit the text by hand and later remove it, the cache may contain older entries or settings. A PC that detected the mismatch during a settings check warns you and pauses scheduled and manual updates when you open that cache by itself. PCs that never observed the mismatch cannot detect it later.

- To keep using the text list, restore it and choose `Refresh Index`.
- To use the cached copy, open `File List...` and choose `Use cached FileList and resume` if auto-update is on, or `Use cached FileList` if it is off. This keeps the shared setting and interval.

**Review your ignore rules before sharing a list.** Creating or rebuilding a list in the GUI saves the active global and root [Ignore List](#ignore-list) rules and case sensitivity in the list. People with access to the list can read names and paths in the global rules. Updates use the saved rules even after a restart or on another PC. To change which rules apply to updates, change your settings and rebuild the list.

Use `Update Now` for a single scan with auto-update off. If the list needs verification, the first click checks it. Once the check finishes, select `Update Now` again in the same menu to start the scan. Auto-update stays off. The scan applies the saved exclusions and keeps old rows under unreadable paths. Avoid using it on curated lists.

To remove unverified rows, choose `Full update...` beside `Update Now` and select `Confirm full update`. When rebuilding a text list with `Create File List`, the overwrite dialog also offers `Full update` if the scan has warnings. This changes the list for everyone who uses it. Full update itself leaves files on disk and the shared auto-update setting unchanged. If the large-deletion safeguard stops the update, review the target and rebuild it with `Create File List`. If the scan has warnings when rebuilding with `Cache only`, FlistWalker keeps the previous cache-only list.

Open the warning beside `Source` to see paths grouped by cause. With nine or more warnings, expand the causes you need. Scan warnings use English headings. `Copy details` includes every path and the original OS message and error number when available, even in collapsed groups. If the scan exceeds 100,000 warnings or a 32 MiB warning budget, the list stays unchanged.

The selected tab continues scheduled updates while you use another app or minimize the window. Switching tabs changes the target. Quitting the app stops updates. The separate `Check root FileList for changes` option in Settings controls notifications about external edits.

With auto-update on, open `File List...` to see `Last checked` and `Next update`. With it off, `Next update` shows `Off`. The menu shows `No record` if there is no recorded check, or `Unavailable` if the check record cannot be read. A more recent save appears as `Last saved`. The next update is due one interval after the later of the last save and check. Input, searches and updates on another PC can delay the scan.

If another PC checked the list before `Update Now` could scan, select `Check FileList settings` and try again. Use the same check after fixing a paused scan or to verify the saved settings after a failed change. `Change check delayed` means another check is taking longer than expected. The time shown is the last successful observation for this tab.

A failure that prevents safe updates pauses updates in that tab, even when you switch away and back. If the shared check record cannot be read, updates pause and you can still turn off auto-update if the list is writable. After restoring access or repairing the record, select `Check FileList settings` to check again.

Each automatic update checks all folders in parallel. Creating or updating a list with auto-update enabled supports up to 5 million entries including retained rows and 512 MiB including settings. If either limit is exceeded or the root becomes inaccessible, FlistWalker keeps the previous list. If files move into a folder that was already checked, use `Update Now` after the move finishes. A partial scan does not count as a complete check for other PCs. This PC waits for its next interval.

With auto-update on, set `Interval (hours)` to 1–8760 and select `Apply` to save the interval in the list for everyone. A new list defaults to **1 hour locally** or **24 hours on remote or unidentified storage**.

If another update holds the lock, the interval you entered stays in the editor while the list is unchanged. Press `Apply` again when the other update finishes.

FlistWalker also saves `BodySHA256` to verify the listed paths. For text lists, editing the body or adding just the two settings below without a matching hash pauses automatic updates. Review the list and choose `Accept edits and resume` only if future scans may replace it with a full inventory. Leave automatic updates off for a list whose entries you select by hand.

```text
#@FlistWalker AutoUpdate=true
#@FlistWalker UpdateInterval=24h
```

With change checks enabled, the active tab picks up saved settings automatically. Names and values ignore case and allow spaces around `=` (for example, `UpdateInterval = 6H`). A yellow triangle beside `Source` indicates an unknown setting, which is preserved and ignored. A red × indicates that updates are paused, for example due to an invalid value or duplicate setting. Hover for the reason or click for details and suggested fixes. After saving a correction, select `Recheck` to check immediately.

Changes made on another PC may take time to appear in an open tab. Select `Check FileList settings` to load the latest settings immediately without closing the menu. The status bar at the bottom shows progress and results.

During a scan the writer renews `.filelist-auto.lock` about once a minute. After **15 minutes** without renewal, another PC with write access can take over on the next update attempt. A commit in progress retains exclusive access until the server releases its lock. A complete check without changes records `.filelist-auto.checked`.

Parent and child lists can each use either format. When `Create File List` asks `Update Ancestor FileLists?`, choose `Continue` to add the child reference to manually managed parent lists. This also updates their existing caches. Choose `Current Root Only` to leave the parents unchanged.

Parent and child lists can update independently. Scheduled updates and `Update Now` write only the selected folder’s list. When a referenced child list is newer than the parent’s baseline, search uses the child’s entries for that folder. Updating the parent preserves that baseline. Recreating it with `Create File List` resets the baseline to the new save time.

If a preferred child list cannot be read, scheduled and manual partial updates warn you and keep the parent’s previous rows for that folder. Other folders still update. The next scan checks the child again.

Use the same version on all PCs that update a FileList. Older versions may include the new management files in the list. Existing legacy locks and check records are left in place.

The share must support cross-client file locks and atomic replacement. Keep client and server clocks synchronized. On Windows, updates hide `.filelist-auto.guard`, `.filelist-auto.lock` and `.filelist-auto.checked` where the folder allows it. Leave the empty `.filelist-auto.guard` file in place and grant all writers read and write access to it. Legacy empty lock directories have no expiry. If one remains, an administrator should verify that all writers have stopped before removing it. The shared cache lives alongside the FileList. Each PC keeps its own verification record. If the share cannot reliably identify changes, FlistWalker reads the full text each time.

## Quick Start

```bash
cd rust
source ~/.cargo/env
cargo run --bin flistwalker -- --root ..
```

1. Type in the search box to narrow candidates.
2. Press `Enter` to open or execute the selected item.
3. Press `Shift+Enter` to open the containing folder; identical folders are opened only once.
4. Press `Tab` / `Shift+Tab` to toggle pinned multi-selection.
5. Press `Ctrl+Shift+C` to copy the selected path (`Cmd+Shift+C` on macOS).
6. Press `Ctrl+R` to fuzzy-search query history, then `Enter` / `Ctrl+J` / `Ctrl+M` to load it into the search box.

If you confirm while editing the query, check the new results and press the key again. Holding an activation key does not repeat the action.

Shift+Enter / Shift+double-click selects the original files in Explorer or Finder. Linux uses FileManager1 when available and otherwise opens the parent folder. Selected folders still open their contents. Multiple files in one folder are revealed together.

Use `Apply` or `Cancel` to finish editing `Depth`. While search, filtering or sorting is pending or has failed, result rows cannot be opened. Check the highlighted row and try again once results settle. Enter and the toolbar still use explicit pins first. Double-click opens only the clicked row. Preview keeps your reading position per tab and follows the current row when shown again.

### Main Shortcuts

- `F1`: open or close the in-app help for keyboard shortcuts and query syntax (also available from `Help`)
- `Ctrl+Shift+P`: open the preset picker, also available from `Presets...`; fuzzy-filter names or optional search text, apply with `Enter`, add the current search, edit with `F2`, or delete the selected preset (`Cmd+Shift+P` on macOS)
- `Up` / `Down` or `Ctrl+P` / `Ctrl+N`: move the current selection in results, history, root selectors, preset picker, and Named Root manager
- `Ctrl+V` / `Alt+V`: page navigation
- `Enter` / `Ctrl+J` / `Ctrl+M`: accept the active selection; in results, open or execute
- `Shift+Enter`: open the containing folder
- `Tab` / `Shift+Tab` / `Ctrl+I`: toggle pin on the current row
- `Ctrl+Shift+C`: copy selected paths
  - This also copies paths when preview controls have focus. Use the regular Copy shortcut for selected text. If results change before the target is drawn, check the new selection and repeat the path shortcut.
- `Esc` / `Ctrl+G`: cancel the active picker/modal; in the main view, clear query and pinned items
- `Ctrl+A` / `Ctrl+E`, `Ctrl+B` / `Ctrl+F`, `Ctrl+H` / `Ctrl+D`, `Ctrl+K` / `Ctrl+U`, `Ctrl+Y`: edit the focused GUI/TUI text field with the shared Emacs reducer
- `Ctrl+L`: toggle search-box focus; return to search when preview controls are active
- `Ctrl+T`: new tab
- `Ctrl+W`: close the current tab; when both `emacs_keybindings_enabled` and `ctrl_w_deletes_word_in_query` are enabled, a focused GUI search/history field uses it to delete the previous word instead
- `Ctrl+Tab` / `Ctrl+Shift+Tab`: switch tabs
- Drag and drop a tab to reorder tabs

### Preview Keyboard Controls (GUI)

Press `Ctrl+Shift+L` (`Cmd+Shift+L` on macOS) to switch between search and preview controls. Use `Left` / `Right` to select `Color`, `Load more`, or `Reload preview`, and `Enter` / `Space` to activate the selected button. `Ctrl+J` / `Ctrl+M` also activate it when Emacs shortcuts are enabled. `PageUp` / `PageDown` scroll the preview body; `Esc` or `Ctrl+L` (`Cmd+L` on macOS) returns to search without clearing the query or pins. Switching focus preserves the current result and pins. `Tab` / `Shift+Tab` keeps its pin-toggle behavior, including the configured move to the next row.

The selected control has a visible outline, with the shortcut also shown in the preview and button tooltips. Preview controls require a displayed text document; dialogs, history search, and IME composition block background preview commands. Color is disabled for plain-text fallback; Load more is disabled while loading, at the end or display limit, or after a permanent page error; Reload preview is disabled while loading. Holding an activation or focus-switch key does not repeat its action.

## Shortcut Differences on macOS

On macOS, the following primary shortcuts are mapped from `Ctrl` to `Cmd`:

- `Ctrl+T` / `Ctrl+W`
- `Ctrl+L` / `Ctrl+Shift+L`
- `Ctrl+Shift+C`
- `Ctrl+Shift+P`

Tab switching still uses `Ctrl+Tab` / `Ctrl+Shift+Tab` on macOS.

## Query History

- Search history is shared across tabs and persisted up to 100 entries.
- History is saved in the session file under `%LocalAppData%\flistwalker\` on Windows, or under `~/.flistwalker/` on Linux/macOS. Avoid putting sensitive data in search terms or paths.
- Set `history_persist_disabled` to `true` in the runtime config file to disable history load and save.
- Press `Ctrl+R` to enter history search mode and fuzzy-search the same query box.
- While in history search, `Enter` / `Ctrl+J` / `Ctrl+M` loads the selected history entry into the search box, and `Esc` / `Ctrl+G` cancels and restores the previous query.
- History is not written on every keystroke. It is committed after a short idle period or when result navigation starts.
- Intermediate IME composition text is not stored; only committed query text is kept.

**History and the last query in each tab are stored separately.** Turning off `Save search history` preserves existing history. Turning off `Restore search queries` starts restored tabs with empty search boxes. Even with both off, the session file can contain the last input in `tabs[].query`.

## Session Restore

- Double-click a tab title to rename it. Press Enter to save or Esc to cancel. Save a blank title to use the folder name again. Restoring a tab also restores its title.
- Right-click a tab to choose one of eight colors under **Tab Color**. A check mark and a thicker outline show the current choice. Choose **No color** to remove the color without changing tab protection.
- Right-click a tab and choose **Protect tab** to replace its close button with a lock and block middle-click and Ctrl+W (Cmd+W on macOS). Choose **Unprotect tab** to close it again. Enable **Restore previous tabs** in Settings to keep protected tabs across restarts.
- Set `restore_tabs_enabled` to `true` in the runtime config file to restore the previous tab state on the next launch. Under Restore previous tabs in Settings, turn off Restore search queries (`restore_queries_enabled`, default `true`) to reopen tabs with empty search boxes.
- Settings also offers System, Dark and Light themes (`theme`: `system` / `dark` / `light`, default `system`). The theme applies immediately after Save; query restoration applies on the next launch.
- Restored fields include `root`, `query`, `Use FileList`, `Regex`, `Files`, `Folders`, and the active tab.
- If you explicitly pass `--root` or a startup query, those values take precedence over restore.
- When this feature is enabled, `Set as default` is disabled because the startup root is determined by tab restore.

Both `--check-update` and `--update` honor the saved CLI setting `disable_self_update=true` without creating or rewriting configuration files. If the app does not reopen or recovery is uncertain, follow the [recovery guide](docs/UPDATER_RECOVERY.md).

## Runtime Configuration

- In the GUI, click the gear in the tab bar to edit common settings. Save applies them immediately; Cancel leaves the JSON unchanged. The dialog can still open the JSON file for advanced edits and reload it after an external change. Direct JSON edits take effect after restart unless saved through the dialog.
- On Windows, runtime settings files are stored under `%LocalAppData%\flistwalker\`. On Linux/macOS, they are stored under `~/.flistwalker/`.
- GUI settings use `.flistwalker_config.json`. CLI and TUI settings (`fw`, `flistwalker --cli`, and interactive mode) use `.flistwalker_cli_config.json` in the same directory. The GUI Settings dialog edits only the GUI file; edit the CLI file directly and restart the command to apply it.
- When the CLI file is missing, the first CLI/TUI launch copies the existing GUI settings, including advanced and unknown keys, without changing the original. After that, each file is independent. A missing file with no settings to inherit is created from the current `FLISTWALKER_*` environment values.
- First-run files include common user settings with defaults. Advanced options are written only when their environment variables are set; other options use built-in defaults.
- Once the file exists, its settings take precedence. A request to disable updates at launch still applies for that run and leaves the saved value unchanged.
- The same Windows-vs-home placement also applies to UI state, saved roots, and window trace files. These files, query history, and the preset catalog remain shared; only runtime configuration is separated.
- If you upgrade from an older build, the first launch will automatically move legacy executable-side or home-directory files into the new platform-specific location when the new files do not already exist.
- Only the commonly useful toggles are documented here. Advanced keys are intentionally undocumented.
- The file is plain JSON, so you can edit it directly.
- Deleting the CLI file causes it to inherit the current GUI settings again on the next CLI/TUI launch. Deleting the GUI file uses the existing legacy-location migration or environment seed rules; it never imports CLI settings. Invalid or unreadable settings are left untouched. If the GUI source cannot be copied, CLI startup continues using environment/default values without creating a replacement CLI file.
- **Walker entry limit** (`walker_max_entries`) defaults to 1,000,000 entries for GUI and TUI scans. Existing settings keep their saved limit. To raise a saved limit of 500,000, change it in Settings.
- Set `emacs_keybindings_enabled` to `false` to disable Emacs-like shortcuts such as `Ctrl+N`, `Ctrl+P`, `Ctrl+V`, `Alt+V`, `Ctrl+J`, `Ctrl+M`, and text-editing chords in both the GUI and TUI. When enabled (the default), navigation/accept/cancel applies to active result lists, history, root selectors, preset/Named Root screens, overlays, and modals wherever the corresponding arrow/Enter/Esc command exists. Editing chords such as `Ctrl+A/E/B/F/H/D/K/Y/U` apply to every application-owned single-line field, including preset and root-management inputs. GUI `Ctrl+W` remains governed separately by `ctrl_w_deletes_word_in_query` because it conflicts with tab close.
- Set `ctrl_w_deletes_word_in_query` to `true` to make `Ctrl+W` delete the previous word while the GUI search box or history filter is focused and Emacs keybindings are enabled. It is disabled by default, so `Ctrl+W` continues to close the current tab on Windows/Linux. The TUI has no tab conflict and keeps its existing Emacs `Ctrl+W` behavior.
- In GUI Results, Ctrl+click (Command+click on macOS) toggles the same pins as Tab and keeps the cursor on the clicked row. This is enabled by default; turn off `modifier_click_pins_enabled` in Settings and save to restore the previous click behavior. Shift gestures keep their existing actions.
- Set `tab_pin_moves_to_next_row` to `true` to move to the next result after `Tab`, `Shift+Tab`, or enabled `Ctrl+I` pin toggles in both the GUI and TUI. It is disabled by default.

Example:

```json
{
  "walker_max_entries": 1000000,
  "history_persist_disabled": false,
  "restore_tabs_enabled": false,
  "restore_queries_enabled": true,
  "theme": "system",
  "emacs_keybindings_enabled": true,
  "ctrl_w_deletes_word_in_query": false,
  "tab_pin_moves_to_next_row": false,
  "modifier_click_pins_enabled": true,
  "filelist_auto_check_enabled": true
}
```

- Keep values that should behave like booleans as `true` / `false`.

To enable session restore, set the runtime config value directly:

```json
{
  "restore_tabs_enabled": true
}
```

## Public Environment Variables

- Runtime settings are now config-file driven through the platform-appropriate settings files.
- On Windows, those settings files live under `%LocalAppData%\flistwalker\`; on Linux/macOS, they live under `~/.flistwalker/` and related files.
- The matching `FLISTWALKER_*` variables seed new configuration files. An update opt-out at launch also applies to existing profiles.
- Signing and release build variables are documented only in [docs/RELEASE.md](docs/RELEASE.md).

## Rust App

```bash
cd rust
source ~/.cargo/env
cargo run --bin flistwalker -- --root ..
```

CLI mode:

```bash
# Recommended short command from a release asset:
fw "main" --root .. --limit 1000
```

`fw` excludes the GUI entry path and is optimized for short one-shot invocations. On Windows, download the standalone `fw-<version>-windows-x86_64.exe` release asset separately and optionally rename it to `fw.exe`; it is not included in the existing universal ZIP. `FlistWalker.exe` is a GUI-subsystem application so it starts without a console flash. Its legacy CLI flags remain best-effort for direct process callers, but PowerShell/cmd synchronization and terminal I/O are supported through `fw.exe`. On Linux and macOS, `flistwalker --cli ...` remains supported as an alternative to the examples below.

In CLI mode:

- If no query is provided, the tool prints up to `limit` candidates.
- If a query is provided, matching paths are printed one per line.
- `--limit` is treated as a real upper bound, not rounded down to 1000.
- `--max-depth N` limits candidates to `N` path components below the root (`1` means direct children). Directories at depth `N` remain candidates but are not descended into. Omitting it keeps traversal unlimited; `0` is rejected. The same limit applies to Walker, FileList, batch CLI, TUI startup, and GUI startup, while FileList creation always remains complete and unlimited.
- Output is root-relative, newline-delimited, and free of scores/ANSI by default. Use `--absolute` and `--print0` for scripts.
- Compatibility: query output is now the same script-safe path-only format as empty-query output. Consumers of the former `[score] absolute-path` rows should use `--absolute`; score text is no longer emitted.
- `--type all|file|folder`, `--regex`, and `--case-sensitive` control matching.
- `--source auto|filelist|walker` controls indexing. `filelist` fails if no root FileList exists; `auto` prefers it and falls back to the walker.
- `--ignore-file PATH` uses only PATH (V1 by default, or add `--ignore-format v2`). `--no-ignore` disables ignore filtering. These options conflict.
- Presets cannot store a custom ignore file. Pass `--ignore-file` directly on each search. You cannot combine it with `--save-preset` or save from the TUI while custom exclusions are active.
- Ignore files are UTF-8 and may start with a UTF-8 BOM or use CRLF. `/` and `\\` path separators are equivalent in ignore rules. Missing automatic lists contribute no rules. An unreadable or invalid UTF-8 file produces a CLI/TUI error.
- In batch mode, `--progress` writes indexing start, indexed candidate count/time, and match/return count/time only to stderr. When `--limit` truncates matches, this progress output explicitly warns with the returned and total counts; without `--progress`, batch output remains quiet. Batch-only `--fail-no-match` returns exit 1 for an empty result after limiting. With `--limit 0` this includes searches with matches. Use `--limit 1` to test for a match. Interactive mode rejects both options. Cancellation exits 130.
- If saved roots cannot be read, check access to the reported file and repair its UTF-8 contents, then restart. The root manager blocks saving after a failed read to protect the existing list.
- `--sort score|name-asc|name-desc|path-asc|path-desc|modified-desc|modified-asc|created-desc|created-asc|size-desc|size-asc` sorts before `--limit`. Name modes sort by the final filename; path modes sort by the complete normalized path. `--type` accepts `file|files|f` and `folder|folders|directory|directories|dir|d` in addition to `all`. `--use-default-root`, `--saved-root INDEX`, and `--list-saved-roots` provide explicit access to persisted roots; listing supports `--print0`.
- Named roots and pure-search presets can be managed in CLI/TUI and from the GUI picker's contextual controls. See [Named Roots and Search Presets](#named-roots-and-search-presets) for the complete workflow.
- Scope individual terms with `name:`, `path:`, `dir:`, or `ext:`. Existing unscoped terms still search the full visible path. Fields compose with `!`, `'`, `^`, `$`, token-local `|`, and regex mode; quote the complete QUERY even when it is a single token so shell parsing stays predictable. In interactive Bash/Zsh, wrap a query containing `!` in single quotes (for example, `fw '!.git'`) because history expansion happens before FlistWalker starts; Bash double quotes do not suppress it.
- `--action print|open|reveal` defaults to `print`. Open/reveal write diagnostics only to stderr and require `--action-all` before targeting more than one result; they reject `--absolute` and `--print0`.
- `-x` / `--exec` consumes the remaining command template and replaces exactly one standalone `{}` argument with every post-limit result as separate absolute argv values. Results are packed greedily up to the current platform command-line limit and run sequentially; `--exec-max-args N` adds a per-batch path cap and `--dry-run` reports counts without starting the command. Zero results start no command. Exec mode rejects output framing and built-in non-print action options and never invokes a shell implicitly; put all FlistWalker options before `-x`.
- The child inherits FlistWalker's user privileges, environment, and standard streams. On Windows, direct `.bat` / `.cmd` programs are rejected to prevent an implicit shell launch. Shell interpreters and batch scripts have their own parsing rules; using `sh -c`, `cmd.exe /C script.cmd`, or PowerShell command strings explicitly opts into those rules.
- `Create File List` saves a cache even for small lists. The limits are 512 MiB and 5 million rows. If there is no existing cache and the list exceeds these limits or cannot be cached, you can still save a manually managed text list. The completion notice shows whether the cache was saved and why it was skipped.
- With `Use FileList` on, you can change `Files` and `Folders` after a list with saved types finishes loading. Filtering uses the saved types and does not rescan the folder. LINK rows follow their saved target type. Select both to include unknown types and links with unknown targets. Without usable saved types, both stay checked unless a preset restricts the search.
- Creation and updates save compressed relative paths and the observed entry types in `FileList.cache` and search bitmaps in `FileList.heatmap` next to the list. Other computers can use these files on the share. The GUI shows stored FILE, DIR and LINK labels immediately and checks visible rows in the background. With an older cache, labels appear as visible rows are checked. To refresh stored labels, use `Update Now` only if replacing its contents with a new scan is appropriate.
- For text lists, a new computer verifies the shared cache against the original text. On shares with a usable change indicator, subsequent searches skip reading the unchanged text. Otherwise the app checks the source contents. Search reads the bitmaps only when needed.
- Search and auto-update settings checks can reuse verification results for a standalone `FileList.cache`. FlistWalker verifies the list again if its contents change or the record is missing.
- Each computer also keeps up to eight compressed indexes and 256 verification records in `%LOCALAPPDATA%\flistwalker\filelist-cache` on Windows or `~/.flistwalker/filelist-cache` on macOS and Linux. Shared and private caches contain relative paths and can outlive the list. Review access to the folder when sharing. You can remove generated caches while keeping `FileList.txt`.
- `--create-filelist` builds a fresh walker-based root FileList without prompting and writes no stdout. Use `--overwrite-filelist` to replace an existing list, even if the root contains only `FileList.cache`. Use `--propagate-ancestors` to update existing parent lists. Creation rejects query/search/output/action options, returns 0 on success, 130 on clean cancellation, and 1 for read/write/rollback failures.

### Named Roots and Search Presets

A preset with source `FileList` requires a list directly under the root. Clearing `FileList required` selects Walker. Checking it again selects Auto. File-only or folder-only presets keep that restriction in the current tab, even when a FileList is loaded. Turning list use on manually starts with both kinds. Preset ignore settings apply to the current tab. Changing the checkbox manually clears that override and updates the shared default. Other tab overrides remain in effect. After a restart, reapply the preset for a required list or a tab-specific override. Restored tabs use the usual list preference and shared ignore default.

Named roots assign a stable name to a search root. Presets save a named root or root snapshot together with the query, entry type, source, regex, case-sensitivity, ignore, sort, and maximum-depth settings. They never save an action or external command. In the GUI, use `Presets...` or press `Ctrl+Shift+P` (`Cmd+Shift+P` on macOS), type to fuzzy-filter preset names or their optional search text, use `Up` / `Down`, and press `Enter` to apply the selected preset to the current tab or `Esc` to close without changing the current search. Applying a preset changes only the active tab; its depth remains in effect until changed from the `Depth: All` / `Depth: ≤ N` control or by another preset. Other tabs are unchanged, new tabs start at `All`, and the state is restored with the tab session. The depth control is on the second main-panel row after `Folders` and before `Preview`. Use `Add` to open a draft initialized from the current tab's pure-search state. The optional `Search text` field in Add/Edit lets a preset named `写真` also match `syashin`. Name matches rank before search-text-only matches; duplicate search text is allowed, and no automatic romanization is performed. This field does not change the saved query or the displayed name. Press `F2` or use `Edit` to edit the selected preset, and use the `Delete` button to remove it after confirmation. `Ctrl+Enter` (`Cmd+Enter` on macOS) or `Save` updates only the catalog and does not apply the preset. Use `Manage named roots...` in the picker heading or `Manage...` in the preset editor to list, add, rename/repath, or delete named roots. Renames update preset references; deletes leave each preset's saved path snapshot available as its fallback. `Esc` / `Cancel` discards a draft or deletion confirmation. The GUI picker never opens or executes a search result; the main panel exposes only the launcher button while preset selection and management remain in the modal.
If a named root disappears or points elsewhere while you save a preset, the save stops. Reload the catalog and check the mapping before trying again.

Quote the entire `NAME=PATH` argument. Spaces at the end of the path are part of the directory name. Check existing registrations before creating a FileList. Saving a preset with an invalid regular expression leaves the previous preset intact.

```bash
# Register a named root. Quote the complete NAME=PATH value when the path may contain spaces.
fw --add-named-root "work=./my-project"

# Save the current pure-search options and exit without running the search.
fw 'dir:src ext:rs !dir:target' --named-root work --type file --source walker --sort name-asc --save-preset rust-src

# Inspect the saved names.
fw --list-named-roots
fw --list-presets

# Apply the preset in batch mode or start the TUI with it.
fw --preset rust-src
fw --interactive --preset rust-src

# Remove catalog entries when they are no longer needed.
fw --remove-preset rust-src
fw --remove-named-root work
```

`--preset NAME` still looks up the preset name, not its search text. Re-saving an existing preset with `--save-preset NAME` preserves its search text and unknown metadata. Existing catalogs without search text remain valid; older CLI versions may discard this metadata when overwriting a preset.

Quote the complete query argument even when it contains only one term. When passing a query containing `!` directly from Bash/Zsh, use single quotes rather than double quotes. `--preset` cannot be combined with an explicit query (even `""`) or with root, entry-type, source, regex, case, ignore, sort, `--max-depth`, or `--follow-links` selectors because those values come from the preset. Invocation-specific options such as `--limit`, output framing, and explicit actions remain available when applying it.

Examples:

```bash
# Create a new root FileList; refuse an existing one unless overwrite is explicit.
fw --root . --create-filelist
fw --root . --create-filelist --overwrite-filelist

# Explicitly open every post-limit match (stdout remains empty).
fw "report" --root . --limit 10 --action open --action-all

# Match Rust files under a src directory while excluding generated directories.
fw 'dir:src ext:rs !dir:generated' --root .

# Pass every post-limit match to an external command in platform-sized batches.
fw "report" --root . --exec-max-args 100 -x archive-tool -- {}

# Inspect the number of paths and batches without starting the command.
fw "report" --root . --dry-run -x archive-tool -- {}
```

In PowerShell, quote the placeholder as `'{}'` so it is passed as an argument instead of parsed as a script block.

For shell-safe path handling:

```bash
fw --root . --type file --print0 | xargs -0 -n1 printf '%s\n'
```

Interactive CLI mode:

```bash
fw --interactive --root ..
```

The Windows release uses `FlistWalker.exe` for the GUI and the separately distributed `fw.exe` for batch CLI, interactive TUI, update, help, and version commands. PowerShell and cmd wait for `fw.exe` and receive its exit code normally; the GUI executable has no console to detach at runtime.

The TUI reads the same runtime shortcut settings as the GUI. With `emacs_keybindings_enabled=true`, it accepts `Ctrl+N` / `Ctrl+P`, `Ctrl+V` / `Alt+V`, `Ctrl+I`, `Ctrl+J` / `Ctrl+M`, `Ctrl+G` / `Ctrl+R`, and Emacs-style editing in both the normal query and history filter. The contextual help reflects whether these shortcuts are enabled. `tab_pin_moves_to_next_row` controls whether `Tab`, `Shift+Tab`, and enabled `Ctrl+I` advance after toggling a pin.

The TUI Walker uses the same adaptive traversal limits and `walker_max_entries` cap as the GUI. When the cap is reached, the status line reports the applied limit. FileList creation still builds a complete fresh Walker snapshot and is not truncated by the display-index cap.

With pins, the heading shows how many paths Enter will return and how many are absent from the current results. After editing the query, confirm the current row again when the new results appear. Ctrl+C cancels queued output even during the F6 existence check.
During an F6 check or write, Enter keeps the pinned paths or current row you confirmed until the operation settles. Moving the cursor afterward does not change the output. Enter with no row and no pins leaves the session open.

When the limit returns two of nine matches, the status shows `2 of 9 result(s)`. If shortened paths look identical, the list shows the differing section and the end of each path. Output keeps the full path.

This starts a lightweight terminal UI. `--root`, `--use-default-root`, and `--saved-root` select its startup root; `--max-depth` fixes the startup/preset depth for the TUI session, `--sort` sets its initial ordering, and `--no-ignore` starts with Ignore visibly disabled. The F2 options overlay does not edit maximum depth. CLI output is plain by default; use `--color` (or `--color auto`) to highlight matched text on a TTY, `--color always` to force it, or `--color never` to disable it. `auto` respects a non-empty `NO_COLOR` environment variable, while piped paths remain plain. Edit with `Left` / `Right` / `Home` / `End` / `Backspace` / `Delete` or paste; navigate with `Up` / `Down` / `PageUp` / `PageDown`; press `Tab` / `Shift+Tab` to pin results in output order and `Enter` to print them.

If no result row fits, enlarge the terminal to at least five columns and five lines. Navigation, pinning, selection and opening a result resume after the list redraws.

`F2` opens an apply/cancel options overlay for Files, Folders, Regex, Ignore Case, loaded Ignore terms, and source (`Auto` / `FileList` / `Walker`); source and file-kind changes reindex, while search-only changes reuse the current snapshot. `F3` selects Score, name, full-path, modified, created, or size ordering (ascending/descending where applicable); non-score ordering ranks all matches before applying the limit. `F4` opens saved roots and switches to the highlighted root; `F5` refreshes the current root and restores the selected path if it remains in the results. Moving to another row during refresh takes precedence. `F6` creates a FileList after you choose root-only or ancestor propagation. Confirm an overwrite separately. If only `FileList.cache` exists, the prompt asks you to replace it and create `FileList.txt`. If the target changes during confirmation, the save stops. Creation runs in the background, and pending selection, exit, or root-switch requests wait for its committed cancellation/rollback result. Root switching clears old selections and pins but keeps the query, history, and options; refresh keeps pins.

`F7` opens preset management. Press `N` to name and save the current search, or select a preset and press `Delete`, then `Enter` to confirm deletion. Saving and deleting update the catalog without changing the current search or opening results. Failures keep the draft or confirmation available for retry; `Esc` closes it. An in-flight catalog write settles before selected paths are output or the TUI exits. Apply a saved preset at startup with `--preset NAME`.

`Ctrl+O` opens or executes only the current row, while `Shift+Enter` reveals only its containing folder; pinned rows are never included in either action. With Emacs keybindings enabled, `Ctrl+G` clears the query and pins and `Ctrl+R` opens persisted query-history search. `Alt+P` toggles the width-aware preview, and `F1` opens contextual help; the `F1 Help` hint remains at the start of the footer on narrow terminals. Long paths keep their ending. Help wraps to fit the terminal and scrolls with the arrow keys or `PageUp` / `PageDown`. In history, help, options, sort, root, or FileList overlays, `Enter`, `Esc`, and enabled `Ctrl+G` apply or close only that overlay; `Ctrl-C` always cancels the whole TUI. `Esc` / `Ctrl-C` in normal mode restores the terminal, prints nothing, and exits 130. The TUI requires terminal stdin and stderr, while stdout may be redirected, so `fw --interactive > selection.txt` is supported. All screen/status output stays on stderr; after terminal restoration, selected paths are either written to stdout or passed to the explicit `-x` command.

## Behavior

- If `FileList.txt` or `filelist.txt` exists at the repository root, it is loaded first.
- Relative rows in a top-level list start at the search root even if the list is a symbolic link. To target a file beside the link destination, use its path from the search root or its absolute path.
- If the writer detects a root directory change during confirmation or creation, it stops. Check the destination and refresh the index before trying again.
- Use `FileList.txt`, `filelist.txt` or `FileList.cache` for a child reference. If the format changes, the reference still resolves in the same child folder, with the text list taking priority. Other capitalization can work at the root but prevents expansion from a parent list.
- If no list exists, the app falls back to recursive walker-based scanning.
- Selecting a file opens or executes it via the default app; selecting a folder opens it in the file manager.
- In the GUI, `Create File List` reuses the tab’s last complete Walker scan of both files and folders at unlimited depth. Use `Refresh Index` first to include changes made since the scan. If the scan was cut short by the entry cap or you changed `Follow links`, the tab runs a new scan.
- Generated lists quote paths that start with `#` or have leading or trailing whitespace. If a name cannot be represented in the list, for example because it contains a newline, creation stops and keeps the previous list. Rename the reported item and try again.

### Option Checkboxes

- `Use FileList`: prefer `FileList.txt` / `filelist.txt`
- `Files`: toggle file visibility
- `Folders`: toggle folder visibility
- `Follow links`: Search through directory symlinks and Windows junctions below Root. Off by default; stored per tab, session, and preset. Targets outside the physical Root retain paths through their links, and ancestor cycles are stopped. FileList reading adds no traversal; fresh Create File List scans use this option. Use `fw --root PATH --source walker --follow-links` in CLI, adding `--interactive` for TUI. Linux/macOS may also use the universal `flistwalker --cli` form.

Results in relative mode remain relative when Root itself is a symlink or junction. Windows compatibility junctions marked Hidden and System, `.lnk` shortcuts, and Finder alias expansion are excluded from link traversal.

- `Regex`: enable regular-expression search
- `Preview`: show or hide the preview pane
- `Use Ignore List`: enable or disable global and root ignore rules. It is on by default.

### Ignore List

Place a UTF-8 `.flistwalkerignore` (V2) in the search root. Its rules apply only when you open that root. FlistWalker skips lists in parents and subdirectories. Put shared rules beside the executable.

```text
# Directories and everything below them
.git/
src/generated/
/target/
My Build/

# Exact names and wildcards
.DS_Store
*.tmp
log?.txt
```

- Only a leading `/` anchors a path to the search root. `src/generated/` also matches `a/src/generated/`. Use `/src/generated/` to restrict it to the root.
- A trailing `/` matches a directory and its descendants. `.git/` keeps `.github`, `.gitignore`, and regular files named `.git`. Without a trailing slash, only the item itself matches. `old` keeps both `folder` and `old/data.txt`.
- Write one rule per line, up to 1 MiB and 4,096 rules per V2 file. Blank lines and lines beginning with `#` are ignored. Outer whitespace is trimmed and internal spaces are preserved. `*` matches zero or more characters and `?` matches one character within a path component. Ignore Case applies. Both `/` and `\` separate components.
- `**` and leading `!` are unsupported. Double-quote a whole rule such as `"#notes"` or `"file?"` to match reserved characters and wildcards literally.
- Matches from the executable-side legacy `flistwalker.ignore.txt` (V1), global V2 and root V2 lists are combined. Put `@inherit off` before the first rule of a root list to use just that list. A legacy `.git` rule will still hide `.github` while inherited.
- After editing, use `Refresh Index` in the GUI or `F5` in the TUI. Hover over `Use Ignore List` for rule counts. Disabling the filter cannot restore entries excluded at creation. To include them again, turn off `Use Ignore List` and rebuild the list in the GUI. The CLI and TUI include all entries in new lists and keep the saved exclusions when overwriting an existing list.
- FileList settings, including compressed exclusions (`IgnoreRules`), must fit in 4 KiB. If the settings exceed the limit, FlistWalker stops the save. Reduce the rules and rebuild the list.

**Legacy V1** keeps whitespace-separated literal substrings and `^`, `$`, and `|`. For example, `old ~` behaves like `!old !~` in search. FlistWalker creates the [V1 sample](flistwalker.ignore.txt.example) beside the executable at startup if missing. Rename it to `flistwalker.ignore.txt` to activate it.

### Root Actions

- `Browse...`: change root
- `Set as default`: save the current root for the next launch
- `Manage list`: open a non-blocking native saved roots manager window. Add folders by typing a path or using `Browse...`. Select one saved root and use `Edit` to change its path. Use `Remove...` to enter a dedicated removal mode where checkboxes are shown for multi-select removal. Commit draft changes with `Apply` or `OK`; `Cancel` closes the manager without changing the saved roots list.

### Update prompts

Press `Esc` to close Update Available and keep your query and pins. If a signature, manifest or checksum check fails, keep your current installation and retry later. Do not replace the executable manually after a failed verification.

## Testing

```bash
cd rust
source ~/.cargo/env
cargo test
```

On Windows PowerShell, day-to-day development should use the same GNU target
family as the distributed Windows build:

```powershell
.\scripts\dev-check-windows.ps1
```

The script verifies `rustup`, `rustc`, `cargo`, the `x86_64-pc-windows-gnu`
Rust target, and the mingw-w64 tools, then runs `cargo test --target
x86_64-pc-windows-gnu` from `rust/`. Add `-IncludeFmt` or `-IncludeClippy`
when you want the optional formatting or clippy checks too. Use
`-Toolchain msvc` only as a local fallback when the GNU toolchain is not
installed yet.

Required one-time setup:

```powershell
rustup target add x86_64-pc-windows-gnu
```

Install MSYS2 to `C:\msys64`, then install the MINGW64 GCC package from an
MSYS2 shell:

```bash
pacman -S mingw-w64-x86_64-gcc
```

`scripts/dev-check-windows.ps1` automatically adds `C:\msys64\mingw64\bin` for
the current check when it exists.

For a release-equivalent Windows build directly from PowerShell:

```powershell
.\scripts\build-rust-win.ps1
# clean build
.\scripts\build-rust-win-clean.ps1
```

The scripts detect Rustup, the GNU Rust target, MSYS2, and the required MinGW
tools. When something is missing, the normal mode explains the package and
asks before each installation. Use `-CheckOnly` for detection only,
`-NoInstall` to fail with manual commands without prompting, or
`-InstallMissing` for explicit unattended approval.

## Support and Bug Reports

Use the GitHub Issues templates for bug reports and feature requests. Before filing an issue, read [docs/SUPPORT.md](docs/SUPPORT.md) and redact usernames, project names, full paths, tokens, and other sensitive data.

## Windows Build

For normal development on Windows, prefer the GNU target flow above so local
checks match the distributed Windows artifact:

```powershell
cd rust
cargo test --target x86_64-pc-windows-gnu
cargo build --target x86_64-pc-windows-gnu
```

The MSVC host target is still useful as a fallback for quick Windows UI smoke
checks, but it is not the release-equivalent build.

From Windows PowerShell:

```powershell
.\scripts\build-rust-win.ps1
```

From WSL or a Linux shell:

```bash
./scripts/build-rust-win.sh
```

Both paths build `x86_64-pc-windows-gnu` and preserve the Explorer icon and
`asInvoker` manifest. The PowerShell path can guide installation of missing
Rustup/MSYS2 dependencies after explicit approval.

Required tools:

- `x86_64-w64-mingw32-gcc`
- `x86_64-w64-mingw32-g++`
- `x86_64-w64-mingw32-ar`
- `x86_64-w64-mingw32-ranlib`
- `x86_64-w64-mingw32-windres`
- `x86_64-w64-mingw32-strip`

On Ubuntu / Debian:

```bash
sudo apt install -y gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64 binutils-mingw-w64-x86-64
```

The release profile applies `lto = "thin"`, `codegen-units = 1`, `panic = "abort"`, and `strip = "symbols"`, then runs `x86_64-w64-mingw32-strip` after the build to keep the Windows GNU binary small.

Clean build:

```bash
./scripts/build-rust-win-clean.sh
```

Or from PowerShell:

```powershell
.\scripts\build-rust-win-clean.ps1
```

Artifacts:

`rust/target/x86_64-pc-windows-gnu/release/FlistWalker.exe`

The PowerShell build prints the actual paths for `FlistWalker.exe` and `fw.exe`. If you override Cargo's default target directory, use the same `CARGO_TARGET_DIR` when checking or packaging the binaries.

## macOS Build

Normal build:

```bash
./scripts/build-rust-macos.sh
```

Clean build:

```bash
./scripts/build-rust-macos-clean.sh
```

Artifact:

`rust/target/release/flistwalker`

## License and Release Notices

- `LICENSE`
- `THIRD_PARTY_NOTICES.txt`
- Release packaging rules: [docs/RELEASE.md](docs/RELEASE.md)

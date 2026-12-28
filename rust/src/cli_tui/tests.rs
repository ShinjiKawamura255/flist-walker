use super::*;
use crate::actions::{
    execute_authorized_action_request, AuthorizedActionBackend, AuthorizedActionGuard,
    AuthorizedActionMode, AuthorizedActionRequest,
};
use crate::indexer::{
    execute_filelist_write_plan, plan_filelist_write_cancellable, FileListWriteOptions,
    FileListWriteStatus,
};
use crate::search::SearchPrefixCache;
use crate::ui_model::build_preview_text_with_kind;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use std::thread;
use unicode_width::UnicodeWidthChar;

fn pending_selection(state: &TuiState) -> PendingFileListIntent {
    let paths = selected_paths(state);
    assert!(!paths.is_empty());
    PendingFileListIntent::SelectOutput(OutputSelection {
        paths,
        query: state.query.clone(),
        root: state.root.clone(),
        pinned: !state.pinned.is_empty(),
    })
}

fn test_rows(rows: Vec<(PathBuf, f64)>) -> Arc<SearchRows> {
    let total = rows.len();
    SearchRows::build(rows, vec![], total, || false).unwrap()
}

fn settle_filelist_discovery_for_test(
    state: &mut TuiState,
    request_id: u64,
    root: &Path,
    settlement: FileListDiscoverySettlement,
) -> Option<TuiExit> {
    let (index_tx, _index_rx) = latest_request();
    settle_filelist_discovery(
        state,
        request_id,
        root,
        settlement,
        &index_tx,
        &TuiIndexFreshness::new(),
        &TuiActionFreshness::new(),
    )
}

#[test]
fn tc_169_tui_update_notice_is_english_and_manual_only() {
    assert_eq!(
        format_tui_update_notice("0.20.0"),
        "Update available: v0.20.0 — Run flistwalker --update after exiting"
    );
}

#[test]
fn tc_177_regression_tui_path_rendering_never_uses_raw_os_strings() {
    let source_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut production_sources = vec![source_root.join("cli_tui.rs")];
    production_sources.extend(
        fs::read_dir(source_root.join("cli_tui"))
            .expect("read cli_tui source directory")
            .map(|entry| entry.expect("read cli_tui source entry").path())
            .filter(|path| {
                path.extension().is_some_and(|extension| extension == "rs")
                    && path.file_name().is_some_and(|name| name != "tests.rs")
            }),
    );

    for path in production_sources {
        let source = fs::read_to_string(&path).expect("read production TUI source");
        assert!(
            !source.contains(".display()") && !source.contains("to_string_lossy()"),
            "{} bypasses the shared TUI path display boundary",
            path.display()
        );
    }
}

#[test]
#[cfg(target_os = "windows")]
fn tc_177_regression_tui_root_surfaces_strip_drive_and_unc_extended_prefixes() {
    let drive_root = PathBuf::from(r"\\?\D:\work\flistwalker");
    let unc_root = PathBuf::from(r"\\?\UNC\server\share\project");
    let freshness = TuiActionFreshness::new();
    let mut state = TuiState::new("");
    state.root = drive_root.clone();

    assert_eq!(
        missing_required_filelist_message(&drive_root),
        r"FileList was required but none was found in D:\work\flistwalker"
    );
    assert!(state
        .current_options_summary()
        .contains(r"Root: D:\work\flistwalker"));
    state.prepare_refresh();
    assert_eq!(state.status, r"Refreshing D:\work\flistwalker...");
    state.prepare_root_switch(&freshness, unc_root.clone());
    assert_eq!(state.status, r"Switching root to \\server\share\project...");

    let mut output = Vec::new();
    render_root_picker(
        &mut output,
        &RootPicker { selected: 1 },
        &[drive_root, unc_root],
        true,
        120,
        8,
    )
    .expect("render roots");
    let rendered = String::from_utf8_lossy(&output);
    assert!(rendered.contains(r"  D:\work\flistwalker"));
    assert!(rendered.contains(r"> \\server\share\project"));
    assert!(!rendered.contains(r"\\?\"));
}
use crate::runtime_config::{DeveloperRuntimeConfig, RuntimeConfig};
use std::cell::RefCell;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;

struct TestTempDir {
    path: PathBuf,
}

impl TestTempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "flistwalker-cli-tui-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system time")
                .as_nanos()
        ));
        fs::create_dir_all(&path).expect("create temporary test directory");
        Self { path }
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Clone)]
struct FakeTerminalOps {
    calls: Rc<RefCell<Vec<&'static str>>>,
    fail_on: Option<&'static str>,
}

impl FakeTerminalOps {
    fn call(&self, name: &'static str) -> io::Result<()> {
        self.calls.borrow_mut().push(name);
        if self.fail_on == Some(name) {
            Err(io::Error::other(format!("failed at {name}")))
        } else {
            Ok(())
        }
    }
}

impl TerminalOps for FakeTerminalOps {
    fn enable_raw_mode(&mut self) -> io::Result<()> {
        self.call("enable_raw")
    }

    fn disable_raw_mode(&mut self) -> io::Result<()> {
        self.call("disable_raw")
    }

    fn enter_alternate<W: Write>(&mut self, _writer: &mut W) -> io::Result<()> {
        self.call("enter_alternate")
    }

    fn leave_alternate<W: Write>(&mut self, _writer: &mut W) -> io::Result<()> {
        self.call("leave_alternate")
    }

    fn hide_cursor<W: Write>(&mut self, _writer: &mut W) -> io::Result<()> {
        self.call("hide_cursor")
    }

    fn show_cursor<W: Write>(&mut self, _writer: &mut W) -> io::Result<()> {
        self.call("show_cursor")
    }

    fn enable_paste<W: Write>(&mut self, _writer: &mut W) -> io::Result<()> {
        self.call("enable_paste")
    }

    fn disable_paste<W: Write>(&mut self, _writer: &mut W) -> io::Result<()> {
        self.call("disable_paste")
    }
}

#[test]
fn tc_006_interactive_query_editing_marks_search_dirty() {
    let mut state = TuiState::new("");
    state.dirty = false;

    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)
        ),
        KeyAction::Continue
    ));
    assert_eq!(state.query, "a");
    assert!(state.last_query_change.is_some());
    assert!(state.dirty);
}

#[test]
fn tc_006_interactive_enter_returns_selected_path() {
    let mut state = TuiState::new("");
    state.results = test_rows(vec![(PathBuf::from("selected.txt"), 1.0)]);

    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ),
        KeyAction::Select(_)
    ));
    assert_eq!(selected_paths(&state), vec![PathBuf::from("selected.txt")]);
}

#[test]
fn tc_006_escape_cancels_without_selecting() {
    let mut state = TuiState::new("");
    assert!(matches!(
        handle_key(&mut state, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        KeyAction::Cancel
    ));
}

#[test]
fn tc_006_tab_toggles_multiple_pins() {
    let mut state = TuiState::new("");
    state.results = test_rows(vec![
        (PathBuf::from("one.txt"), 1.0),
        (PathBuf::from("two.txt"), 1.0),
    ]);
    assert!(matches!(
        handle_key(&mut state, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
        KeyAction::Continue
    ));
    state.selected = 1;
    handle_key(&mut state, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(
        selected_paths(&state),
        vec![PathBuf::from("one.txt"), PathBuf::from("two.txt")]
    );
}

#[test]
fn tc_162_tui_emacs_navigation_pin_and_select_follow_runtime_toggle() {
    let mut enabled = TuiState::new("");
    enabled.results = test_rows(
        (0..8)
            .map(|index| (PathBuf::from(format!("{index}.txt")), 1.0))
            .collect(),
    );
    enabled.viewport_rows = 3;

    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL),
    );
    assert_eq!(enabled.selected, 1);
    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
    );
    assert_eq!(enabled.selected, 0);
    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL),
    );
    assert_eq!(enabled.selected, 3);
    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('v'), KeyModifiers::ALT),
    );
    assert_eq!(enabled.selected, 0);
    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('i'), KeyModifiers::CONTROL),
    );
    assert_eq!(enabled.pinned, vec![PathBuf::from("0.txt")]);
    assert!(matches!(
        handle_key(
            &mut enabled,
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL),
        ),
        KeyAction::Select(_)
    ));

    let mut disabled = TuiState::new("");
    disabled.emacs_keybindings_enabled = false;
    disabled.results = enabled.results.clone();
    handle_key(
        &mut disabled,
        KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL),
    );
    handle_key(
        &mut disabled,
        KeyEvent::new(KeyCode::Char('i'), KeyModifiers::CONTROL),
    );
    assert_eq!(disabled.selected, 0);
    assert!(disabled.pinned.is_empty());
    assert!(matches!(
        handle_key(
            &mut disabled,
            KeyEvent::new(KeyCode::Char('m'), KeyModifiers::CONTROL),
        ),
        KeyAction::Continue
    ));
    disabled.query = "keep".to_string();
    disabled.query_cursor = disabled.query.chars().count();
    disabled.history_enabled = true;
    handle_key(
        &mut disabled,
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
    );
    handle_key(
        &mut disabled,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
    );
    assert_eq!(disabled.query, "keep");
    assert!(disabled.history.is_none());
    handle_key(
        &mut disabled,
        KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
    );
    handle_key(
        &mut disabled,
        KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
    );
    assert_eq!(disabled.selected, 1);
    assert_eq!(disabled.pinned, vec![PathBuf::from("1.txt")]);
}

#[test]
fn tc_162_tui_tab_pin_move_setting_applies_to_tab_backtab_and_ctrl_i() {
    let mut state = TuiState::new("");
    state.tab_pin_moves_to_next_row = true;
    state.results = test_rows(
        (0..3)
            .map(|index| (PathBuf::from(format!("{index}.txt")), 1.0))
            .collect(),
    );

    handle_key(&mut state, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(state.pinned, vec![PathBuf::from("0.txt")]);
    assert_eq!(state.selected, 1);

    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
    );
    assert_eq!(
        state.pinned,
        vec![PathBuf::from("0.txt"), PathBuf::from("1.txt")]
    );
    assert_eq!(state.selected, 2);

    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('i'), KeyModifiers::CONTROL),
    );
    assert_eq!(state.pinned.last(), Some(&PathBuf::from("2.txt")));
    assert_eq!(state.selected, 2);
}

#[test]
fn tc_162_tui_emacs_query_editing_uses_the_same_runtime_toggle() {
    let mut enabled = TuiState::new("alpha beta");
    enabled.query_cursor = 5;
    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL),
    );
    assert_eq!(enabled.query, "alpha");
    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
    );
    assert_eq!(enabled.query, "alpha beta");

    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
    );
    assert_eq!(enabled.query_cursor, 0);
    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL),
    );
    assert_eq!(enabled.query_cursor, enabled.query.chars().count());

    enabled.query = "alpha/beta".to_string();
    enabled.query_cursor = enabled.query.chars().count();
    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
    );
    assert_eq!(enabled.query, "alpha/");
    assert_eq!(enabled.kill_buffer, "beta");

    let mut disabled = TuiState::new("alpha beta");
    disabled.emacs_keybindings_enabled = false;
    disabled.query_cursor = 5;
    handle_key(
        &mut disabled,
        KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL),
    );
    assert_eq!(disabled.query, "alpha beta");
    assert_eq!(disabled.query_cursor, 5);
}

#[test]
fn tc_162_tui_redraw_reuses_regex_and_skips_colorless_highlight() {
    let mut state = TuiState::new("name:m.*rs");
    state.runtime_options.regex = true;
    state.runtime_options.ignore_case = true;
    state.set_results(test_rows(vec![("main.rs".into(), 1.0)]), None);
    crate::query::reset_compile_counts();
    for (color, expected) in [(false, 0), (true, 1), (true, 1)] {
        render_at(&mut Vec::new(), &mut state, color, 90, 20).unwrap();
        assert_eq!(crate::query::query_compile_count(), expected);
    }
    state.runtime_options.ignore_case = false;
    render_at(&mut Vec::new(), &mut state, true, 90, 20).unwrap();
    assert_eq!(crate::query::query_compile_count(), 2);
}

#[test]
fn tc_162_walker_kind_survives_tui_search_projection() {
    let temp = TestTempDir::new("worker-kind");
    fs::create_dir(temp.path.join("folder.rs")).unwrap();
    let mut state = TuiState::new("ext:rs");
    state.root = temp.path.clone();
    state.runtime_options.source = TuiSource::Walker;
    let request = state.next_index_request(temp.path.clone());
    process_index_request(request, &|| false, |response| {
        apply_worker_response(&mut state, response).unwrap()
    });
    let request = state.next_search_request(temp.path.clone(), 5);
    let mut projected = TuiSearchSnapshotCache::default();
    assert_eq!(state.entries.len(), 1);
    // A known directory must not be reclassified using a later filesystem probe.
    fs::remove_dir(temp.path.join("folder.rs")).unwrap();
    let (results, error) = search(&request, &mut SearchPrefixCache::default(), &mut projected);
    assert!(error.is_none() && results.is_empty());
}

#[test]
fn tc_162_tui_row_lookup_is_cancellable_and_preserves_first_duplicate() {
    let rows = vec![(PathBuf::from("repeated"), 0.0); 513];
    let polls = std::cell::Cell::new(0);
    assert!(SearchRows::build(rows.clone(), vec![], rows.len(), || {
        polls.set(polls.get() + 1);
        polls.get() == 2
    })
    .is_none());
    let rows = test_rows(rows);
    assert_eq!(rows.position(Path::new("repeated")), Some(0));
    assert_eq!(rows.position(Path::new("missing")), None);
}

#[test]
fn tc_162_tui_navigation_and_result_refresh_100k() {
    let mut state = TuiState::new("name:module.*rs");
    state.runtime_options.regex = true;
    state.set_results(
        test_rows(
            (0..100_000)
                .map(|i| (PathBuf::from(format!("module{i:06}.rs")), 1.0))
                .collect(),
        ),
        None,
    );
    let rows = Arc::clone(&state.results);
    state.selected = 99_998;
    let mut samples = Vec::new();
    for _ in 0..11 {
        let start = Instant::now();
        state.move_selection(1);
        state.set_results(Arc::clone(&rows), None);
        render_at(&mut Vec::new(), &mut state, true, 90, 24).unwrap();
        samples.push(start.elapsed());
        assert_eq!(state.selected, 99_999);
        state.move_selection(-1);
    }
    samples.sort();
    eprintln!(
        "tui_100k navigation+refresh+render median={:?} max={:?}",
        samples[5], samples[10]
    );
}

#[test]
fn tc_162_f5_restores_only_the_same_path_until_the_user_moves() {
    for case in ["retained", "removed", "moved", "edited", "root", "repeat"] {
        let mut state = TuiState::new("");
        state.root = "root".into();
        let rows =
            |paths: &[&str]| test_rows(paths.iter().map(|p| (PathBuf::from(p), 1.0)).collect());
        state.results = rows(&["a", "b"]);
        state.selected = 1;
        let press =
            |state: &mut TuiState, code| route_key(state, KeyEvent::new(code, KeyModifiers::NONE));
        assert!(matches!(
            press(&mut state, KeyCode::F(5)),
            KeyAction::Refresh
        ));
        state.prepare_refresh();
        let mut request = state.next_index_request(state.root.clone());
        state.set_results(rows(&["a"]), None);
        for code in [KeyCode::Up, KeyCode::Down] {
            press(&mut state, code);
            assert!(matches!(
                press(&mut state, KeyCode::Enter),
                KeyAction::Continue
            ));
        }
        state.set_results(rows(&["a", "c"]), None);
        press(&mut state, KeyCode::Up);
        assert!(
            matches!(press(&mut state, KeyCode::Enter), KeyAction::Continue),
            "{case}"
        );
        match case {
            "moved" => {
                press(&mut state, KeyCode::Down);
            }
            "edited" => {
                state.mark_query_changed();
            }
            "repeat" => {
                state.prepare_refresh();
                request = state.next_index_request(state.root.clone());
            }
            "root" => {
                state.prepare_root_switch(&TuiActionFreshness::new(), "other".into());
                request = state.next_index_request(state.root.clone());
            }
            _ => {}
        }
        apply_worker_response(
            &mut state,
            WorkerResponse::IndexedFinished {
                request_id: request.request_id,
                root: request.root,
                root_filelist: None,
            },
        )
        .unwrap();
        state.last_query_change = None;
        let found = if case == "removed" {
            rows(&["a", "c"])
        } else {
            rows(&["a", "c", "b"])
        };
        state.set_results(found, None);
        let expected = match case {
            "retained" | "repeat" => "b",
            "moved" => "c",
            _ => "a",
        };
        assert_eq!(state.current_path().unwrap(), Path::new(expected), "{case}");
        assert!(matches!(
            press(&mut state, KeyCode::Enter),
            KeyAction::Select(_)
        ));
        state.set_results(rows(&["a", "b", "c"]), None);
        assert_eq!(state.current_path().unwrap(), Path::new(expected), "{case}");
    }
}

#[test]
fn tc_162_failed_f5_never_confirms_an_intermediate_fallback() {
    let mut state = TuiState::new("");
    state.results = test_rows(vec![("selected".into(), 1.0)]);
    state.prepare_refresh();
    let request = state.next_index_request(state.root.clone());
    state.set_results(test_rows(vec![("partial".into(), 1.0)]), None);
    let search = state.next_search_request(state.root.clone(), 10);
    apply_worker_response(
        &mut state,
        WorkerResponse::IndexFailed {
            request_id: request.request_id,
            root: request.root,
            root_filelist: Some(RootFileList::Text("FileList.txt".into())),
            error: "interrupted".into(),
        },
    )
    .unwrap();
    apply_search_response(
        &mut state,
        search.request_id,
        &search.root,
        &search.query,
        search.options,
        test_rows(vec![("stale".into(), 1.0)]),
        None,
    );
    assert!(state.status_line().contains("interrupted"));
    for code in [KeyCode::Enter, KeyCode::Tab] {
        assert!(matches!(
            route_key(&mut state, KeyEvent::new(code, KeyModifiers::NONE)),
            KeyAction::Continue
        ));
    }
    assert!(state.pinned.is_empty());
    assert!(state.status_line().contains("interrupted"));
    state.prepare_refresh();
    state.next_index_request(state.root.clone());
    state.set_results(
        test_rows(vec![("other".into(), 1.0), ("selected".into(), 0.5)]),
        None,
    );
    assert_eq!(state.current_path().unwrap(), Path::new("selected"));
}

#[test]
fn tc_162_middle_only_path_difference_is_visible() {
    let mut state = TuiState::new("");
    state.preview_preferred = true;
    let paths = ["Osaka", "Kyoto", "Tokyo"].map(|city| {
        PathBuf::from(format!(
            "project/{}/{city}/{}/same.txt",
            "a".repeat(100),
            "b".repeat(100)
        ))
    });
    state.set_results(
        test_rows(paths.iter().cloned().map(|p| (p, 0.0)).collect()),
        None,
    );
    for width in [40, 80, 120] {
        let mut output = Vec::new();
        render_at(&mut output, &mut state, false, width, 24).unwrap();
        let frame = String::from_utf8(output).unwrap();
        for city in ["Osaka", "Kyoto", "Tokyo"] {
            assert!(frame.contains(city), "missing {city} at {width}: {frame}");
        }
        assert!(frame.contains("same.txt"));
    }
    assert_eq!(state.current_path(), Some(&paths[0]));
}

#[test]
fn tc_162_clipped_groups_keep_both_differences_and_highlights() {
    let mut state = TuiState::new("'same");
    state.preview_preferred = true;
    let parts = ["east/dev", "east/prod", "west/dev", "west/prod"];
    for spacer in ["".to_string(), format!("{}/", "c".repeat(90))] {
        state.set_results(
            test_rows(
                parts
                    .map(|part| {
                        let part = part.replace('/', &format!("/{spacer}"));
                        (
                            PathBuf::from(format!(
                                "project/{}/{part}/{}/same.txt",
                                "a".repeat(100),
                                "b".repeat(100)
                            )),
                            0.0,
                        )
                    })
                    .into(),
            ),
            None,
        );
        for width in [40, 80, 120] {
            let mut output = Vec::new();
            render_at(&mut output, &mut state, true, width, 24).unwrap();
            let frame = String::from_utf8(output).unwrap();
            for part in parts {
                let expected = if spacer.is_empty() {
                    part.to_string()
                } else {
                    part.replace('/', "/…")
                };
                assert!(
                    frame.contains(&expected),
                    "missing {expected} at {width}: {frame}"
                );
            }
            assert_eq!(frame.matches("msame\x1b[").count(), 4, "{frame}");
        }
    }
}

#[test]
fn tc_162_clipped_groups_keep_wide_distinguishing_characters() {
    let mut state = TuiState::new("");
    state.preview_preferred = true;
    let parts = [
        ("支店東京", "dev"),
        ("支店東京", "prod"),
        ("支店大阪", "dev"),
        ("支店大阪", "prod"),
    ];
    state.set_results(
        test_rows(
            parts
                .map(|(city, stage)| {
                    (
                        PathBuf::from(format!(
                            "{}/{city}/{}/{stage}/{}/same.txt",
                            "a".repeat(100),
                            "b".repeat(90),
                            "c".repeat(100)
                        )),
                        0.0,
                    )
                })
                .into(),
        ),
        None,
    );
    for width in [40, 80, 120] {
        let mut output = Vec::new();
        render_at(&mut output, &mut state, false, width, 24).unwrap();
        let frame = String::from_utf8(output).unwrap();
        for (city, stage) in parts {
            assert!(frame.contains(&format!("{city}/…{stage}")), "{frame}");
        }
    }
}

#[test]
fn tc_162_clipped_groups_retain_three_separated_differences() {
    let mut state = TuiState::new("'same");
    state.preview_preferred = true;
    let spacer = "z".repeat(90);
    for (branches, between, ellipsis) in [
        (["east", "west"], String::new(), ""),
        (["支店東京", "支店大阪"], format!("{spacer}/"), "…"),
    ] {
        let mut rows = Vec::new();
        let mut expected = Vec::new();

        for branch in branches {
            for stage in ["dev", "prod"] {
                for color in ["red", "blue"] {
                    rows.push((
                        PathBuf::from(format!(
                            "{spacer}/{branch}/{between}{stage}/{spacer}/{color}/{spacer}/same.txt"
                        )),
                        0.0,
                    ));
                    expected.push(format!("{branch}/{ellipsis}{stage}/…{color}"));
                }
            }
        }
        state.set_results(test_rows(rows), None);
        for width in [40, 80, 120] {
            let mut output = Vec::new();
            render_at(&mut output, &mut state, true, width, 24).unwrap();
            let frame = String::from_utf8(output).unwrap();
            for part in &expected {
                assert!(frame.contains(part), "missing {part} at {width}: {frame}");
            }
            assert_eq!(frame.matches("msame\x1b[").count(), 8);
        }
    }
}

#[test]
fn tc_162_limit_shows_total_from_the_same_worker_response() {
    let mut state = TuiState::new("");
    state.index_truncated_limit = Some(9);
    let root = PathBuf::from("root");
    state.root = root.clone();
    state.entries.push(
        (0..9)
            .map(|i| root.join(format!("row-{i}")).into())
            .collect(),
    );
    let workers = TuiWorkerSet::start(false).unwrap();
    for (query, expected) in [("", "2 of 9"), ("row", "2 of 9"), ("row-1", "1 result(s)")] {
        state.query = query.into();
        workers
            .search_tx()
            .send(state.next_search_request(root.clone(), 2))
            .unwrap();
        let response = workers
            .response_rx()
            .recv_timeout(Duration::from_secs(3))
            .unwrap();
        apply_worker_response(&mut state, response).unwrap();
        assert!(
            state.status_line().contains(expected),
            "{}",
            state.status_line()
        );
        let mut output = Vec::new();
        render_at(&mut output, &mut state, false, 80, 24).unwrap();
        let frame = String::from_utf8(output).unwrap();
        assert!(
            frame.contains(expected) && frame.contains("Walker capped"),
            "{frame}"
        );
    }
    workers.shutdown();
}

#[test]
fn tc_162_long_result_keeps_distinct_suffix_and_original_highlights() {
    for width in [40, 80, 120] {
        for suffix in ["one", "two"] {
            let path = format!("project/{}界👩‍💻-{suffix}.rs", "a".repeat(130));
            let mut bytes = Vec::new();
            let hit = path.chars().count() - 6;
            print_highlighted(
                &mut bytes,
                0,
                "> ",
                &path,
                &(hit..hit + 3).collect(),
                width,
                true,
            )
            .unwrap();
            let text = String::from_utf8(bytes).unwrap();
            assert!(
                text.contains("project/") && text.contains('…') && text.contains("界👩‍💻-"),
                "{text}"
            );
            assert!(text.contains(&format!("m{suffix}\x1b[")), "{text}");
            assert!(text.ends_with(".rs"));
        }
    }
}

#[test]
fn tc_162_narrow_help_wraps_and_scrolls_without_moving_the_selection() {
    let mut state = TuiState::new("");
    state.results = test_rows(vec![("a".into(), 1.0), ("b".into(), 0.0)]);
    state.open_help();
    let draw = |state: &mut TuiState, height| {
        let mut bytes = Vec::new();
        render_at(&mut bytes, state, false, 40, height).unwrap();
        String::from_utf8(bytes).unwrap()
    };
    for phrase in [
        "Ctrl+C exit",
        "Shift+Enter reveal current",
        "F7 presets",
        "Alt+P preview",
    ] {
        assert!(draw(&mut state, 24).contains(phrase), "{phrase}");
    }
    assert!(!draw(&mut state, 6).contains("Alt+P preview"));
    for _ in 0..5 {
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
        );
        draw(&mut state, 6);
    }
    assert!(draw(&mut state, 6).contains("Alt+P preview"));
    assert_eq!(state.selected, 0);
    state.close_help();
    state.open_help();
    assert!(draw(&mut state, 6).contains("close help"));
}

#[test]
fn tc_162_result_refresh_preserves_the_selected_path() {
    let mut state = TuiState::new("");
    state.results = test_rows(vec![
        (PathBuf::from("one.txt"), 1.0),
        (PathBuf::from("two.txt"), 0.5),
    ]);
    state.selected = 1;

    state.set_results(
        test_rows(vec![
            (PathBuf::from("zero.txt"), 2.0),
            (PathBuf::from("two.txt"), 1.5),
        ]),
        None,
    );

    assert_eq!(state.selected, 1);
    assert_eq!(state.results[state.selected].0, PathBuf::from("two.txt"));
}

#[test]
fn tc_162_hidden_pins_remain_part_of_the_final_selection() {
    let mut state = TuiState::new("");
    state.results = test_rows(vec![(PathBuf::from("pinned.txt"), 1.0)]);
    handle_key(&mut state, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    state.results = test_rows(vec![(PathBuf::from("visible.txt"), 1.0)]);
    state.selected = 0;

    assert_eq!(selected_paths(&state), vec![PathBuf::from("pinned.txt")]);
}

#[test]
fn tc_162_enter_without_a_selection_does_not_exit() {
    let mut state = TuiState::new("");

    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ),
        KeyAction::Continue
    ));
    assert_eq!(state.status, "No selection");
}

#[test]
fn tc_162_query_editor_inserts_at_the_cursor() {
    let mut state = TuiState::new("ab");

    handle_key(&mut state, KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT),
    );

    assert_eq!(state.query, "aXb");
}

#[test]
fn tc_162_stale_search_response_is_ignored_by_request_id() {
    let mut state = TuiState::new("new");
    state.root = PathBuf::from("root");
    state.active_search_request_id = Some(2);
    state.results = test_rows(vec![(PathBuf::from("current.txt"), 1.0)]);
    let search_options = state.runtime_options.search_options(state.sort_mode);

    apply_search_response(
        &mut state,
        1,
        Path::new("root"),
        "new",
        search_options,
        test_rows(vec![(PathBuf::from("stale.txt"), 2.0)]),
        None,
    );
    assert_eq!(state.results[0].0, PathBuf::from("current.txt"));

    apply_search_response(
        &mut state,
        2,
        Path::new("root"),
        "new",
        search_options,
        test_rows(vec![(PathBuf::from("latest.txt"), 3.0)]),
        None,
    );
    assert_eq!(state.results[0].0, PathBuf::from("latest.txt"));

    state.active_search_request_id = Some(3);
    apply_search_response(
        &mut state,
        3,
        Path::new("other-root"),
        "new",
        search_options,
        test_rows(vec![(PathBuf::from("wrong-root.txt"), 4.0)]),
        None,
    );
    assert_eq!(state.results[0].0, PathBuf::from("latest.txt"));
}

#[test]
fn tc_162_index_failure_keeps_tui_recoverable() {
    let mut state = TuiState::new("");
    state.active_index_request = Some((1, PathBuf::from("root")));

    apply_worker_response(
        &mut state,
        WorkerResponse::IndexFailed {
            request_id: 1,
            root: PathBuf::from("root"),
            root_filelist: None,
            error: "broken FileList".to_string(),
        },
    )
    .expect("index failure is surfaced in status");

    assert!(state.status.contains("broken FileList"));
    assert!(state.active_index_request.is_none());
    assert!(state.root_filelist_known);
    assert!(state.root_filelist.is_none());
    assert!(matches!(
        handle_key(&mut state, KeyEvent::new(KeyCode::F(6), KeyModifiers::NONE)),
        KeyAction::OpenFileList
    ));
}

#[test]
fn tc_162_walker_failure_emits_index_failed_without_finished() {
    let missing_root = TestTempDir::new("walker-failure").path.join("missing");
    let request = IndexRequest {
        reload_ignore: None,
        filelist_root: Default::default(),
        request_id: 7,
        root: missing_root,
        include_files: true,
        include_dirs: true,
        source: TuiSource::Walker,
        filelist_discovery: FileListDiscoveryOwnership::WorkerOwned,
        max_depth: crate::indexer::MaxDepth::unlimited(),
        follow_links: false,
    };
    let mut responses = Vec::new();

    process_index_request(request, &|| false, |response| responses.push(response));

    assert!(matches!(
        responses.as_slice(),
        [WorkerResponse::IndexFailed { request_id: 7, .. }]
    ));
}

#[test]
fn tc_162_stale_filelist_discovery_emits_no_response_and_latest_request_proceeds_regression() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let temp = TestTempDir::new("stale-filelist-discovery");
    fs::write(temp.path.join("neighbor.txt"), "neighbor").expect("write fixture");
    let request = |request_id| IndexRequest {
        reload_ignore: None,
        filelist_root: Default::default(),
        request_id,
        root: temp.path.clone(),
        include_files: true,
        include_dirs: false,
        source: TuiSource::Auto,
        filelist_discovery: FileListDiscoveryOwnership::WorkerOwned,
        max_depth: crate::indexer::MaxDepth::unlimited(),
        follow_links: false,
    };
    let checks = AtomicUsize::new(0);
    let mut stale_responses = Vec::new();

    process_index_request(
        request(70),
        &|| checks.fetch_add(1, Ordering::SeqCst) > 1,
        |response| stale_responses.push(response),
    );

    assert!(stale_responses.is_empty());

    let mut latest_responses = Vec::new();
    process_index_request(request(71), &|| false, |response| {
        latest_responses.push(response)
    });
    assert!(latest_responses.iter().any(|response| matches!(
        response,
        WorkerResponse::IndexedFinished { request_id: 71, .. }
    )));
}

#[test]
fn tc_162_initial_filelist_discovery_is_consumed_without_rescan_regression() {
    let temp = TestTempDir::new("initial-filelist-discovery-owned");
    fs::write(temp.path.join("listed.txt"), "listed").expect("write listed fixture");
    let discovered = temp.path.join("startup-discovered.txt");
    fs::write(&discovered, "listed.txt\n").expect("write injected FileList");
    let request = IndexRequest {
        reload_ignore: None,
        filelist_root: Default::default(),
        request_id: 72,
        root: temp.path.clone(),
        include_files: true,
        include_dirs: false,
        source: TuiSource::FileList,
        filelist_discovery: FileListDiscoveryOwnership::Completed(Some(discovered)),
        max_depth: crate::indexer::MaxDepth::unlimited(),
        follow_links: false,
    };
    let mut responses = Vec::new();

    process_index_request(request, &|| false, |response| responses.push(response));

    assert!(responses.iter().any(|response| matches!(
        response,
        WorkerResponse::IndexedBatch { entries, .. }
            if entries.iter().any(|entry| entry.path.ends_with("listed.txt"))
    )));
    assert!(responses.iter().any(|response| matches!(
        response,
        WorkerResponse::IndexedFinished {
            request_id: 72,
            root_filelist: Some(RootFileList::Text(_)),
            ..
        }
    )));
}

#[test]
fn tc_162_startup_discovery_ownership_is_source_specific_regression() {
    use std::cell::Cell;

    let root = Path::new("fixture");
    for source in [TuiSource::Auto, TuiSource::Walker] {
        let calls = Cell::new(0);
        let ownership = initial_filelist_discovery_with(root, source, |_| {
            calls.set(calls.get() + 1);
            None
        })
        .expect("worker-owned source");
        assert!(matches!(ownership, FileListDiscoveryOwnership::WorkerOwned));
        assert_eq!(calls.get(), 0, "{source:?} must not discover on main");
    }

    let expected = root.join("FileList.txt");
    let calls = Cell::new(0);
    let ownership = initial_filelist_discovery_with(root, TuiSource::FileList, |_| {
        calls.set(calls.get() + 1);
        Some(expected.clone())
    })
    .expect("required FileList preflight");
    assert!(matches!(
        ownership,
        FileListDiscoveryOwnership::Completed(Some(path)) if path == expected
    ));
    assert_eq!(calls.get(), 1);

    let error = initial_filelist_discovery_with(root, TuiSource::FileList, |_| None)
        .expect_err("required FileList must fail before terminal ownership");
    assert!(error.to_string().contains("FileList was required"));
}

#[test]
fn tc_162_explicit_walker_performs_zero_filelist_discovery_regression() {
    let temp = TestTempDir::new("explicit-walker-no-filelist-discovery");
    fs::write(temp.path.join("walked.txt"), "walked").expect("write walker fixture");
    fs::write(temp.path.join("FileList.txt"), "walked.txt\n").expect("write ignored FileList");
    let request = IndexRequest {
        reload_ignore: None,
        filelist_root: Default::default(),
        request_id: 73,
        root: temp.path.clone(),
        include_files: true,
        include_dirs: false,
        source: TuiSource::Walker,
        filelist_discovery: FileListDiscoveryOwnership::WorkerOwned,
        max_depth: crate::indexer::MaxDepth::unlimited(),
        follow_links: false,
    };
    let mut responses = Vec::new();

    process_index_request(request, &|| false, |response| responses.push(response));

    assert!(responses.iter().any(|response| matches!(
        response,
        WorkerResponse::IndexedFinished {
            request_id: 73,
            root_filelist: None,
            ..
        }
    )));

    let mut state = TuiState::new("");
    state.root = temp.path.clone();
    state.runtime_options.source = TuiSource::Walker;
    state.active_index_request = Some((73, temp.path.clone()));
    apply_worker_response(
        &mut state,
        WorkerResponse::IndexedFinished {
            request_id: 73,
            root: temp.path.clone(),
            root_filelist: None,
        },
    )
    .expect("apply explicit Walker finish");
    assert!(!state.root_filelist_known);
}

#[test]
fn tc_162_tui_walker_uses_runtime_adaptive_limits_and_reports_cap_before_finish() {
    let temp = TestTempDir::new("walker-runtime-limits");
    for name in ["one.txt", "two.txt", "three.txt"] {
        fs::write(temp.path.join(name), name).expect("write walker fixture");
    }
    let request = IndexRequest {
        reload_ignore: None,
        filelist_root: Default::default(),
        request_id: 8,
        root: temp.path.clone(),
        include_files: true,
        include_dirs: false,
        source: TuiSource::Walker,
        filelist_discovery: FileListDiscoveryOwnership::WorkerOwned,
        max_depth: crate::indexer::MaxDepth::unlimited(),
        follow_links: false,
    };
    let config = RuntimeConfig {
        walker_max_entries: 1,
        developer: DeveloperRuntimeConfig {
            walker_adaptive_initial_limit: Some(1),
            walker_adaptive_max_limit: Some(1),
            ..DeveloperRuntimeConfig::default()
        },
        ..RuntimeConfig::default()
    };
    let mut responses = Vec::new();

    process_index_request_with_config(request, &config, &|| false, |response| {
        responses.push(response)
    });

    let emitted = responses
        .iter()
        .map(|response| match response {
            WorkerResponse::IndexedBatch { entries, .. } => entries.len(),
            _ => 0,
        })
        .sum::<usize>();
    let truncated = responses
        .iter()
        .position(|response| {
            matches!(
                response,
                WorkerResponse::IndexTruncated {
                    request_id: 8,
                    limit: 1,
                    ..
                }
            )
        })
        .expect("truncation response");
    let finished = responses
        .iter()
        .position(|response| {
            matches!(
                response,
                WorkerResponse::IndexedFinished { request_id: 8, .. }
            )
        })
        .expect("finished response");

    assert_eq!(emitted, 1);
    assert!(truncated < finished);
}

#[test]
fn tc_180_tui_index_request_applies_max_depth() {
    let temp = TestTempDir::new("max-depth");
    let child = temp.path.join("child");
    let grandchild = child.join("grandchild");
    fs::create_dir_all(&grandchild).expect("create depth fixture");
    fs::write(child.join("visible.txt"), "visible").expect("write visible");
    fs::write(grandchild.join("hidden.txt"), "hidden").expect("write hidden");
    let request = IndexRequest {
        reload_ignore: None,
        filelist_root: Default::default(),
        request_id: 180,
        root: temp.path.clone(),
        include_files: true,
        include_dirs: true,
        source: TuiSource::Walker,
        filelist_discovery: FileListDiscoveryOwnership::WorkerOwned,
        max_depth: crate::indexer::MaxDepth::limited(2).expect("valid depth"),
        follow_links: false,
    };
    let mut responses = Vec::new();

    process_index_request(request, &|| false, |response| responses.push(response));

    let emitted = responses
        .iter()
        .filter_map(|response| match response {
            WorkerResponse::IndexedBatch { entries, .. } => Some(entries),
            _ => None,
        })
        .flatten()
        .collect::<Vec<_>>();
    assert!(emitted
        .iter()
        .any(|entry| entry.path.ends_with("visible.txt")));
    assert!(!emitted
        .iter()
        .any(|entry| entry.path.ends_with("hidden.txt")));
}

#[test]
fn tc_162_candidate_batches_append_without_cloning_existing_paths() {
    let mut candidates = CandidateBatches::default();
    candidates.push(vec![PathBuf::from("first.txt").into()]);
    let search_snapshot = candidates.snapshot();
    let first_batch = Arc::clone(&search_snapshot[0].entries);

    candidates.push(vec![PathBuf::from("second.txt").into()]);

    assert_eq!(candidates.len(), 2);
    assert!(Arc::ptr_eq(&first_batch, &candidates.snapshot()[0].entries));
}

#[test]
fn tc_162_disconnected_index_dispatch_releases_the_ignored_rules() {
    let mut state = TuiState::new("");
    state.ignore_source = Some(crate::ignore_list::IgnoreSource::Auto);
    let (tx, rx) = latest_request();
    drop(rx);
    let result = state.dispatch_current_index(&tx, &TuiIndexFreshness::new());
    assert!(result.is_err());
    assert_eq!(Arc::strong_count(&state.ignore_terms), 1);
}

#[test]
fn tc_162_superseded_requests_release_the_waiting_snapshot_before_worker_wakes() {
    let (tx, rx) = latest_request();
    let old = Arc::new(1);
    tx.send(Arc::clone(&old)).unwrap();
    for id in 2..=1000 {
        tx.send(Arc::new(id)).unwrap();
    }
    assert_eq!(Arc::strong_count(&old), 1);
    assert_eq!(*rx.recv_timeout(EVENT_POLL).unwrap(), 1000);
    assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
    drop(rx);
    assert!(tx.send(Arc::new(1001)).is_err());
}

#[test]
fn tc_162_worker_response_drain_respects_per_tick_budget() {
    let (tx, rx) = mpsc::channel();
    for value in 0..=MAX_WORKER_RESPONSES_PER_TICK {
        tx.send(value).expect("queue response");
    }

    let drained = take_ready_responses(&rx, MAX_WORKER_RESPONSES_PER_TICK);

    assert_eq!(drained.len(), MAX_WORKER_RESPONSES_PER_TICK);
    assert_eq!(rx.try_recv(), Ok(MAX_WORKER_RESPONSES_PER_TICK));
}

#[test]
fn tc_162_query_editor_supports_delete_home_end_and_unicode_paste() {
    let mut state = TuiState::new("ab");
    handle_key(&mut state, KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    insert_paste(&mut state, "界🙂");
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE),
    );
    handle_key(&mut state, KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
    );

    assert_eq!(state.query, "界🙂");
    assert_eq!(state.query_cursor, 2);
}

#[test]
fn tc_162_page_navigation_uses_dynamic_viewport_rows() {
    let mut state = TuiState::new("");
    state.results = test_rows(
        (0..20)
            .map(|index| (PathBuf::from(format!("{index}.txt")), 1.0))
            .collect(),
    );
    state.viewport_rows = 5;

    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
    );
    assert_eq!(state.selected, 5);
    assert_eq!(state.offset, 1);
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
    );
    assert_eq!(state.selected, 0);
    assert_eq!(state.offset, 0);
}

#[test]
fn tc_162_redraw_respects_emoji_sequences_and_variation_selectors() {
    let mut state = TuiState::new("");
    let mut display = DisplayCache::default();
    let mut output = Vec::new();
    state.status = "ABCD".into();
    display
        .draw_at(&mut output, &mut state, false, 4, 3)
        .unwrap();
    for (status, painted) in [("👩‍💻", "👩‍💻  "), ("ABCD", "ABCD"), ("abc❤️", "abc ")]
    {
        state.status = status.into();
        output.clear();
        display
            .draw_at(&mut output, &mut state, false, 4, 3)
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&output),
            format!("\x1b[?2026h\x1b[3;1H{painted}\x1b[?2026l")
        );
    }
    assert_eq!(clip_to_width("👩‍💻abc", 3), "👩‍💻a");
    assert_eq!(clip_to_width("a❤️", 2), "a");
    state.query = "abc👩‍💻".into();
    state.query_cursor = state.query.chars().count();
    assert_eq!(query_line_for_width(&state, 5), "> 👩‍💻│");
}

#[test]
fn tc_162_unicode_clipping_uses_terminal_column_width() {
    assert_eq!(clip_to_width("a界b", 3), "a界");
    assert_eq!(clip_to_width("a界b", 2), "a");
    assert_eq!(clip_to_width("e\u{301}x", 1), "e\u{301}");
    assert_eq!(clip_to_width("a\u{1b}b", 3), "a�b");

    let mut state = TuiState::new("abcdefghijk");
    state.query_cursor = 10;
    let query_line = query_line_for_width(&state, 8);
    assert!(query_line.contains('│'));
    assert!(
        query_line
            .chars()
            .map(|ch| UnicodeWidthChar::width(ch).unwrap_or(0))
            .sum::<usize>()
            <= 8
    );
}

#[test]
fn tc_162_preview_toggle_collapse_and_reexpansion_preserve_preference() {
    let mut state = TuiState::new("");
    state.results = test_rows(vec![(PathBuf::from("selected.txt"), 1.0)]);

    assert!(update_preview_visibility(
        &mut state,
        PREVIEW_MIN_WIDTH,
        PREVIEW_MIN_HEIGHT
    ));
    assert!(state.preview_visible);
    assert!(state.preview_preferred);

    let request = state
        .next_preview_request()
        .expect("visible preview request");
    assert_eq!(request.path, PathBuf::from("selected.txt"));
    assert_eq!(state.preview, "Loading preview...");

    assert!(!update_preview_visibility(
        &mut state,
        PREVIEW_MIN_WIDTH - 1,
        PREVIEW_MIN_HEIGHT
    ));
    assert!(!state.preview_visible);
    assert!(state.preview_preferred);
    assert!(state.preview.is_empty());

    assert!(update_preview_visibility(
        &mut state,
        PREVIEW_MIN_WIDTH,
        PREVIEW_MIN_HEIGHT
    ));
    assert!(state.preview_visible);
    assert!(state.preview_preferred);
    let expanded_request = state.next_preview_request().expect("re-expanded request");
    assert_ne!(expanded_request.request_id, request.request_id);

    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::ALT),
    );
    assert!(!state.preview_preferred);
    assert!(!state.preview_visible);
    assert!(state.preview.is_empty());
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::ALT),
    );
    assert!(state.preview_preferred);
    assert!(update_preview_visibility(
        &mut state,
        PREVIEW_MIN_WIDTH,
        PREVIEW_MIN_HEIGHT
    ));
    assert!(state.preview_visible);
    assert!(state.next_preview_request().is_some());
}

#[test]
fn tc_162_preview_response_requires_matching_request_root_and_path() {
    let mut state = TuiState::new("");
    state.root = PathBuf::from("root-a");
    state.results = test_rows(vec![
        (PathBuf::from("root-a/one.txt"), 1.0),
        (PathBuf::from("root-a/two.txt"), 1.0),
    ]);
    update_preview_visibility(&mut state, PREVIEW_MIN_WIDTH, PREVIEW_MIN_HEIGHT);
    let request = state.next_preview_request().expect("preview request");

    apply_preview_response(
        &mut state,
        request.request_id,
        Path::new("root-b"),
        &request.path,
        "wrong root".to_string(),
    );
    assert_eq!(state.preview, "Loading preview...");

    apply_preview_response(
        &mut state,
        request.request_id.wrapping_add(1),
        &request.root,
        &request.path,
        "wrong id".to_string(),
    );
    assert_eq!(state.preview, "Loading preview...");

    state.move_selection(1);
    apply_preview_response(
        &mut state,
        request.request_id,
        &request.root,
        &request.path,
        "stale path".to_string(),
    );
    assert_eq!(state.preview, "Loading preview...");

    let request = state
        .next_preview_request()
        .expect("replacement preview request");
    assert_eq!(state.preview, "Loading preview...");
    assert_ne!(request.request_id, 1);
    apply_preview_response(
        &mut state,
        request.request_id,
        &request.root,
        &request.path,
        "fresh preview".to_string(),
    );
    assert_eq!(state.preview, "fresh preview");
}

#[test]
fn tc_162_preview_request_clears_content_without_selection() {
    let mut state = TuiState::new("");
    update_preview_visibility(&mut state, PREVIEW_MIN_WIDTH, PREVIEW_MIN_HEIGHT);
    state.preview = "stale".to_string();
    state.active_preview_request = Some(PreviewRequestIdentity {
        request_id: 9,
        root: PathBuf::from("root"),
        path: PathBuf::from("root/old.txt"),
    });

    assert!(state.next_preview_request().is_none());
    assert!(state.preview.is_empty());
    assert!(state.active_preview_request.is_none());
}

#[test]
fn tc_162_preview_uses_shared_text_builder_for_file_binary_and_error() {
    let root = std::env::temp_dir().join(format!(
        "flistwalker-cli-preview-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    std::fs::create_dir_all(&root).expect("create preview fixture");
    let text = root.join("text.txt");
    let binary = root.join("binary.bin");
    std::fs::write(&text, "preview text").expect("write text fixture");
    std::fs::write(&binary, [0, 159, 146, 150]).expect("write binary fixture");

    assert!(build_preview_text_with_kind(&root, true).contains("Directory:"));
    assert!(build_preview_text_with_kind(&text, false).contains("preview text"));
    assert!(build_preview_text_with_kind(&binary, false).contains("<binary or unreadable file>"));
    assert!(
        build_preview_text_with_kind(&root.join("missing.txt"), false)
            .contains("<binary or unreadable file>")
    );

    std::fs::remove_dir_all(root).expect("remove preview fixture");
}

#[test]
fn tc_162_preview_pane_clips_unicode_and_control_text() {
    let mut state = TuiState::new("");
    state.preview = "界界\u{1b}x\nsecond".to_string();
    let mut output = Vec::new();

    render_preview_pane(&mut output, &state, 60, 100, PREVIEW_MIN_HEIGHT)
        .expect("render preview pane");

    let rendered = String::from_utf8_lossy(&output);
    assert!(rendered.contains("Preview"));
    assert!(rendered.contains('�'));
    assert!(!rendered.contains("\u{1b}x"));
}

#[test]
fn tc_162_delayed_preview_worker_cleanup_uses_the_bounded_wait() {
    let (done_tx, done_rx) = mpsc::channel();
    let handle = thread::Builder::new()
        .name("flistwalker-cli-preview-delayed-test".to_string())
        .spawn(move || {
            thread::sleep(Duration::from_millis(500));
            let _ = done_tx.send(());
        })
        .expect("start delayed preview worker");

    let started = Instant::now();
    let observation = finish_worker(handle, done_rx);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(450),
        "preview cleanup exceeded the bounded wait: {elapsed:?}; receive={:?}, receive_elapsed={:?}, join_elapsed={:?}",
        observation.receive_result,
        observation.receive_elapsed,
        observation.join_elapsed,
    );
}

#[test]
fn tc_162_worker_cleanup_observation_distinguishes_done_and_disconnect() {
    for completed in [true, false] {
        let (done_tx, done_rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            if completed {
                done_tx.send(()).expect("send completion");
            }
        });
        // Join in the fixture first so this diagnostic test has no timing oracle.
        handle.join().expect("fixture exits");
        let handle = thread::spawn(|| {});
        let observation = finish_worker(handle, done_rx);
        assert_eq!(observation.receive_result.is_ok(), completed);
        assert_eq!(observation.join_elapsed.is_some(), completed);
        if !completed {
            assert_eq!(
                observation.receive_result,
                Err(mpsc::RecvTimeoutError::Disconnected)
            );
        }
    }
}

#[test]
fn tc_162_worker_cleanup_observation_distinguishes_timeout() {
    let (done_tx, done_rx) = mpsc::channel();
    let handle = thread::spawn(|| {});
    // Retain the sender until after the call: no message and no disconnect.
    let observation = finish_worker(handle, done_rx);
    drop(done_tx);
    assert_eq!(
        observation.receive_result,
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    assert!(observation.join_elapsed.is_none());
}

fn history_state(entries: &[&str], query: &str) -> TuiState {
    let mut state = TuiState::new(query);
    state.history_enabled = true;
    state.history_entries = entries.iter().map(|entry| (*entry).to_string()).collect();
    state.viewport_rows = 1;
    state
}

#[test]
fn tc_162_history_overlay_orders_recent_entries_and_filters_fuzzily() {
    let mut state = history_state(&["old", "alpha", "beta"], "draft");
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
    );
    let history = state.history.as_ref().expect("history overlay");
    assert_eq!(history.draft_query, "draft");
    assert_eq!(history.results, vec!["draft", "beta", "alpha", "old"]);

    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
    );
    let history = state.history.as_ref().expect("filtered history overlay");
    assert_eq!(history.filter, "p");
    assert_eq!(history.results, vec!["alpha"]);
}

#[test]
fn tc_162_history_filter_supports_enabled_emacs_editing_and_disabled_noop() {
    let mut enabled = history_state(&["alpha beta", "alpha"], "draft");
    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
    );
    insert_paste(&mut enabled, "alpha beta");
    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
    );
    assert_eq!(
        enabled.history.as_ref().expect("history overlay").filter,
        "alpha "
    );
    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
    );
    assert_eq!(
        enabled.history.as_ref().expect("history overlay").filter,
        "alpha beta"
    );
    handle_key(
        &mut enabled,
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
    );
    assert_eq!(
        enabled
            .history
            .as_ref()
            .expect("history overlay")
            .filter_cursor,
        0
    );

    let mut disabled = history_state(&["alpha"], "draft");
    handle_key(
        &mut disabled,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
    );
    insert_paste(&mut disabled, "alpha");
    disabled.emacs_keybindings_enabled = false;
    handle_key(
        &mut disabled,
        KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
    );
    assert_eq!(
        disabled.history.as_ref().expect("history overlay").filter,
        "alpha"
    );
}

#[test]
fn tc_162_history_overlay_accept_cancel_navigation_and_paste_contract() {
    let mut state = history_state(&["one", "two", "three"], "draft");
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
    );
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
    );
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
    );
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::ALT),
    );
    assert!(
        state
            .history
            .as_ref()
            .expect("history overlay")
            .filter
            .is_empty(),
        "side-effect chords must not edit the history filter"
    );
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
    );
    assert_eq!(state.history.as_ref().expect("history overlay").selected, 1);
    handle_key(&mut state, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
    assert_eq!(state.history.as_ref().expect("history overlay").selected, 0);
    insert_paste(&mut state, "tw");
    assert_eq!(
        state.history.as_ref().expect("history overlay").results,
        vec!["two"]
    );
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ),
        KeyAction::HistoryApplied
    ));
    assert!(state.history.is_none());
    assert_eq!(state.query, "two");
    assert!(state.last_query_change.is_some());

    state.query = "draft again".to_string();
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
    );
    insert_paste(&mut state, "x");
    handle_key(&mut state, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(state.history.is_none());
    assert_eq!(state.query, "draft again");

    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
    );
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
    );
    assert!(state.history.is_none());
    assert_eq!(state.query, "draft again");
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
    );
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
        ),
        KeyAction::Cancel
    ));
}

#[test]
fn tc_162_history_disabled_ctrl_r_is_a_silent_noop() {
    let mut state = TuiState::new("draft");
    state.status = "Ready".to_string();
    state.dirty = false;

    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL)
        ),
        KeyAction::Continue
    ));
    assert!(state.history.is_none());
    assert_eq!(state.query, "draft");
    assert_eq!(state.status, "Ready");
    assert!(!state.dirty);
    assert!(enqueue_history_delta(None, " trimmed ").is_ok());
}

#[test]
fn tc_162_history_open_commits_draft_as_the_most_recent_delta() {
    let mut state = history_state(&["first", "draft", "second"], " draft ");

    let action = handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
    );

    assert!(matches!(action, KeyAction::HistoryOpened(Some(ref query)) if query == "draft"));
    assert_eq!(state.history_entries, vec!["first", "second", "draft"]);
    assert_eq!(
        state
            .history
            .as_ref()
            .expect("history overlay")
            .results
            .first(),
        Some(&"draft".to_string())
    );
}

#[test]
fn tc_162_help_overlay_has_precedence_and_ctrl_g_only_closes_it() {
    let mut state = history_state(&["prior"], "draft");
    state.pinned.push(PathBuf::from("pinned.txt"));
    state.preview_preferred = true;

    handle_key(&mut state, KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
    assert_eq!(state.help, Some(HelpContext::Normal));
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
    );
    handle_key(&mut state, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('p'), KeyModifiers::ALT),
    );
    assert_eq!(state.query, "draft");
    assert_eq!(state.pinned, vec![PathBuf::from("pinned.txt")]);
    assert!(state.preview_preferred);

    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
    );
    assert!(state.help.is_none());
    assert_eq!(state.query, "draft");
    assert_eq!(state.pinned, vec![PathBuf::from("pinned.txt")]);

    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
    );
    assert!(state.query.is_empty());
    assert!(state.pinned.is_empty());
}

#[test]
fn tc_162_help_from_history_restores_history_and_ctrl_c_exits_tui() {
    let mut state = history_state(&["prior"], "draft");
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
    );
    insert_paste(&mut state, "pr");
    let filter = state
        .history
        .as_ref()
        .expect("history overlay")
        .filter
        .clone();

    handle_key(&mut state, KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
    assert_eq!(state.help, Some(HelpContext::History));
    insert_paste(&mut state, "ignored");
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    assert!(state.help.is_none());
    assert_eq!(
        state.history.as_ref().expect("history overlay").filter,
        filter
    );

    handle_key(&mut state, KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
        ),
        KeyAction::Cancel
    ));
}

#[test]
fn tc_162_help_and_history_overlays_clear_the_full_terminal() {
    let history = HistoryOverlay {
        draft_query: String::new(),
        filter: String::new(),
        filter_cursor: 0,
        results: vec!["entry".to_string()],
        selected: 0,

        offset: 0,
    };
    for show_history in [true, false] {
        let mut state = TuiState::new("");
        state.preview_preferred = true;
        state.preview = "private preview".into();
        let mut display = DisplayCache::default();
        let mut output = Vec::new();
        display
            .draw_at(&mut output, &mut state, true, 120, 24)
            .unwrap();
        assert!(String::from_utf8_lossy(&output).contains("private preview"));
        output.clear();
        if show_history {
            state.history = Some(history.clone());
        } else {
            state.help = Some(HelpContext::Normal);
        }
        display
            .draw_at(&mut output, &mut state, true, 120, 24)
            .unwrap();
        assert!(
            output.windows(4).any(|window| window == b"\x1b[2J"),
            "overlay must clear terminal before rendering"
        );
        assert!(!String::from_utf8_lossy(&output).contains("private preview"));
        output.clear();
        state.status = "Indexing...".into();
        display
            .draw_at(&mut output, &mut state, true, 120, 24)
            .unwrap();
        assert!(output.is_empty());
        state.history = None;
        state.help = None;
        display
            .draw_at(&mut output, &mut state, true, 120, 24)
            .unwrap();
        assert!(String::from_utf8_lossy(&output).contains("private preview"));
    }
}

#[test]
fn tc_162_help_overlay_matches_emacs_runtime_config() {
    let mut enabled_output = Vec::new();
    render_help_overlay(
        &mut enabled_output,
        HelpContext::Normal,
        true,
        true,
        100,
        10,
        &mut 0,
    )
    .expect("render enabled help");
    let enabled_text = String::from_utf8_lossy(&enabled_output);
    assert!(enabled_text.contains("Ctrl+N"));
    assert!(enabled_text.contains("Ctrl+G"));
    assert!(enabled_text.contains("Ctrl+R"));

    let mut disabled_output = Vec::new();
    render_help_overlay(
        &mut disabled_output,
        HelpContext::Normal,
        false,
        true,
        100,
        10,
        &mut 0,
    )
    .expect("render disabled help");
    let disabled_text = String::from_utf8_lossy(&disabled_output);
    assert!(disabled_text.contains("Emacs shortcuts disabled"));
    assert!(!disabled_text.contains("Ctrl+N"));
    assert!(!disabled_text.contains("Ctrl+G"));
    assert!(!disabled_text.contains("Ctrl+R"));

    let options = OptionsOverlay {
        draft: TuiRuntimeOptions {
            include_files: true,
            include_dirs: true,
            regex: false,
            ignore_case: false,
            ignore_enabled: true,
            source: TuiSource::Walker,
        },
        selected: 0,
    };
    let history = HistoryOverlay {
        draft_query: String::new(),
        filter: String::new(),
        filter_cursor: 0,
        results: Vec::new(),
        selected: 0,
        offset: 0,
    };
    let mut overlay_outputs = vec![Vec::new(); 5];
    render_options_overlay(&mut overlay_outputs[0], &options, false, 120, 8)
        .expect("render disabled options");
    render_sort_picker(
        &mut overlay_outputs[1],
        &SortPicker { selected: 0 },
        false,
        120,
        8,
    )
    .expect("render disabled sort");
    render_root_picker(
        &mut overlay_outputs[2],
        &RootPicker { selected: 0 },
        &[PathBuf::from("root")],
        false,
        120,
        8,
    )
    .expect("render disabled roots");
    render_filelist_confirmation(
        &mut overlay_outputs[3],
        &FileListConfirmation::Mode {
            propagate_to_ancestors: false,
        },
        false,
        120,
        8,
    )
    .expect("render disabled FileList confirmation");
    render_history_overlay(&mut overlay_outputs[4], &history, false, 120, 8, true)
        .expect("render disabled history");
    for output in overlay_outputs {
        assert!(!String::from_utf8_lossy(&output).contains("Ctrl+G"));
    }
}

#[test]
fn tc_162_f2_options_and_f3_sort_overlays_have_precedence_without_side_effects() {
    let mut state = TuiState::new("draft");
    state.results = test_rows(vec![(PathBuf::from("selected.txt"), 1.0)]);
    state.pinned.push(PathBuf::from("pinned.txt"));

    handle_key(&mut state, KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE));
    assert!(state.options_overlay.is_some());
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)
        ),
        KeyAction::Continue
    ));
    assert_eq!(state.query, "draft");
    assert_eq!(state.pinned, vec![PathBuf::from("pinned.txt")]);
    handle_key(&mut state, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

    handle_key(&mut state, KeyEvent::new(KeyCode::F(3), KeyModifiers::NONE));
    assert!(state.sort_picker.is_some());
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ),
        KeyAction::Continue
    ));
    assert_eq!(state.sort_mode, SearchSortMode::Score);
}

#[test]
fn tc_162_tui_sort_picker_has_all_shared_modes_and_query_resets_score() {
    assert_eq!(SORT_MODES.len(), 11);
    assert_eq!(SORT_MODES[0], SearchSortMode::Score);
    assert_eq!(SORT_MODES[10], SearchSortMode::SizeAsc);
    let mut state = TuiState::new("draft");
    state.sort_mode = SearchSortMode::SizeDesc;

    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
    );

    assert_eq!(state.sort_mode, SearchSortMode::Score);
}

#[test]
fn tc_162_tui_options_reindex_only_for_scope_or_source_changes() {
    let base = TuiRuntimeOptions::from_startup(&CliTuiOptions {
        initial_query: String::new(),
        limit: 10,
        max_depth: crate::indexer::MaxDepth::unlimited(),
        follow_links: false,
        absolute: false,
        print0: false,
        include_files: true,
        include_dirs: true,
        use_filelist: true,
        require_filelist: false,
        regex: false,
        ignore_case: false,
        ignore_enabled: true,
        ignore_terms: vec!["ignored".to_string()],
        sort_mode: SearchSortMode::Score,
        color_enabled: true,
    });
    let mut search_only = base;
    search_only.regex = true;
    search_only.ignore_case = true;
    search_only.ignore_enabled = false;
    assert!(!option_change_requires_reindex(base, search_only));
    let mut reindex = base;
    reindex.include_files = false;
    assert!(option_change_requires_reindex(base, reindex));
    let mut source = base;
    source.source = TuiSource::Walker;
    assert!(option_change_requires_reindex(base, source));
}

#[test]
fn tc_162_options_never_disable_both_files_and_folders() {
    let mut overlay = OptionsOverlay {
        draft: TuiRuntimeOptions {
            include_files: true,
            include_dirs: false,
            regex: false,
            ignore_case: false,
            ignore_enabled: true,
            source: TuiSource::Auto,
        },
        selected: 0,
    };
    toggle_option(&mut overlay);
    assert!(overlay.draft.include_files);
    overlay.draft.include_dirs = true;
    toggle_option(&mut overlay);
    assert!(!overlay.draft.include_files);
    overlay.selected = 1;
    toggle_option(&mut overlay);
    assert!(overlay.draft.include_dirs);
}

#[test]
fn tc_162_stale_index_responses_are_discarded_by_identity() {
    let mut state = TuiState::new("");
    state.active_index_request = Some((2, PathBuf::from("root-b")));
    apply_worker_response(
        &mut state,
        WorkerResponse::IndexTruncated {
            request_id: 1,
            root: PathBuf::from("root-a"),
            limit: 3,
        },
    )
    .expect("stale truncation ignored");
    assert_eq!(state.index_truncated_limit, None);
    apply_worker_response(
        &mut state,
        WorkerResponse::IndexedBatch {
            request_id: 1,
            root: PathBuf::from("root-a"),
            entries: vec![PathBuf::from("stale.txt").into()],
        },
    )
    .expect("stale response ignored");
    assert_eq!(state.entries.len(), 0);
    apply_worker_response(
        &mut state,
        WorkerResponse::IndexedBatch {
            request_id: 2,
            root: PathBuf::from("root-b"),
            entries: vec![PathBuf::from("fresh.txt").into()],
        },
    )
    .expect("fresh response accepted");
    assert_eq!(state.entries.len(), 1);
    assert_eq!(
        state.entries.snapshot()[0].as_ref(),
        [PathBuf::from("fresh.txt")]
    );
    apply_worker_response(
        &mut state,
        WorkerResponse::IndexTruncated {
            request_id: 2,
            root: PathBuf::from("root-b"),
            limit: 5,
        },
    )
    .expect("fresh truncation accepted");
    apply_worker_response(
        &mut state,
        WorkerResponse::IndexedFinished {
            request_id: 2,
            root: PathBuf::from("root-b"),
            root_filelist: None,
        },
    )
    .expect("fresh finish accepted");
    assert!(state.status.contains("Walker capped at 5 entries"));
    assert_eq!(state.index_truncated_limit, Some(5));

    state.root = PathBuf::from("root-b");
    state.active_search_request_id = Some(9);
    let options = state.runtime_options.search_options(state.sort_mode);
    apply_worker_response(
        &mut state,
        WorkerResponse::Searched {
            request_id: 9,
            root: PathBuf::from("root-b"),
            query: String::new(),
            options,
            results: test_rows(vec![(PathBuf::from("fresh.txt"), 1.0)]),
            error: None,
        },
    )
    .expect("search response accepted");
    assert!(state.status.contains("Walker capped at 5 entries"));
}

#[test]
fn tc_155_tui_regex_inline_case_preserves_original_basename() {
    let mut state = TuiState::new("name:(?-i)ABC");
    state.runtime_options.regex = true;
    state.runtime_options.ignore_case = true;
    let root = PathBuf::from("root");
    state.entries.push(vec![
        root.join("ABC.txt").into(),
        root.join("abc.txt").into(),
    ]);
    let (results, error) = search(
        &state.next_search_request(root.clone(), 2),
        &mut SearchPrefixCache::default(),
        &mut TuiSearchSnapshotCache::default(),
    );
    assert!(error.is_none());
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, root.join("ABC.txt"));
}

#[test]
fn tc_162_tui_search_applies_ignore_in_worker_snapshot_and_sorts_before_limit() {
    let entries = Arc::new(vec![CandidateBatch::from(vec![
        PathBuf::from("root/zeta.txt"),
        PathBuf::from("root/ignored.txt"),
        PathBuf::from("root/alpha.txt"),
    ])]);
    let mut cache = SearchPrefixCache::default();
    let request = SearchRequest {
        request_id: 1,
        query: String::new(),
        entries: Arc::clone(&entries),
        root: PathBuf::from("root"),
        limit: 2,
        options: SearchOptions {
            regex: false,
            ignore_case: false,
            ignore_enabled: true,
            sort_mode: SearchSortMode::NameAsc,
        },
        ignore_terms: Arc::new(vec!["ignored".to_string()].into()),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let mut snapshot_cache = TuiSearchSnapshotCache::default();
    let (results, error) = search(&request, &mut cache, &mut snapshot_cache);
    assert!(error.is_none());
    assert_eq!(
        results.iter().map(|(path, _)| path).collect::<Vec<_>>(),
        vec![
            &PathBuf::from("root/alpha.txt"),
            &PathBuf::from("root/zeta.txt")
        ],
        "Name sort must run over all non-ignored matches before limit"
    );

    let unignored = SearchRequest {
        options: SearchOptions {
            ignore_enabled: false,
            ..request.options
        },
        ..request
    };
    let (results, error) = search(&unignored, &mut cache, &mut snapshot_cache);
    assert!(error.is_none());
    assert_eq!(results.len(), 2);
    assert!(results
        .iter()
        .any(|(path, _)| path.ends_with("ignored.txt")));
}

#[test]
fn tui_search_reuses_candidate_projection_and_warms_prefix_cache_for_same_snapshot() {
    let paths = (0..1_000)
        .map(|index| {
            if index < 25 {
                PathBuf::from(format!("root/abcde-item-{index:04}.rs"))
            } else {
                PathBuf::from(format!("root/zzzz-item-{index:04}.rs"))
            }
        })
        .collect::<Vec<_>>();
    let entries = Arc::new(vec![CandidateBatch::from(paths)]);
    let make_request = |request_id, query: &str| SearchRequest {
        request_id,
        query: query.to_string(),
        entries: Arc::clone(&entries),
        root: PathBuf::from("root"),
        limit: 100,
        options: SearchOptions {
            regex: false,
            ignore_case: true,
            ignore_enabled: false,
            sort_mode: SearchSortMode::Score,
        },
        ignore_terms: Arc::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let mut prefix_cache = SearchPrefixCache::default();
    let mut snapshot_cache = TuiSearchSnapshotCache::default();

    let (seed, seed_error) = search_with_stats(
        &make_request(1, "abc"),
        &mut prefix_cache,
        &mut snapshot_cache,
    );
    assert!(seed_error.is_none());
    assert_eq!(seed.evaluated_candidate_count, 1_000);

    let (warm, warm_error) = search_with_stats(
        &make_request(2, "abcd"),
        &mut prefix_cache,
        &mut snapshot_cache,
    );
    assert!(warm_error.is_none());
    assert_eq!(
        warm.results.iter().map(|item| &item.0).collect::<Vec<_>>(),
        seed.results.iter().map(|item| &item.0).collect::<Vec<_>>()
    );
    assert_eq!(warm.evaluated_candidate_count, 25);
    assert_eq!(snapshot_cache.build_count(), 1);
}

#[test]
fn newer_tui_search_request_cancels_the_previous_request() {
    let mut state = TuiState::new("first");
    let first = state.next_search_request(PathBuf::from("root"), 100);
    state.query = "second".to_string();
    let second = state.next_search_request(PathBuf::from("root"), 100);

    assert!(first.cancel.load(Ordering::Acquire));
    assert!(!second.cancel.load(Ordering::Acquire));
}

#[test]
fn canceled_tui_candidate_projection_is_stopped_and_not_cached() {
    let request = SearchRequest {
        request_id: 1,
        query: "module".to_string(),
        entries: Arc::new(vec![CandidateBatch::from(
            (0..10_000)
                .map(|index| PathBuf::from(format!("root/module-{index:05}.rs")))
                .collect::<Vec<_>>(),
        )]),
        root: PathBuf::from("root"),
        limit: 100,
        options: SearchOptions {
            regex: false,
            ignore_case: true,
            ignore_enabled: false,
            sort_mode: SearchSortMode::Score,
        },
        ignore_terms: Arc::default(),
        cancel: Arc::new(AtomicBool::new(false)),
    };
    let checks = std::sync::atomic::AtomicUsize::new(0);
    let cancellation = || checks.fetch_add(1, Ordering::Relaxed) >= 1;
    let mut prefix_cache = SearchPrefixCache::default();
    let mut snapshot_cache = TuiSearchSnapshotCache::default();

    let result = search_with_stats_cancellable(
        &request,
        &mut prefix_cache,
        &mut snapshot_cache,
        &cancellation,
        None,
    );

    assert!(result.is_none());
    assert_eq!(snapshot_cache.build_count(), 0);
}

#[test]
fn request_cancel_skips_only_that_tui_search_while_shutdown_stops_the_worker() {
    let shutdown = AtomicBool::new(false);
    let request_cancel = AtomicBool::new(true);
    assert_eq!(
        search_publish_decision(&shutdown, &request_cancel),
        SearchPublishDecision::SkipRequest
    );

    shutdown.store(true, Ordering::Release);
    assert_eq!(
        search_publish_decision(&shutdown, &request_cancel),
        SearchPublishDecision::StopWorker
    );
}

#[test]
fn tc_163_disabled_startup_ignore_can_be_reenabled_without_reloading_terms() {
    let startup = CliTuiOptions {
        initial_query: String::new(),
        limit: 10,
        max_depth: crate::indexer::MaxDepth::unlimited(),
        follow_links: false,
        absolute: false,
        print0: false,
        include_files: true,
        include_dirs: true,
        use_filelist: true,
        require_filelist: false,
        regex: false,
        ignore_case: true,
        ignore_enabled: false,
        ignore_terms: vec!["ignored".to_string()],
        sort_mode: SearchSortMode::Score,
        color_enabled: true,
    };
    let mut runtime = TuiRuntimeOptions::from_startup(&startup);
    assert!(!runtime.ignore_enabled);

    runtime.ignore_enabled = true;
    let request = SearchRequest {
        request_id: 1,
        query: String::new(),
        entries: Arc::new(vec![CandidateBatch::from(vec![
            PathBuf::from("root/visible.txt"),
            PathBuf::from("root/ignored.txt"),
        ])]),
        root: PathBuf::from("root"),
        limit: 10,
        options: runtime.search_options(SearchSortMode::Score),
        ignore_terms: Arc::new(startup.ignore_terms.into()),
        cancel: Arc::new(AtomicBool::new(false)),
    };

    let (results, error) = search(
        &request,
        &mut SearchPrefixCache::default(),
        &mut TuiSearchSnapshotCache::default(),
    );

    assert!(error.is_none());
    assert_eq!(results.len(), 1);
    assert!(results[0].0.ends_with("visible.txt"));
}

#[test]
fn tc_162_newer_index_identity_supersedes_an_in_progress_request() {
    let freshness = TuiIndexFreshness::new();
    freshness.activate(1);
    assert!(freshness.is_current(1));

    freshness.activate(2);
    assert!(
        !freshness.is_current(1),
        "walker/FileList cancellation closure must stop the superseded request"
    );
    assert!(freshness.is_current(2));
}

#[test]
fn tc_162_applied_options_reset_sort_only_when_the_draft_changes() {
    let mut state = TuiState::new("query");
    state.sort_mode = SearchSortMode::SizeDesc;
    state.options_overlay = Some(OptionsOverlay {
        draft: state.runtime_options,
        selected: 0,
    });
    handle_options_key(
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    assert_eq!(state.sort_mode, SearchSortMode::SizeDesc);

    state.sort_mode = SearchSortMode::SizeDesc;
    let mut changed = state.runtime_options;
    changed.ignore_case = !changed.ignore_case;
    state.options_overlay = Some(OptionsOverlay {
        draft: changed,
        selected: 0,
    });
    handle_options_key(
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    assert_eq!(state.sort_mode, SearchSortMode::Score);
    assert!(state.active_search_request_id.is_none());
}

#[test]
fn tc_162_source_transition_clears_source_scoped_state_before_reindex() {
    let mut state = TuiState::new("");
    state.root = PathBuf::from("root");
    state.pinned.push(PathBuf::from("root/pinned.txt"));
    state.preview = "old preview".to_string();
    state.active_preview_request = Some(PreviewRequestIdentity {
        request_id: 3,
        root: state.root.clone(),
        path: PathBuf::from("root/old.txt"),
    });
    state.active_action_request = Some((4, PathBuf::from("root/old.txt")));
    state.source_changed_on_apply = true;
    let action_freshness = TuiActionFreshness::new();
    action_freshness.activate(4, &state.root);

    prepare_source_transition(&mut state, &action_freshness, Path::new("root"));

    assert!(state.pinned.is_empty());
    assert!(state.preview.is_empty());
    assert!(state.active_preview_request.is_none());
    assert!(state.active_action_request.is_none());
    assert!(!state.source_changed_on_apply);
    assert!(!action_freshness.is_current(4, Path::new("root")));
}

#[test]
fn tc_162_every_reindex_clears_current_preview_and_pending_search_without_clearing_pins() {
    let mut state = TuiState::new("");
    state.root = PathBuf::from("root");
    state.results = test_rows(vec![(PathBuf::from("root/current.txt"), 1.0)]);
    state.pinned.push(PathBuf::from("root/pinned.txt"));
    state.preview = "stale preview".to_string();
    state.active_preview_request = Some(PreviewRequestIdentity {
        request_id: 1,
        root: state.root.clone(),
        path: PathBuf::from("root/current.txt"),
    });
    state.active_search_request_id = Some(2);

    state.next_index_request(state.root.clone());

    assert!(state.results.is_empty());
    assert!(state.preview.is_empty());
    assert!(state.active_preview_request.is_none());
    assert!(state.active_search_request_id.is_none());
    assert_eq!(state.pinned, vec![PathBuf::from("root/pinned.txt")]);
}

#[test]
fn tc_162_root_picker_precedence_empty_state_and_small_viewport_are_safe() {
    let mut state = TuiState::new("query");
    state.results = test_rows(vec![(PathBuf::from("current.txt"), 1.0)]);
    handle_key(&mut state, KeyEvent::new(KeyCode::F(4), KeyModifiers::NONE));
    assert!(state.root_picker.is_some());
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL),
    );
    assert_eq!(state.query, "query");
    assert!(state.root_picker.is_some());
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
    );
    assert!(state.root_picker.is_none());

    let roots = (0..6)
        .map(|index| PathBuf::from(format!("root-{index}")))
        .collect::<Vec<_>>();
    let mut output = Vec::new();
    render_root_picker(
        &mut output,
        &RootPicker { selected: 5 },
        &roots,
        true,
        80,
        4,
    )
    .expect("render roots");
    assert!(String::from_utf8_lossy(&output).contains("> root-5"));
    let mut output = Vec::new();
    render_root_picker(&mut output, &RootPicker { selected: 0 }, &[], true, 80, 4)
        .expect("render empty roots");
    assert!(String::from_utf8_lossy(&output).contains("No saved roots"));
}

#[test]
fn tc_162_root_switch_clears_old_scope_before_new_index_and_preserves_query_options_history() {
    let mut state = TuiState::new("keep query");
    state.root = PathBuf::from("old-root");
    state.history_enabled = true;
    state.history_entries = vec!["history".to_string()];
    state.runtime_options.regex = true;
    state.results = test_rows(vec![(PathBuf::from("old-root/current.txt"), 1.0)]);
    state.pinned.push(PathBuf::from("old-root/pinned.txt"));
    state.preview = "old preview".to_string();
    state.active_search_request_id = Some(5);
    let freshness = TuiActionFreshness::new();
    freshness.activate(7, Path::new("old-root"));
    state.active_action_request = Some((7, PathBuf::from("old-root/current.txt")));

    state.prepare_root_switch(&freshness, PathBuf::from("new-root"));
    state.next_index_request(state.root.clone());

    assert_eq!(state.root, PathBuf::from("new-root"));
    assert!(state.results.is_empty());
    assert!(state.pinned.is_empty());
    assert!(state.preview.is_empty());
    assert!(state.active_search_request_id.is_none());
    assert!(state.active_action_request.is_none());
    assert_eq!(state.query, "keep query");
    assert!(state.runtime_options.regex);
    assert_eq!(state.history_entries, vec!["history"]);
    assert!(!freshness.is_current(7, Path::new("old-root")));
}

#[test]
fn tc_162_root_picker_selects_the_highlighted_root_and_refresh_keeps_pins() {
    let mut state = TuiState::new("");
    state.root = PathBuf::from("old-root");
    state.saved_roots = vec![PathBuf::from("first"), PathBuf::from("second")];
    state.root_picker = Some(RootPicker { selected: 1 });
    assert!(matches!(
        handle_root_picker_key(&mut state, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        KeyAction::SwitchRoot(ref root) if root == Path::new("second")
    ));
    state.pinned.push(PathBuf::from("old-root/pinned.txt"));
    state.results = test_rows(vec![(PathBuf::from("old-root/current.txt"), 1.0)]);
    state.next_index_request(state.root.clone());
    assert_eq!(state.pinned, vec![PathBuf::from("old-root/pinned.txt")]);
    assert!(state.results.is_empty());
}

#[test]
fn tc_162_options_overlay_keeps_headings_and_renders_items_below_them() {
    let overlay = OptionsOverlay {
        draft: TuiRuntimeOptions::from_startup(&CliTuiOptions {
            initial_query: String::new(),
            limit: 1,
            max_depth: crate::indexer::MaxDepth::unlimited(),
            follow_links: false,
            absolute: false,
            print0: false,
            include_files: true,
            include_dirs: true,
            use_filelist: true,
            require_filelist: false,
            regex: false,
            ignore_case: false,
            ignore_enabled: true,
            ignore_terms: Vec::new(),
            sort_mode: SearchSortMode::Score,
            color_enabled: true,
        }),
        selected: 0,
    };
    let mut output = Vec::new();
    render_options_overlay(&mut output, &overlay, true, 80, 5).expect("render options");
    let rendered = String::from_utf8_lossy(&output);
    assert!(rendered.contains("Options"));
    assert!(rendered.contains("Enter apply"));
    assert!(rendered.contains("\x1b[3;1H> Files:"), "{rendered:?}");
}

#[test]
fn tc_162_paste_is_confined_to_history_and_never_leaks_through_modal_overlays() {
    let mut state = TuiState::new("query");
    state.options_overlay = Some(OptionsOverlay {
        draft: state.runtime_options,
        selected: 0,
    });
    insert_paste(&mut state, " leaked");
    assert_eq!(state.query, "query");
    state.options_overlay = None;
    state.sort_picker = Some(SortPicker { selected: 0 });
    insert_paste(&mut state, " leaked");
    assert_eq!(state.query, "query");
    state.sort_picker = None;
    state.root_picker = Some(RootPicker { selected: 0 });
    insert_paste(&mut state, " leaked");
    assert_eq!(state.query, "query");
    state.root_picker = None;

    state.history_enabled = true;
    state.history_entries = vec!["history".to_string()];
    state.begin_history();
    insert_paste(&mut state, "hi");
    assert_eq!(state.history.as_ref().expect("history").filter, "hi");
}

#[test]
fn tc_162_root_switch_and_refresh_reset_sort_and_pending_search() {
    let freshness = TuiActionFreshness::new();
    let mut state = TuiState::new("");
    state.root = PathBuf::from("old-root");
    state.sort_mode = SearchSortMode::SizeDesc;
    state.active_search_request_id = Some(4);
    state.prepare_root_switch(&freshness, PathBuf::from("new-root"));
    assert_eq!(state.sort_mode, SearchSortMode::Score);
    assert!(state.active_search_request_id.is_none());

    state.sort_mode = SearchSortMode::NameDesc;
    state.active_search_request_id = Some(5);
    state.prepare_refresh();
    state.next_index_request(state.root.clone());
    assert_eq!(state.sort_mode, SearchSortMode::Score);
    assert!(state.active_search_request_id.is_none());
}

#[test]
fn tc_162_active_root_relative_output_is_prepared_after_terminal_cleanup() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let guard = TerminalGuard::start(
        FakeTerminalOps {
            calls: Rc::clone(&calls),
            fail_on: None,
        },
        Vec::<u8>::new(),
    )
    .expect("terminal setup");
    let active_root = PathBuf::from("active-root");
    let path = active_root.join("selected.txt");
    let selected = run_terminal_operation(guard, |_writer| Ok((path, active_root.clone())))
        .expect("terminal operation");
    calls.borrow_mut().push("stdout_output");
    assert_eq!(
        output_path_bytes(&selected.0, &selected.1, true, false),
        b"selected.txt"
    );
    let disable_raw = calls
        .borrow()
        .iter()
        .position(|call| *call == "disable_raw")
        .expect("raw cleanup");
    let stdout_output = calls
        .borrow()
        .iter()
        .position(|call| *call == "stdout_output")
        .expect("stdout output");
    assert!(disable_raw < stdout_output);
}

#[test]
fn tc_162_small_overlays_keep_source_and_size_selection_visible() {
    assert_eq!(overlay_window_start(5, 6, 2), 4);
    assert_eq!(overlay_window_start(8, 9, 2), 7);
    let options = OptionsOverlay {
        draft: TuiRuntimeOptions::from_startup(&CliTuiOptions {
            initial_query: String::new(),
            limit: 1,
            max_depth: crate::indexer::MaxDepth::unlimited(),
            follow_links: false,
            absolute: false,
            print0: false,
            include_files: true,
            include_dirs: true,
            use_filelist: true,
            require_filelist: false,
            regex: false,
            ignore_case: false,
            ignore_enabled: true,
            ignore_terms: Vec::new(),
            sort_mode: SearchSortMode::Score,
            color_enabled: true,
        }),
        selected: 5,
    };
    let mut output = Vec::new();
    render_options_overlay(&mut output, &options, true, 80, 4).expect("render options");
    assert!(String::from_utf8_lossy(&output).contains("> Source:"));
    let mut output = Vec::new();
    render_sort_picker(&mut output, &SortPicker { selected: 10 }, true, 80, 4)
        .expect("render sort");
    assert!(String::from_utf8_lossy(&output).contains("> Size (Small)"));
}

#[derive(Default)]
struct RecordingTuiActionBackend {
    calls: Mutex<Vec<(AuthorizedActionMode, PathBuf)>>,
    fail: bool,
}

impl AuthorizedActionBackend for RecordingTuiActionBackend {
    fn execute_or_open(&self, path: &Path) -> Result<()> {
        self.calls
            .lock()
            .expect("record action")
            .push((AuthorizedActionMode::ExecuteOrOpen, path.to_path_buf()));
        if self.fail {
            anyhow::bail!("raw executor path and failure detail")
        }
        Ok(())
    }

    fn reveal(&self, path: &Path) -> Result<()> {
        self.calls
            .lock()
            .expect("record action")
            .push((AuthorizedActionMode::Reveal, path.to_path_buf()));
        if self.fail {
            anyhow::bail!("raw executor path and failure detail")
        }
        Ok(())
    }
}

fn action_fixture(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "flistwalker-tui-action-{name}-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    std::fs::create_dir_all(root.join("folder")).expect("create action fixture");
    let current = root.join("current.txt");
    let pinned = root.join("folder").join("pinned.txt");
    std::fs::write(&current, "current").expect("write current");
    std::fs::write(&pinned, "pinned").expect("write pinned");
    (root, current, pinned)
}

#[test]
fn tc_164_tui_actions_snapshot_only_the_current_row_not_pins() {
    let (root, current, pinned) = action_fixture("current-only");
    let mut state = TuiState::new("");
    state.root = root.clone();
    state.results = test_rows(vec![(current.clone(), 1.0)]);
    state.pinned.push(pinned.clone());
    let freshness = TuiActionFreshness::new();
    let request = state
        .next_action_request(
            AuthorizedActionMode::ExecuteOrOpen,
            &freshness,
            Arc::new(AtomicBool::new(false)),
        )
        .expect("action request");
    assert_eq!(request.request.selected_targets, vec![current.clone()]);

    let backend = RecordingTuiActionBackend::default();
    let report = execute_authorized_action_request(&request.request, &freshness, &backend);
    assert_eq!(report.outcome, AuthorizedActionOutcome::Completed);
    let calls = backend.calls.lock().expect("calls");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, AuthorizedActionMode::ExecuteOrOpen);
    assert!(calls[0].1.ends_with("current.txt"));
    drop(calls);
    assert!(!backend
        .calls
        .lock()
        .expect("calls")
        .iter()
        .any(|(_, path)| path == &pinned));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn tc_164_tui_reveal_is_current_only_and_preauthorization_blocks_zero_calls() {
    let (root, current, _) = action_fixture("reveal-and-block");
    let freshness = TuiActionFreshness::new();
    freshness.activate(1, &root);
    let reveal = AuthorizedActionRequest::new_with_cancellation(
        1,
        root.clone(),
        vec![current.clone()],
        AuthorizedActionMode::Reveal,
        Arc::new(AtomicBool::new(false)),
    );
    let backend = RecordingTuiActionBackend::default();
    let report = execute_authorized_action_request(&reveal, &freshness, &backend);
    assert_eq!(report.outcome, AuthorizedActionOutcome::Completed);
    let calls = backend.calls.lock().expect("calls");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, AuthorizedActionMode::Reveal);
    assert!(calls[0]
        .1
        .ends_with(root.file_name().expect("fixture root name")));

    freshness.activate(2, &root);
    let outside = root
        .parent()
        .expect("fixture parent")
        .join("outside-action.txt");
    std::fs::write(&outside, "outside").expect("write outside");
    let blocked = AuthorizedActionRequest::new_with_cancellation(
        2,
        root.clone(),
        vec![outside.clone()],
        AuthorizedActionMode::ExecuteOrOpen,
        Arc::new(AtomicBool::new(false)),
    );
    let blocked_backend = RecordingTuiActionBackend::default();
    let report = execute_authorized_action_request(&blocked, &freshness, &blocked_backend);
    assert_eq!(report.outcome, AuthorizedActionOutcome::Blocked);
    assert!(blocked_backend.calls.lock().expect("calls").is_empty());
    let _ = std::fs::remove_file(outside);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn tc_164_tui_action_stale_cancel_and_executor_errors_are_safe() {
    let (root, current, _) = action_fixture("stale-cancel-error");
    let freshness = TuiActionFreshness::new();
    freshness.activate(1, &root);
    let cancellation = Arc::new(AtomicBool::new(false));
    let request = AuthorizedActionRequest::new_with_cancellation(
        1,
        root.clone(),
        vec![current.clone()],
        AuthorizedActionMode::ExecuteOrOpen,
        Arc::clone(&cancellation),
    );
    freshness.activate(2, &root);
    let backend = RecordingTuiActionBackend::default();
    let report = execute_authorized_action_request(&request, &freshness, &backend);
    assert_eq!(report.outcome, AuthorizedActionOutcome::Superseded);
    assert!(backend.calls.lock().expect("calls").is_empty());

    freshness.activate(3, &root);
    cancellation.store(true, Ordering::Release);
    let canceled = AuthorizedActionRequest::new_with_cancellation(
        3,
        root.clone(),
        vec![current.clone()],
        AuthorizedActionMode::ExecuteOrOpen,
        Arc::clone(&cancellation),
    );
    let report = execute_authorized_action_request(&canceled, &freshness, &backend);
    assert_eq!(report.outcome, AuthorizedActionOutcome::Canceled);
    assert!(backend.calls.lock().expect("calls").is_empty());

    let failing_backend = RecordingTuiActionBackend {
        calls: Mutex::default(),
        fail: true,
    };
    let active = AuthorizedActionRequest::new_with_cancellation(
        4,
        root.clone(),
        vec![current.clone()],
        AuthorizedActionMode::ExecuteOrOpen,
        Arc::new(AtomicBool::new(false)),
    );
    freshness.activate(4, &root);
    let report = execute_authorized_action_request(&active, &freshness, &failing_backend);
    assert_eq!(report.outcome, AuthorizedActionOutcome::Failed);
    assert_eq!(tui_action_status(&report), "Action failed: executor failed");
    assert!(!tui_action_status(&report).contains("raw executor"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn tc_162_tui_action_keys_are_current_only_and_disabled_in_overlays() {
    let mut state = TuiState::new("");
    state.results = test_rows(vec![(PathBuf::from("current.txt"), 1.0)]);
    state.pinned.push(PathBuf::from("pinned.txt"));
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)
        ),
        KeyAction::DispatchAction(AuthorizedActionMode::ExecuteOrOpen)
    ));
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)
        ),
        KeyAction::DispatchAction(AuthorizedActionMode::Reveal)
    ));

    state.history_enabled = true;
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
    );
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)
        ),
        KeyAction::Continue
    ));
    state.open_help();
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)
        ),
        KeyAction::Continue
    ));
}

#[test]
fn tc_162_history_overlay_renderer_clips_control_text() {
    let mut history = HistoryOverlay {
        draft_query: String::new(),
        filter: "\u{1b}x".to_string(),
        filter_cursor: 2,
        results: vec!["界\u{1b}x".to_string()],
        selected: 0,
        offset: 0,
    };
    refresh_history_results(&mut history, &["界\u{1b}x".to_string()]);
    let mut output = Vec::new();
    render_history_overlay(&mut output, &history, true, 12, 6, true)
        .expect("render history overlay");
    let rendered = String::from_utf8_lossy(&output);
    assert!(rendered.contains("History"));
    assert!(rendered.contains('�'));
    assert!(!rendered.contains("\u{1b}x"));
}

#[test]
fn tc_162_draw_cleans_unicode_tails_removed_results_and_resizes() {
    let mut state = TuiState::new("");
    state.preview_preferred = false;
    state.results = test_rows(vec![("row.txt".into(), 1.0)]);
    state.status = "日本語".to_string();
    let mut display = DisplayCache::default();
    let mut output = Vec::new();
    display
        .draw_at(&mut output, &mut state, false, 6, 5)
        .unwrap();
    state.status = "A".into();
    state.results = test_rows(vec![]);
    output.clear();
    display
        .draw_at(&mut output, &mut state, false, 6, 5)
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output),
        "\x1b[?2026h\x1b[3;1HA     \x1b[5;1H      \x1b[?2026l"
    );
    for (width, height) in [(1, 1), (0, 0), (6, 5), (130, 50)] {
        output.clear();
        display
            .draw_at(&mut output, &mut state, false, width, height)
            .unwrap();
        assert_eq!(output.windows(4).any(|w| w == b"\x1b[2J"), width != 0);
    }
}

#[test]
fn tc_162_partial_write_ends_sync_and_invalidates_the_screen() {
    #[derive(Default)]
    struct InterruptedFrame(Vec<u8>, usize);
    impl Write for InterruptedFrame {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.1 += 1;
            match self.1 {
                1 => self.0.write(&data[..8]),
                2 => Err(io::Error::other("interrupted frame")),
                _ => self.0.write(data),
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut state = TuiState::new("before");
    let mut display = DisplayCache::default();
    let mut output = Vec::new();
    display
        .draw_at(&mut output, &mut state, false, 40, 8)
        .unwrap();
    state.status = "after".into();
    let mut broken = InterruptedFrame::default();
    assert!(display
        .draw_at(&mut broken, &mut state, false, 40, 8)
        .is_err());
    assert!(broken.0.ends_with(b"\x1b[?2026l"));
    output.clear();
    display
        .draw_at(&mut output, &mut state, false, 40, 8)
        .unwrap();
    assert!(String::from_utf8_lossy(&output).contains("FlistWalker CLI"));
}

#[test]
fn tc_162_preview_and_result_changes_do_not_repaint_the_other_pane() {
    let mut state = TuiState::new("");
    state.preview_preferred = true;
    state.preview = "1\n2\n3\nunchanged preview".into();
    state.results = test_rows(vec![("left.txt".into(), 1.0)]);
    let mut display = DisplayCache::default();
    let mut output = Vec::new();
    display
        .draw_at(&mut output, &mut state, false, 120, 12)
        .unwrap();
    state.results = test_rows(vec![("new.txt".into(), 1.0)]);
    output.clear();
    display
        .draw_at(&mut output, &mut state, false, 120, 12)
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output),
        // left.txt -> new.txt also clears the one trailing cell.
        "\x1b[?2026h\x1b[5;1H> new.txt \x1b[?2026l"
    );
    state.preview = "1\n2\n3\n短".into();
    output.clear();
    display
        .draw_at(&mut output, &mut state, false, 120, 12)
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output),
        "\x1b[?2026h\x1b[5;74H短               \x1b[?2026l"
    );
    state.preview_preferred = false;
    output.clear();
    display
        .draw_at(&mut output, &mut state, false, 120, 12)
        .unwrap();
    let text = String::from_utf8_lossy(&output);
    assert!(text.contains("new.txt") && !text.contains("Preview"));
}

#[test]
fn tc_162_terminal_traffic_for_typing_progress_and_selection() {
    let mut state = TuiState::new("");
    state.preview_preferred = true;
    state.preview = "unchanged preview\n".repeat(36);
    state.set_results(
        test_rows(
            (0..1000)
                .map(|i| {
                    (
                        PathBuf::from(format!("src/日本語/module-{i:04}-example.rs")),
                        1.0,
                    )
                })
                .collect(),
        ),
        None,
    );
    let mut display = DisplayCache::default();
    let mut payload = Vec::new();
    display
        .draw_at(&mut payload, &mut state, true, 120, 40)
        .unwrap();
    let first = payload.len();
    let mut traffic = [0; 3];
    let mut clears = 0;
    let start = Instant::now();
    for (case, bytes) in traffic.iter_mut().enumerate() {
        for i in 0..30 {
            match case {
                0 => {
                    state.query = "x".repeat(i + 1);
                    state.query_cursor = i + 1;
                }
                1 => state.status = format!("Indexing... {} candidates", 1000 + i),
                _ => state.move_selection(1),
            }
            payload.clear();
            display
                .draw_at(&mut payload, &mut state, true, 120, 40)
                .unwrap();
            *bytes += payload.len();
            clears += payload.windows(4).filter(|w| *w == b"\x1b[2J").count();
        }
    }
    eprintln!(
        "tui_traffic first={first} bytes={traffic:?} clears={clears} elapsed={:?}",
        start.elapsed()
    );
    assert_eq!(clears, 0);
    assert!(traffic.iter().all(|&bytes| bytes > 0 && bytes < first * 5));
    payload.clear();
    display
        .draw_at(&mut payload, &mut state, true, 120, 40)
        .unwrap();
    assert!(
        payload.is_empty(),
        "unchanged frames must not touch the terminal"
    );
}

#[test]
fn tc_162_tui_frame_is_wrapped_in_synchronized_terminal_update() {
    let mut output = Vec::new();

    let mut state = TuiState::new("frame");
    DisplayCache::default()
        .draw_at(&mut output, &mut state, false, 80, 24)
        .expect("write synchronized frame");

    let rendered = String::from_utf8(output).expect("terminal output is UTF-8");
    let begin = rendered
        .find("\x1b[?2026h")
        .expect("begin synchronized update");
    let frame = rendered.find("frame").expect("frame payload");
    let end = rendered
        .find("\x1b[?2026l")
        .expect("end synchronized update");
    assert!(begin < frame && frame < end, "{rendered:?}");
}

#[test]
fn tc_172_color_never_omits_highlight_escape_sequences() {
    force_tui_color_output(true);
    let positions = [0].into_iter().collect();
    let mut colored = Vec::new();
    print_highlighted(&mut colored, 0, "> ", "match", &positions, 20, true)
        .expect("render colored match");
    let colored = String::from_utf8(colored).expect("colored frame is UTF-8");
    assert!(colored.contains("\x1b[38;"), "{colored:?}");

    let mut plain = Vec::new();
    print_highlighted(&mut plain, 0, "> ", "match", &positions, 20, false)
        .expect("render plain match");
    let plain = String::from_utf8(plain).expect("plain frame is UTF-8");
    assert!(!plain.contains("\x1b[38;"), "{plain:?}");
    assert!(!plain.contains("\x1b[0m"), "{plain:?}");
}

#[test]
fn tc_162_tty_policy_requires_stdin_and_stderr_only() {
    assert!(interactive_terminal_supported(true, true));
    assert!(!interactive_terminal_supported(false, true));
    assert!(!interactive_terminal_supported(true, false));
}

#[test]
fn tc_162_terminal_guard_restores_only_successful_setup_steps() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let result = TerminalGuard::start(
        FakeTerminalOps {
            calls: Rc::clone(&calls),
            fail_on: Some("hide_cursor"),
        },
        Vec::<u8>::new(),
    );

    assert!(result.is_err());
    assert_eq!(
        calls.borrow().as_slice(),
        [
            "enable_raw",
            "enter_alternate",
            "hide_cursor",
            "leave_alternate",
            "disable_raw",
        ]
    );
}

#[test]
fn tc_162_terminal_guard_restores_in_reverse_order_during_unwind() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let unwind_calls = Rc::clone(&calls);
    let result = catch_unwind(AssertUnwindSafe(move || {
        let _guard = TerminalGuard::start(
            FakeTerminalOps {
                calls: unwind_calls,
                fail_on: None,
            },
            Vec::<u8>::new(),
        )
        .expect("terminal setup");
        panic!("simulated runtime failure");
    }));

    assert!(result.is_err());
    assert_eq!(
        calls.borrow().as_slice(),
        [
            "enable_raw",
            "enter_alternate",
            "hide_cursor",
            "enable_paste",
            "disable_paste",
            "show_cursor",
            "leave_alternate",
            "disable_raw",
        ]
    );
}

#[test]
fn tc_162_runtime_error_restores_terminal_before_propagation() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let guard = TerminalGuard::start(
        FakeTerminalOps {
            calls: Rc::clone(&calls),
            fail_on: None,
        },
        Vec::<u8>::new(),
    )
    .expect("terminal setup");

    let result: Result<()> =
        run_terminal_operation(guard, |_writer| anyhow::bail!("simulated draw/read error"));

    assert!(result.is_err());
    assert_eq!(
        calls.borrow().as_slice(),
        [
            "enable_raw",
            "enter_alternate",
            "hide_cursor",
            "enable_paste",
            "disable_paste",
            "show_cursor",
            "leave_alternate",
            "disable_raw",
        ]
    );
}

#[test]
fn tc_162_selected_output_is_emitted_only_after_terminal_cleanup() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let guard = TerminalGuard::start(
        FakeTerminalOps {
            calls: Rc::clone(&calls),
            fail_on: None,
        },
        Vec::<u8>::new(),
    )
    .expect("terminal setup");

    let selected = run_terminal_operation(guard, |_writer| Ok(vec![PathBuf::from("selected.txt")]))
        .expect("terminal operation");
    calls.borrow_mut().push("stdout_output");

    assert_eq!(selected, vec![PathBuf::from("selected.txt")]);
    assert_eq!(calls.borrow().last(), Some(&"stdout_output"));
    let disable_raw = calls
        .borrow()
        .iter()
        .position(|call| *call == "disable_raw")
        .expect("raw cleanup");
    let stdout_output = calls
        .borrow()
        .iter()
        .position(|call| *call == "stdout_output")
        .expect("stdout output");
    assert!(disable_raw < stdout_output);
}

#[test]
fn tc_166_filelist_confirmation_requires_explicit_scope_and_overwrite_consent() {
    let mut state = TuiState::new("draft");
    state.root = PathBuf::from("fixture-root");
    state.root_filelist_known = true;
    state.root_filelist = Some(RootFileList::Text("FileList.txt".into()));

    assert!(matches!(
        handle_key(&mut state, KeyEvent::new(KeyCode::F(6), KeyModifiers::NONE)),
        KeyAction::OpenFileList
    ));
    state.open_filelist_confirmation();
    insert_paste(&mut state, " must-not-leak");
    assert_eq!(state.query, "draft");
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ),
        KeyAction::Continue
    ));
    assert!(matches!(
        state.filelist_confirmation,
        Some(FileListConfirmation::Overwrite { .. })
    ));
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ),
        KeyAction::StartFileList {
            propagate_to_ancestors: false,
            confirmed_output: Some(RootFileList::Text(name)),
        } if name == "FileList.txt"
    ));
    assert!(state.filelist_confirmation.is_none());
}

#[test]
fn tc_166_filelist_uses_fresh_walker_snapshot_not_partial_tui_entries() {
    let temp = TestTempDir::new("filelist-fresh-walker");
    let nested = temp.path.join("nested");
    fs::create_dir_all(&nested).expect("create nested directory");
    fs::write(temp.path.join("visible.txt"), "visible").expect("write visible file");
    fs::write(nested.join("inside.txt"), "inside").expect("write nested file");
    fs::write(temp.path.join("FileList.txt"), "stale-entry\n").expect("write old FileList");

    let mut state = TuiState::new("");
    state.root = temp.path.clone();
    state.runtime_options.include_files = true;
    state.runtime_options.include_dirs = false;
    state
        .entries
        .push(vec![temp.path.join("visible.txt").into()]);
    let request =
        state.next_filelist_request(false, Some(RootFileList::Text("FileList.txt".into())));

    let entries =
        build_filelist_snapshot(&request.root, request.follow_links, |_| Ok(()), &|| false)
            .expect("fresh walker snapshot");
    assert!(entries.iter().any(|entry| entry.ends_with("visible.txt")));
    assert!(entries.iter().any(|entry| entry.ends_with("nested")));
    assert!(entries.iter().any(|entry| entry.ends_with("inside.txt")));
    assert!(
        !entries.iter().any(|entry| entry.ends_with("FileList.txt")),
        "the root FileList must not list itself"
    );

    let plan = plan_filelist_write_cancellable(
        &request.root,
        &entries,
        FileListWriteOptions {
            allow_root_overwrite: request.confirmed_output.is_some(),
            propagate_to_ancestors: request.propagate_to_ancestors,
        },
        &|| false,
    )
    .expect("write plan");
    let report = execute_filelist_write_plan(&plan, &|| false);
    assert_eq!(report.status, FileListWriteStatus::Completed);
    let text = fs::read_to_string(temp.path.join("FileList.txt")).expect("read FileList");
    assert!(text.contains("visible.txt"));
    assert!(text.contains("nested"));
    assert!(text.contains("inside.txt"));
    assert!(!text.contains("FileList.txt"));
}

#[test]
fn tc_166_filelist_fresh_walk_cancellation_is_a_clean_report() {
    let temp = TestTempDir::new("filelist-fresh-walk-cancel");
    fs::write(temp.path.join("candidate.txt"), "candidate").expect("write candidate");
    let cancelled = AtomicBool::new(true);

    let report = build_filelist_snapshot(&temp.path, false, |_| Ok(()), &|| {
        cancelled.load(Ordering::Acquire)
    })
    .expect_err("cancelled walk must not reach planning");

    assert_eq!(report.status, FileListWriteStatus::Canceled);
    assert_eq!(report.exit_code(), 130);
    assert!(report.committed.is_empty());
    assert!(report.failed.is_empty());
    assert!(!temp.path.join("FileList.txt").exists());
}

#[test]
fn tc_166_filelist_requires_completed_index_and_intent_priority_is_sticky() {
    let mut state = TuiState::new("");
    let discovery = state
        .open_filelist_if_ready()
        .expect("unknown existence starts lazy discovery");
    assert!(state.filelist_confirmation.is_none());
    assert_eq!(state.status, "Checking FileList...");
    settle_filelist_discovery_for_test(
        &mut state,
        discovery.request_id,
        &discovery.root,
        FileListDiscoverySettlement::Canceled,
    );
    assert!(state.active_filelist.is_none());
    assert!(!state.root_filelist_known);
    state.root_filelist_known = true;
    assert!(state.open_filelist_if_ready().is_none());
    assert!(state.filelist_confirmation.is_some());
    state.filelist_confirmation = None;
    let request = state.next_filelist_request(false, None);
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL)
        ),
        KeyAction::Cancel
    ));
    state.pinned = vec!["chosen".into()];
    state.record_filelist_intent(pending_selection(&state));
    assert_eq!(
        state.pending_filelist_intent,
        Some(pending_selection(&state))
    );
    state.record_filelist_intent(PendingFileListIntent::SwitchRoot(PathBuf::from("first")));
    assert_eq!(
        state.pending_filelist_intent,
        Some(PendingFileListIntent::SwitchRoot(PathBuf::from("first")))
    );
    state.record_filelist_intent(PendingFileListIntent::SwitchRoot(PathBuf::from("latest")));
    assert_eq!(
        state.pending_filelist_intent,
        Some(PendingFileListIntent::SwitchRoot(PathBuf::from("latest")))
    );
    state.record_filelist_intent(PendingFileListIntent::CancelExit);
    assert_eq!(
        state.pending_filelist_intent,
        Some(PendingFileListIntent::CancelExit)
    );
    state.record_filelist_intent(PendingFileListIntent::SwitchRoot(PathBuf::from("ignored")));
    state.record_filelist_intent(pending_selection(&state));
    assert_eq!(
        state.pending_filelist_intent,
        Some(PendingFileListIntent::CancelExit)
    );
    assert!(request.cancel.load(Ordering::Acquire));
}

#[test]
fn tc_166_walker_f6_lazy_discovery_confirms_before_snapshot_regression() {
    let temp = TestTempDir::new("walker-f6-lazy-discovery");
    let filelist = temp.path.join("FileList.txt");
    fs::write(&filelist, "kept.txt\n").expect("write existing FileList");
    let mut state = TuiState::new("");
    state.root = temp.path.clone();
    state.runtime_options.source = TuiSource::Walker;

    let request = state
        .open_filelist_if_ready()
        .expect("unknown Walker state starts discovery");
    let worker = spawn_filelist_discovery_worker(request).expect("spawn discovery");
    let result = worker.result.recv().expect("discovery result");
    worker.join();
    let FileListWorkerResult::DiscoveryFinished {
        request_id,
        root,
        discovered,
        canceled,
    } = result
    else {
        panic!("expected discovery result");
    };
    let settlement = if canceled {
        FileListDiscoverySettlement::Canceled
    } else {
        FileListDiscoverySettlement::Completed(discovered)
    };
    settle_filelist_discovery_for_test(&mut state, request_id, &root, settlement);
    state.apply_index_discovery(None);
    assert_eq!(
        state.root_filelist,
        Some(RootFileList::Text("FileList.txt".into()))
    );
    assert!(matches!(
        state.filelist_confirmation,
        Some(FileListConfirmation::Mode { .. })
    ));
    assert_eq!(
        fs::read_to_string(&filelist).expect("existing FileList remains untouched"),
        "kept.txt\n"
    );
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ),
        KeyAction::Continue
    ));
    assert!(matches!(
        state.filelist_confirmation,
        Some(FileListConfirmation::Overwrite { .. })
    ));
}

#[test]
fn tc_166_f6_overwrite_requires_fresh_enter_press() {
    let mut state = TuiState::new("");
    state.emacs_keybindings_enabled = true;
    state.root_filelist_known = true;
    state.root_filelist = Some(RootFileList::Cache);
    state.open_filelist_confirmation();
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert!(matches!(route_key(&mut state, enter), KeyAction::Continue));
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        assert!(matches!(
            route_key(&mut state, KeyEvent { kind, ..enter }),
            KeyAction::Continue
        ));
        let ctrl_m = KeyEvent::new_with_kind(KeyCode::Char('m'), KeyModifiers::CONTROL, kind);
        assert!(matches!(route_key(&mut state, ctrl_m), KeyAction::Continue));
        assert!(matches!(
            state.filelist_confirmation,
            Some(FileListConfirmation::Overwrite { .. })
        ));
    }
    assert!(matches!(
        route_key(&mut state, enter),
        KeyAction::StartFileList {
            confirmed_output: Some(RootFileList::Cache),
            ..
        }
    ));
}

#[test]
fn tc_166_f6_narrow_cache_confirmation_names_both_files() {
    for width in [10, 12, 16, 20, 32, 44] {
        let mut output = Vec::new();
        render_filelist_confirmation(
            &mut output,
            &FileListConfirmation::Overwrite {
                propagate_to_ancestors: false,
                target: RootFileList::Cache,
            },
            false,
            width,
            8,
        )
        .unwrap();
        let prompt = String::from_utf8_lossy(&output);
        for label in [
            "Overwrite",
            "FileList",
            ".cache",
            "Create",
            ".txt",
            "Enter",
            "Esc",
        ] {
            assert!(prompt.contains(label), "{width}: {prompt}");
        }
        if width >= 14 {
            assert!(prompt.contains("FileList.cache") && prompt.contains("FileList.txt"));
        }
    }
}

#[test]
fn tc_166_f6_preserves_selected_filelist_spelling() {
    for name in ["filelist.txt", "FILELIST.Txt"] {
        let tmp = TestTempDir::new("filelist-spelling");
        let root = tmp.path.canonicalize().unwrap();
        let upper = root.join("FileList.txt");
        let original = root.join(name);
        fs::write(&original, "old\n").unwrap();
        let mut state = TuiState::new("");
        state.root = root.clone();
        let request = state.next_index_request(root.clone());
        process_index_request(request, &|| false, |response| {
            apply_worker_response(&mut state, response).unwrap();
        });
        assert!(state.open_filelist_if_ready().is_none());
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        assert!(matches!(route_key(&mut state, enter), KeyAction::Continue));
        let alias = upper.exists();
        if !alias {
            fs::write(&upper, "new\n").unwrap();
        }
        let KeyAction::StartFileList {
            confirmed_output, ..
        } = route_key(&mut state, enter)
        else {
            panic!()
        };
        let worker =
            spawn_filelist_worker(state.next_filelist_request(false, confirmed_output)).unwrap();
        let response = worker.result.recv().unwrap();
        worker.join();
        if alias {
            assert!(
                matches!(response, FileListWorkerResult::Finished {report, ..} if report.status == FileListWriteStatus::Completed)
            );
        } else {
            assert!(
                matches!(response, FileListWorkerResult::Failed {error, ..} if error.contains("FileList target changed"))
            );
            assert_eq!(fs::read(&upper).unwrap(), b"new\n");
            assert_eq!(fs::read(&original).unwrap(), b"old\n");
        }
        assert_ne!(
            RootFileList::from_path(&original),
            RootFileList::from_path(&upper)
        );
    }
}

#[test]
fn tc_166_f6_cache_only_names_target_and_rejects_late_text() {
    for source in [TuiSource::Walker, TuiSource::Auto, TuiSource::FileList] {
        let tmp = TestTempDir::new("cache-only-f6");
        let root = tmp.path.canonicalize().unwrap();
        let text = root.join("FileList.txt");
        let cache = root.join("FileList.cache");
        let entry = root.join("one");
        fs::write(&entry, []).unwrap();
        plan_filelist_write_cancellable(&root, &[entry], FileListWriteOptions::default(), &|| {
            false
        })
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
        let original = fs::read(&cache).unwrap();
        let mut state = TuiState::new("");
        state.root = root.clone();
        state.runtime_options.source = source;
        let request = state.next_index_request(root.clone());
        process_index_request(request, &|| false, |response| {
            apply_worker_response(&mut state, response).unwrap();
        });
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        for cancel in [true, false] {
            assert!(matches!(
                handle_key(&mut state, key(KeyCode::F(6))),
                KeyAction::OpenFileList
            ));
            if let Some(request) = state.open_filelist_if_ready() {
                let worker = spawn_filelist_discovery_worker(request).unwrap();
                let result = worker.result.recv().unwrap();
                worker.join();
                let FileListWorkerResult::DiscoveryFinished {
                    request_id,
                    discovered,
                    canceled: false,
                    ..
                } = result
                else {
                    panic!()
                };
                settle_filelist_discovery_for_test(
                    &mut state,
                    request_id,
                    &root,
                    FileListDiscoverySettlement::Completed(discovered),
                );
            }
            assert!(matches!(
                handle_key(&mut state, key(KeyCode::Enter)),
                KeyAction::Continue
            ));
            let mut output = Vec::new();
            render_filelist_confirmation(
                &mut output,
                state.filelist_confirmation.as_ref().unwrap(),
                false,
                80,
                8,
            )
            .unwrap();
            let prompt = String::from_utf8_lossy(&output);
            assert!(
                prompt.contains("FileList.cache") && prompt.contains("FileList.txt"),
                "{prompt}"
            );
            if cancel {
                assert!(matches!(
                    handle_key(&mut state, key(KeyCode::Esc)),
                    KeyAction::Continue
                ));
                assert!(state.filelist_confirmation.is_none() && state.active_filelist.is_none());
                assert!(!text.exists());
            } else {
                let changed = source != TuiSource::FileList;
                if changed {
                    fs::write(&text, "new text\n").unwrap();
                }
                let KeyAction::StartFileList {
                    propagate_to_ancestors,
                    confirmed_output,
                } = handle_key(&mut state, key(KeyCode::Enter))
                else {
                    panic!()
                };
                assert_eq!(confirmed_output, Some(RootFileList::Cache));
                let worker = spawn_filelist_worker(
                    state.next_filelist_request(propagate_to_ancestors, confirmed_output),
                )
                .unwrap();
                let response = worker.result.recv().unwrap();
                worker.join();
                if !changed {
                    assert!(
                        matches!(response, FileListWorkerResult::Finished {report, ..} if report.status == FileListWriteStatus::Completed)
                    );
                    assert_eq!(fs::read(&text).unwrap(), b"one\n");
                    assert!(cache.is_file());
                    continue;
                }
                assert!(
                    matches!(response, FileListWorkerResult::Failed {error, ..} if error.contains("FileList target changed"))
                );
                assert_eq!(fs::read(&text).unwrap(), b"new text\n");
            }
            assert_eq!(fs::read(&cache).unwrap(), original);
        }
    }
}

#[test]
fn tc_166_walker_f6_absent_and_canceled_discovery_settle_regression() {
    let temp = TestTempDir::new("walker-f6-lazy-absent");
    let mut state = TuiState::new("");
    state.root = temp.path.clone();
    state.runtime_options.source = TuiSource::Walker;
    let request = state.open_filelist_if_ready().expect("start discovery");
    settle_filelist_discovery_for_test(
        &mut state,
        request.request_id,
        &request.root,
        FileListDiscoverySettlement::Completed(None),
    );
    assert!(state.root_filelist_known);
    assert!(state.root_filelist.is_none());
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ),
        KeyAction::StartFileList {
            confirmed_output: None,
            ..
        }
    ));

    state.root_filelist_known = false;
    let request = state.open_filelist_if_ready().expect("restart discovery");
    state.cancel_active_filelist();
    assert!(request.cancel.load(Ordering::Acquire));
    let worker = spawn_filelist_discovery_worker(request).expect("spawn canceled discovery");
    let result = worker.result.recv().expect("canceled discovery result");
    worker.join();
    let FileListWorkerResult::DiscoveryFinished {
        request_id,
        root,
        discovered,
        canceled,
    } = result
    else {
        panic!("expected canceled discovery result");
    };
    assert!(canceled);
    let settlement = if canceled {
        FileListDiscoverySettlement::Canceled
    } else {
        FileListDiscoverySettlement::Completed(discovered)
    };
    settle_filelist_discovery_for_test(&mut state, request_id, &root, settlement);
    assert!(state.active_filelist.is_none());
    assert!(!state.root_filelist_known);
    assert_eq!(state.status, "FileList check canceled");
}

#[test]
fn tc_166_f4_root_switch_intent_settles_discovery_once_for_all_outcomes_regression() {
    for outcome in ["success", "cancel", "failure"] {
        let mut state = TuiState::new("");
        state.root = PathBuf::from("before");
        let next_root = PathBuf::from(format!("after-{outcome}"));
        state.saved_roots = vec![next_root.clone()];
        let discovery = state.open_filelist_if_ready().expect("start discovery");

        assert!(matches!(
            handle_key(&mut state, KeyEvent::new(KeyCode::F(4), KeyModifiers::NONE)),
            KeyAction::Continue
        ));
        assert!(state.root_picker.is_some());
        let KeyAction::SwitchRoot(selected_root) = handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        ) else {
            panic!("root picker must select a root");
        };
        assert_eq!(selected_root, next_root);
        state.record_filelist_intent(PendingFileListIntent::SwitchRoot(selected_root));
        assert!(discovery.cancel.load(Ordering::Acquire));

        let settlement = match outcome {
            "success" => {
                FileListDiscoverySettlement::Completed(Some(discovery.root.join("FileList.txt")))
            }
            "cancel" => FileListDiscoverySettlement::Canceled,
            _ => FileListDiscoverySettlement::Failed("injected failure".to_string()),
        };
        let (index_tx, index_rx) = latest_request();
        let exit = settle_filelist_discovery(
            &mut state,
            discovery.request_id,
            &discovery.root,
            settlement,
            &index_tx,
            &TuiIndexFreshness::new(),
            &TuiActionFreshness::new(),
        );
        assert!(exit.is_none());
        assert_eq!(state.root, next_root);
        assert_eq!(index_rx.try_recv().expect("root reindex").root, next_root);
        assert!(index_rx.try_recv().is_err());
        assert!(state.active_filelist.is_none());
        assert!(state.pending_filelist_intent.is_none());
        assert!(state.filelist_confirmation.is_none());

        // A later creation settlement must not replay the consumed root switch.
        assert!(settle_filelist(
            &mut state,
            FileListSettlement::Canceled,
            &index_tx,
            &TuiIndexFreshness::new(),
            &TuiActionFreshness::new(),
        )
        .is_none());
        assert_eq!(state.root, next_root);
        assert!(index_rx.try_recv().is_err());
    }
}

#[test]
fn tc_166_select_output_intent_never_leaks_past_discovery_regression() {
    for outcome in ["success", "cancel", "failure"] {
        let mut state = TuiState::new("query");
        state.root = PathBuf::from("root");
        state.results = test_rows(vec![(PathBuf::from("picked.txt"), 1.0)]);
        let discovery = state.open_filelist_if_ready().expect("start discovery");
        assert!(matches!(
            handle_key(
                &mut state,
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
            ),
            KeyAction::Select(_)
        ));
        state.record_filelist_intent(pending_selection(&state));

        let settlement = match outcome {
            "success" => FileListDiscoverySettlement::Completed(None),
            "cancel" => FileListDiscoverySettlement::Canceled,
            _ => FileListDiscoverySettlement::Failed("injected failure".to_string()),
        };
        let selected = settle_filelist_discovery_for_test(
            &mut state,
            discovery.request_id,
            &discovery.root,
            settlement,
        );
        assert!(matches!(
            selected,
            Some(TuiExit::Selected { paths, .. }) if paths == vec![PathBuf::from("picked.txt")]
        ));
        assert!(state.pending_filelist_intent.is_none());
        assert!(state.active_filelist.is_none());
        assert!(state.filelist_confirmation.is_none());

        let (index_tx, _index_rx) = latest_request::<IndexRequest>();
        assert!(settle_filelist(
            &mut state,
            FileListSettlement::Canceled,
            &index_tx,
            &TuiIndexFreshness::new(),
            &TuiActionFreshness::new(),
        )
        .is_none());
    }
}

#[test]
fn tc_166_stale_discovery_response_preserves_new_request_and_intent_regression() {
    let mut state = TuiState::new("");
    state.root = PathBuf::from("first");
    let stale = state.open_filelist_if_ready().expect("first discovery");
    state.active_filelist = None;
    let current = state
        .open_filelist_if_ready()
        .expect("replacement discovery");
    let next_root = PathBuf::from("next");
    state.record_filelist_intent(PendingFileListIntent::SwitchRoot(next_root.clone()));

    assert!(settle_filelist_discovery_for_test(
        &mut state,
        stale.request_id,
        &stale.root,
        FileListDiscoverySettlement::Canceled,
    )
    .is_none());
    assert_eq!(
        state
            .active_filelist
            .as_ref()
            .map(|active| active.request_id),
        Some(current.request_id)
    );
    assert_eq!(
        state.pending_filelist_intent,
        Some(PendingFileListIntent::SwitchRoot(next_root.clone()))
    );

    let (index_tx, index_rx) = latest_request();
    assert!(settle_filelist_discovery(
        &mut state,
        current.request_id,
        &current.root,
        FileListDiscoverySettlement::Canceled,
        &index_tx,
        &TuiIndexFreshness::new(),
        &TuiActionFreshness::new(),
    )
    .is_none());
    assert_eq!(state.root, next_root);
    assert_eq!(
        index_rx.try_recv().expect("replacement root request").root,
        next_root
    );
    assert!(state.pending_filelist_intent.is_none());
}

#[test]
fn tc_166_completion_between_polls_delivers_queued_report_before_disconnect() {
    let (tx, result) = mpsc::channel();
    let (start, wait) = mpsc::channel();
    let (done_tx, done) = mpsc::channel();
    let handle = thread::spawn(move || {
        wait.recv().unwrap();
        tx.send(FileListWorkerResult::DiscoveryFinished {
            request_id: 7,
            root: "root".into(),
            discovered: None,
            canceled: false,
        })
        .unwrap();
        done_tx.send(()).unwrap();
    });
    let worker = ActiveFileListWorker {
        cancel: Arc::new(AtomicBool::new(false)),
        result,
        done,
        handle: Some(handle),
    };
    assert!(worker.poll_result().is_none());
    start.send(()).unwrap();
    while !worker.is_finished() {
        thread::yield_now();
    }
    assert!(matches!(
        worker.poll_result(),
        Some(Ok(FileListWorkerResult::DiscoveryFinished {
            request_id: 7,
            ..
        }))
    ));
    worker.join();
}

#[test]
fn tc_166_failed_write_shows_recovery_and_dismisses_without_replay() {
    let mut state = TuiState::new("");
    state.pending_filelist_intent = Some(PendingFileListIntent::SwitchRoot("chosen".into()));
    state.filelist_failure = Some("rollback failed at root/FileList.txt".into());
    let mut frame = Vec::new();
    render_filelist_failure(
        &mut frame,
        &state,
        state.filelist_failure.as_ref().unwrap(),
        80,
        12,
    )
    .unwrap();
    let text = String::from_utf8(frame).unwrap();
    assert!(text.contains("chosen") && text.contains("FileList.txt"));
    assert!(matches!(
        handle_key(&mut state, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        KeyAction::Continue
    ));
    assert!(state.filelist_failure.is_none() && state.pending_filelist_intent.is_none());
}

#[test]
fn tc_166_failed_write_preserves_explicit_retry_and_never_replays_implicitly() {
    let (tx, rx) = latest_request();
    let mut state = TuiState::new("draft");
    let root = PathBuf::from("next");
    state.pinned = vec!["chosen".into()];
    for intent in [
        PendingFileListIntent::SwitchRoot(root.clone()),
        pending_selection(&state),
    ] {
        state.pinned = vec![PathBuf::from("chosen")];
        state.pending_filelist_intent = Some(intent.clone());
        assert!(settle_filelist(
            &mut state,
            FileListSettlement::Failed("rollback failed".into()),
            &tx,
            &TuiIndexFreshness::new(),
            &TuiActionFreshness::new()
        )
        .is_none());
        assert_eq!(state.pending_filelist_intent, Some(intent.clone()));
        for (code, modifiers) in [
            (KeyCode::Enter, KeyModifiers::NONE),
            (KeyCode::Char('j'), KeyModifiers::CONTROL),
            (KeyCode::Char('m'), KeyModifiers::CONTROL),
        ] {
            let repeat = KeyEvent::new_with_kind(code, modifiers, KeyEventKind::Repeat);
            assert!(matches!(
                handle_key(&mut state, repeat),
                KeyAction::Continue
            ));
            assert!(state.filelist_failure.is_some());
            assert_eq!(state.pending_filelist_intent, Some(intent.clone()));
        }
        insert_paste(&mut state, "ignored");
        assert_eq!(state.query, "draft");
        assert!(rx.try_recv().is_err());
        let action = handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        match intent {
            PendingFileListIntent::SwitchRoot(_) => {
                assert!(matches!(action, KeyAction::SwitchRoot(path) if path == root))
            }
            _ => assert!(matches!(action, KeyAction::Select(_))),
        }
        assert!(state.pending_filelist_intent.is_none());
    }
}

#[test]
fn tc_166_recovery_targets_are_prioritized_and_scrollable() {
    let mut state = TuiState::new("");
    let request = state.open_filelist_if_ready().unwrap();
    let mut report = canceled_filelist_report(&request.root);
    let failure = |path: &str| crate::indexer::FileListWriteFailure {
        path: path.into(),
        error: "cannot replace".into(),
    };
    report.failed.push(failure("primary"));
    report.rollback_failed.push(failure("first"));
    report.rollback_failed.push(failure("last"));
    let Some(FileListSettlement::Failed(message)) =
        filelist_settlement_from_report(&mut state, request.request_id, &request.root, report)
    else {
        panic!("rollback errors must be visible");
    };
    assert!(message.starts_with("Rollback failed"));
    assert!(message.find("last").unwrap() < message.find("primary").unwrap());
    state.filelist_failure = Some(message);
    state.pending_filelist_intent =
        Some(PendingFileListIntent::SwitchRoot("長い".repeat(20).into()));
    let mut output = Vec::new();
    for _ in 0..24 {
        render_at(&mut output, &mut state, false, 24, 3).unwrap();
        handle_key(&mut state, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    }
    let frames = String::from_utf8(output).unwrap();
    assert!(frames.contains("last") && frames.contains("primary"));
    assert!(state.pending_filelist_intent.is_some());
}

#[test]
fn tc_166_late_index_does_not_restore_discovery_after_write_failure() {
    for failed in [true, false] {
        let (tx, _rx) = latest_request();
        let mut state = TuiState::new("");
        let root = state.root.clone();
        let request_id = state.next_index_request(root.clone()).request_id;
        settle_filelist(
            &mut state,
            FileListSettlement::Failed("rollback failed".into()),
            &tx,
            &TuiIndexFreshness::new(),
            &TuiActionFreshness::new(),
        );
        let response = if failed {
            WorkerResponse::IndexFailed {
                request_id,
                root,
                root_filelist: None,
                error: "read failed".into(),
            }
        } else {
            WorkerResponse::IndexedFinished {
                request_id,
                root,
                root_filelist: None,
            }
        };
        apply_worker_response(&mut state, response).unwrap();
        handle_key(&mut state, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(state.open_filelist_if_ready().is_some());
    }
}

#[test]
fn tc_166_filelist_failure_does_not_resume_select_or_root_but_cancel_exits_one() {
    let (index_tx, _index_rx) = latest_request();
    let freshness = TuiIndexFreshness::new();

    let actions = TuiActionFreshness::new();
    let mut state = TuiState::new("");
    state.pinned = vec!["chosen".into()];
    state.pending_filelist_intent = Some(pending_selection(&state));
    assert!(settle_filelist(
        &mut state,
        FileListSettlement::Failed("rollback failed".to_string()),
        &index_tx,
        &freshness,
        &actions,
    )
    .is_none());
    state.pending_filelist_intent = Some(PendingFileListIntent::CancelExit);
    assert!(matches!(
        settle_filelist(
            &mut state,
            FileListSettlement::Failed("rollback failed".to_string()),
            &index_tx,
            &freshness,
            &actions,
        ),
        Some(TuiExit::Failed(_))
    ));

    state.root = PathBuf::from("before");
    state.pending_filelist_intent = Some(PendingFileListIntent::SwitchRoot(PathBuf::from("after")));
    assert!(settle_filelist(
        &mut state,
        FileListSettlement::Failed("rollback failed".to_string()),
        &index_tx,
        &freshness,
        &actions,
    )
    .is_none());
    assert_eq!(state.root, PathBuf::from("before"));
}

#[test]
fn tc_166_filelist_worker_join_never_detaches_a_delayed_transaction() {
    let temp = TestTempDir::new("filelist-join");
    let marker = temp.path.join("FileList.txt");
    let (result_tx, result_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let finished = Arc::new(AtomicBool::new(false));
    let worker_finished = Arc::clone(&finished);
    let handle = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        fs::write(&marker, "committed\n").expect("write delayed FileList marker");
        worker_finished.store(true, Ordering::Release);
        let _ = result_tx.send(FileListWorkerResult::Failed {
            request_id: 1,
            root: PathBuf::from("fixture"),
            error: "injected missing response path".to_string(),
        });
        let _ = done_tx.send(());
    });
    let worker = ActiveFileListWorker {
        cancel: Arc::new(AtomicBool::new(false)),
        result: result_rx,
        done: done_rx,
        handle: Some(handle),
    };
    let started = Instant::now();
    worker.join();
    assert!(
        started.elapsed() >= Duration::from_millis(250),
        "FileList worker must not use the generic bounded-detach cleanup"
    );
    assert!(finished.load(Ordering::Acquire));
    let bytes_at_return = fs::read(temp.path.join("FileList.txt")).expect("read marker");
    thread::sleep(Duration::from_millis(80));
    assert_eq!(
        fs::read(temp.path.join("FileList.txt")).expect("read marker after return"),
        bytes_at_return,
        "no FileList write may occur after the transaction worker has been joined"
    );
}

#[test]
fn tc_166_filelist_missing_or_panicked_worker_never_resumes_success_intents() {
    let (result_tx, result_rx) = mpsc::channel::<FileListWorkerResult>();
    drop(result_tx);
    let (done_tx, done_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        drop(done_tx);
        panic!("injected FileList worker panic");
    });
    let worker = ActiveFileListWorker {
        cancel: Arc::new(AtomicBool::new(false)),
        result: result_rx,
        done: done_rx,
        handle: Some(handle),
    };
    while !worker.is_finished() {
        thread::yield_now();
    }
    assert!(matches!(worker.poll_result(), Some(Err(_))));
    assert!(matches!(
        worker.result.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
    worker.join();

    let (index_tx, _index_rx) = latest_request();
    let freshness = TuiIndexFreshness::new();
    let actions = TuiActionFreshness::new();
    let mut state = TuiState::new("");
    state.pinned = vec!["chosen".into()];
    state.pending_filelist_intent = Some(pending_selection(&state));
    assert!(settle_filelist(
        &mut state,
        FileListSettlement::Failed("FileList worker disconnected".to_string()),
        &index_tx,
        &freshness,
        &actions,
    )
    .is_none());
    assert!(state.status.contains("failed"));
}

#[test]
fn alignment_tui_help_remains_discoverable_in_a_narrow_viewport() {
    assert_eq!(normal_help_line(SearchSortMode::Score, 7), "F1 Help");
    assert!(normal_help_line(SearchSortMode::Score, 35).starts_with("F1 Help"));
}

#[test]
fn alignment_tui_preview_supersession_cancels_old_request() {
    let mut state = TuiState::new("");
    state.results = test_rows(vec![
        (PathBuf::from("first"), 1.0),
        (PathBuf::from("second"), 0.0),
    ]);
    state.preview_visible = true;
    let first = state.next_preview_request().unwrap();
    state.selected = 1;
    let second = state.next_preview_request().unwrap();
    assert!(first.cancel.load(Ordering::Acquire));
    assert!(!second.cancel.load(Ordering::Acquire));
    state.clear_preview();
    assert!(second.cancel.load(Ordering::Acquire));
}

#[test]
fn alignment_real_tui_workers_guard_index_and_result_payloads_before_publication() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("flist-tui-guard-{nonce}"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("sample.txt"), "sample").unwrap();
    let workers = TuiWorkerSet::start(false).unwrap();
    let mut state = TuiState::new("");
    state.root = root.clone();
    state.runtime_options.source = TuiSource::Walker;
    state
        .dispatch_current_index(workers.index_tx(), workers.index_freshness().as_ref())
        .unwrap();
    loop {
        let response = workers
            .response_rx()
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        let finished = matches!(response, WorkerResponse::IndexedFinished { .. });
        if let WorkerResponse::IndexedSharedBatch { batch, .. } = &response {
            let owner = batch._owner.as_ref().expect("unguarded batch");
            assert!(
                Arc::strong_count(owner) >= 2,
                "recycler owner must exist before UI publication"
            );
            assert!(Arc::strong_count(&batch.entries) >= 2);
        }
        apply_worker_response(&mut state, response).unwrap();
        if finished {
            break;
        }
    }
    assert!(!state.entries.batches.is_empty());
    workers
        .search_tx()
        .send(state.next_search_request(root.clone(), 10))
        .unwrap();
    let response = workers
        .response_rx()
        .recv_timeout(Duration::from_secs(2))
        .unwrap();
    let WorkerResponse::Searched { results, .. } = &response else {
        panic!("expected search response")
    };
    assert!(Arc::strong_count(results) >= 2);
    apply_worker_response(&mut state, response).unwrap();
    assert_eq!(state.results.len(), 1);
    state.next_index_request(root.clone());
    assert!(state.results.is_empty());
    drop(state);
    workers.shutdown();
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn follow_links_tui_search_and_fresh_filelist_keep_link_options() {
    let temp = TestTempDir::new("follow-links-tui");
    let root = temp.path.join("root");
    let outside = temp.path.join("outside");
    fs::create_dir_all(&root).expect("root");
    fs::create_dir_all(&outside).expect("outside");
    fs::write(outside.join("linked.txt"), "content").expect("file");
    std::os::unix::fs::symlink(&outside, root.join("alias")).expect("symlink");
    let mut state = TuiState::new("");
    state.root = root.clone();
    state.runtime_options.source = TuiSource::Walker;
    state.follow_links = true;
    let request = state.next_index_request(root.clone());
    assert!(request.follow_links);
    let mut responses = Vec::new();
    process_index_request(request, &|| false, |response| responses.push(response));
    assert!(responses.iter().any(|response| match response {
        WorkerResponse::IndexedBatch { entries, .. } => entries
            .iter()
            .any(|entry| entry.path.ends_with("alias/linked.txt")),
        _ => false,
    }));
    let filelist_request = state.next_filelist_request(false, None);
    assert!(filelist_request.follow_links);
    let entries =
        build_filelist_snapshot(&root, filelist_request.follow_links, |_| Ok(()), &|| false)
            .expect("snapshot");
    assert!(entries
        .iter()
        .any(|path| path.ends_with("alias/linked.txt")));
    let default_entries =
        build_filelist_snapshot(&root, false, |_| Ok(()), &|| false).expect("default snapshot");
    assert!(!default_entries
        .iter()
        .any(|path| path.ends_with("linked.txt")));
}

#[test]
fn tc_166_discovery_cancel_supersedes_selection_until_settlement() {
    for select_first in [true, false] {
        let mut state = TuiState::new("");
        state.results = test_rows(vec![(PathBuf::from("selected/a.txt"), 1.0)]);
        let discovery = state.open_filelist_if_ready().unwrap();
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        if select_first {
            assert!(matches!(
                handle_key(&mut state, enter),
                KeyAction::Select(_)
            ));
            state.record_filelist_intent(pending_selection(&state));
        }
        let cancel = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(matches!(route_key(&mut state, cancel), KeyAction::Continue));
        assert_eq!(
            state.pending_filelist_intent,
            Some(PendingFileListIntent::CancelExit)
        );
        assert!(discovery.cancel.load(Ordering::Acquire));
        if matches!(handle_key(&mut state, enter), KeyAction::Select(_)) {
            state.record_filelist_intent(pending_selection(&state));
        }
        assert!(matches!(
            settle_filelist_discovery_for_test(
                &mut state,
                discovery.request_id,
                &discovery.root,
                FileListDiscoverySettlement::Completed(None)
            ),
            Some(TuiExit::Cancelled)
        ));
        assert!(state.pending_filelist_intent.is_none());
    }
}

#[test]
fn tc_162_paste_requires_matching_results_before_row_actions() {
    let mut state = TuiState::new("");
    state.root = PathBuf::from("root");
    let a = state.root.join("alpha/a.txt");
    let b = state.root.join("beta/b.txt");
    state.set_results(test_rows(vec![(a.clone(), 1.0)]), None);
    let old = state.next_search_request(state.root.clone(), 1);
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    let open = KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL);
    let reveal = KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT);
    let check = |state: &mut TuiState| {
        for key in [
            enter,
            open,
            reveal,
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        ] {
            assert!(matches!(route_key(state, key), KeyAction::Continue));
        }
        assert!(state.pinned.is_empty());
        state.pinned.push(a.clone());
        assert!(matches!(route_key(state, enter), KeyAction::Select(_)));
        assert_eq!(selected_paths(state), vec![a.clone()]);
        assert!(matches!(route_key(state, open), KeyAction::Continue));
        state.pinned.clear();
    };
    insert_paste(&mut state, "beta");
    check(&mut state);
    state.last_query_change = None;
    let new = state.next_search_request(state.root.clone(), 1);
    check(&mut state);
    apply_search_response(
        &mut state,
        old.request_id,
        &old.root,
        &old.query,
        old.options,
        test_rows(vec![(a.clone(), 1.0)]),
        None,
    );
    check(&mut state);
    apply_search_response(
        &mut state,
        new.request_id,
        &new.root,
        &new.query,
        new.options,
        test_rows(vec![(b.clone(), 1.0)]),
        None,
    );
    assert!(matches!(route_key(&mut state, enter), KeyAction::Select(_)));
    assert_eq!(selected_paths(&state), vec![b]);
    for key in [open, reveal] {
        assert!(matches!(
            route_key(&mut state, key),
            KeyAction::DispatchAction(_)
        ));
    }
    for error in [None, Some("invalid query".to_string())] {
        insert_paste(&mut state, "!");
        let req = state.next_search_request(state.root.clone(), 1);
        apply_search_response(
            &mut state,
            req.request_id,
            &req.root,
            &req.query,
            req.options,
            test_rows(vec![]),
            error,
        );
        assert!(matches!(route_key(&mut state, enter), KeyAction::Continue));
        assert!(selected_paths(&state).is_empty());
    }
}

#[test]
fn tc_166_missing_walk_root_cannot_produce_empty_filelist() {
    let temp = TestTempDir::new("missing-walk");
    let root = temp.path.join("gone");
    let error = build_filelist_snapshot(&root, false, |_| Ok(()), &|| false).unwrap_err();
    assert_eq!(error.status, FileListWriteStatus::Failed);
    assert!(error.committed.is_empty());
    assert!(!root.exists());
}

#[test]
fn tc_162_enter_hint_counts_filtered_pins_not_scrolled_rows() {
    let mut state = TuiState::new("");
    state.preview_preferred = false;
    let a = PathBuf::from("a/path.txt");
    let b = PathBuf::from("b/path.txt");
    let draw = |state: &mut TuiState, width| {
        let mut output = Vec::new();
        DisplayCache::default()
            .draw_at(&mut output, state, false, width, 5)
            .unwrap();
        String::from_utf8(output).unwrap()
    };
    state.set_results(test_rows(vec![(a.clone(), 1.0), (b.clone(), 0.5)]), None);
    assert!(draw(&mut state, 48).contains("FlistWalker CLI"));
    let pin = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
    handle_key(&mut state, pin);
    state.move_selection(1);
    handle_key(&mut state, pin);
    assert!(draw(&mut state, 48).contains("Enter: 2 pins (0 hidden)"));
    state.set_results(test_rows(vec![(b.clone(), 1.0)]), None);
    assert!(draw(&mut state, 24).contains("Enter: 2 pins (1 hidden)"));
    assert_eq!(selected_paths(&state), vec![a.clone(), b.clone()]);
    handle_key(&mut state, pin);
    assert!(draw(&mut state, 18).contains("Enter 1 / 1 hidden"));
    assert_eq!(selected_paths(&state), vec![a]);
    assert_eq!(state.current_path(), Some(&b));
}

#[test]
fn tc_166_discovery_cancel_reports_worker_failure() {
    let mut state = TuiState::new("");
    let request = state.open_filelist_if_ready().unwrap();
    state.record_filelist_intent(PendingFileListIntent::CancelExit);
    assert!(matches!(
        settle_filelist_discovery_for_test(
            &mut state, request.request_id, &request.root,
            FileListDiscoverySettlement::Failed("worker disconnected".into()),
        ),
        Some(TuiExit::Failed(error)) if error == "worker disconnected"
    ));
}

#[test]
fn tc_162_help_only_advertises_available_history() {
    let mut state = TuiState::new("");
    state.emacs_keybindings_enabled = true;
    state.open_help();
    for enabled in [false, true] {
        state.history_enabled = enabled;
        let mut bytes = Vec::new();
        render_at(&mut bytes, &mut state, false, 100, 24).unwrap();
        assert_eq!(String::from_utf8_lossy(&bytes).contains("Ctrl+R"), enabled);
    }
}

#[test]
fn tc_162_no_row_space_blocks_selection_navigation_and_actions_until_redrawn() {
    let mut state = TuiState::new("");
    state.results = test_rows(vec![("one".into(), 1.0), ("two".into(), 0.0)]);
    for (width, height) in [(40, 4), (40, 3), (2, 8)] {
        let mut output = vec![];
        render_at(&mut output, &mut state, false, width, height).unwrap();
        for (key, mods) in [
            (KeyCode::Down, KeyModifiers::NONE),
            (KeyCode::Tab, KeyModifiers::NONE),
            (KeyCode::Char('o'), KeyModifiers::CONTROL),
            (KeyCode::Enter, KeyModifiers::SHIFT),
            (KeyCode::Enter, KeyModifiers::NONE),
        ] {
            assert!(matches!(
                handle_key(&mut state, KeyEvent::new(key, mods)),
                KeyAction::Continue
            ));
            assert_eq!(state.selected, 0);
            assert!(state.pinned.is_empty());
        }
    }
    render_at(&mut vec![], &mut state, false, 40, 5).unwrap();
    handle_key(&mut state, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(state.selected, 1);
    render_at(&mut vec![], &mut state, false, 40, 5).unwrap();
    assert!(matches!(
        handle_key(
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
        ),
        KeyAction::Select(_)
    ));
}

#[test]
fn tc_162_no_space_keeps_help_paging_and_f6_cancel() {
    for discovery in [true, false] {
        let mut state = TuiState::new("");
        state.results = test_rows(vec![("one".into(), 1.0), ("two".into(), 0.0)]);
        if discovery {
            state.open_filelist_if_ready().unwrap();
        } else {
            state.next_filelist_request(false, None);
        }
        render_at(&mut vec![], &mut state, false, 40, 4).unwrap();
        for key in [KeyCode::Down, KeyCode::Enter] {
            assert!(matches!(
                handle_key(&mut state, KeyEvent::new(key, KeyModifiers::NONE)),
                KeyAction::Continue
            ));
            assert_eq!(state.selected, 0);
        }
        assert!(matches!(
            handle_key(&mut state, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            KeyAction::Cancel
        ));
    }
}

#[test]
fn tc_162_no_space_help_pages() {
    let mut state = TuiState::new("");
    state.open_help();
    render_at(&mut vec![], &mut state, false, 40, 4).unwrap();
    handle_key(
        &mut state,
        KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE),
    );
    assert!(state.help_scroll > 0);
}

#[test]
fn tc_162_no_space_fullwidth_label() {
    let mut state = TuiState::new("");
    state.results = test_rows(vec![("東京都".into(), 1.0)]);
    for width in [3, 4, 5] {
        render_at(&mut vec![], &mut state, false, width, 5).unwrap();
        assert_eq!(
            matches!(
                handle_key(
                    &mut state,
                    KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL)
                ),
                KeyAction::DispatchAction(_)
            ),
            width == 5
        );
    }
}

#[test]
fn tc_172_tui_extension_coloring_respects_ranked_folder_kind() {
    force_tui_color_output(true);
    for directory in [true, false] {
        let mut state = TuiState::new("ext:^(rs)?$");
        state.runtime_options.regex = true;
        let rows = SearchRows::build(
            vec![("foo.rs".into(), 1.0)],
            vec![Some(directory)],
            1,
            || false,
        )
        .unwrap();
        state.set_results(rows, None);
        let mut bytes = Vec::new();
        render_at(&mut bytes, &mut state, true, 90, 20).unwrap();
        let frame = String::from_utf8(bytes).unwrap();
        assert_eq!(frame.contains("foo.rs"), directory);
        assert_eq!(frame.contains("foo.\x1b[38;"), !directory);
    }
}

#[test]
fn tc_172_tui_extension_worker_compiles_once_and_only_collects_needed_kinds() {
    for (query, color, collect) in [
        ("ext:^(rs)?$", true, true),
        ("ext:^(rs)?$", false, false),
        ("!ext:txt", true, false),
        ("ext:rs", true, false),
    ] {
        let temp = TestTempDir::new("worker-extension");
        fs::create_dir(temp.path.join("folder.rs")).unwrap();
        let mut state = TuiState::new(query);
        state.root = temp.path.clone();
        state.runtime_options.regex = true;
        state.runtime_options.source = TuiSource::Walker;
        let request = state.next_index_request(temp.path.clone());
        process_index_request(request, &|| false, |response| {
            apply_worker_response(&mut state, response).unwrap()
        });
        let request = state.next_search_request(temp.path.clone(), 5);
        crate::query::reset_compile_counts();
        let (rows, error) = workers::search_rows(
            &request,
            &mut SearchPrefixCache::default(),
            &mut TuiSearchSnapshotCache::default(),
            color,
            &|| false,
        )
        .unwrap();
        assert!(error.is_none());
        assert_eq!(crate::query::query_compile_count(), 1);
        if collect {
            assert_eq!(rows.row_directories, [Some(true)]);
        } else {
            assert!(rows.row_directories.is_empty());
        }
    }
}

#[test]
fn tc_165_creation_snapshot_rejects_replaced_root_before_planning_and_commit() {
    use crate::indexer::{complete_filelist_walk, plan_snapshot};
    for tui in [false, true] {
        for overwrite in [false, true] {
            for after_plan in [false, true] {
                let tmp = TestTempDir::new("creation-swapped");
                let base = tmp.path.canonicalize().unwrap();
                let root = base.join("live");
                let retired = base.join("retired");
                fs::create_dir(&root).unwrap();
                fs::write(root.join("only-A"), "a").unwrap();
                let list = root.join("FileList.txt");
                let parent = base.join("FileList.txt");
                fs::write(&parent, "other\n").unwrap();
                if overwrite {
                    fs::write(&list, "old-A\n").unwrap();
                }
                let entries = if tui {
                    build_filelist_snapshot(&root, false, |_| Ok(()), &|| false).unwrap()
                } else {
                    complete_filelist_walk(&root, false, |_| Ok(()), || false).unwrap()
                };
                let swap = || {
                    fs::rename(&root, &retired).unwrap();
                    fs::create_dir(&root).unwrap();
                    fs::write(root.join("only-B"), "b").unwrap();
                    if overwrite {
                        fs::write(&list, "only-B\n").unwrap();
                    }
                };
                if !after_plan {
                    swap();
                }
                let plan = plan_snapshot(
                    &root,
                    &entries,
                    FileListWriteOptions {
                        allow_root_overwrite: overwrite,
                        propagate_to_ancestors: true,
                    },
                    &|| false,
                );
                let report = if after_plan {
                    let plan = plan.unwrap();
                    swap();
                    execute_filelist_write_plan(&plan, &|| false)
                } else {
                    *plan.expect_err("a snapshot from A must not authorize B")
                };
                assert_eq!(report.status, FileListWriteStatus::Failed);
                assert!(report.committed.is_empty());
                assert_eq!(fs::read(&parent).unwrap(), b"other\n");
                if overwrite {
                    assert_eq!(fs::read(&list).unwrap(), b"only-B\n");
                    assert_eq!(fs::read(retired.join("FileList.txt")).unwrap(), b"old-A\n");
                } else {
                    assert!(!list.exists());
                }
            }
        }
    }
}

#[test]
fn tc_166_waiting_filelist_output_stays_with_confirmed_row_and_pins() {
    for discovery in [false, true] {
        for pinned in [false, true] {
            let mut state = TuiState::new("original");
            state.root = "root".into();
            let request = if discovery {
                Some(state.open_filelist_if_ready().unwrap())
            } else {
                state.next_filelist_request(false, None);
                None
            };
            let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            let progress = state.status.clone();
            assert!(
                matches!(route_key(&mut state, enter), KeyAction::Continue),
                "empty"
            );
            assert_eq!(state.status, progress);
            assert!(!state
                .active_filelist
                .as_ref()
                .unwrap()
                .cancel
                .load(Ordering::Acquire));
            assert!(state.pending_filelist_intent.is_none());
            state.results = test_rows(vec![("aaa".into(), 1.), ("bbb".into(), 0.)]);
            if pinned {
                state.pinned = vec!["hidden".into(), "aaa".into()];
            }
            let expected = selected_paths(&state);
            let KeyAction::Select(output) = route_key(&mut state, enter) else {
                panic!("selection expected")
            };
            state.record_filelist_intent(PendingFileListIntent::SelectOutput(output));
            handle_key(&mut state, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
            assert_eq!(state.current_path().unwrap(), Path::new("bbb"));
            state.pinned.clear();
            state.query = "later".into();
            let exit = if let Some(req) = request {
                settle_filelist_discovery_for_test(
                    &mut state,
                    req.request_id,
                    &req.root,
                    FileListDiscoverySettlement::Canceled,
                )
            } else {
                let (tx, _rx) = latest_request();
                settle_filelist(
                    &mut state,
                    FileListSettlement::Completed,
                    &tx,
                    &TuiIndexFreshness::new(),
                    &TuiActionFreshness::new(),
                )
            };
            assert!(
                matches!(exit,Some(TuiExit::Selected{paths,query,root}) if paths==expected && query=="original" && root==Path::new("root"))
            );
        }
    }
}
#[test]
fn tc_166_write_wait_never_substitutes_later_selection() {
    let mut state = TuiState::new("query");
    state.next_filelist_request(false, None);
    state.results = test_rows(vec![("aaa".into(), 1.), ("bbb".into(), 0.)]);
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    let KeyAction::Select(output) = route_key(&mut state, enter) else {
        panic!("selection expected")
    };
    state.record_filelist_intent(PendingFileListIntent::SelectOutput(output));
    handle_key(&mut state, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let (tx, _rx) = latest_request();
    let exit = settle_filelist(
        &mut state,
        FileListSettlement::Canceled,
        &tx,
        &TuiIndexFreshness::new(),
        &TuiActionFreshness::new(),
    );
    assert!(matches!(exit,Some(TuiExit::Selected{paths,..}) if paths==vec![PathBuf::from("aaa")]));
}

#[test]
fn tc_166_failure_retry_and_second_enter_keep_first_selection() {
    let mut state = TuiState::new("query");
    state.next_filelist_request(false, None);
    state.results = test_rows(vec![("aaa".into(), 1.), ("bbb".into(), 0.)]);
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    for _ in 0..2 {
        let KeyAction::Select(output) = route_key(&mut state, enter) else {
            panic!("selection expected")
        };
        state.record_filelist_intent(PendingFileListIntent::SelectOutput(output));
        state.move_selection(1);
    }
    let (tx, _rx) = latest_request();
    state.active_filelist = None;
    assert!(settle_filelist(
        &mut state,
        FileListSettlement::Failed("failure".into()),
        &tx,
        &TuiIndexFreshness::new(),
        &TuiActionFreshness::new()
    )
    .is_none());
    assert!(
        matches!(route_key(&mut state,enter),KeyAction::Select(output) if output.paths == vec![PathBuf::from("aaa")])
    );
    assert!(state.pending_filelist_intent.is_none());
}

#[test]
fn tc_165_confirmation_cannot_authorize_a_replaced_directory() {
    for source in [TuiSource::Auto, TuiSource::FileList, TuiSource::Walker] {
        for link in [false, true] {
            if link && !cfg!(unix) {
                continue;
            }
            let tmp = TestTempDir::new("confirm-swap");
            let base = tmp.path.canonicalize().unwrap();
            let root = base.join("live");
            let other = base.join("other");
            fs::create_dir(&root).unwrap();
            fs::create_dir(&other).unwrap();
            fs::write(base.join("FileList.txt"), "keep\n").unwrap();
            fs::write(root.join("FileList.txt"), "old-A\n").unwrap();
            fs::write(other.join("FileList.txt"), "old-B\n").unwrap();
            fs::write(other.join("only-B"), "b").unwrap();
            let mut state = TuiState::new("");
            state.root = root.clone();
            state.runtime_options.source = source;
            let request = state.next_index_request(root.clone());
            process_index_request(request, &|| false, |response| {
                if let WorkerResponse::IndexedFinished { root_filelist, .. } = response {
                    state.apply_index_discovery(root_filelist);
                }
            });
            if source == TuiSource::Walker {
                let worker =
                    spawn_filelist_discovery_worker(state.open_filelist_if_ready().unwrap())
                        .unwrap();
                let result = worker.result.recv().unwrap();
                worker.join();
                let FileListWorkerResult::DiscoveryFinished {
                    request_id,
                    discovered,
                    canceled: false,
                    ..
                } = result
                else {
                    panic!()
                };
                settle_filelist_discovery_for_test(
                    &mut state,
                    request_id,
                    &root,
                    FileListDiscoverySettlement::Completed(discovered),
                );
            } else {
                assert!(state.open_filelist_if_ready().is_none());
            }
            let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            assert!(matches!(handle_key(&mut state, enter), KeyAction::Continue));
            fs::rename(&root, base.join("retired")).unwrap();
            if link {
                #[cfg(unix)]
                std::os::unix::fs::symlink(&other, &root).unwrap();
            } else {
                fs::rename(&other, &root).unwrap();
            }
            assert!(matches!(
                handle_key(&mut state, enter),
                KeyAction::StartFileList {
                    confirmed_output: Some(RootFileList::Text(_)),
                    ..
                }
            ));
            let worker = spawn_filelist_worker(
                state.next_filelist_request(true, Some(RootFileList::Text("FileList.txt".into()))),
            )
            .unwrap();
            let response = worker.result.recv().unwrap();
            worker.join();
            let FileListWorkerResult::Finished { report, .. } = response else {
                panic!()
            };
            assert_eq!(report.status, FileListWriteStatus::Failed, "{report:?}");
            assert!(report.committed.is_empty());
            assert_eq!(fs::read(root.join("FileList.txt")).unwrap(), b"old-B\n");
            assert_eq!(fs::read(base.join("FileList.txt")).unwrap(), b"keep\n");
        }
    }
}

#[test]
fn tc_165_walker_f6_rejects_an_intervening_root_before_confirmation() {
    let tmp = TestTempDir::new("walker-aba");
    let base = tmp.path.canonicalize().unwrap();
    let root = base.join("live");
    let retired = base.join("retired");
    let other = base.join("other");
    fs::create_dir(&root).unwrap();
    fs::write(base.join("FileList.txt"), "parent\n").unwrap();
    fs::write(root.join("FileList.txt"), "old-A\n").unwrap();
    let mut state = TuiState::new("");
    state.root = root.clone();
    state.runtime_options.source = TuiSource::Walker;
    let request = state.next_index_request(root.clone());
    process_index_request(request, &|| false, |_| {});
    fs::rename(&root, &retired).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("FileList.txt"), "old-B\n").unwrap();
    let worker = spawn_filelist_discovery_worker(state.open_filelist_if_ready().unwrap()).unwrap();
    let result = worker.result.recv().unwrap();
    worker.join();
    fs::rename(&root, &other).unwrap();
    fs::rename(&retired, &root).unwrap();
    let FileListWorkerResult::Failed {
        request_id, error, ..
    } = result
    else {
        panic!("F6 accepted the intervening directory")
    };
    settle_filelist_discovery_for_test(
        &mut state,
        request_id,
        &root,
        FileListDiscoverySettlement::Failed(error),
    );
    assert!(state.filelist_confirmation.is_none());
    assert!(!state.root_filelist_known);
    assert_eq!(fs::read(root.join("FileList.txt")).unwrap(), b"old-A\n");
    assert_eq!(fs::read(other.join("FileList.txt")).unwrap(), b"old-B\n");
    assert_eq!(fs::read(base.join("FileList.txt")).unwrap(), b"parent\n");
}

#[test]
fn tc_163_f4_reports_failed_root_read_without_an_empty_picker() {
    let mut state = TuiState::new("query");
    state.saved_roots_error = Some("Cannot read saved roots".into());
    let key = KeyEvent::new(KeyCode::F(4), KeyModifiers::NONE);
    assert!(matches!(route_key(&mut state, key), KeyAction::Continue));
    assert!(state.root_picker.is_none());
    assert_eq!(state.status, "Cannot read saved roots");
    assert_eq!(state.query, "query");
}

#[test]
fn root_ignore_v2_tui_refresh_rejects_stale_rules_and_keeps_last_good() {
    let first = TestTempDir::new("tui-ignore-first");
    let second = TestTempDir::new("tui-ignore-second");
    for temp in [&first, &second] {
        fs::write(temp.path.join("a.txt"), "").unwrap();
        fs::write(temp.path.join("b.txt"), "").unwrap();
    }
    fs::write(first.path.join(".flistwalkerignore"), "a.txt").unwrap();
    fs::write(second.path.join(".flistwalkerignore"), "b.txt").unwrap();
    let mut state = TuiState::new("");
    state.ignore_source = Some(crate::ignore_list::IgnoreSource::Auto);
    state.root = first.path.clone();
    state.runtime_options.ignore_enabled = true;
    let run = |state: &mut TuiState| {
        let req = state.next_index_request(state.root.clone());
        process_index_request(req, &|| false, |msg| {
            apply_worker_response(state, msg).unwrap()
        });
        let (rows, error) = search(
            &state.next_search_request(state.root.clone(), 100),
            &mut SearchPrefixCache::default(),
            &mut TuiSearchSnapshotCache::default(),
        );
        assert!(error.is_none());
        rows.iter()
            .filter(|(p, _)| p.extension().is_some_and(|s| s == "txt"))
            .map(|(p, _)| p.file_name().unwrap().to_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(run(&mut state), ["b.txt"]);
    let old = state.ignore_terms.clone();
    let old_id = state.next_index_request_id;
    state.root = second.path.clone();
    assert_eq!(run(&mut state), ["a.txt"]);
    apply_worker_response(
        &mut state,
        WorkerResponse::IgnoreLoaded {
            request_id: old_id,
            root: first.path.clone(),
            rules: Ok(old),
        },
    )
    .unwrap();
    assert_eq!(state.ignore_terms.root.as_ref(), Some(&second.path));
    fs::write(second.path.join(".flistwalkerignore"), "**").unwrap();
    state.prepare_refresh();
    assert_eq!(run(&mut state), ["a.txt"]);
    state.status = "Index failed".into();
    assert!(state.status_line().starts_with("Ignore: line 1"));
    assert!(state.status_for_width(60).contains("Index failed"));
    fs::write(second.path.join(".flistwalkerignore"), "a.txt").unwrap();
    state.prepare_refresh();
    assert_eq!(run(&mut state), ["b.txt"]);
}

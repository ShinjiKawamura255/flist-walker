use super::*;

#[test]
fn lifecycle_mutation_is_confined_to_owner_transition_apis() {
    let tab_state = include_str!("../tab_state.rs");
    let index_coordinator = include_str!("../index_coordinator.rs");
    assert!(!tab_state.contains("pub(super) lifecycle: TabResourceLifecycle"));
    assert!(!tab_state.contains("pub(super) committed_snapshot_present: bool"));
    assert!(!tab_state.contains("pub(super) resource_state: TabResourceState"));
    assert!(!index_coordinator.contains("pub(super) resource_state: TabResourceState"));
    assert!(!tab_state.contains("impl DerefMut for TabIndexState"));
    assert!(!index_coordinator.contains("impl DerefMut for IndexCoordinator"));

    for (name, source) in [
        ("coordinator.rs", include_str!("../coordinator.rs")),
        ("pipeline.rs", include_str!("../pipeline.rs")),
        ("tabs.rs", include_str!("../tabs.rs")),
        ("tab_resources.rs", include_str!("../tab_resources.rs")),
    ] {
        let compact = source
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect::<String>();
        assert!(
            !compact.contains(".resource_state.apply(")
                && !compact.contains(".lifecycle=")
                && !compact.contains(".committed_snapshot_present="),
            "{name} bypasses an owner lifecycle transition API"
        );
    }
}

#[test]
fn tc_207_active_and_inactive_resource_transitions_share_one_reducer() {
    use crate::app::tab_state::{TabResourceState, TabResourceTransition};

    let root = test_root("tc-207-shared-resource-transition-reducer");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let mut inactive = app.capture_active_tab_state(900);
    let lifecycles = [
        TabResourceLifecycle::Dormant,
        TabResourceLifecycle::Loading,
        TabResourceLifecycle::Ready,
        TabResourceLifecycle::Refreshing,
        TabResourceLifecycle::Failed,
        TabResourceLifecycle::Evicted,
    ];

    for lifecycle in lifecycles {
        for committed_snapshot_present in [false, true] {
            let initial = TabResourceState::new(lifecycle, committed_snapshot_present);
            let cases = [
                (
                    TabResourceTransition::Begin,
                    TabResourceState::new(
                        if committed_snapshot_present {
                            TabResourceLifecycle::Refreshing
                        } else {
                            TabResourceLifecycle::Loading
                        },
                        committed_snapshot_present,
                    ),
                ),
                (
                    TabResourceTransition::Success,
                    TabResourceState::new(TabResourceLifecycle::Ready, true),
                ),
                (
                    TabResourceTransition::Failure,
                    TabResourceState::new(TabResourceLifecycle::Failed, committed_snapshot_present),
                ),
                (
                    TabResourceTransition::Cancel,
                    TabResourceState::new(
                        if committed_snapshot_present {
                            TabResourceLifecycle::Ready
                        } else {
                            TabResourceLifecycle::Dormant
                        },
                        committed_snapshot_present,
                    ),
                ),
                (
                    TabResourceTransition::Evict,
                    TabResourceState::new(TabResourceLifecycle::Evicted, false),
                ),
                (
                    TabResourceTransition::Reset,
                    TabResourceState::new(TabResourceLifecycle::Dormant, false),
                ),
                (
                    TabResourceTransition::SnapshotRemoved,
                    TabResourceState::new(lifecycle, false),
                ),
                (
                    TabResourceTransition::SnapshotRestored,
                    TabResourceState::new(lifecycle, true),
                ),
                (
                    TabResourceTransition::Dormant,
                    TabResourceState::new(
                        TabResourceLifecycle::Dormant,
                        committed_snapshot_present,
                    ),
                ),
            ];

            for (transition, expected) in cases {
                app.shell.indexing.set_resource_state_for_test(initial);
                inactive.index_state.set_resource_state_for_test(initial);
                app.shell.indexing.apply_resource_transition(transition);
                inactive.index_state.apply_resource_transition(transition);
                assert_eq!(
                    app.shell.indexing.resource_state(),
                    expected,
                    "active transition {transition:?}"
                );
                assert_eq!(
                    inactive.index_state.resource_state(),
                    app.shell.indexing.resource_state()
                );
            }

            let evicted = TabResourceState::new(TabResourceLifecycle::Evicted, false);
            app.shell.indexing.set_resource_state_for_test(evicted);
            inactive.index_state.set_resource_state_for_test(evicted);
            // A successful reclaim consumes the retired payload and leaves both
            // owners in the post-eviction state; only Full returns ownership.
            assert_eq!(app.shell.indexing.resource_state(), evicted);
            assert_eq!(
                inactive.index_state.resource_state(),
                app.shell.indexing.resource_state()
            );

            app.shell
                .indexing
                .apply_resource_transition(TabResourceTransition::ReclaimFullRollback(initial));
            inactive
                .index_state
                .apply_resource_transition(TabResourceTransition::ReclaimFullRollback(initial));
            assert_eq!(app.shell.indexing.resource_state(), initial);
            assert_eq!(
                inactive.index_state.resource_state(),
                app.shell.indexing.resource_state()
            );
        }
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ctrl_t_creates_new_tab_and_activates_it() {
    let root = test_root("shortcut-ctrl-t-new-tab");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "query".to_string());
    assert_eq!(app.shell.tabs.len(), 1);
    assert_eq!(app.shell.tabs.active_tab, 0);

    run_shortcuts_frame(
        &mut app,
        true,
        vec![egui::Event::Key {
            key: egui::Key::T,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: gui_shortcut_modifiers(false),
        }],
    );

    assert_eq!(app.shell.tabs.len(), 2);
    assert_eq!(app.shell.tabs.active_tab, 1);
    assert!(app.shell.runtime.query_state.query.is_empty());
    assert!(app.shell.runtime.use_filelist);
    assert_eq!(app.shell.tabs.get(1).expect("tab 1").tab_accent, None);
    assert!(app.shell.ui.focus_query_requested);
    assert!(!app.shell.ui.unfocus_query_requested);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_209_meaningful_interaction_protects_large_recent_inactive_snapshot() {
    let root = test_root("tc-209-meaningful-recent-inactive");
    fs::create_dir_all(&root).expect("create root");
    let settings = test_settings_scope("tc-209-retention-settings");
    let mut app = settings.app(root.clone(), 50, String::new());
    app.create_new_tab();
    app.switch_to_tab_index(0);
    app.shell.indexing.pending_request_id = None;
    app.shell.indexing.in_progress = false;
    app.shell.indexing.warm_tab_id = None;
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    app.shell.indexing.pending_queue.clear();
    app.shell.indexing.inflight_requests.clear();
    app.shell.indexing.request_tabs.clear();
    {
        let target = app.shell.tabs.get_mut(1).expect("target tab");
        target.index_state.clear_index_request_state();
        target
            .index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        target
            .index_state
            .set_committed_snapshot_present_for_test(true);
    }

    let activated_at = Instant::now();
    app.shell.tabs.set_active_tab_index_at(0, activated_at);
    app.shell.runtime.query_state.query = "sentinel".into();
    app.mark_query_edited();
    // Query edit invalidates sort; seed the settled query/sort snapshot AFTER it.
    let active_id = app.current_tab_id().expect("active tab");
    let paths = ["sentinel-c.txt", "sentinel-b.txt", "sentinel-a.txt"].map(|name| root.join(name));
    for path in &paths {
        fs::write(path, "fixture").expect("write sentinel");
    }
    let mut contents = Vec::with_capacity(TAB_RESOURCE_CACHE_MAX_WEIGHT + 1);
    contents.extend(paths.iter().cloned().map(file_entry));
    let retained = Arc::new(contents);
    let allocation = retained.as_ptr();
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::clone(&retained);
    app.shell.runtime.committed_for_test_mut().entries = retained;
    let base = paths
        .iter()
        .enumerate()
        .map(|(i, p)| (p.clone(), (3 - i) as f64))
        .collect::<Vec<_>>();
    let visible = base.iter().rev().cloned().collect::<Vec<_>>();
    {
        let committed = app.shell.runtime.committed_for_test_mut();
        committed.base_results = base.clone();
        committed.results = visible.clone();
        committed.current_row = Some(1);
        committed.total_match_count = 3;
    }
    app.shell.runtime.result_sort_mode = ResultSortMode::NameAsc;
    app.shell.runtime.result_sort_scope = ResultSortScope::ShownResults;
    app.shell.runtime.pinned_paths.insert(paths[2].clone());
    let next_request_id = app.shell.indexing.next_request_id;
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);

    app.switch_to_tab_index_at(1, activated_at + Duration::from_millis(10));

    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(active_id));
    let retained_tab = app.shell.tabs.get(0).expect("retained tab");
    assert_eq!(
        retained_tab.index_state.lifecycle(),
        TabResourceLifecycle::Ready
    );
    assert!(retained_tab.index_state.committed_snapshot_present());
    assert!(retained_tab.heavy_resource_weight() > TAB_RESOURCE_CACHE_MAX_WEIGHT);
    assert_eq!(
        retained_tab.result_state.committed.all_entries.as_ptr(),
        allocation
    );
    assert_eq!(retained_tab.result_state.committed.results, visible);

    app.switch_to_tab_index_at(0, activated_at + Duration::from_millis(20));
    assert_eq!(app.current_tab_id(), Some(active_id));
    assert_eq!(
        app.shell.runtime.all_entries.capacity(),
        TAB_RESOURCE_CACHE_MAX_WEIGHT + 1
    );
    assert_eq!(app.shell.runtime.all_entries.as_ptr(), allocation);
    assert_eq!(app.shell.runtime.entries.as_ptr(), allocation);
    assert_eq!(
        app.shell
            .runtime
            .all_entries
            .iter()
            .map(|e| &e.path)
            .collect::<Vec<_>>(),
        paths.iter().collect::<Vec<_>>()
    );
    assert_eq!(
        app.shell
            .runtime
            .entries
            .iter()
            .map(|e| &e.path)
            .collect::<Vec<_>>(),
        paths.iter().collect::<Vec<_>>()
    );
    assert_eq!(app.shell.runtime.base_results, base);
    assert_eq!(app.shell.runtime.results, visible);
    assert_eq!(app.shell.runtime.query_state.query, "sentinel");
    assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::NameAsc);
    assert_eq!(
        app.shell.runtime.result_sort_scope,
        ResultSortScope::ShownResults
    );
    assert_eq!(
        app.shell.runtime.pinned_paths,
        std::collections::BTreeSet::from([paths[2].clone()])
    );
    assert_eq!(app.shell.runtime.current_row, Some(1));
    assert_eq!(app.shell.runtime.results[1].0, paths[1]);
    assert_eq!(app.shell.indexing.next_request_id, next_request_id);
    assert!(app.shell.indexing.pending_request_id.is_none());
    assert!(app.shell.indexing.pending_queue.is_empty());
    assert!(
        index_rx.try_recv().is_err(),
        "retained Ready tab must not reindex"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_209_incidental_tab_does_not_replace_recent_inactive() {
    let root = test_root("tc-209-incidental-does-not-replace");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.create_new_tab();
    app.switch_to_tab_index(0);
    app.shell.indexing.pending_request_id = None;
    app.shell.indexing.in_progress = false;
    app.shell.indexing.warm_tab_id = None;
    for index in 1..3 {
        let tab = app.shell.tabs.get_mut(index).expect("inactive tab");
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
    }

    let first_id = app.current_tab_id().expect("first tab");
    let incidental_id = app.shell.tabs.get(1).expect("second tab").id;
    let first_entry = file_entry(root.join("first.txt"));
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![first_entry.clone()]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![first_entry]);
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    let activated_at = Instant::now();
    app.shell.tabs.set_active_tab_index_at(0, activated_at);
    app.mark_query_edited();
    app.switch_to_tab_index_at(1, activated_at + Duration::from_millis(10));
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(first_id));

    app.switch_to_tab_index_at(2, activated_at + Duration::from_millis(20));

    assert_ne!(first_id, incidental_id);
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(first_id));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_209_recent_inactive_classification_is_orthogonal_to_warm_role() {
    let root = test_root("tc-209-recent-inactive-warm-orthogonal");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.switch_to_tab_index(0);
    let active_id = app.current_tab_id().expect("active tab");
    let entry = file_entry(root.join("partial.txt"));
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![entry.clone()]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![entry]);
    app.shell.indexing.pending_request_id = Some(7_001);
    app.shell.indexing.in_progress = true;
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Refreshing);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    {
        let target = app.shell.tabs.get_mut(1).expect("target tab");
        target.index_state.clear_index_request_state();
        target
            .index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        target
            .index_state
            .set_committed_snapshot_present_for_test(true);
    }
    app.mark_query_edited();

    app.switch_to_tab_index(1);

    assert_eq!(app.shell.indexing.warm_tab_id, Some(active_id));
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(active_id));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_210_active_duration_alone_qualifies_recent_inactive() {
    let root = test_root("tc-210-active-duration-qualifies");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.switch_to_tab_index(0);
    app.shell.indexing.pending_request_id = None;
    app.shell.indexing.in_progress = false;
    app.shell.indexing.warm_tab_id = None;
    let active_id = app.current_tab_id().expect("active tab");
    let entry = file_entry(root.join("retained.txt"));
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![entry.clone()]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![entry]);
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);

    let activated_at = Instant::now();
    app.shell.tabs.set_active_tab_index_at(0, activated_at);
    app.switch_to_tab_index_at(1, activated_at + TAB_RECENT_INACTIVE_ENGAGEMENT_THRESHOLD);

    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(active_id));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_210_reordering_active_tab_does_not_reset_its_tenure() {
    let root = test_root("tc-210-reorder-keeps-tenure");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.switch_to_tab_index(0);
    app.shell.indexing.pending_request_id = None;
    app.shell.indexing.in_progress = false;
    app.shell.indexing.warm_tab_id = None;
    let active_id = app.current_tab_id().expect("active tab");
    let entry = file_entry(root.join("retained.txt"));
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![entry.clone()]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![entry]);
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);

    let activated_at = Instant::now();
    app.shell.tabs.set_active_tab_index_at(0, activated_at);
    app.move_tab(0, 1);
    app.switch_to_tab_index_at(0, activated_at + TAB_RECENT_INACTIVE_ENGAGEMENT_THRESHOLD);

    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(active_id));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_210_closing_engaged_active_tab_does_not_replace_existing_recent_inactive() {
    let root = test_root("tc-210-close-keeps-existing-recent");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.create_new_tab();
    app.switch_to_tab_index(0);
    app.shell.indexing.pending_request_id = None;
    app.shell.indexing.in_progress = false;
    app.shell.indexing.warm_tab_id = None;
    for index in 1..3 {
        let tab = app.shell.tabs.get_mut(index).expect("inactive tab");
        tab.index_state.clear_index_request_state();
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
    }
    let first_id = app.current_tab_id().expect("first tab");
    let entry = file_entry(root.join("first.txt"));
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![entry.clone()]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![entry]);
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    app.mark_query_edited();
    app.switch_to_tab_index(1);
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(first_id));

    app.mark_query_edited();
    app.close_active_tab();

    assert_eq!(app.shell.tabs.active_tab_index(), 1);
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(first_id));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_210_reclaimer_full_rolls_back_recent_and_active_engagement() {
    let root = test_root("tc-210-reclaimer-full-rolls-back-recent");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.create_new_tab();
    app.create_new_tab();
    app.switch_to_tab_index(0);
    app.shell.indexing.pending_request_id = None;
    app.shell.indexing.in_progress = false;
    app.shell.indexing.warm_tab_id = None;

    let large_capacity = TAB_RESOURCE_CACHE_HARD_MAX_WEIGHT / 2 + 1;
    for index in 1..4 {
        let tab = app.shell.tabs.get_mut(index).expect("inactive tab");
        tab.index_state.clear_index_request_state();
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
    }
    {
        let second = app.shell.tabs.get_mut(1).expect("second tab");
        let entries = Arc::new(Vec::with_capacity(large_capacity));
        second.result_state.committed.all_entries = Arc::clone(&entries);
        second.result_state.committed.entries = entries;
    }
    let first_id = app.current_tab_id().expect("first tab");
    let second_id = app.shell.tabs.get(1).expect("second tab").id;
    let ordinary_id = app.shell.tabs.get(3).expect("ordinary tab").id;
    let entries = Arc::new(Vec::with_capacity(large_capacity));
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::clone(&entries);
    app.shell.runtime.committed_for_test_mut().entries = entries;
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);

    let activated_at = Instant::now();
    app.shell.tabs.set_active_tab_index_at(0, activated_at);
    app.mark_query_edited();
    app.switch_to_tab_index_at(1, activated_at + Duration::from_millis(10));
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(first_id));

    let ordinary_entry = file_entry(root.join("ordinary.txt"));
    {
        let ordinary = app.shell.tabs.get_mut(3).expect("ordinary tab");
        ordinary.result_state.committed.all_entries = Arc::new(vec![ordinary_entry]);
        ordinary.result_state.committed.entries =
            Arc::clone(&ordinary.result_state.committed.all_entries);
    }
    app.shell.tabs.touch_heavy_resource(ordinary_id);
    app.mark_query_edited();
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY - 1 {
        let mut queued = app.capture_active_tab_state(8_000 + index as u64);
        let entry = file_entry(root.join(format!("queued-{index}.txt")));
        queued.result_state.committed.all_entries = Arc::new(vec![entry]);
        queued.result_state.committed.entries =
            Arc::clone(&queued.result_state.committed.all_entries);
        app.shell
            .tabs
            .retire_tab_resources_for_test(queued.take_heavy_resources())
            .expect("reserve all but one reclaimer slot");
    }

    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    let pending = root.join("pending.txt");
    app.queue_kind_resolution(pending.clone());
    app.switch_to_tab_index_at(2, activated_at + Duration::from_millis(20));

    assert_eq!(
        app.shell.indexing.build.pending_kind_paths.front(),
        Some(&pending)
    );
    assert!(app
        .shell
        .indexing
        .build
        .pending_kind_paths_set
        .contains(&pending));
    assert_eq!(app.current_tab_id(), Some(second_id));
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(first_id));
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .expect("existing recent tab")
            .index_state
            .lifecycle(),
        TabResourceLifecycle::Ready
    );
    assert_eq!(
        app.shell
            .tabs
            .get(3)
            .expect("ordinary tab")
            .index_state
            .lifecycle(),
        TabResourceLifecycle::Evicted
    );
    assert_eq!(
        app.shell.tabs.reclaimer_pending(),
        TAB_RESOURCE_RECLAIMER_CAPACITY
    );

    let small_entries = Arc::new(vec![file_entry(root.join("second-small.txt"))]);
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::clone(&small_entries);
    app.shell.runtime.committed_for_test_mut().entries = small_entries;
    app.shell.tabs.resume_resource_reclaimer();
    app.switch_to_tab_index_at(2, activated_at + Duration::from_millis(30));

    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(second_id));
    let _ = fs::remove_dir_all(&root);
}

fn recent_rollback_fixture(
    name: &str,
    seed_closed_tab: bool,
) -> (PathBuf, FlistWalkerApp, Instant, u64, u64) {
    let root = test_root(name);
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.create_new_tab();
    if seed_closed_tab {
        app.create_new_tab();
    }
    app.switch_to_tab_index(0);
    app.shell.indexing.pending_request_id = None;
    app.shell.indexing.in_progress = false;
    app.shell.indexing.warm_tab_id = None;
    for index in 1..app.shell.tabs.len() {
        let tab = app.shell.tabs.get_mut(index).expect("inactive tab");
        tab.index_state.clear_index_request_state();
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
    }
    if seed_closed_tab {
        app.close_tab_index(app.shell.tabs.len() - 1);
        assert_eq!(app.shell.tabs.closed_tab_count(), 1);
    }

    let large_capacity = TAB_RESOURCE_CACHE_HARD_MAX_WEIGHT / 2 + 1;
    {
        let second = app.shell.tabs.get_mut(1).expect("second tab");
        let entries = Arc::new(Vec::with_capacity(large_capacity));
        second.result_state.committed.all_entries = Arc::clone(&entries);
        second.result_state.committed.entries = entries;
    }
    let first_id = app.current_tab_id().expect("first tab");
    let second_id = app.shell.tabs.get(1).expect("second tab").id;
    let entries = Arc::new(Vec::with_capacity(large_capacity));
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::clone(&entries);
    app.shell.runtime.committed_for_test_mut().entries = entries;
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    let activated_at = Instant::now();
    app.shell.tabs.set_active_tab_index_at(0, activated_at);
    app.mark_query_edited();
    app.switch_to_tab_index_at(1, activated_at + Duration::from_millis(10));
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(first_id));
    app.mark_query_edited();
    (root, app, activated_at, first_id, second_id)
}

fn assert_rollback_restored_engagement(
    app: &mut FlistWalkerApp,
    root: &Path,
    activated_at: Instant,
    first_id: u64,
    second_id: u64,
) {
    assert_eq!(app.current_tab_id(), Some(second_id));
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(first_id));
    let entries = Arc::new(vec![file_entry(root.join("second-small.txt"))]);
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::clone(&entries);
    app.shell.runtime.committed_for_test_mut().entries = entries;
    app.switch_to_tab_index_at(2, activated_at + Duration::from_millis(30));
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(second_id));
}

fn fill_paused_reclaimer(app: &mut FlistWalkerApp, root: &Path) {
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut queued = app.capture_active_tab_state(9_000 + index as u64);
        let entry = file_entry(root.join(format!("full-{index}.txt")));
        queued.result_state.committed.all_entries = Arc::new(vec![entry]);
        queued.result_state.committed.entries =
            Arc::clone(&queued.result_state.committed.all_entries);
        app.shell
            .tabs
            .retire_tab_resources_for_test(queued.take_heavy_resources())
            .expect("fill paused reclaimer");
    }
}

#[test]
fn tc_210_hard_pressure_transition_completes_with_reserved_batch() {
    let (root, mut app, activated_at, first_id, second_id) =
        recent_rollback_fixture("tc-210-hard-transition-reserved-batch", false);

    app.switch_to_tab_index_at(2, activated_at + Duration::from_millis(20));

    assert_ne!(app.current_tab_id(), Some(second_id));
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(second_id));
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .expect("superseded recent tab")
            .index_state
            .lifecycle(),
        TabResourceLifecycle::Evicted
    );
    assert_ne!(app.shell.tabs.recent_inactive_tab_id(), Some(first_id));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_210_failed_create_rolls_back_recent_and_active_engagement() {
    let (root, mut app, activated_at, first_id, second_id) =
        recent_rollback_fixture("tc-210-create-rolls-back-recent", false);
    let tab_count = app.shell.tabs.len();
    fill_paused_reclaimer(&mut app, &root);

    app.create_new_tab();

    assert_eq!(app.shell.tabs.len(), tab_count);
    assert_rollback_restored_engagement(&mut app, &root, activated_at, first_id, second_id);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_210_failed_closed_restore_rolls_back_recent_and_active_engagement() {
    let (root, mut app, activated_at, first_id, second_id) =
        recent_rollback_fixture("tc-210-closed-restore-rolls-back-recent", true);
    fill_paused_reclaimer(&mut app, &root);

    app.restore_recently_closed_tab();

    assert_eq!(app.shell.tabs.closed_tab_count(), 1);
    assert_rollback_restored_engagement(&mut app, &root, activated_at, first_id, second_id);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_210_failed_active_close_rolls_back_recent_and_active_engagement() {
    let (root, mut app, activated_at, first_id, second_id) =
        recent_rollback_fixture("tc-210-active-close-rolls-back-recent", false);
    let tab_count = app.shell.tabs.len();
    fill_paused_reclaimer(&mut app, &root);

    app.close_active_tab();

    assert_eq!(app.shell.tabs.len(), tab_count);
    assert_eq!(app.shell.tabs.closed_tab_count(), 0);
    assert_rollback_restored_engagement(&mut app, &root, activated_at, first_id, second_id);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_211_expired_recent_inactive_becomes_soft_budget_eligible() {
    let root = test_root("tc-211-expired-recent-inactive");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.switch_to_tab_index(0);
    app.shell.indexing.pending_request_id = None;
    app.shell.indexing.in_progress = false;
    app.shell.indexing.warm_tab_id = None;
    let active_id = app.current_tab_id().expect("active tab");
    let retained = Arc::new(Vec::with_capacity(TAB_RESOURCE_CACHE_MAX_WEIGHT + 1));
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::clone(&retained);
    app.shell.runtime.committed_for_test_mut().entries = retained;
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);

    let activated_at = Instant::now();
    app.shell.tabs.set_active_tab_index_at(0, activated_at);
    app.mark_query_edited();
    let deactivated_at = activated_at + Duration::from_millis(10);
    app.switch_to_tab_index_at(1, deactivated_at);
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(active_id));

    assert!(app.shell.tabs.enforce_resource_budget_at(
        app.current_tab_id(),
        None,
        deactivated_at + TAB_RECENT_INACTIVE_GRACE + Duration::from_millis(1),
    ));

    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), None);
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .expect("expired tab")
            .index_state
            .lifecycle(),
        TabResourceLifecycle::Evicted
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_211_hard_pressure_can_evict_recent_inactive_during_grace() {
    let root = test_root("tc-211-hard-pressure-overrides-grace");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.switch_to_tab_index(0);
    app.shell.indexing.pending_request_id = None;
    app.shell.indexing.in_progress = false;
    app.shell.indexing.warm_tab_id = None;
    let active_id = app.current_tab_id().expect("active tab");
    app.shell.runtime.committed_for_test_mut().preview =
        String::with_capacity(TAB_RESOURCE_CACHE_MAX_WEIGHT + 1);
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);

    let activated_at = Instant::now();
    app.shell.tabs.set_active_tab_index_at(0, activated_at);
    app.mark_query_edited();
    app.switch_to_tab_index_at(1, activated_at + Duration::from_millis(10));
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(active_id));
    app.shell
        .tabs
        .get_mut(0)
        .expect("recent tab")
        .result_state
        .committed
        .preview = String::with_capacity(TAB_RESOURCE_CACHE_HARD_MAX_WEIGHT + 1);

    assert!(app.shell.tabs.enforce_resource_budget_at(
        app.current_tab_id(),
        None,
        activated_at + Duration::from_millis(20),
    ));

    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), None);
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .expect("hard-pressure tab")
            .index_state
            .lifecycle(),
        TabResourceLifecycle::Evicted
    );
    assert_ne!(app.current_tab_id(), Some(active_id));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_211_hard_count_pressure_can_evict_recent_inactive_during_grace() {
    let root = test_root("tc-211-hard-count-overrides-grace");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    for _ in 0..=TAB_RESOURCE_CACHE_HARD_MAX_COUNT {
        app.create_new_tab();
    }
    app.switch_to_tab_index(0);
    app.shell.indexing.pending_request_id = None;
    app.shell.indexing.in_progress = false;
    app.shell.indexing.warm_tab_id = None;
    for index in 1..app.shell.tabs.len() {
        let tab = app.shell.tabs.get_mut(index).expect("inactive tab");
        tab.index_state.clear_index_request_state();
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
    }
    let recent_id = app.current_tab_id().expect("recent tab");
    let entry = file_entry(root.join("recent.txt"));
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![entry]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::clone(&app.shell.runtime.all_entries);
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    app.mark_query_edited();
    let active_index = app.shell.tabs.len() - 1;
    app.switch_to_tab_index(active_index);
    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), Some(recent_id));

    for index in 1..active_index {
        let tab_id = {
            let tab = app.shell.tabs.get_mut(index).expect("in-flight tab");
            let entry = file_entry(root.join(format!("in-flight-{index}.txt")));
            tab.result_state.committed.all_entries = Arc::new(vec![entry]);
            tab.result_state.committed.entries =
                Arc::clone(&tab.result_state.committed.all_entries);
            tab.index_state.build_reclaim_pending = true;
            tab.id
        };
        app.shell.tabs.touch_heavy_resource(tab_id);
    }

    assert!(!app
        .shell
        .tabs
        .enforce_resource_budget_at(app.current_tab_id(), None, Instant::now(),));

    assert_eq!(app.shell.tabs.recent_inactive_tab_id(), None);
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .expect("hard-count recent tab")
            .index_state
            .lifecycle(),
        TabResourceLifecycle::Evicted
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_open_inactive_snapshots_share_the_bounded_lru() {
    let root = test_root("tc-207-open-lru");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.create_new_tab();
    app.create_new_tab();
    let active_tab_id = app.current_tab_id();
    let inactive_ids = (0..3)
        .map(|index| app.shell.tabs.get(index).expect("inactive tab").id)
        .collect::<Vec<_>>();
    for (index, tab_id) in inactive_ids.iter().copied().enumerate() {
        let entry = file_entry(root.join(format!("cached-{index}.txt")));
        let tab = app.shell.tabs.get_mut(index).expect("inactive tab");
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.result_state.committed.all_entries = Arc::new(vec![entry.clone()]);
        tab.result_state.committed.entries = Arc::new(vec![entry]);
        app.shell.tabs.touch_heavy_resource(tab_id);
    }

    assert!(app.shell.tabs.enforce_resource_budget(active_tab_id, None));
    assert_eq!(
        app.shell
            .tabs
            .cached_heavy_resource_count(active_tab_id, None),
        TAB_RESOURCE_CACHE_MAX_COUNT
    );
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .expect("oldest tab")
            .index_state
            .lifecycle(),
        TabResourceLifecycle::Evicted
    );
    assert!(app.shell.tabs.reclaimer_pending() <= TAB_RESOURCE_RECLAIMER_CAPACITY);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_reclaimer_full_returns_heavy_ownership_to_the_caller() {
    let root = test_root("tc-207-reclaimer-full");
    fs::create_dir_all(&root).expect("create root");
    let app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let reclaimer = TabResourceReclaimer::paused_for_test();
    let mut accepted = app.capture_active_tab_state(700);
    accepted
        .index_state
        .set_resource_state_for_test(crate::app::tab_state::TabResourceState::new(
            TabResourceLifecycle::Ready,
            true,
        ));
    accepted.result_state.committed.all_entries =
        Arc::new(vec![file_entry(root.join("queued-0.txt"))]);
    reclaimer
        .try_retire(accepted.take_heavy_resources())
        .expect("reclaimer queue accepts payload");
    assert_eq!(
        accepted.index_state.lifecycle(),
        TabResourceLifecycle::Evicted
    );
    assert!(!accepted.index_state.committed_snapshot_present());

    for index in 1..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(700 + index as u64);
        tab.result_state.committed.all_entries =
            Arc::new(vec![file_entry(root.join(format!("queued-{index}.txt")))]);
        reclaimer
            .try_retire(tab.take_heavy_resources())
            .expect("reclaimer queue accepts capacity");
    }
    let mut overflow = app.capture_active_tab_state(999);
    overflow
        .index_state
        .set_resource_state_for_test(crate::app::tab_state::TabResourceState::new(
            TabResourceLifecycle::Refreshing,
            true,
        ));
    overflow.result_state.committed.all_entries =
        Arc::new(vec![file_entry(root.join("overflow.txt"))]);
    let returned = reclaimer
        .try_retire(overflow.take_heavy_resources())
        .expect_err("full reclaimer must return ownership");
    overflow.restore_heavy_resources(*returned);
    assert_eq!(overflow.result_state.committed.all_entries.len(), 1);
    assert_eq!(
        overflow.index_state.lifecycle(),
        TabResourceLifecycle::Refreshing
    );
    assert!(overflow.index_state.committed_snapshot_present());
    assert_eq!(reclaimer.pending(), TAB_RESOURCE_RECLAIMER_CAPACITY);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_210_reserved_reclaimer_slot_cannot_be_stolen_by_normal_retirement() {
    let root = test_root("tc-210-reserved-reclaimer-slot");
    fs::create_dir_all(&root).expect("create root");
    let app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let reclaimer = TabResourceReclaimer::paused_for_test();
    assert!(reclaimer.try_reserve_slot());

    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY - 1 {
        let mut tab = app.capture_active_tab_state(10_000 + index as u64);
        let entry = file_entry(root.join(format!("queued-{index}.txt")));
        tab.result_state.committed.all_entries = Arc::new(vec![entry]);
        tab.result_state.committed.entries = Arc::clone(&tab.result_state.committed.all_entries);
        reclaimer
            .try_retire(tab.take_heavy_resources())
            .expect("unreserved queue slot remains available");
    }

    let mut rejected = app.capture_active_tab_state(11_000);
    rejected.result_state.committed.all_entries =
        Arc::new(vec![file_entry(root.join("rejected.txt"))]);
    rejected.result_state.committed.entries =
        Arc::clone(&rejected.result_state.committed.all_entries);
    let rejected = reclaimer
        .try_retire(rejected.take_heavy_resources())
        .expect_err("normal retirement must not consume the reserved slot");

    let mut reserved = app.capture_active_tab_state(12_000);
    reserved.result_state.committed.all_entries =
        Arc::new(vec![file_entry(root.join("reserved.txt"))]);
    reserved.result_state.committed.entries =
        Arc::clone(&reserved.result_state.committed.all_entries);
    reclaimer
        .try_retire_reserved_tabs(vec![reserved.take_heavy_resources()])
        .expect("reserved batch must use its pre-admitted slot");

    assert_eq!(reclaimer.pending(), TAB_RESOURCE_RECLAIMER_CAPACITY);
    drop(rejected);

    let mut disconnected = TabResourceReclaimer::paused_for_test();
    assert!(disconnected.try_reserve_slot());
    disconnected.disconnect();
    let mut returned = app.capture_active_tab_state(13_000);
    returned.result_state.committed.all_entries =
        Arc::new(vec![file_entry(root.join("disconnected.txt"))]);
    returned.result_state.committed.entries =
        Arc::clone(&returned.result_state.committed.all_entries);
    let returned = disconnected
        .try_retire_reserved_tabs(vec![returned.take_heavy_resources()])
        .expect_err("disconnected reserved send returns ownership");
    assert!(
        disconnected.try_reserve_slot(),
        "failed reserved send must release its admission slot"
    );
    disconnected.release_reserved_slot();
    drop(returned);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_reclaimer_full_repeated_close_keeps_history_and_heavy_cache_bounded() {
    let root = test_root("tc-207-reclaimer-full-repeated-close");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(1_000 + index as u64);
        tab.result_state.committed.all_entries =
            Arc::new(vec![file_entry(root.join(format!("queued-{index}.txt")))]);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
        app.shell
            .tabs
            .retire_tab_resources_for_test(tab.take_heavy_resources())
            .expect("fill reclaimer");
    }

    for index in 0..12 {
        app.create_new_tab();
        app.shell.runtime.committed_for_test_mut().all_entries =
            Arc::new(vec![file_entry(root.join(format!("closed-{index}.txt")))]);
        app.shell.runtime.committed_for_test_mut().entries =
            Arc::clone(&app.shell.runtime.all_entries);
        app.shell
            .indexing
            .set_committed_snapshot_present_for_test(true);
        app.shell
            .indexing
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        app.close_active_tab();
    }

    let active_tab_id = app.current_tab_id();
    assert!(app.shell.tabs.closed_tab_count() <= 25);
    assert!(
        app.shell
            .tabs
            .cached_heavy_resource_count(active_tab_id, app.shell.indexing.warm_tab_id)
            <= TAB_RESOURCE_CACHE_MAX_COUNT
    );
    assert_eq!(
        app.shell.tabs.reclaimer_pending(),
        TAB_RESOURCE_RECLAIMER_CAPACITY
    );
    assert!(app
        .shell
        .runtime
        .notice
        .contains("Waiting for background tab resource reclamation"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_closed_history_stays_exactly_25_when_oldest_heavy_retirement_is_full() {
    let root = test_root("tc-207-closed-history-full-boundary");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    for index in 0..25 {
        app.create_new_tab();
        app.shell.runtime.query_state.query = format!("closed-{index}");
        app.close_active_tab();
    }
    assert_eq!(app.shell.tabs.closed_tab_count(), 25);
    app.shell
        .tabs
        .seed_oldest_closed_snapshot(file_entry(root.join("oldest-heavy.txt")));
    app.create_new_tab();
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(2_000 + index as u64);
        tab.result_state.committed.all_entries =
            Arc::new(vec![file_entry(root.join(format!("held-{index}.txt")))]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(tab.take_heavy_resources())
            .expect("fill reclaimer");
    }

    app.close_active_tab();

    assert_eq!(app.shell.tabs.len(), 2);
    assert_eq!(app.shell.tabs.closed_tab_count(), 25);
    assert!(app
        .shell
        .runtime
        .notice
        .contains("Waiting for background tab resource reclamation"));

    app.shell.tabs.resume_resource_reclaimer();
    app.close_active_tab();

    assert_eq!(app.shell.tabs.len(), 1);
    assert_eq!(app.shell.tabs.closed_tab_count(), 25);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_eviction_keeps_pin_and_selected_path_as_lightweight_intent() {
    let root = test_root("tc-207-lightweight-selection-intent");
    fs::create_dir_all(&root).expect("create root");
    let selected = root.join("selected.txt");
    let pinned = root.join("pinned.txt");
    let app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let mut tab = app.capture_active_tab_state(2_000);
    tab.result_state.committed.results = vec![(selected.clone(), 1.0)];
    tab.result_state.committed.current_row = Some(0);
    tab.result_state.pinned_paths.insert(pinned.clone());

    let _retired = tab.take_heavy_resources();

    assert!(tab.result_state.pinned_paths.contains(&pinned));
    assert_eq!(
        tab.result_state.evicted_selected_path.as_ref(),
        Some(&selected)
    );
    assert_eq!(tab.index_state.lifecycle(), TabResourceLifecycle::Evicted);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_empty_high_capacity_snapshot_is_accounted_and_reclaimed_off_ui() {
    let root = test_root("tc-207-empty-high-capacity");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let mut tab = app.capture_active_tab_state(2_200);
    let retained_entries = Vec::with_capacity(8_192);
    let retained_entries = Arc::new(retained_entries);
    tab.index_state
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    tab.index_state
        .set_committed_snapshot_present_for_test(true);
    tab.result_state.committed.all_entries = Arc::clone(&retained_entries);
    tab.result_state.committed.entries = retained_entries;
    tab.result_state.committed.results = Vec::with_capacity(4_096);

    assert!(tab.heavy_resource_weight() >= 12_288);
    let resources = tab.take_heavy_resources();
    assert!(!resources.is_empty());
    app.shell.tabs.pause_resource_reclaimer();
    app.shell
        .tabs
        .retire_tab_resources_for_test(resources)
        .expect("retained allocation must enter reclaimer");
    assert_eq!(app.shell.tabs.reclaimer_pending(), 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_empty_high_capacity_snapshots_obey_cache_count_limit() {
    let root = test_root("tc-207-empty-high-capacity-cache");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    for _ in 0..3 {
        app.create_new_tab();
    }
    for index in 0..3 {
        let tab_id = app.shell.tabs.get(index).expect("cached tab").id;
        let retained = Arc::new(Vec::with_capacity(4_096));
        let tab = app.shell.tabs.get_mut(index).expect("cached tab");
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
        tab.result_state.committed.all_entries = Arc::clone(&retained);
        tab.result_state.committed.entries = retained;
        app.shell.tabs.touch_heavy_resource(tab_id);
    }
    app.shell.tabs.pause_resource_reclaimer();

    assert!(app
        .shell
        .tabs
        .enforce_resource_budget(app.current_tab_id(), None));
    assert_eq!(
        app.shell
            .tabs
            .cached_heavy_resource_count(app.current_tab_id(), None),
        TAB_RESOURCE_CACHE_MAX_COUNT
    );
    assert_eq!(app.shell.tabs.reclaimer_pending(), 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_deferred_root_is_a_barrier_for_refresh_close_and_restore() {
    let root_a = test_root("tc-207-deferred-root-close-a");
    let root_b = test_root("tc-207-deferred-root-close-b");
    for root in [&root_a, &root_b] {
        fs::create_dir_all(root).expect("create root");
    }
    let old = file_entry(root_a.join("old.txt"));
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());
    app.create_new_tab();
    let (request_tx, request_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = request_tx;
    app.shell.indexing.pending_queue.clear();
    app.shell.indexing.inflight_requests.clear();
    app.shell.indexing.request_tabs.clear();
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![old.clone()]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![old.clone()]);
    app.shell.runtime.committed_for_test_mut().results = vec![(old.path.to_path_buf(), 0.0)];
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(2_300 + index as u64);
        tab.result_state.committed.all_entries =
            Arc::new(vec![file_entry(root_a.join(format!("held-{index}.txt")))]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(tab.take_heavy_resources())
            .expect("fill reclaimer");
    }

    app.apply_root_change_direct(root_b.clone());
    app.request_index_refresh();
    app.close_active_tab();

    assert_eq!(app.shell.tabs.len(), 2);
    assert_eq!(path_key(&app.shell.runtime.root), path_key(&root_a));
    assert_eq!(app.shell.runtime.all_entries.as_ref(), &[old]);
    assert_eq!(
        app.shell.indexing.root_after_pending_finish.as_ref(),
        Some(&root_b)
    );
    assert_eq!(
        app.shell.indexing.refresh_after_pending_finish,
        Some(super::PendingIndexRefreshMode::Normal)
    );
    assert!(request_rx.try_recv().is_err());

    app.shell.tabs.resume_resource_reclaimer();
    app.close_active_tab();
    assert_eq!(app.shell.tabs.len(), 1);
    app.restore_recently_closed_tab();

    assert_eq!(path_key(&app.shell.runtime.root), path_key(&root_b));
    assert!(app.shell.indexing.root_after_pending_finish.is_none());
    let request = request_rx.try_recv().expect("one target-root request");
    assert_eq!(path_key(&request.root), path_key(&root_b));
    assert!(request_rx.try_recv().is_err());
    for root in [&root_a, &root_b] {
        let _ = fs::remove_dir_all(root);
    }
}

fn tc207_close_probe(
    app: &FlistWalkerApp,
    target_id: u64,
    old_root: &Path,
    new_root: &Path,
) -> serde_json::Value {
    let target = if app.current_tab_id() == Some(target_id) {
        serde_json::json!({
            "present":true,"owner":"active-shell","root_old":app.shell.runtime.root.as_path()==old_root,
            "root_new":app.shell.runtime.root.as_path()==new_root,
            "deferred_new_root":app.shell.indexing.root_after_pending_finish.as_deref()==Some(new_root),
            "terminal_pending":app.shell.indexing.pending_finish.is_some(),
            "lifecycle":format!("{:?}",app.shell.indexing.lifecycle()),
            "pending_request":app.shell.indexing.pending_request_id,
            "build_reclaim_request":app.shell.indexing.build_reclaim_request_id,
            "build_reclaim_pending":app.shell.indexing.build_reclaim_pending,
            "in_progress":app.shell.indexing.in_progress
        })
    } else if let Some(tab) = app.shell.tabs.iter().find(|tab| tab.id == target_id) {
        serde_json::json!({
            "present":true,"owner":"stored-slot","root_old":tab.root.as_path()==old_root,
            "root_new":tab.root.as_path()==new_root,
            "deferred_new_root":tab.index_state.root_after_pending_finish.as_deref()==Some(new_root),
            "terminal_pending":tab.index_state.pending_index_finish.is_some(),
            "lifecycle":format!("{:?}",tab.index_state.lifecycle()),
            "pending_request":tab.index_state.pending_index_request_id,
            "build_reclaim_request":tab.index_state.build_reclaim_request_id,
            "build_reclaim_pending":tab.index_state.build_reclaim_pending,
            "in_progress":tab.index_state.index_in_progress
        })
    } else {
        serde_json::json!({"present":false,"owner":"absent"})
    };
    let (heavy_count, heavy_weight, pending, available) =
        app.shell.tabs.close_probe_pressure_for_test();
    let notice = if app.shell.runtime.notice == "Waiting for background tab resource reclamation" {
        "waiting-resource"
    } else if !app.shell.runtime.notice.is_empty() {
        "other"
    } else {
        "none"
    };
    serde_json::json!({
        "tabs":app.shell.tabs.len(),"active_index":app.shell.tabs.active_tab_index(),
        "active_id":app.current_tab_id(),"target_id":target_id,"target":target,
        "pending_activation":app.shell.tabs.pending_activation_tab_id,
        "target_request_owners":app.shell.indexing.request_ids_for_tab(target_id),
        "request_routes":app.shell.indexing.request_tabs.len(),
        "background_states":app.shell.indexing.background_states.len(),
        "background_finalizers":app.shell.indexing.background_finalizations.keys().count(),
        "all_heavy_count":heavy_count,"all_heavy_weight":heavy_weight,
        "closed_history":app.shell.tabs.closed_tab_count(),
        "reclaimer":{"pending":pending,"available_slots":available,"capacity":TAB_RESOURCE_RECLAIMER_CAPACITY,
            "reads":"nontransactional","reserved_state":"NOT_OBSERVED"},
        "notice_classification":notice,"notice_is_return_branch_proof":false
    })
}

#[test]
fn tc_207_close_probe_distinguishes_known_full_terminal_and_target_identity() {
    let settings = super::support::TestSettingsScope::new("tc207-close-probe-controlled")
        .with_strict_cleanup();
    let root = settings
        .runtime_config_path()
        .parent()
        .unwrap()
        .join("root");
    let next = root.join("next");
    fs::create_dir_all(&next).unwrap();
    let mut app = settings.app(root.clone(), 50, String::new());
    app.create_new_tab();
    let target_id = app.shell.tabs.get(0).unwrap().id;
    {
        let tab = app.shell.tabs.get_mut(0).unwrap();
        tab.index_state.root_after_pending_finish = Some(next.clone());
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
        tab.result_state.committed.all_entries = Arc::new(vec![file_entry(root.join("old.txt"))]);
    }
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(20_000 + index as u64);
        tab.result_state.committed.all_entries =
            Arc::new(vec![file_entry(root.join(format!("held-{index}")))]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(tab.take_heavy_resources())
            .unwrap();
    }
    let full = tc207_close_probe(&app, target_id, &root, &next);
    assert_eq!(
        full["reclaimer"]["available_slots"], 0,
        "diagnostic must identify real held Full state"
    );
    assert_eq!(full["target"]["owner"], "stored-slot");
    assert_eq!(full["target"]["deferred_new_root"], true);
    assert_eq!(full["target"]["terminal_pending"], false);
    assert_eq!(
        full,
        tc207_close_probe(&app, target_id, &root, &next),
        "probe must not alter state or reservations"
    );
    assert!(!full.to_string().contains(root.to_string_lossy().as_ref()));
    app.close_tab_index(0);
    assert_eq!(app.shell.tabs.len(), 2);
    {
        let tab = app.shell.tabs.get_mut(0).unwrap();
        tab.index_state.root_after_pending_finish = None;
        tab.index_state.pending_index_finish = Some(PendingActiveIndexFinish {
            request_id: 607,
            source: IndexSource::Walker,
        });
    }
    let terminal = tc207_close_probe(&app, target_id, &root, &next);
    assert_eq!(terminal["target"]["terminal_pending"], true);
    assert_eq!(terminal["target"]["deferred_new_root"], false);
    assert_eq!(terminal["reclaimer"]["available_slots"], 0);
    app.close_tab_index(0);
    assert_eq!(app.shell.tabs.len(), 2);
    assert_eq!(
        tc207_close_probe(&app, 99_999, &root, &next)["target"]["present"],
        false,
        "missing target must not read another tab by index"
    );
    let active = app.current_tab_id().unwrap();
    assert_eq!(
        tc207_close_probe(&app, active, &root, &next)["target"]["owner"],
        "active-shell"
    );
    drop(app);
    // Strict scope Drop confirms physical writer return before deleting its base.
    drop(settings);
    assert!(
        !root.exists(),
        "successful probe cleanup removes its owned root"
    );
}

#[test]
fn tc_207_inactive_deferred_root_survives_background_refresh_and_close() {
    let root_a = test_root("tc-207-inactive-deferred-root-a");
    let root_b = test_root("tc-207-inactive-deferred-root-b");
    for root in [&root_a, &root_b] {
        fs::create_dir_all(root).expect("create root");
    }
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());
    app.create_new_tab();
    let target_index = 0;
    let target_id = app.shell.tabs.get(target_index).expect("target tab").id;
    {
        let target = app.shell.tabs.get_mut(target_index).expect("target tab");
        let old = file_entry(root_a.join("old.txt"));
        target
            .index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        target
            .index_state
            .set_committed_snapshot_present_for_test(true);
        target.result_state.committed.all_entries = Arc::new(vec![old.clone()]);
        target.result_state.committed.entries = Arc::new(vec![old]);
        target.index_state.root_after_pending_finish = Some(root_b.clone());
        target.index_state.refresh_after_pending_finish =
            Some(super::PendingIndexRefreshMode::Normal);
    }
    app.shell.tabs.touch_heavy_resource(target_id);
    let (request_tx, request_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = request_tx;
    app.shell.indexing.pending_queue.clear();
    app.shell.indexing.inflight_requests.clear();
    app.shell.indexing.request_tabs.clear();
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(2_500 + index as u64);
        tab.result_state.committed.all_entries =
            Arc::new(vec![file_entry(root_a.join(format!("held-{index}.txt")))]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(tab.take_heavy_resources())
            .expect("fill reclaimer");
    }

    app.request_background_index_refresh_for_tab(target_index);
    app.close_tab_index(target_index);

    assert_eq!(app.shell.tabs.len(), 2);
    let target = app.shell.tabs.get(target_index).expect("target tab");
    assert_eq!(path_key(&target.root), path_key(&root_a));
    assert_eq!(
        target.index_state.root_after_pending_finish.as_ref(),
        Some(&root_b)
    );
    assert!(request_rx.try_recv().is_err());

    app.shell.tabs.resume_resource_reclaimer();
    let close_before = tc207_close_probe(&app, target_id, &root_a, &root_b);
    app.close_tab_index(target_index);
    assert_eq!(
        app.shell.tabs.len(),
        1,
        "TC207_CLOSE before={} after={}",
        close_before,
        tc207_close_probe(&app, target_id, &root_a, &root_b)
    );
    app.restore_recently_closed_tab();

    let restored_id = app.current_tab_id().expect("restored tab id");
    assert_ne!(restored_id, target_id);
    assert_eq!(path_key(&app.shell.runtime.root), path_key(&root_b));
    let request = request_rx
        .try_recv()
        .expect("one restored target-root request");
    assert_eq!(request.tab_id, restored_id);
    assert_eq!(path_key(&request.root), path_key(&root_b));
    assert!(request_rx.try_recv().is_err());
    for root in [&root_a, &root_b] {
        let _ = fs::remove_dir_all(root);
    }
}

#[test]
fn tc_207_terminal_settlement_preserves_independent_root_debt() {
    let root_a = test_root("tc-207-root-debt-settlement-a");
    let root_b = test_root("tc-207-root-debt-settlement-b");
    fs::create_dir_all(&root_a).expect("create root");
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());
    let tab_id = app.current_tab_id();
    let request_id = app.shell.indexing.allocate_request_id(tab_id);
    app.shell.indexing.pending_request_id = Some(request_id);
    app.shell.indexing.root_after_pending_finish = Some(root_b.clone());
    app.shell.indexing.refresh_after_pending_finish = Some(super::PendingIndexRefreshMode::Normal);

    app.shell.indexing.complete_active_request(request_id);

    assert_eq!(
        app.shell.indexing.root_after_pending_finish.as_ref(),
        Some(&root_b)
    );
    assert_eq!(
        app.shell.indexing.refresh_after_pending_finish,
        Some(super::PendingIndexRefreshMode::Normal)
    );
    let _ = fs::remove_dir_all(&root_a);
}

#[test]
fn tc_207_closing_sole_warm_preflights_it_as_unpinned_cache() {
    let root = test_root("tc-207-close-warm-budget");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    for _ in 0..3 {
        app.create_new_tab();
    }
    app.switch_to_tab_index(0);
    let warm_index = 3;
    let warm_id = app.shell.tabs.get(warm_index).expect("warm tab").id;
    app.shell.indexing.warm_tab_id = Some(warm_id);
    for index in 1..=warm_index {
        let tab_id = app.shell.tabs.get(index).expect("cached tab").id;
        let entry = file_entry(root.join(format!("cached-{index}.txt")));
        let tab = app.shell.tabs.get_mut(index).expect("cached tab");
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
        tab.result_state.committed.all_entries = Arc::new(vec![entry.clone()]);
        tab.result_state.committed.entries = Arc::new(vec![entry]);
        app.shell.tabs.touch_heavy_resource(tab_id);
    }
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(2_400 + index as u64);
        tab.result_state.committed.all_entries =
            Arc::new(vec![file_entry(root.join(format!("held-{index}.txt")))]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(tab.take_heavy_resources())
            .expect("fill reclaimer");
    }

    app.close_tab_index(warm_index);

    assert_eq!(app.shell.tabs.len(), 4);
    assert_eq!(app.shell.tabs.closed_tab_count(), 0);
    assert_eq!(app.shell.indexing.warm_tab_id, Some(warm_id));
    assert!(app
        .shell
        .runtime
        .notice
        .contains("Waiting for background tab resource reclamation"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_switch_to_light_tab_rolls_back_before_cache_overflow() {
    let root = test_root("tc-207-switch-role-preflight");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    for _ in 0..3 {
        app.create_new_tab();
    }
    app.switch_to_tab_index(0);
    app.shell.indexing.pending_request_id = None;
    app.shell.indexing.in_progress = false;
    app.shell.indexing.warm_tab_id = None;
    let active_id = app.current_tab_id();
    let active = file_entry(root.join("active.txt"));
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![active.clone()]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![active]);
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    for index in 2..=3 {
        let tab_id = app.shell.tabs.get(index).expect("cached tab").id;
        let entry = file_entry(root.join(format!("cached-{index}.txt")));
        let tab = app.shell.tabs.get_mut(index).expect("cached tab");
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
        tab.result_state.committed.all_entries = Arc::new(vec![entry.clone()]);
        tab.result_state.committed.entries = Arc::new(vec![entry]);
        app.shell.tabs.touch_heavy_resource(tab_id);
    }
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(2_600 + index as u64);
        tab.result_state.committed.all_entries =
            Arc::new(vec![file_entry(root.join(format!("held-{index}.txt")))]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(tab.take_heavy_resources())
            .expect("fill reclaimer");
    }

    app.switch_to_tab_index(1);

    assert_eq!(app.current_tab_id(), active_id);
    assert_eq!(app.shell.tabs.active_tab_index(), 0);
    assert_eq!(
        app.shell
            .tabs
            .cached_heavy_resource_count(active_id, app.shell.indexing.warm_tab_id),
        TAB_RESOURCE_CACHE_MAX_COUNT
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_restore_light_closed_tab_rolls_back_before_cache_overflow() {
    let root = test_root("tc-207-restore-role-preflight");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    // Model two cold cached tabs. A live startup request would pin one
    // of them as Warm and leave a free slot in the cold cache.
    reset_index_request_state_for_test(&mut app);
    app.shell
        .indexing
        .apply_resource_transition(crate::app::tab_state::TabResourceTransition::Success);
    app.create_new_tab();
    app.close_active_tab();
    for _ in 0..2 {
        app.create_new_tab();
    }
    let active_id = app.current_tab_id();
    let active = file_entry(root.join("active.txt"));
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![active.clone()]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![active]);
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    for index in 0..2 {
        let tab_id = app.shell.tabs.get(index).expect("cached tab").id;
        let entry = file_entry(root.join(format!("cached-{index}.txt")));
        let tab = app.shell.tabs.get_mut(index).expect("cached tab");
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
        tab.result_state.committed.all_entries = Arc::new(vec![entry.clone()]);
        tab.result_state.committed.entries = Arc::new(vec![entry]);
        app.shell.tabs.touch_heavy_resource(tab_id);
    }
    assert_eq!(app.shell.indexing.warm_tab_id, None);
    assert_eq!(
        app.shell
            .tabs
            .cached_heavy_resource_count(app.current_tab_id(), None),
        TAB_RESOURCE_CACHE_MAX_COUNT
    );
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(2_700 + index as u64);
        tab.result_state.committed.all_entries =
            Arc::new(vec![file_entry(root.join(format!("held-{index}.txt")))]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(tab.take_heavy_resources())
            .expect("fill reclaimer");
    }

    app.restore_recently_closed_tab();

    assert_eq!(app.current_tab_id(), active_id);
    assert_eq!(app.shell.tabs.len(), 3);
    assert_eq!(app.shell.tabs.closed_tab_count(), 1);
    assert_eq!(
        app.shell
            .tabs
            .cached_heavy_resource_count(active_id, app.shell.indexing.warm_tab_id),
        TAB_RESOURCE_CACHE_MAX_COUNT
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_reindexed_results_restore_the_evicted_selected_path() {
    let root = test_root("tc-207-restore-selected-path");
    fs::create_dir_all(&root).expect("create root");
    let first = root.join("first.txt");
    let selected = root.join("selected.txt");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().results = vec![(selected.clone(), 1.0)];
    app.shell.runtime.committed_for_test_mut().base_results = app.shell.runtime.results.clone();
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);

    let retired = app.take_active_committed_resources();
    drop(retired);
    app.apply_results_with_selection_policy(
        vec![(first, 2.0), (selected.clone(), 1.0)],
        false,
        false,
    );

    assert_eq!(app.shell.runtime.current_row, Some(1));
    assert_eq!(app.shell.runtime.results[1].0, selected);
    assert!(app.shell.runtime.evicted_selected_path.is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_new_tab_is_refused_before_it_can_exceed_the_heavy_cache_bound() {
    let root = test_root("tc-207-new-tab-admission");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    // Model two cold cached tabs. A live startup request would pin one
    // of them as Warm and leave a free slot in the cold cache.
    reset_index_request_state_for_test(&mut app);
    app.shell
        .indexing
        .apply_resource_transition(crate::app::tab_state::TabResourceTransition::Success);
    app.create_new_tab();
    app.create_new_tab();
    for index in 0..2 {
        let tab_id = app.shell.tabs.get(index).expect("inactive tab").id;
        let entry = file_entry(root.join(format!("inactive-{index}.txt")));
        let tab = app.shell.tabs.get_mut(index).expect("inactive tab");
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
        tab.result_state.committed.all_entries = Arc::new(vec![entry.clone()]);
        tab.result_state.committed.entries = Arc::new(vec![entry]);
        app.shell.tabs.touch_heavy_resource(tab_id);
    }
    let active = file_entry(root.join("active.txt"));
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![active.clone()]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![active]);
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    assert_eq!(app.shell.indexing.warm_tab_id, None);
    assert_eq!(
        app.shell
            .tabs
            .cached_heavy_resource_count(app.current_tab_id(), None),
        TAB_RESOURCE_CACHE_MAX_COUNT
    );
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(1_500 + index as u64);
        tab.result_state.committed.all_entries =
            Arc::new(vec![file_entry(root.join(format!("held-{index}.txt")))]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(tab.take_heavy_resources())
            .expect("fill reclaimer");
    }
    let tab_count = app.shell.tabs.len();

    app.create_new_tab();

    assert_eq!(app.shell.tabs.len(), tab_count);
    assert!(app
        .shell
        .runtime
        .notice
        .contains("Waiting for background tab resource reclamation"));
    assert_eq!(
        app.shell
            .tabs
            .cached_heavy_resource_count(app.current_tab_id(), None),
        TAB_RESOURCE_CACHE_MAX_COUNT
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_background_admission_retries_once_after_reclaimer_debt_clears() {
    let root = test_root("tc-207-background-admission-retry");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    for _ in 0..4 {
        app.create_new_tab();
    }
    let target_index = 3;
    let target_id = app.shell.tabs.get(target_index).expect("target tab").id;
    for index in 0..3 {
        let tab_id = app.shell.tabs.get(index).expect("cached tab").id;
        let entry = file_entry(root.join(format!("cached-{index}.txt")));
        let tab = app.shell.tabs.get_mut(index).expect("cached tab");
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
        tab.result_state.committed.all_entries = Arc::new(vec![entry.clone()]);
        tab.result_state.committed.entries = Arc::new(vec![entry]);
        app.shell.tabs.touch_heavy_resource(tab_id);
    }
    let (request_tx, request_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = request_tx;
    app.shell.indexing.pending_queue.clear();
    app.shell.indexing.inflight_requests.clear();
    app.shell.indexing.request_tabs.clear();
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(1_800 + index as u64);
        tab.result_state.committed.all_entries =
            Arc::new(vec![file_entry(root.join(format!("held-{index}.txt")))]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(tab.take_heavy_resources())
            .expect("fill reclaimer");
    }

    app.request_background_index_refresh_for_tab(target_index);

    assert!(request_rx.try_recv().is_err());
    assert_eq!(
        app.shell
            .tabs
            .get(target_index)
            .expect("target tab")
            .index_state
            .refresh_after_pending_finish,
        Some(super::PendingIndexRefreshMode::Normal)
    );

    app.shell.tabs.resume_resource_reclaimer();
    app.poll_index_response();

    let replay = request_rx.try_recv().expect("deferred background request");
    assert_eq!(replay.tab_id, target_id);
    assert!(request_rx.try_recv().is_err());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_root_change_moves_heavy_snapshot_to_reclaimer_before_mutation() {
    let root_a = test_root("tc-207-root-retire-a");
    let root_b = test_root("tc-207-root-retire-b");
    for root in [&root_a, &root_b] {
        fs::create_dir_all(root).expect("create root");
    }
    let old = file_entry(root_a.join("old.txt"));
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());
    let (request_tx, request_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = request_tx;
    app.shell.indexing.pending_queue.clear();
    app.shell.indexing.inflight_requests.clear();
    app.shell.indexing.request_tabs.clear();
    app.shell.indexing.settle_active_terminal_state();
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![old.clone()]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![old.clone()]);
    app.shell.runtime.committed_for_test_mut().results = vec![(old.into_path(), 0.0)];
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    app.shell.tabs.pause_resource_reclaimer();

    app.apply_root_change_direct(root_b.clone());

    assert_eq!(path_key(&app.shell.runtime.root), path_key(&root_b));
    assert!(!app.shell.indexing.committed_snapshot_present());
    assert!(app.shell.runtime.all_entries.is_empty());
    assert_eq!(app.shell.tabs.reclaimer_pending(), 1);
    let request = request_rx.try_recv().expect("new-root request");
    assert_eq!(path_key(&request.root), path_key(&root_b));
    for root in [&root_a, &root_b] {
        let _ = fs::remove_dir_all(root);
    }
}

#[test]
fn tc_204_ready_activation_reuses_snapshot_but_evicted_activation_requests_once() {
    let root = test_root("tc-204-activation-lifecycle");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    app.shell.indexing.pending_queue.clear();
    app.shell.indexing.inflight_requests.clear();
    app.shell.indexing.pending_request_id = None;
    let target_id = app.shell.tabs.get(0).expect("target tab").id;
    {
        let target = app.shell.tabs.get_mut(0).expect("target tab");
        target.index_state.pending_index_request_id = None;
        target.index_state.index_in_progress = false;
        target
            .index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        target
            .index_state
            .set_committed_snapshot_present_for_test(true);
    }

    app.switch_to_tab_index(0);
    assert_eq!(app.shell.indexing.lifecycle(), TabResourceLifecycle::Ready);
    assert_eq!(app.shell.indexing.tx.load().queued, 0);

    app.shell
        .tabs
        .get_mut(1)
        .expect("other tab")
        .index_state
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.switch_to_tab_index(1);
    {
        let target = app.shell.tabs.get_mut(0).expect("target tab");
        target.index_state.pending_index_request_id = None;
        target.index_state.index_in_progress = false;
        target
            .index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Evicted);
        target
            .index_state
            .set_committed_snapshot_present_for_test(false);
    }
    app.switch_to_tab_index(0);
    assert_eq!(
        app.shell.indexing.lifecycle(),
        TabResourceLifecycle::Loading
    );
    assert_eq!(app.shell.indexing.tx.load().queued, 1);
    let request = index_rx.try_recv().expect("one evicted refresh request");
    assert_eq!(request.tab_id, target_id);
    assert!(
        index_rx.try_recv().is_err(),
        "activation must not duplicate the request"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_warm_tab_is_pinned_outside_the_inactive_cache_budget() {
    let root = test_root("tc-207-warm-tab-budget");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.create_new_tab();
    app.create_new_tab();
    let active_tab_id = app.current_tab_id();
    let warm_tab_id = app.shell.tabs.get(0).expect("warm tab").id;
    for index in 0..3 {
        let tab_id = app.shell.tabs.get(index).expect("inactive tab").id;
        let entry = file_entry(root.join(format!("cached-{index}.txt")));
        let tab = app.shell.tabs.get_mut(index).expect("inactive tab");
        tab.index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        tab.index_state
            .set_committed_snapshot_present_for_test(true);
        tab.result_state.committed.all_entries = Arc::new(vec![entry.clone()]);
        tab.result_state.committed.entries = Arc::new(vec![entry]);
        app.shell.tabs.touch_heavy_resource(tab_id);
    }

    assert!(app
        .shell
        .tabs
        .enforce_resource_budget(active_tab_id, Some(warm_tab_id)));
    assert_eq!(
        app.shell
            .tabs
            .cached_heavy_resource_count(active_tab_id, Some(warm_tab_id)),
        TAB_RESOURCE_CACHE_MAX_COUNT
    );
    assert!(app.shell.tabs.iter().take(3).all(|tab| {
        tab.index_state.lifecycle() == TabResourceLifecycle::Ready
            && tab.index_state.committed_snapshot_present()
    }));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn create_new_tab_resets_total_match_count_to_current_entries() {
    let root = test_root("new-tab-total-count");
    fs::create_dir_all(&root).expect("create dir");
    let first = root.join("first.txt");
    let second = root.join("second.txt");
    fs::write(&first, "a").expect("write first");
    fs::write(&second, "b").expect("write second");

    let mut app = FlistWalkerApp::new(root.clone(), 1, "previous".to_string());
    app.shell.runtime.committed_for_test_mut().entries =
        Arc::new(vec![file_entry(first), file_entry(second)]);
    app.shell.runtime.committed_for_test_mut().total_match_count = 99;

    app.create_new_tab();

    assert!(app.shell.runtime.query_state.query.is_empty());
    assert_eq!(app.shell.runtime.results.len(), 1);
    assert_eq!(app.shell.runtime.total_match_count, 2);
    assert!(app.status_line_text().contains("Results: 1 of 2 shown"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_new_tab_initializes_preview_and_all_shown_kinds_without_input() {
    let root = test_root("new-tab-initial-details");
    let first = root.join("first.txt");
    let second = root.join("second.txt");
    let mut app = FlistWalkerApp::new(root, 2, String::new());
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![
        unknown_entry(first.clone()),
        unknown_entry(second.clone()),
        unknown_entry(PathBuf::from("not-shown")),
    ]);
    app.shell.ui.show_preview = true;
    let (kind_tx, kind_rx) = bounded_request_channel(128);
    app.shell.worker_bus.kind.tx = kind_tx;
    let (kind_response_tx, kind_response_rx) = mpsc::channel();
    app.shell.worker_bus.kind.rx = kind_response_rx;
    let (preview_tx, preview_rx) = mpsc::channel();
    app.shell.worker_bus.preview.tx = preview_tx;
    app.shell.worker_bus.preview.worker_inflight_request_id = None;
    let (preview_response_tx, preview_response_rx) = mpsc::channel();
    app.shell.worker_bus.preview.rx = preview_response_rx;
    app.create_new_tab();
    assert_eq!(app.shell.runtime.current_row, Some(0));
    assert!(
        !app.shell.runtime.preview.is_empty(),
        "new tab must start resolving/loading the selected preview"
    );
    app.pump_kind_resolution_requests();
    let requests = std::iter::from_fn(|| kind_rx.try_recv().ok()).collect::<Vec<_>>();
    assert_eq!(
        requests.len(),
        2,
        "resolve every shown result, but not the whole index"
    );
    for req in requests {
        assert_eq!(req.tab_id, app.current_tab_id().unwrap());
        kind_response_tx
            .send(KindResolveResponse {
                tab_id: req.tab_id,
                epoch: req.epoch,
                path: req.path,
                kind: Some(EntryKind::file()),
            })
            .unwrap();
    }
    app.poll_kind_response();
    let preview = preview_rx
        .try_recv()
        .expect("preview begins after selected kind resolves");
    assert_eq!(preview.path, first);
    assert_eq!(app.find_entry_kind(&second), Some(EntryKind::file()));
    let owner_id = app.current_tab_id().unwrap();
    app.create_new_tab();
    preview_response_tx
        .send(PreviewResponse {
            canceled: false,
            request_id: preview.request_id,
            path: first,
            preview: "initial preview body".to_string(),
            document: None,
            page_error: None,
            is_more: false,
        })
        .unwrap();
    app.poll_preview_response();
    assert_ne!(app.shell.runtime.preview, "initial preview body");
    let owner = app
        .shell
        .tabs
        .iter()
        .find(|tab| tab.id == owner_id)
        .unwrap();
    assert_eq!(owner.result_state.committed.preview, "initial preview body");
}

#[test]
fn regression_new_tab_empty_or_preview_disabled_does_not_request_preview() {
    for populated in [false, true] {
        let mut app = FlistWalkerApp::new(test_root("new-tab-preview-idle"), 50, String::new());
        reset_index_request_state_for_test(&mut app);
        if populated {
            app.shell.runtime.committed_for_test_mut().entries =
                Arc::new(vec![file_entry(PathBuf::from("file.txt"))]);
        }
        app.shell.ui.show_preview = !populated;
        let (tx, rx) = mpsc::channel();
        app.shell.worker_bus.preview.tx = tx;
        app.shell.worker_bus.preview.worker_inflight_request_id = None;
        app.create_new_tab();
        assert!(rx.try_recv().is_err());
        assert!(app.shell.runtime.preview.is_empty());
        assert!(app.shell.worker_bus.preview.pending_request_id.is_none());
        if populated {
            assert!(
                app.shell.indexing.build.pending_kind_paths.len()
                    + app.shell.indexing.build.in_flight_kind_paths.len()
                    > 0,
                "kind labels still need initialization with Preview disabled"
            );
        }
    }
}

#[test]
fn ctrl_w_closes_current_tab_and_keeps_last_tab() {
    let root = test_root("shortcut-ctrl-w-close-tab");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    assert_eq!(app.shell.tabs.len(), 2);
    app.shell.ui.focus_query_requested = false;
    app.shell.ui.unfocus_query_requested = true;

    run_shortcuts_frame(
        &mut app,
        false,
        vec![egui::Event::Key {
            key: egui::Key::W,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: gui_shortcut_modifiers(false),
        }],
    );
    assert_eq!(app.shell.tabs.len(), 1);
    assert!(!app.shell.ui.focus_query_requested);
    assert!(app.shell.ui.unfocus_query_requested);

    run_shortcuts_frame(
        &mut app,
        false,
        vec![egui::Event::Key {
            key: egui::Key::W,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: gui_shortcut_modifiers(false),
        }],
    );
    assert_eq!(app.shell.tabs.len(), 1);
    assert!(app
        .shell
        .runtime
        .notice
        .contains("Cannot close the last tab"));
    let _ = fs::remove_dir_all(&root);
}

#[cfg(not(target_os = "macos"))]
#[test]
fn regression_ctrl_w_keeps_tab_open_for_opted_in_focused_query_editing() {
    let root = test_root("regression-ctrl-w-focused-query-editing");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "alpha beta".to_string());
    app.create_new_tab();
    app.shell.runtime.emacs_keybindings_enabled = true;
    app.shell.runtime.ctrl_w_deletes_word_in_query = true;

    run_shortcuts_frame(
        &mut app,
        true,
        vec![egui::Event::Key {
            key: egui::Key::W,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: emacs_shortcut_modifiers(false),
        }],
    );

    assert_eq!(app.shell.tabs.len(), 2);
    let _ = fs::remove_dir_all(&root);
}

#[cfg(not(target_os = "macos"))]
#[test]
fn regression_ctrl_w_still_closes_tab_outside_opted_in_query_editing() {
    for (name, emacs_enabled, option_enabled, query_focused) in [
        ("option-disabled", true, false, true),
        ("emacs-disabled", false, true, true),
        ("query-unfocused", true, true, false),
    ] {
        let root = test_root(&format!("regression-ctrl-w-{name}"));
        fs::create_dir_all(&root).expect("create dir");
        let mut app = FlistWalkerApp::new(root.clone(), 50, "alpha beta".to_string());
        app.create_new_tab();
        app.shell.runtime.emacs_keybindings_enabled = emacs_enabled;
        app.shell.runtime.ctrl_w_deletes_word_in_query = option_enabled;

        run_shortcuts_frame(
            &mut app,
            query_focused,
            vec![egui::Event::Key {
                key: egui::Key::W,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: emacs_shortcut_modifiers(false),
            }],
        );

        assert_eq!(app.shell.tabs.len(), 1, "case: {name}");
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn regression_ctrl_w_does_not_close_tab_during_opted_in_ime_composition() {
    let root = test_root("regression-ctrl-w-ime-composition");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "変換中".to_string());
    app.create_new_tab();
    app.shell.runtime.emacs_keybindings_enabled = true;
    app.shell.runtime.ctrl_w_deletes_word_in_query = true;
    app.shell.ui.ime_composition_active = true;

    run_shortcuts_frame(
        &mut app,
        true,
        vec![egui::Event::Key {
            key: egui::Key::W,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: emacs_shortcut_modifiers(false),
        }],
    );

    assert_eq!(app.shell.tabs.len(), 2);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn closing_active_tab_retains_restorable_results_for_fast_restore() {
    let root = test_root("close-active-tab-retains-closed-stack");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let path_a = root.join("a.txt");
    let path_b = root.join("b.txt");

    app.create_new_tab();
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![
        unknown_entry(path_a.clone()),
        unknown_entry(path_b.clone()),
    ]);
    app.shell.runtime.committed_for_test_mut().base_results =
        vec![(path_a.clone(), 2.0), (path_b.clone(), 1.0)];
    app.shell.runtime.committed_for_test_mut().results = app.shell.runtime.base_results.clone();
    app.shell.runtime.committed_for_test_mut().total_match_count = 2;
    app.shell.runtime.committed_for_test_mut().preview = "preview body".to_string();
    app.sync_active_tab_state();

    app.close_active_tab();

    assert_eq!(app.shell.tabs.len(), 1);
    assert_eq!(
        app.shell.tabs.last_closed_tab_results_compacted(),
        Some(false)
    );
    app.restore_recently_closed_tab();
    assert_eq!(app.shell.tabs.active_tab, 1);
    assert_eq!(app.shell.runtime.results.len(), 2);
    assert_eq!(app.shell.runtime.results[0].0, path_a);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn restoring_closed_tab_prefers_original_position() {
    let root = test_root("tab-restore-original-position");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());

    app.create_new_tab();
    app.shell.runtime.query_state.query = "middle".to_string();
    app.sync_active_tab_state();
    let middle_tab_id = app.shell.tabs.get(1).expect("middle tab").id;

    app.create_new_tab();
    app.shell.runtime.query_state.query = "right".to_string();
    app.sync_active_tab_state();
    let right_tab_id = app.shell.tabs.get(2).expect("right tab").id;

    app.close_tab_index(1);
    assert_eq!(app.shell.tabs.len(), 2);
    assert_eq!(app.shell.tabs.get(1).expect("right tab").id, right_tab_id);

    app.restore_recently_closed_tab();

    assert_eq!(app.shell.tabs.len(), 3);
    assert_eq!(app.shell.tabs.active_tab, 1);
    assert_eq!(app.shell.runtime.query_state.query, "middle");
    assert_ne!(
        app.shell.tabs.get(1).expect("restored middle tab").id,
        middle_tab_id
    );
    assert_eq!(app.shell.tabs.get(2).expect("right tab").id, right_tab_id);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ctrl_shift_t_restores_most_recently_closed_tab_as_active() {
    let root_a = test_root("shortcut-ctrl-shift-t-restore-a");
    let root_b = test_root("shortcut-ctrl-shift-t-restore-b");
    fs::create_dir_all(&root_a).expect("create root a");
    fs::create_dir_all(&root_b).expect("create root b");
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    let (index_response_tx, index_response_rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.rx = index_response_rx;
    reset_index_request_state_for_test(&mut app);
    let (search_tx, search_rx) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = search_tx;
    let original_tab_id = app.shell.tabs.get(0).expect("tab 0").id;

    app.create_new_tab();
    app.shell.runtime.root = root_b.clone();
    app.shell.runtime.query_state.query = "needle".to_string();
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell.runtime.include_dirs = false;
    app.sync_active_tab_state();
    let closed_tab_id = app.shell.tabs.get(1).expect("tab 1").id;
    app.shell.search.set_pending_request_id(Some(31));
    app.shell.search.set_in_progress(true);
    app.shell.indexing.pending_request_id = Some(32);
    app.shell.indexing.in_progress = true;
    app.shell.indexing.request_tabs.insert(32, closed_tab_id);
    app.shell.indexing.inflight_requests.insert(32);
    app.shell.worker_bus.preview.pending_request_id = Some(33);
    app.shell.worker_bus.preview.in_progress = true;
    app.shell.tabs.bind_preview_request(33, closed_tab_id);
    app.shell.worker_bus.action.pending_request_id = Some(34);
    app.shell.worker_bus.action.in_progress = true;
    app.shell.tabs.bind_action_request(34, closed_tab_id);
    app.shell.worker_bus.sort.pending_request_id = Some(35);
    app.shell.worker_bus.sort.in_progress = true;
    app.shell.tabs.bind_sort_request(35, closed_tab_id);
    app.shell.search.bind_request_tab(31, closed_tab_id);

    app.close_active_tab();
    assert_eq!(app.shell.tabs.len(), 1);
    assert_eq!(app.shell.tabs.active_tab, 0);
    assert_eq!(app.shell.tabs.get(0).expect("tab 0").id, original_tab_id);

    run_shortcuts_frame(
        &mut app,
        false,
        vec![egui::Event::Key {
            key: egui::Key::T,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: gui_shortcut_modifiers(true),
        }],
    );

    assert_eq!(app.shell.tabs.len(), 2);
    assert_eq!(app.shell.tabs.active_tab, 1);
    assert_eq!(app.shell.runtime.root, root_b);
    assert_eq!(app.shell.runtime.query_state.query, "needle");
    assert!(!app.shell.runtime.include_dirs);
    assert_ne!(
        app.shell.tabs.get(1).expect("restored tab").id,
        closed_tab_id
    );
    let replacement_search = search_rx
        .try_recv()
        .expect("restored tab must replace interrupted search work during reindex");
    assert_ne!(replacement_search.request_id, 31);
    assert_eq!(replacement_search.query, "needle");
    assert_eq!(
        app.shell.search.pending_request_id(),
        Some(replacement_search.request_id)
    );
    assert!(app.shell.search.in_progress());
    let replacement = index_rx
        .try_recv()
        .expect("restored tab must replace interrupted index work");
    assert_ne!(replacement.request_id, 32);
    assert_eq!(
        replacement.tab_id,
        app.current_tab_id().expect("restored tab id")
    );
    assert_eq!(
        app.shell.indexing.pending_request_id,
        Some(replacement.request_id)
    );
    assert!(app.shell.indexing.in_progress);
    assert_eq!(app.shell.worker_bus.preview.pending_request_id, None);
    assert!(!app.shell.worker_bus.preview.in_progress);
    assert_eq!(app.shell.worker_bus.action.pending_request_id, None);
    assert!(!app.shell.worker_bus.action.in_progress);
    assert_eq!(app.shell.worker_bus.sort.pending_request_id, None);
    assert!(!app.shell.worker_bus.sort.in_progress);
    assert!(matches!(
        app.shell.search.route_response(31),
        SearchResponseRoute::Stale
    ));
    assert_eq!(app.shell.tabs.preview_request_tab(33), None);
    assert_eq!(app.shell.tabs.action_request_tab(34), None);
    assert_eq!(app.shell.tabs.sort_request_tab(35), None);
    index_response_tx
        .send(IndexResponse::Failed {
            request_id: replacement.request_id,
            error: "expected regression failure".to_string(),
        })
        .expect("send replacement index failure");
    app.poll_index_response();
    assert!(!app.shell.indexing.in_progress);
    assert_eq!(
        app.shell.search.pending_request_id(),
        Some(replacement_search.request_id)
    );
    assert_eq!(
        app.shell.search.request_routes_for_test(),
        vec![(
            replacement_search.request_id,
            app.current_tab_id().expect("restored tab id")
        )]
    );
    assert!(app.shell.ui.focus_query_requested);
    assert!(!app.shell.ui.unfocus_query_requested);
    let _ = fs::remove_dir_all(&root_a);
    let _ = fs::remove_dir_all(&root_b);
}

#[test]
fn restoring_closed_tab_reissues_interrupted_search_without_reindex() {
    let root = test_root("closed-tab-interrupted-search");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    reset_index_request_state_for_test(&mut app);
    let (search_tx, search_rx) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = search_tx;
    app.shell.runtime.query_state.query = "needle".to_string();
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    let closed_id = app.current_tab_id().expect("closed tab id");
    app.shell.search.set_pending_request_id(Some(401));
    app.shell.search.set_in_progress(true);
    app.shell.search.bind_request_tab(401, closed_id);

    app.close_active_tab();
    app.restore_recently_closed_tab();

    let replacement = search_rx
        .try_recv()
        .expect("restored tab must replace interrupted search work");
    assert_ne!(replacement.request_id, 401);
    assert_eq!(
        app.shell.search.request_routes_for_test(),
        vec![(
            replacement.request_id,
            app.current_tab_id().expect("restored tab id")
        )]
    );
    assert_eq!(replacement.query, "needle");
    assert!(
        index_rx.try_recv().is_err(),
        "search-only restore must not reindex"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn restoring_closed_tab_reissues_interrupted_sort_without_reindex() {
    let root = test_root("closed-tab-interrupted-sort");
    fs::create_dir_all(&root).expect("create root");
    let selected = root.join("selected.txt");
    fs::write(&selected, "selected").expect("write fixture");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    reset_index_request_state_for_test(&mut app);
    let (sort_tx, sort_rx) = mpsc::channel::<SortMetadataRequest>();
    app.shell.worker_bus.sort.tx = sort_tx;
    let (sort_response_tx, sort_response_rx) = mpsc::channel::<SortMetadataResponse>();
    app.shell.worker_bus.sort.rx = sort_response_rx;
    app.shell.runtime.committed_for_test_mut().base_results = vec![(selected.clone(), 1.0)];
    app.shell.runtime.committed_for_test_mut().results = app.shell.runtime.base_results.clone();
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.runtime.result_sort_mode = ResultSortMode::SizeDesc;
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell.worker_bus.sort.pending_request_id = Some(402);
    app.shell.worker_bus.sort.in_progress = true;
    let closed_id = app.current_tab_id().expect("closed tab id");
    app.bind_sort_request_to_tab(402, closed_id);

    app.close_active_tab();
    app.restore_recently_closed_tab();

    let replacement = sort_rx
        .try_recv()
        .expect("restored tab must replace interrupted sort work");
    assert_ne!(replacement.request_id, 402);
    assert_eq!(replacement.mode, ResultSortMode::SizeDesc);
    assert_eq!(replacement.paths, vec![selected.clone()]);
    assert!(
        index_rx.try_recv().is_err(),
        "sort-only restore must not reindex"
    );
    sort_response_tx
        .send(SortMetadataResponse {
            request_id: replacement.request_id,
            entries: vec![(selected, SortMetadata::default())],
            mode: ResultSortMode::SizeDesc,
        })
        .expect("send restored sort response");
    app.poll_sort_response();
    assert_eq!(app.shell.runtime.results.len(), 1);
    assert_eq!(app.shell.runtime.total_match_count, 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_restoring_partial_selection_through_finished_respects_navigation() {
    for (finish_first, navigate) in [(false, false), (false, true), (true, false), (true, true)] {
        let root = test_root(&format!(
            "tc-207-restoring-partial-{finish_first}-{navigate}"
        ));
        let mut app = FlistWalkerApp::new(root.clone(), 50, "needle".into());
        let a = root.join("needle-a");
        let b = root.join("needle-b");
        let z = root.join("needle-z");
        let (tx, rx) = mpsc::channel();
        app.shell.indexing.rx = rx;
        app.shell.indexing.pending_request_id = Some(73);
        app.shell.indexing.in_progress = true;
        let (search_tx, search_rx) = mpsc::channel::<SearchRequest>();
        app.shell.search.tx = search_tx;
        let (results_tx, results_rx) = mpsc::channel();
        app.shell.search.rx = results_rx;
        app.shell.runtime.result_sort_mode = ResultSortMode::NameDesc;
        app.shell.runtime.evicted_selected_path = Some(a.clone());
        app.shell.search.set_pending_request_id(Some(90));
        app.shell.search.set_in_progress(true);
        let respond = |request_id, paths: &[&PathBuf]| {
            results_tx
                .send(SearchResponse {
                    request_id,
                    results: paths.iter().map(|p| ((*p).clone(), 1.0)).collect(),
                    total_match_count: paths.len(),
                    sort_mode: ResultSortMode::NameDesc,
                    sort_scope: ResultSortScope::ShownResults,
                    error: None,
                })
                .unwrap();
        };
        app.shell.indexing.build.index.entries = vec![
            file_entry(a.clone()),
            file_entry(b.clone()),
            file_entry(z.clone()),
        ];
        let finish = || IndexResponse::Finished {
            request_id: 73,
            source: IndexSource::Walker,
        };
        if finish_first {
            // The terminal message has arrived, but the search still
            // holds its prefix or the final drain has not run yet.
            crate::app::index_response_effects::IndexResponseApplicationOwner::new(&mut app)
                .apply_active(finish());
            assert!(!app.shell.indexing.in_progress);
            assert!(app.shell.indexing.pending_finish.is_some());
        }
        respond(90, &[&b, &z]);
        app.poll_search_response();
        assert_eq!(app.shell.runtime.current_row, Some(0));
        assert_eq!(app.shell.runtime.evicted_selected_path.as_ref(), Some(&a));
        if navigate {
            app.move_row(1);
        }
        let expected = if navigate { &b } else { &a };
        if finish_first {
            assert!(app.try_finish_active_index_after_pending_drain());
        } else {
            tx.send(finish()).unwrap();
            app.poll_index_response();
        }
        let search = search_rx.try_recv().unwrap();
        respond(search.request_id, &[&a, &b, &z]);
        app.poll_search_response();
        let row = app.shell.runtime.current_row.unwrap();
        assert_eq!(
            &app.shell.runtime.results[row].0, expected,
            "finish_first={finish_first}, navigation={navigate}"
        );
        assert!(app.shell.runtime.evicted_selected_path.is_none());
        // Capture the eventual action without launching anything.
        let (requests, captured) = bounded_request_channel::<ActionRequest>(1);
        app.shell.worker_bus.action.tx = requests;
        app.execute_selected();
        assert_eq!(captured.try_recv().unwrap().paths, vec![expected.clone()]);
    }
}

#[test]
fn tc_207_restoring_partial_metadata_waits_for_the_final_snapshot() {
    let root = test_root("tc-207-late-metadata");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "needle".into());
    app.create_new_tab();
    reset_index_request_state_for_test(&mut app);
    let saved = root.join("needle-last");
    let first = root.join("needle-first");
    let mode = ResultSortMode::SizeDesc;
    let response = || SortMetadataResponse {
        request_id: 91,
        mode,
        entries: vec![(first.clone(), SortMetadata::default())],
    };
    let finish = PendingActiveIndexFinish {
        request_id: 73,
        source: IndexSource::Walker,
    };
    for staged in [false, true] {
        app.shell.indexing.pending_request_id = Some(73);
        app.shell.indexing.pending_finish = staged.then(|| finish.clone());
        app.shell.runtime.result_sort_mode = mode;
        app.shell.runtime.evicted_selected_path = Some(saved.clone());
        app.shell.runtime.committed_for_test_mut().base_results = vec![(first.clone(), 1.0)];
        app.shell.worker_bus.sort.pending_request_id = Some(91);
        app.shell.worker_bus.sort.in_progress = true;
        assert!(crate::app::result_reducer::apply_active_sort_response(
            &mut app,
            &response()
        ));
        assert_eq!(app.shell.runtime.results[0].0, first);
        assert_eq!(
            app.shell.runtime.evicted_selected_path.as_ref(),
            Some(&saved)
        );
    }

    for (pending, staged) in [(true, true), (true, false), (false, false)] {
        let tab = app.shell.tabs.get_mut(0).unwrap();
        let tab_id = tab.id;
        tab.index_state.index_in_progress = false;
        // A full finalizer can put Finished back in the mailbox with
        // only the request id remaining on the tab.
        tab.index_state.pending_index_request_id = pending.then_some(73);
        tab.index_state.pending_index_finish = staged.then(|| finish.clone());
        tab.result_state.result_sort_mode = mode;
        tab.result_state.evicted_selected_path = Some(saved.clone());
        tab.result_state.committed.base_results = vec![(first.clone(), 1.0)];
        tab.result_state.pending_sort_request_id = Some(91);
        tab.result_state.sort_in_progress = true;
        app.bind_sort_request_to_tab(91, tab_id);
        crate::app::result_reducer::apply_background_sort_response(&mut app, response());
        let state = &app.shell.tabs.get(0).unwrap().result_state;
        assert!(state.pending_sort_request_id.is_none());
        assert_eq!(state.committed.results[0].0, first);
        assert_eq!(
            state.evicted_selected_path.as_ref(),
            pending.then_some(&saved)
        );
    }
}

#[test]
fn tc_207_restoring_background_partial_row_keeps_unresolved_selection() {
    let root = test_root("tc-207-background-partial-unresolved");
    let app = FlistWalkerApp::new(root.clone(), 50, String::new());
    for evict in [false, true] {
        let mut tab = app.capture_active_tab_state(91);
        tab.result_state.committed.results = vec![(root.join("partial"), 1.0)];
        tab.result_state.committed.current_row = Some(0);
        let expected = root.join("selected");
        tab.result_state.evicted_selected_path = Some(expected.clone());
        if evict {
            drop(tab.take_heavy_resources());
        } else {
            drop(tab.take_committed_resources());
        }
        assert_eq!(
            tab.result_state.evicted_selected_path.as_ref(),
            Some(&expected)
        );
    }
}

#[test]
fn tc_207_restoring_selection_is_superseded_by_editing_the_query_during_reindex() {
    let root = test_root("tc-207-restoring-selection-edited");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "old".into());
    let saved = root.join("old-new");
    let first = root.join("new");
    app.shell.runtime.evicted_selected_path = Some(saved.clone());
    app.shell.indexing.in_progress = true;
    app.shell.runtime.query_state.query = "new".into();
    app.mark_query_edited();
    app.replace_results_snapshot(vec![(first, 2.0), (saved, 1.0)], false);
    assert_eq!(app.shell.runtime.current_row, Some(0));
    assert!(app.shell.runtime.evicted_selected_path.is_none());
}

#[test]
fn tc_207_restoring_selection_does_not_recapture_an_old_query_before_the_final_reply() {
    for row in [0, 1] {
        let root = test_root(&format!("tc-207-edit-before-finish-{row}"));
        let mut app = FlistWalkerApp::new(root.clone(), 50, "old".into());
        let a = root.join("old-new-a");
        let b = root.join("old-new-b");
        app.replace_results_snapshot(vec![(a.clone(), 2.0), (b.clone(), 1.0)], false);
        app.set_current_row(Some(row));
        app.shell.runtime.evicted_selected_path = Some(root.join("old-missing"));
        let (tx, rx) = mpsc::channel();
        app.shell.indexing.rx = rx;
        app.shell.indexing.pending_request_id = Some(70);
        app.shell.indexing.in_progress = true;
        app.shell.indexing.build.index.entries = vec![file_entry(a.clone()), file_entry(b.clone())];
        let (st, sr) = mpsc::channel::<SearchRequest>();
        app.shell.search.tx = st;
        let (rt, rr) = mpsc::channel();
        app.shell.search.rx = rr;
        app.shell.runtime.query_state.query = "new".into();
        app.mark_query_edited();
        app.update_results();
        // Release the borrowed prefix, with its response still in flight.
        drop(sr.try_recv().unwrap());
        tx.send(IndexResponse::Finished {
            request_id: 70,
            source: IndexSource::Walker,
        })
        .unwrap();
        app.poll_index_response();
        assert!(app.shell.indexing.pending_request_id.is_none());
        let request = sr.try_recv().unwrap();
        assert_eq!(request.query, "new");
        rt.send(SearchResponse {
            request_id: request.request_id,
            results: vec![(b.clone(), 3.0), (a.clone(), 0.5)],
            total_match_count: 2,
            sort_mode: ResultSortMode::Score,
            sort_scope: ResultSortScope::ShownResults,
            error: None,
        })
        .unwrap();
        app.poll_search_response();
        assert_eq!(app.shell.runtime.results[0].0, b);
        assert_eq!(app.shell.runtime.current_row, Some(row));
        assert!(app.shell.runtime.evicted_selected_path.is_none());
        let mut tab = app.capture_active_tab_state(91);
        drop(tab.take_heavy_resources());
        assert_eq!(
            tab.result_state.evicted_selected_path.as_ref(),
            Some(&app.shell.runtime.results[row].0)
        );
    }
}

#[test]
fn tc_207_restoring_selection_ignores_navigation_that_cannot_move() {
    let root = test_root("tc-207-restore-top");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.replace_results_snapshot(vec![(root.join("first"), 1.0)], false);
    let saved = root.join("missing");
    app.shell.runtime.evicted_selected_path = Some(saved.clone());
    app.shell.indexing.in_progress = true;
    app.move_row(-1);
    assert_eq!(
        app.shell.runtime.evicted_selected_path.as_ref(),
        Some(&saved)
    );
    app.clear_query_and_selection();
    app.replace_results_snapshot(vec![(root.join("first"), 1.0), (saved, 1.0)], false);
    assert_eq!(app.shell.runtime.current_row, Some(0));
    assert!(app.shell.runtime.evicted_selected_path.is_none());
}

#[test]
fn tc_207_restoring_selection_waits_for_terminal_filelist_filter() {
    for mode in [ResultSortMode::NameDesc, ResultSortMode::Score] {
        for hit in [true, false] {
            let root = test_root(&format!("tc-207-final-filter-{mode:?}-{hit}"));
            let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
            app.shell.runtime.use_filelist = true;
            app.shell.runtime.include_dirs = false;
            app.shell.ui.ignore_list_enabled = true;
            app.shell.runtime.ignore_list_terms = Arc::new(vec!["hidden".into()].into());
            app.shell.runtime.result_sort_mode = mode;
            let saved = if hit {
                root.join("file-0021")
            } else {
                root.join("hidden")
            };
            app.shell.runtime.evicted_selected_path = Some(saved.clone());
            let (tx, rx) = mpsc::channel();
            app.shell.indexing.rx = rx;
            app.shell.indexing.pending_request_id = Some(73);
            app.shell.indexing.in_progress = true;
            app.shell.indexing.build.index.entries =
                std::iter::once(file_entry(root.join("hidden")))
                    .chain((0..1024).map(|i| file_entry(root.join(format!("file-{i:04}")))))
                    .collect();
            app.mark_incremental_entry_filter_current();
            tx.send(IndexResponse::Finished {
                request_id: 73,
                source: IndexSource::FileList(root.join("FileList.txt")),
            })
            .unwrap();
            app.poll_index_response();
            assert!(app.shell.runtime.include_dirs);
            assert!(app.active_entry_filter_pending());
            assert_eq!(
                app.shell.runtime.evicted_selected_path.as_ref(),
                Some(&saved)
            );
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.active_entry_filter_pending() {
                assert!(Instant::now() < deadline);
                app.poll_active_entry_filter();
                std::thread::yield_now();
            }
            assert_eq!(app.shell.runtime.total_match_count, 1024);
            assert_eq!(app.shell.runtime.results.len(), 50);
            let row = app.shell.runtime.current_row.unwrap();
            if hit {
                assert_eq!(app.shell.runtime.results[row].0, saved);
            } else {
                assert_eq!(row, 0);
            }
            assert!(app.shell.runtime.evicted_selected_path.is_none());
        }
    }
}

#[test]
fn tc_207_restoring_evicted_results_keeps_completed_sort_through_reindex() {
    for closed in [false, true] {
        for (query, scope) in [
            ("", ResultSortScope::ShownResults),
            ("", ResultSortScope::AllMatches),
            ("needle", ResultSortScope::ShownResults),
            ("needle", ResultSortScope::AllMatches),
        ] {
            let root = test_root(&format!("tc-207-keep-sort-{closed}-{scope:?}-{query}"));
            fs::create_dir_all(&root).unwrap();
            let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
            reset_index_request_state_for_test(&mut app);
            app.shell
                .indexing
                .apply_resource_transition(crate::app::tab_state::TabResourceTransition::Success);
            app.create_new_tab();
            reset_index_request_state_for_test(&mut app);
            app.shell
                .indexing
                .apply_resource_transition(crate::app::tab_state::TabResourceTransition::Success);
            let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
            app.shell.indexing.tx = index_tx;
            let (response_tx, response_rx) = mpsc::channel();
            app.shell.indexing.rx = response_rx;
            let (search_tx, search_rx) = mpsc::channel::<SearchRequest>();
            app.shell.search.tx = search_tx;
            let (results_tx, results_rx) = mpsc::channel();
            app.shell.search.rx = results_rx;
            app.shell.runtime.query_state.query = query.into();
            app.shell.runtime.result_sort_mode = ResultSortMode::NameDesc;
            app.shell.runtime.result_sort_scope = scope;
            app.shell.runtime.committed_for_test_mut().results =
                vec![(root.join("needle-a.txt"), 1.0)];
            app.shell.runtime.committed_for_test_mut().current_row = Some(0);
            let old_id = app.current_tab_id().unwrap();

            if closed {
                app.close_active_tab();
                let mut record = app.shell.tabs.pop_closed_tab().unwrap();
                assert!(!record.search_refresh_pending && !record.sort_refresh_pending);
                drop(record.tab.take_heavy_resources());
                app.shell.tabs.push_closed_tab(record);
                app.restore_recently_closed_tab();
            } else {
                app.switch_to_tab_index(0);
                drop(app.shell.tabs.get_mut(1).unwrap().take_heavy_resources());
                app.switch_to_tab_index(1);
            }

            let index = index_rx.try_recv().expect("one replacement generation");
            assert_eq!(index.tab_id, app.current_tab_id().unwrap());
            assert_eq!(old_id != index.tab_id, closed);
            assert!(index_rx.try_recv().is_err());
            assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::NameDesc);
            assert_eq!(app.shell.runtime.result_sort_scope, scope);
            assert!(
                search_rx.try_recv().is_err(),
                "only committed sort intent remains"
            );
            let a = root.join("needle-a.txt");
            let z = root.join("needle-z.txt");
            app.shell.indexing.build.index.entries =
                vec![file_entry(a.clone()), file_entry(z.clone())];
            response_tx
                .send(IndexResponse::Finished {
                    request_id: index.request_id,
                    source: IndexSource::Walker,
                })
                .unwrap();
            app.poll_index_response();
            if !query.is_empty() || scope == ResultSortScope::AllMatches {
                let search = search_rx.try_recv().expect("reapply saved ordering");
                assert_eq!(search.query, query);
                assert_eq!(search.sort_mode, ResultSortMode::NameDesc);
                assert_eq!(search.sort_scope, scope);
                let mut results = vec![(a.clone(), 1.0), (z.clone(), 1.0)];
                if scope == ResultSortScope::AllMatches {
                    results.reverse();
                }
                results_tx
                    .send(SearchResponse {
                        request_id: search.request_id,
                        results,
                        total_match_count: 2,
                        sort_mode: search.sort_mode,
                        sort_scope: scope,
                        error: None,
                    })
                    .unwrap();
                app.poll_search_response();
            }
            assert_eq!(app.shell.runtime.results[0].0, z);
            assert_eq!(app.shell.runtime.results[1].0, a);
            assert_eq!(
                app.shell.runtime.current_row,
                Some(1),
                "{closed} {scope:?} {query}"
            );
            assert!(app.shell.runtime.evicted_selected_path.is_none());
            assert!(search_rx.try_recv().is_err());
            let _ = fs::remove_dir_all(&root);
        }
    }
}

#[test]
fn restoring_closed_tab_reissues_empty_all_matches_sort_after_index_restart() {
    let root = test_root("closed-tab-index-all-matches-sort");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    let (index_response_tx, index_response_rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.rx = index_response_rx;
    reset_index_request_state_for_test(&mut app);
    let (search_tx, search_rx) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = search_tx;
    app.shell.runtime.result_sort_mode = ResultSortMode::SizeDesc;
    app.shell.runtime.result_sort_scope = ResultSortScope::AllMatches;
    let closed_id = app.current_tab_id().expect("closed tab id");
    app.shell.indexing.pending_request_id = Some(501);
    app.shell.indexing.in_progress = true;
    app.shell.indexing.request_tabs.insert(501, closed_id);
    app.shell.indexing.inflight_requests.insert(501);
    app.shell.search.set_pending_request_id(Some(502));
    app.shell.search.set_in_progress(true);
    app.shell.search.bind_request_tab(502, closed_id);

    app.close_active_tab();
    app.restore_recently_closed_tab();

    let replacement_index = index_rx
        .try_recv()
        .expect("restored tab must replace interrupted index work");
    let immediate_search = search_rx
        .try_recv()
        .expect("restored tab must immediately replace all-matches search work");
    assert_eq!(immediate_search.sort_mode, ResultSortMode::SizeDesc);
    assert_eq!(immediate_search.sort_scope, ResultSortScope::AllMatches);
    index_response_tx
        .send(IndexResponse::Finished {
            request_id: replacement_index.request_id,
            source: IndexSource::Walker,
        })
        .expect("send replacement index finish");
    app.poll_index_response();

    let final_search = search_rx
        .try_recv()
        .expect("completed replacement index must reapply all-matches sort");
    assert_ne!(final_search.request_id, immediate_search.request_id);
    assert_eq!(final_search.sort_mode, ResultSortMode::SizeDesc);
    assert_eq!(final_search.sort_scope, ResultSortScope::AllMatches);
    assert_eq!(
        app.shell.worker_bus.sort.pending_total_match_count, None,
        "all-matches refresh waits on search, not the metadata-sort owner"
    );
    assert!(matches!(
        app.shell.search.route_response(502),
        SearchResponseRoute::Stale
    ));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn restoring_closed_tab_reissues_shown_metadata_sort_after_index_restart() {
    let root = test_root("closed-tab-index-shown-sort");
    fs::create_dir_all(&root).expect("create root");
    let selected = root.join("selected.txt");
    fs::write(&selected, "selected").expect("write fixture");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    let (index_response_tx, index_response_rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.rx = index_response_rx;
    reset_index_request_state_for_test(&mut app);
    let (sort_tx, sort_rx) = mpsc::channel::<SortMetadataRequest>();
    app.shell.worker_bus.sort.tx = sort_tx;
    app.shell.runtime.committed_for_test_mut().entries =
        Arc::new(vec![file_entry(selected.clone())]);
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::clone(&app.shell.runtime.entries);
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell.runtime.committed_for_test_mut().base_results = vec![(selected.clone(), 1.0)];
    app.shell.runtime.committed_for_test_mut().results = app.shell.runtime.base_results.clone();
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.runtime.result_sort_mode = ResultSortMode::SizeDesc;
    app.shell.runtime.result_sort_scope = ResultSortScope::ShownResults;
    let closed_id = app.current_tab_id().expect("closed tab id");
    app.shell.indexing.pending_request_id = Some(601);
    app.shell.indexing.in_progress = true;
    app.shell.indexing.request_tabs.insert(601, closed_id);
    app.shell.indexing.inflight_requests.insert(601);
    app.shell.worker_bus.sort.pending_request_id = Some(602);
    app.shell.worker_bus.sort.in_progress = true;
    app.bind_sort_request_to_tab(602, closed_id);

    app.close_active_tab();
    app.restore_recently_closed_tab();

    let replacement_index = index_rx
        .try_recv()
        .expect("restored tab must replace interrupted index work");
    let immediate_sort = sort_rx
        .try_recv()
        .expect("restored tab must immediately replace shown-results sort work");
    assert_eq!(immediate_sort.mode, ResultSortMode::SizeDesc);
    index_response_tx
        .send(IndexResponse::Batch {
            request_id: replacement_index.request_id,
            entries: vec![IndexEntry {
                path: selected.clone(),
                kind: EntryKind::file(),
                kind_known: true,
            }],
        })
        .expect("send replacement index batch");
    index_response_tx
        .send(IndexResponse::Finished {
            request_id: replacement_index.request_id,
            source: IndexSource::Walker,
        })
        .expect("send replacement index finish");
    for _ in 0..4 {
        app.poll_index_response();
    }

    let final_sort = sort_rx
        .try_recv()
        .expect("completed replacement index must reapply shown-results sort");
    assert_ne!(final_sort.request_id, immediate_sort.request_id);
    assert_eq!(final_sort.mode, ResultSortMode::SizeDesc);
    assert_eq!(final_sort.paths, vec![selected]);
    assert_eq!(app.shell.tabs.sort_request_tab(602), None);
    assert_eq!(
        app.shell.tabs.sort_request_tab(final_sort.request_id),
        app.current_tab_id()
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn restoring_closed_tab_reloads_preview_after_request_ownership_is_cleared() {
    let root = test_root("closed-tab-interrupted-preview");
    fs::create_dir_all(&root).expect("create root");
    let selected = root.join("selected.txt");
    fs::write(&selected, "selected").expect("write fixture");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.committed_for_test_mut().entries =
        Arc::new(vec![file_entry(selected.clone())]);
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::clone(&app.shell.runtime.entries);
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell.runtime.committed_for_test_mut().base_results = vec![(selected.clone(), 1.0)];
    app.shell.runtime.committed_for_test_mut().results = app.shell.runtime.base_results.clone();
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.set_entry_kind(&selected, EntryKind::file());
    let (preview_tx, preview_rx) = mpsc::channel::<PreviewRequest>();
    app.shell.worker_bus.preview.tx = preview_tx;
    app.shell.worker_bus.preview.worker_inflight_request_id = None;
    app.request_preview_for_current();
    let interrupted = preview_rx.try_recv().expect("interrupted preview request");

    app.close_active_tab();
    app.restore_recently_closed_tab();

    app.apply_background_preview_response(PreviewResponse {
        request_id: interrupted.request_id,
        path: selected.clone(),
        preview: String::new(),
        canceled: true,
        document: None,
        page_error: None,
        is_more: false,
    });

    let replacement = preview_rx
        .try_recv()
        .expect("restored tab must reload the selected preview");
    assert_ne!(replacement.request_id, interrupted.request_id);
    assert_eq!(replacement.path, selected);
    assert_eq!(app.shell.runtime.preview, "Loading preview...");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_207_heavy_closed_restore_excludes_target_from_cache_budget_under_full_reclaimer() {
    let root = test_root("tc-207-heavy-closed-target-budget");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    app.shell.runtime.committed_for_test_mut().all_entries =
        Arc::new(vec![file_entry(root.join("closed-heavy.txt"))]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::clone(&app.shell.runtime.all_entries);
    app.close_active_tab();
    let cached_id = app.current_tab_id().expect("cached tab");
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    app.shell.runtime.committed_for_test_mut().all_entries =
        Arc::new(vec![file_entry(root.join("cached-heavy.txt"))]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::clone(&app.shell.runtime.all_entries);
    app.sync_active_tab_state();
    app.create_new_tab();
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(3_400 + index as u64);
        tab.result_state.committed.all_entries =
            Arc::new(vec![file_entry(root.join(format!("held-{index}.txt")))]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(tab.take_heavy_resources())
            .expect("fill reclaimer");
    }

    app.restore_recently_closed_tab();

    assert_eq!(app.shell.tabs.len(), 3);
    assert_eq!(app.shell.tabs.closed_tab_count(), 0);
    assert_eq!(app.shell.runtime.all_entries.len(), 1);
    assert_eq!(
        app.shell.runtime.all_entries[0].path,
        root.join("closed-heavy.txt")
    );
    let cached = app
        .shell
        .tabs
        .iter()
        .find(|tab| tab.id == cached_id)
        .expect("cached tab retained");
    assert!(cached.index_state.committed_snapshot_present());
    assert_eq!(cached.result_state.committed.all_entries.len(), 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn restoring_closed_tab_reloads_trimmed_completed_preview() {
    let root = test_root("closed-tab-completed-preview");
    fs::create_dir_all(&root).expect("create root");
    let selected = root.join("selected.txt");
    fs::write(&selected, "selected").expect("write fixture");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.committed_for_test_mut().entries =
        Arc::new(vec![file_entry(selected.clone())]);
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::clone(&app.shell.runtime.entries);
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell.runtime.committed_for_test_mut().base_results = vec![(selected.clone(), 1.0)];
    app.shell.runtime.committed_for_test_mut().results = app.shell.runtime.base_results.clone();
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.runtime.committed_for_test_mut().preview = "completed preview".to_string();
    app.set_entry_kind(&selected, EntryKind::file());
    let (preview_tx, preview_rx) = mpsc::channel::<PreviewRequest>();
    app.shell.worker_bus.preview.tx = preview_tx;
    app.shell.worker_bus.preview.worker_inflight_request_id = None;

    app.close_active_tab();
    app.restore_recently_closed_tab();

    let replacement = preview_rx
        .try_recv()
        .expect("restored tab must reload its trimmed completed preview");
    assert_eq!(replacement.path, selected);
    assert_eq!(app.shell.runtime.preview, "Loading preview...");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn restoring_closed_tabs_uses_lifo_order_and_empty_stack_is_noop() {
    let root_a = test_root("tab-restore-lifo-a");
    let root_b = test_root("tab-restore-lifo-b");
    let root_c = test_root("tab-restore-lifo-c");
    fs::create_dir_all(&root_a).expect("create root a");
    fs::create_dir_all(&root_b).expect("create root b");
    fs::create_dir_all(&root_c).expect("create root c");
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());

    app.create_new_tab();
    app.shell.runtime.root = root_b.clone();
    app.shell.runtime.query_state.query = "second".to_string();
    app.sync_active_tab_state();

    app.create_new_tab();
    app.shell.runtime.root = root_c.clone();
    app.shell.runtime.query_state.query = "third".to_string();
    app.sync_active_tab_state();

    app.close_tab_index(1);
    app.close_tab_index(1);
    assert_eq!(app.shell.tabs.len(), 1);

    app.restore_recently_closed_tab();
    assert_eq!(app.shell.tabs.len(), 2);
    assert_eq!(app.shell.tabs.active_tab, 1);
    assert_eq!(app.shell.runtime.root, root_c);
    assert_eq!(app.shell.runtime.query_state.query, "third");

    app.restore_recently_closed_tab();
    assert_eq!(app.shell.tabs.len(), 3);
    assert_eq!(app.shell.tabs.active_tab, 1);
    assert_eq!(app.shell.runtime.root, root_b);
    assert_eq!(app.shell.runtime.query_state.query, "second");

    app.restore_recently_closed_tab();
    assert_eq!(app.shell.tabs.len(), 3);
    assert!(app
        .shell
        .runtime
        .notice
        .contains("No closed tab to restore"));
    let _ = fs::remove_dir_all(&root_a);
    let _ = fs::remove_dir_all(&root_b);
    let _ = fs::remove_dir_all(&root_c);
}

#[test]
fn closed_tab_restore_stack_keeps_only_recent_entries() {
    let root = test_root("tab-restore-stack-limit");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());

    for index in 0..26 {
        app.create_new_tab();
        app.shell.runtime.query_state.query = format!("closed-{index}");
        app.sync_active_tab_state();
        app.close_active_tab();
    }

    app.restore_recently_closed_tab();
    assert_eq!(app.shell.runtime.query_state.query, "closed-25");

    for _ in 0..24 {
        app.restore_recently_closed_tab();
    }
    assert_eq!(app.shell.runtime.query_state.query, "closed-1");

    app.restore_recently_closed_tab();
    assert_eq!(app.shell.tabs.len(), 26);
    assert!(app
        .shell
        .runtime
        .notice
        .contains("No closed tab to restore"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ctrl_tab_and_ctrl_shift_tab_switch_active_tab() {
    let root = test_root("shortcut-ctrl-tab-switch");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.create_new_tab();
    assert_eq!(app.shell.tabs.len(), 3);
    assert_eq!(app.shell.tabs.active_tab, 2);

    run_shortcuts_frame(
        &mut app,
        false,
        vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: tab_switch_shortcut_modifiers(false),
        }],
    );
    assert_eq!(app.shell.tabs.active_tab, 0);
    assert!(app.shell.ui.focus_query_requested);
    assert!(!app.shell.ui.unfocus_query_requested);

    run_shortcuts_frame(
        &mut app,
        false,
        vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: tab_switch_shortcut_modifiers(true),
        }],
    );
    assert_eq!(app.shell.tabs.active_tab, 2);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ctrl_number_switches_to_matching_tab_from_left() {
    let root = test_root("shortcut-ctrl-number-tab-switch");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.create_new_tab();
    app.create_new_tab();
    assert_eq!(app.shell.tabs.len(), 4);
    assert_eq!(app.shell.tabs.active_tab, 3);

    run_shortcuts_frame(
        &mut app,
        false,
        vec![egui::Event::Key {
            key: egui::Key::Num2,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: gui_shortcut_modifiers(false),
        }],
    );

    assert_eq!(app.shell.tabs.active_tab, 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ctrl_number_without_matching_tab_does_not_switch() {
    let root = test_root("shortcut-ctrl-number-no-tab");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    assert_eq!(app.shell.tabs.len(), 2);
    assert_eq!(app.shell.tabs.active_tab, 1);

    run_shortcuts_frame(
        &mut app,
        false,
        vec![egui::Event::Key {
            key: egui::Key::Num3,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: gui_shortcut_modifiers(false),
        }],
    );

    assert_eq!(app.shell.tabs.active_tab, 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn switching_tabs_restores_root_per_tab() {
    let root_a = test_root("tab-root-a");
    let root_b = test_root("tab-root-b");
    fs::create_dir_all(&root_a).expect("create root a");
    fs::create_dir_all(&root_b).expect("create root b");
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());

    app.create_new_tab();
    app.shell.runtime.root = root_b.clone();
    app.sync_active_tab_state();
    assert_eq!(app.shell.tabs.active_tab, 1);

    app.switch_to_tab_index(0);
    assert_eq!(app.shell.runtime.root, root_a);

    app.switch_to_tab_index(1);
    assert_eq!(app.shell.runtime.root, root_b);

    let _ = fs::remove_dir_all(&root_a);
    let _ = fs::remove_dir_all(&root_b);
}

#[test]
fn tc_207_explicit_activation_operations_cancel_older_deferred_tab_intent() {
    let root = test_root("tc-207-latest-activation-intent");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    reset_index_request_state_for_test(&mut app);
    let old_target_id = app.shell.tabs.get(0).expect("old target").id;

    app.shell.tabs.pending_activation_tab_id = Some(old_target_id);
    app.create_new_tab();
    assert_eq!(app.shell.tabs.pending_activation_tab_id, None);

    reset_index_request_state_for_test(&mut app);
    app.shell.tabs.pending_activation_tab_id = Some(old_target_id);
    app.close_active_tab();
    assert_eq!(app.shell.tabs.pending_activation_tab_id, None);
    assert_eq!(app.shell.tabs.closed_tab_count(), 1);

    reset_index_request_state_for_test(&mut app);
    app.shell.tabs.pending_activation_tab_id = Some(old_target_id);
    app.restore_recently_closed_tab();
    assert_eq!(app.shell.tabs.pending_activation_tab_id, None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn switching_tabs_restores_entries_and_filters_per_tab() {
    let root = test_root("tab-entries-filters");
    fs::create_dir_all(&root).expect("create dir");
    let a = root.join("a.txt");
    let b = root.join("b.txt");
    fs::write(&a, "a").expect("write a");
    fs::write(&b, "b").expect("write b");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().entries =
        Arc::new(vec![unknown_entry(a.clone()), unknown_entry(b.clone())]);
    app.shell.runtime.committed_for_test_mut().all_entries =
        Arc::new(vec![unknown_entry(a.clone()), unknown_entry(b.clone())]);
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;
    app.sync_active_tab_state();

    app.create_new_tab();
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![unknown_entry(a.clone())]);
    app.shell.runtime.committed_for_test_mut().all_entries =
        Arc::new(vec![unknown_entry(a.clone())]);
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = false;
    app.sync_active_tab_state();

    app.switch_to_tab_index(0);
    assert_eq!(app.shell.runtime.entries.len(), 2);
    assert_eq!(app.shell.runtime.all_entries.len(), 2);
    assert!(app.shell.runtime.include_files);
    assert!(app.shell.runtime.include_dirs);

    app.switch_to_tab_index(1);
    assert_eq!(app.shell.runtime.entries.len(), 1);
    assert_eq!(app.shell.runtime.all_entries.len(), 1);
    assert!(app.shell.runtime.include_files);
    assert!(!app.shell.runtime.include_dirs);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn root_dropdown_selection_closes_popup_and_applies_selected_root() {
    let root_a = test_root("root-dropdown-select-a");
    let root_b = test_root("root-dropdown-select-b");
    fs::create_dir_all(&root_a).expect("create root a");
    fs::create_dir_all(&root_b).expect("create root b");
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());
    app.shell.features.root_browser.saved_roots = vec![root_a.clone(), root_b.clone()];
    let ctx = egui::Context::default();

    app.open_root_dropdown(&ctx);
    app.move_root_dropdown_selection(1);
    assert!(app.is_root_dropdown_open(&ctx));
    assert_eq!(app.shell.ui.root_dropdown_highlight, Some(1));

    app.apply_root_dropdown_selection(&ctx);

    assert!(!app.is_root_dropdown_open(&ctx));
    assert_eq!(app.shell.runtime.root, root_b);
    assert_eq!(app.shell.ui.root_dropdown_highlight, Some(1));
    let _ = fs::remove_dir_all(&root_a);
    let _ = fs::remove_dir_all(&root_b);
}

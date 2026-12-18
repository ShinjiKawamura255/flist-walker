use super::*;
use crate::updater::staging;
use std::fs;
#[cfg(target_os = "windows")]
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

const LEGACY_MARKER_V1_JSON: &str = r#"{
    "version": 1,
    "transaction_id": "00112233445566778899aabbccddeeff",
    "binary_name": "flistwalker.exe",
    "parent_pid": 42,
    "helper_pid": null,
    "helper_start_token": null,
    "helper_hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "phase": "prepared_parent_owned",
    "targets": [
        {"role":"readme","originally_present":true,"old_hash":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","new_hash":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc","state":"prepared"},
        {"role":"license","originally_present":true,"old_hash":"dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd","new_hash":"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee","state":"prepared"},
        {"role":"notices","originally_present":false,"old_hash":null,"new_hash":"ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff","state":"prepared"},
        {"role":"binary","originally_present":true,"old_hash":"1111111111111111111111111111111111111111111111111111111111111111","new_hash":"2222222222222222222222222222222222222222222222222222222222222222","state":"prepared"}
    ]
}"#;

#[test]
fn tc159_legacy_marker_v1_json_contract_survives_internal_refactors() {
    let marker: TransactionMarker =
        serde_json::from_str(LEGACY_MARKER_V1_JSON).expect("decode legacy marker v1");

    assert_eq!(marker.version, 1);
    assert_eq!(marker.phase, Phase::PreparedParentOwned);
    assert_eq!(marker.helper_pid, None);
    assert_eq!(marker.helper_start_token, None);
    assert_eq!(
        marker
            .targets
            .iter()
            .map(|target| target.role)
            .collect::<Vec<_>>(),
        TargetRole::ORDER
    );
    assert_eq!(marker.targets[0].state, TargetState::Prepared);
    assert_eq!(marker.targets[2].old_hash, None);

    let expected: serde_json::Value =
        serde_json::from_str(LEGACY_MARKER_V1_JSON).expect("parse fixture value");
    let serialized = serde_json::to_value(&marker).expect("serialize marker v1");
    assert_eq!(
        serialized, expected,
        "JSON object key order is not a contract"
    );
}

#[test]
fn tc193_marker_rejects_unrecognized_sidecar_prefix() {
    let mut marker: TransactionMarker =
        serde_json::from_str(LEGACY_MARKER_V1_JSON).expect("decode legacy marker v1");
    marker.sidecar_prefix = Some("../".to_string());

    let error = validate_marker(&marker).expect_err("reject unsafe variant prefix");
    assert!(error.to_string().contains("sidecar prefix"));
}

#[cfg(target_os = "windows")]
struct PathEnvGuard {
    original: Option<std::ffi::OsString>,
}

#[cfg(target_os = "windows")]
impl PathEnvGuard {
    fn isolate_to(path: &Path) -> Self {
        let original = std::env::var_os("PATH");
        unsafe {
            std::env::set_var("PATH", path);
        }
        Self { original }
    }
}

#[cfg(target_os = "windows")]
impl Drop for PathEnvGuard {
    fn drop(&mut self) {
        unsafe {
            if let Some(original) = self.original.take() {
                std::env::set_var("PATH", original);
            } else {
                std::env::remove_var("PATH");
            }
        }
    }
}

struct TestProcessControl {
    parent_exited: bool,
    restart_results: Vec<Result<()>>,
    restart_calls: usize,
    restart_modes: Vec<UpdateRestartMode>,
}

impl TestProcessControl {
    fn parent_exited_and_restart_ok() -> Self {
        Self {
            parent_exited: true,
            restart_results: vec![Ok(())],
            restart_calls: 0,
            restart_modes: Vec::new(),
        }
    }

    fn parent_wait_timeout() -> Self {
        Self {
            parent_exited: false,
            restart_results: Vec::new(),
            restart_calls: 0,
            restart_modes: Vec::new(),
        }
    }

    fn restart_fails_then_old_succeeds() -> Self {
        Self {
            parent_exited: true,
            restart_results: vec![Err(anyhow::anyhow!("injected restart failure")), Ok(())],
            restart_calls: 0,
            restart_modes: Vec::new(),
        }
    }

    fn new_and_old_restart_fail() -> Self {
        Self {
            parent_exited: true,
            restart_results: vec![
                Err(anyhow::anyhow!("injected new restart failure")),
                Err(anyhow::anyhow!("injected old restart failure")),
            ],
            restart_calls: 0,
            restart_modes: Vec::new(),
        }
    }

    fn restart_calls(&self) -> usize {
        self.restart_calls
    }

    fn restart_modes(&self) -> &[UpdateRestartMode] {
        &self.restart_modes
    }
}

impl ProcessControl for TestProcessControl {
    fn wait_for_exit(&mut self, _pid: u32, _timeout: Duration) -> Result<bool> {
        Ok(self.parent_exited)
    }

    fn restart(&mut self, _target: &Path, mode: UpdateRestartMode) -> Result<()> {
        self.restart_calls += 1;
        self.restart_modes.push(mode);
        if self.restart_results.is_empty() {
            return Ok(());
        }
        self.restart_results.remove(0)
    }
}

struct FailAfterAppliedRole {
    role: TargetRole,
}

impl FailAfterAppliedRole {
    fn new(role: TargetRole) -> Self {
        Self { role }
    }
}

impl FailureInjector for FailAfterAppliedRole {
    fn after_applied(&mut self, role: TargetRole) -> Result<()> {
        if role == self.role {
            bail!("injected failure after {}", role.label());
        }
        Ok(())
    }
}

struct TestProcessProbe {
    live_pid: Option<u32>,
    executable_matches: bool,
}

impl TestProcessProbe {
    fn none_alive() -> Self {
        Self {
            live_pid: None,
            executable_matches: false,
        }
    }

    fn matching_live(pid: u32) -> Self {
        Self {
            live_pid: Some(pid),
            executable_matches: true,
        }
    }
}

impl ProcessProbe for TestProcessProbe {
    fn is_alive(&self, pid: u32) -> bool {
        self.live_pid == Some(pid)
    }

    fn executable_matches(&self, pid: u32, _expected: &Path) -> bool {
        self.live_pid == Some(pid) && self.executable_matches
    }
}

struct TimedHelperProbe<'a> {
    helper_pid: u32,
    clock_tick: &'a std::cell::Cell<u64>,
    helper_exits_at_tick: u64,
}

impl ProcessProbe for TimedHelperProbe<'_> {
    fn is_alive(&self, pid: u32) -> bool {
        pid == self.helper_pid && self.clock_tick.get() < self.helper_exits_at_tick
    }

    fn executable_matches(&self, pid: u32, _expected: &Path) -> bool {
        pid == self.helper_pid && self.clock_tick.get() < self.helper_exits_at_tick
    }
}

struct TransientHelperIdentityProbe<'a> {
    helper_pid: u32,
    clock_tick: &'a std::cell::Cell<u64>,
    helper_exits_at_tick: u64,
    identity_queries: &'a std::cell::Cell<usize>,
}

impl ProcessProbe for TransientHelperIdentityProbe<'_> {
    fn is_alive(&self, pid: u32) -> bool {
        pid == self.helper_pid && self.clock_tick.get() < self.helper_exits_at_tick
    }

    fn executable_matches(&self, pid: u32, _expected: &Path) -> bool {
        if pid == self.helper_pid {
            self.identity_queries
                .set(self.identity_queries.get().saturating_add(1));
        }
        false
    }
}

struct Fixture {
    root: PathBuf,
    sources_dir: PathBuf,
    binary: PathBuf,
    readme: PathBuf,
    license: PathBuf,
    notices: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = staging::test_unique_update_temp_dir().expect("root");
        let sources_dir = staging::test_unique_update_temp_dir().expect("sources");
        let binary = root.join(if cfg!(target_os = "windows") {
            "flistwalker.exe"
        } else {
            "flistwalker"
        });
        fs::write(&binary, b"old-binary").expect("old binary");
        fs::write(root.join("README.txt"), b"old-readme").expect("old readme");
        fs::write(root.join("THIRD_PARTY_NOTICES.txt"), b"old-notices").expect("old notices");
        let readme = sources_dir.join("readme");
        let license = sources_dir.join("license");
        let notices = sources_dir.join("notices");
        let new_binary = sources_dir.join("binary");
        fs::write(&new_binary, b"new-binary").expect("new binary");
        fs::write(&readme, b"new-readme").expect("new readme");
        fs::write(&license, b"new-license").expect("new license");
        fs::write(&notices, b"new-notices").expect("new notices");
        Self {
            root,
            sources_dir,
            binary: new_binary,
            readme,
            license,
            notices,
        }
    }

    fn current_exe(&self) -> PathBuf {
        self.root.join(if cfg!(target_os = "windows") {
            "flistwalker.exe"
        } else {
            "flistwalker"
        })
    }

    fn sources(&self) -> TransactionSources<'_> {
        TransactionSources {
            binary: &self.binary,
            readme: &self.readme,
            license: &self.license,
            notices: &self.notices,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
        let _ = fs::remove_dir_all(&self.sources_dir);
    }
}

fn assert_old_bundle(root: &Path, current_exe: &Path) {
    assert_eq!(fs::read(current_exe).expect("binary"), b"old-binary");
    assert_eq!(
        fs::read(root.join("README.txt")).expect("readme"),
        b"old-readme"
    );
    assert!(!root.join("LICENSE.txt").exists());
    assert_eq!(
        fs::read(root.join("THIRD_PARTY_NOTICES.txt")).expect("notices"),
        b"old-notices"
    );
}

fn commit_prepared_transaction(prepared: &PreparedTransaction) -> TransactionMarker {
    let mut marker = read_marker(prepared.marker_path()).expect("marker");
    marker.phase = Phase::ApplyingSidecars;
    write_marker_atomic(prepared.marker_path(), &marker).expect("applying sidecars");
    for index in 0..marker.targets.len() {
        if marker.targets[index].role == TargetRole::Binary {
            marker.phase = Phase::BinaryIntent;
            write_marker_atomic(prepared.marker_path(), &marker).expect("binary intent");
        }
        marker.targets[index].state = TargetState::Intent;
        write_marker_atomic(prepared.marker_path(), &marker).expect("intent");
        apply_one_target(prepared.install_dir(), &marker, index).expect("apply");
        marker.targets[index].state = TargetState::Applied;
        write_marker_atomic(prepared.marker_path(), &marker).expect("applied");
    }
    marker.phase = Phase::BinaryCommitted;
    write_marker_atomic(prepared.marker_path(), &marker).expect("committed");
    marker
}

#[test]
fn tc158_prepare_is_confined_exclusive_and_binary_last() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");

    assert_eq!(prepared.install_dir(), fixture.root.canonicalize().unwrap());
    assert!(prepared.lock_path().exists());
    assert!(prepared.marker_path().exists());
    assert_eq!(
        prepared.target_roles(),
        [
            TargetRole::Readme,
            TargetRole::License,
            TargetRole::Notices,
            TargetRole::Binary
        ]
    );
    for path in prepared.new_paths() {
        assert_eq!(path.parent(), Some(prepared.install_dir()));
        assert!(path.exists());
    }
    assert_old_bundle(&fixture.root, &current_exe);

    let second = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "ffeeddccbbaa99887766554433221100",
        42,
    );
    assert!(second.is_err(), "fixed transaction lock must be exclusive");
}

#[test]
fn tc179_regression_failed_helper_launch_cleanup_allows_a_fresh_prepare() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let first = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("first prepare");
    let first_helper = first.helper_path().to_path_buf();
    let first_paths = first.new_paths();

    // A spawn error returns while the parent still owns the prepared transaction, so dropping it
    // must remove only those owned artifacts and leave the installation eligible for a retry.
    drop(first);

    assert!(!fixture.root.join(LOCK_FILE_NAME).exists());
    assert!(!fixture.root.join(MARKER_FILE_NAME).exists());
    assert!(!first_helper.exists());
    assert!(first_paths.iter().all(|path| !path.exists()));
    let second = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "ffeeddccbbaa99887766554433221100",
        42,
    );
    assert!(second.is_ok(), "cleanup must allow the next update attempt");
}

#[test]
fn tc158_prepare_rejects_existing_or_non_file_derived_paths_without_cleanup() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let transaction_id = "00112233445566778899aabbccddeeff";
    let collision = new_path(
        &fixture.root.canonicalize().unwrap(),
        transaction_id,
        TargetRole::Readme,
    );
    fs::create_dir(&collision).expect("create collision directory");

    let err = prepare_transaction_with_id(&current_exe, fixture.sources(), transaction_id, 42)
        .err()
        .expect("derived path collision must fail");

    assert!(err.to_string().contains("prepared update file"));
    assert!(
        collision.is_dir(),
        "pre-existing collision must be preserved"
    );
    assert!(!fixture.root.join(LOCK_FILE_NAME).exists());
    assert_old_bundle(&fixture.root, &current_exe);
}

#[test]
fn tc158_operation_revalidation_rejects_changed_target_or_prepared_content() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    let marker = read_marker(prepared.marker_path()).expect("marker");
    let target = prepared.install_dir().join("README.txt");
    let prepared_readme = new_path(
        prepared.install_dir(),
        &marker.transaction_id,
        TargetRole::Readme,
    );

    fs::write(&target, b"concurrent-target-change").expect("change target");
    let target_err = apply_one_target(prepared.install_dir(), &marker, 0)
        .expect_err("changed target must fail before replacement");
    assert!(target_err.to_string().contains("old hash"));
    assert_eq!(
        fs::read(&target).expect("target"),
        b"concurrent-target-change"
    );
    assert!(prepared_readme.exists());

    fs::write(&target, b"old-readme").expect("restore target fixture");
    fs::write(&prepared_readme, b"tampered-new-content").expect("change prepared");
    let prepared_err = apply_one_target(prepared.install_dir(), &marker, 0)
        .expect_err("changed prepared file must fail before replacement");
    assert!(prepared_err.to_string().contains("new hash"));
    assert_eq!(fs::read(&target).expect("target"), b"old-readme");
}

#[test]
fn tc158_absent_target_promotion_never_overwrites_a_racing_destination() {
    let root = staging::test_unique_update_temp_dir().expect("root");
    let source = root.join("license.new");
    let target = root.join("LICENSE.txt");
    fs::write(&source, b"new-license").expect("source");
    fs::write(&target, b"racing-destination").expect("target");

    let err = promote_absent_no_overwrite(&source, &target, &root)
        .expect_err("no-overwrite promotion must reject an existing destination");

    assert!(err.to_string().contains("without overwrite"));
    assert_eq!(fs::read(&target).expect("target"), b"racing-destination");
    assert_eq!(fs::read(&source).expect("source"), b"new-license");
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn tc159_windows_ack_sync_failure_never_exposes_success_to_parent() {
    let fixture = Fixture::new();
    let mut prepared = prepare_transaction_with_id(
        &fixture.current_exe(),
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .unwrap();
    let token = "matching-start-token";
    prepared.register_helper(77, token).unwrap();
    let path = prepared.ack_path().to_owned();
    let result = stage_windows_ack(
        &fixture.root,
        &prepared.transaction_id,
        token,
        |target, data| {
            fs::write(target, data)?;
            bail!("injected sync failure")
        },
    );
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("injected sync failure"));
    assert!(
        !path.exists(),
        "parent could already read the complete acknowledgement"
    );
    drop(prepared);
    assert!(!path.with_extension("ack.tmp").exists());
    assert_old_bundle(&fixture.root, &fixture.current_exe());
}

#[test]
fn tc159_windows_ack_preserves_foreign_staging_and_transaction_evidence() {
    let fixture = Fixture::new();
    let id = "00112233445566778899aabbccddeeff";
    let token = "matching-start-token";
    let mut prepared =
        prepare_transaction_with_id(&fixture.current_exe(), fixture.sources(), id, 42).unwrap();
    prepared.register_helper(77, token).unwrap();
    let temp = ack_temp_path(&fixture.root, id);
    fs::write(&temp, b"foreign").unwrap();
    assert!(stage_windows_ack(&fixture.root, id, token, create_new_synced).is_err());
    assert!(!prepared.ack_path().exists());
    drop(prepared);
    assert_eq!(fs::read(temp).unwrap(), b"foreign");
    assert!(fixture.root.join(MARKER_FILE_NAME).exists());
    assert!(fixture.root.join(LOCK_FILE_NAME).exists());
    assert_old_bundle(&fixture.root, &fixture.current_exe());
}

#[test]
fn tc159_windows_registration_read_survives_a_marker_replacement_gap() {
    let fixture = Fixture::new();
    let mut prepared = prepare_transaction_with_id(
        &fixture.current_exe(),
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .unwrap();
    prepared
        .register_helper(77, "matching-start-token")
        .unwrap();
    let marker = prepared.marker_path();
    let backup = fixture.root.join("marker-in-transit");
    fs::rename(marker, &backup).unwrap();
    let mut pauses = 0;
    let recovered = read_windows_registration_marker(marker, || {
        pauses += 1;
        fs::rename(&backup, marker).unwrap();
    })
    .unwrap();
    assert_eq!(pauses, 1);
    assert_eq!(recovered.phase, Phase::HelperRegistered);
    assert_eq!(recovered.helper_pid, Some(77));
    assert!(!prepared.ack_path().exists());
    assert_old_bundle(&fixture.root, &fixture.current_exe());
}

#[test]
#[cfg(target_os = "windows")]
fn tc159_windows_registration_read_recovers_after_sharing_violation() {
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = Fixture::new();
    let marker = fixture.root.join(MARKER_FILE_NAME);
    fs::write(&marker, LEGACY_MARKER_V1_JSON).unwrap();
    let mut exclusive = Some(
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&marker)
            .unwrap(),
    );
    let recovered = read_windows_registration_marker(&marker, || {
        drop(exclusive.take().expect("only one retry required"));
    })
    .unwrap();
    assert!(exclusive.is_none());
    assert_eq!(recovered.phase, Phase::PreparedParentOwned);
}

#[test]
fn tc159_windows_registration_read_is_bounded_and_rejects_invalid_markers_immediately() {
    let fixture = Fixture::new();
    let marker = fixture.root.join(MARKER_FILE_NAME);
    let mut pauses = 0;
    assert!(read_windows_registration_marker(&marker, || pauses += 1).is_err());
    assert_eq!(pauses, 2);
    fs::write(&marker, b"{}").unwrap();
    assert!(
        read_windows_registration_marker(&marker, || panic!("invalid marker retried")).is_err()
    );
    assert_eq!(fs::read(&marker).unwrap(), b"{}");
    let error = registration_marker(&marker).unwrap_err();
    assert_eq!(
        error.downcast_ref::<RegistrationFailure>(),
        Some(&RegistrationFailure::Registration)
    );
    assert_old_bundle(&fixture.root, &fixture.current_exe());
}

#[test]
fn tc159_pre_ack_missing_marker_reports_stage_without_persisting_diagnostics() {
    let fixture = Fixture::new();
    let error = run_internal_helper(
        &fixture.root.join(MARKER_FILE_NAME),
        "00112233445566778899aabbccddeeff",
        "matching-start-token",
        UpdateRestartMode::Headless,
    )
    .expect_err("missing marker cannot authorize an update");
    assert_eq!(error.to_string(), "registration marker unavailable");
    assert_eq!(
        error.downcast_ref::<RegistrationFailure>(),
        Some(&RegistrationFailure::Marker)
    );
    assert!(!fixture.root.join(FAILURE_RECORD_FILE_NAME).exists());
    assert_old_bundle(&fixture.root, &fixture.current_exe());
}

#[test]
fn tc159_pre_ack_exit_codes_identify_stage_without_authorizing_a_write() {
    let fixture = Fixture::new();
    let mut prepared = prepare_transaction_with_id(
        &fixture.current_exe(),
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .unwrap();
    let token = "matching-start-token";
    prepared.register_helper(77, token).unwrap();
    for (pid, path, stage) in [
        (
            78,
            prepared.helper_path(),
            RegistrationFailure::Registration,
        ),
        (
            77,
            fixture.binary.as_path(),
            RegistrationFailure::Executable,
        ),
    ] {
        let error =
            acknowledge_registered_helper(prepared.marker_path(), pid, token, path).unwrap_err();
        assert_eq!(error.downcast_ref::<RegistrationFailure>(), Some(&stage));
        assert!(!prepared.ack_path().exists());
    }
    fs::write(prepared.ack_path(), b"occupied").unwrap();
    let error =
        acknowledge_registered_helper(prepared.marker_path(), 77, token, prepared.helper_path())
            .unwrap_err();
    assert_eq!(
        error.downcast_ref::<RegistrationFailure>(),
        Some(&RegistrationFailure::Acknowledgement)
    );
    assert_eq!(fs::read(prepared.ack_path()).unwrap(), b"occupied");
    assert_old_bundle(&fixture.root, &fixture.current_exe());
    for stage in [
        RegistrationFailure::Marker,
        RegistrationFailure::Registration,
        RegistrationFailure::Executable,
        RegistrationFailure::Acknowledgement,
    ] {
        assert_eq!(RegistrationFailure::from_code(stage as i32), Some(stage));
    }
    assert_eq!(RegistrationFailure::from_code(1), None);
}

#[test]
fn tc159_helper_cannot_ack_or_mutate_before_matching_registration() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");

    let err = acknowledge_registered_helper(
        prepared.marker_path(),
        77,
        "wrong-start-token",
        prepared.helper_path(),
    )
    .expect_err("unregistered helper must fail");

    assert!(err.to_string().contains("registration"));
    assert!(!prepared.ack_path().exists());
    assert_old_bundle(&fixture.root, &current_exe);
}

#[test]
fn tc159_precommit_failure_rolls_back_applied_sidecars() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let mut prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    prepared
        .register_helper(77, "matching-start-token")
        .expect("register");
    acknowledge_registered_helper(
        prepared.marker_path(),
        77,
        "matching-start-token",
        prepared.helper_path(),
    )
    .expect("ack");
    let mut process = TestProcessControl::parent_exited_and_restart_ok();
    let mut failures = FailAfterAppliedRole::new(TargetRole::License);

    let result = execute_registered_transaction(
        prepared.marker_path(),
        "matching-start-token",
        &mut process,
        &mut failures,
    );

    assert!(result.is_err(), "injected precommit failure must surface");
    assert_old_bundle(&fixture.root, &current_exe);
    assert_eq!(
        read_marker(prepared.marker_path()).unwrap().phase,
        Phase::RolledBack
    );
    assert_eq!(process.restart_calls(), 0);
    let marker = read_marker(prepared.marker_path()).unwrap();
    verify_bundle_hashes(&fixture.root, &marker, false).unwrap();
    write_failure_record(&fixture.root, &marker.transaction_id, &result.unwrap_err()).unwrap();
    assert_eq!(
        recover_transaction(prepared.marker_path(), &TestProcessProbe::none_alive()).unwrap(),
        RecoveryOutcome::RolledBack
    );
    let notice = take_failure_record(&current_exe).unwrap().unwrap();
    assert!(
        notice.contains("previous version was restored and verified"),
        "{notice}"
    );
    assert!(notice.contains("resume work"));
    assert!(take_failure_record(&current_exe).unwrap().is_none());
}

#[test]
fn tc158_success_commits_sidecars_before_binary_and_records_restart() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let mut prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    prepared
        .register_helper(77, "matching-start-token")
        .expect("register");
    acknowledge_registered_helper(
        prepared.marker_path(),
        77,
        "matching-start-token",
        prepared.helper_path(),
    )
    .expect("ack");
    let mut process = TestProcessControl::parent_exited_and_restart_ok();
    let mut failures = NoFailure;

    execute_registered_transaction(
        prepared.marker_path(),
        "matching-start-token",
        &mut process,
        &mut failures,
    )
    .expect("commit");

    assert_eq!(fs::read(&current_exe).unwrap(), b"new-binary");
    assert_eq!(
        fs::read(fixture.root.join("README.txt")).unwrap(),
        b"new-readme"
    );
    assert_eq!(
        fs::read(fixture.root.join("LICENSE.txt")).unwrap(),
        b"new-license"
    );
    assert_eq!(
        fs::read(fixture.root.join("THIRD_PARTY_NOTICES.txt")).unwrap(),
        b"new-notices"
    );
    assert_eq!(
        read_marker(prepared.marker_path()).unwrap().phase,
        Phase::BinaryCommitted
    );
    assert_eq!(process.restart_calls(), 1);
    assert_eq!(process.restart_modes(), &[UpdateRestartMode::Headless]);
}

#[test]
fn tc193_fw_update_preserves_universal_sidecars_during_version_skew() {
    let fixture = Fixture::new();
    let universal_exe = fixture.current_exe();
    let fw_exe = fixture.root.join(if cfg!(target_os = "windows") {
        "fw-0.24.2.exe"
    } else {
        "fw-0.24.2"
    });
    fs::write(&fw_exe, b"old-fw-binary").expect("old fw binary");
    let mut prepared = prepare_transaction_with_id_for_variant(
        &fw_exe,
        fixture.sources(),
        "19312233445566778899aabbccddeeff",
        42,
        crate::updater::BinaryVariant::Cli,
    )
    .expect("prepare fw update");
    prepared
        .register_helper(77, "matching-start-token")
        .expect("register");
    acknowledge_registered_helper(
        prepared.marker_path(),
        77,
        "matching-start-token",
        prepared.helper_path(),
    )
    .expect("ack");
    let mut process = TestProcessControl::parent_exited_and_restart_ok();
    let mut failures = NoFailure;

    execute_registered_transaction(
        prepared.marker_path(),
        "matching-start-token",
        &mut process,
        &mut failures,
    )
    .expect("commit fw update");

    assert_eq!(fs::read(&fw_exe).unwrap(), b"new-binary");
    assert_eq!(fs::read(&universal_exe).unwrap(), b"old-binary");
    assert_eq!(
        fs::read(fixture.root.join("README.txt")).unwrap(),
        b"old-readme"
    );
    assert_eq!(
        fs::read(fixture.root.join("THIRD_PARTY_NOTICES.txt")).unwrap(),
        b"old-notices"
    );
    assert_eq!(
        fs::read(fixture.root.join("fw.README.txt")).unwrap(),
        b"new-readme"
    );
    assert_eq!(
        fs::read(fixture.root.join("fw.LICENSE.txt")).unwrap(),
        b"new-license"
    );
    assert_eq!(
        fs::read(fixture.root.join("fw.THIRD_PARTY_NOTICES.txt")).unwrap(),
        b"new-notices"
    );
}

#[test]
fn tc159_restart_failure_restores_old_bundle_and_preserves_headless_mode_regression() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let mut prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    prepared
        .register_helper(77, "matching-start-token")
        .expect("register");
    acknowledge_registered_helper(
        prepared.marker_path(),
        77,
        "matching-start-token",
        prepared.helper_path(),
    )
    .expect("ack");
    let mut process = TestProcessControl::restart_fails_then_old_succeeds();
    let mut failures = NoFailure;

    let result = execute_registered_transaction(
        prepared.marker_path(),
        "matching-start-token",
        &mut process,
        &mut failures,
    );

    assert!(result.is_err());
    assert_old_bundle(&fixture.root, &current_exe);
    assert_eq!(
        read_marker(prepared.marker_path()).unwrap().phase,
        Phase::RolledBack
    );
    assert_eq!(process.restart_calls(), 2);
    assert_eq!(
        process.restart_modes(),
        &[UpdateRestartMode::Headless, UpdateRestartMode::Headless]
    );
    let diagnostic = take_failure_record_from_install_dir(&fixture.root)
        .expect("read restart diagnostic")
        .expect("restart diagnostic");
    assert!(diagnostic.contains("injected restart failure"));
}

#[test]
fn tc159_restart_failure_restores_old_bundle_and_preserves_gui_mode_regression() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let mut prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "10112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    prepared
        .register_helper(77, "matching-start-token")
        .expect("register");
    acknowledge_registered_helper(
        prepared.marker_path(),
        77,
        "matching-start-token",
        prepared.helper_path(),
    )
    .expect("ack");
    let mut process = TestProcessControl::restart_fails_then_old_succeeds();
    let mut failures = NoFailure;

    let result = execute_registered_transaction_with_restart_mode(
        prepared.marker_path(),
        "matching-start-token",
        &mut process,
        &mut failures,
        UpdateRestartMode::Gui,
    );

    assert!(result.is_err());
    assert_old_bundle(&fixture.root, &current_exe);
    assert_eq!(
        process.restart_modes(),
        &[UpdateRestartMode::Gui, UpdateRestartMode::Gui]
    );
}

#[test]
fn tc186_regression_new_and_old_restart_failures_are_both_reported() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let mut prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    prepared
        .register_helper(77, "matching-start-token")
        .expect("register");
    acknowledge_registered_helper(
        prepared.marker_path(),
        77,
        "matching-start-token",
        prepared.helper_path(),
    )
    .expect("ack");
    let mut process = TestProcessControl::new_and_old_restart_fail();
    let mut failures = NoFailure;

    let error = execute_registered_transaction(
        prepared.marker_path(),
        "matching-start-token",
        &mut process,
        &mut failures,
    )
    .expect_err("both restart failures must surface");
    let message = format!("{error:#}");

    assert_old_bundle(&fixture.root, &current_exe);
    assert_eq!(
        read_marker(prepared.marker_path()).unwrap().phase,
        Phase::RolledBack
    );
    assert_eq!(process.restart_calls(), 2);
    assert!(message.contains("injected new restart failure"));
    assert!(message.contains("injected old restart failure"));
}

#[test]
fn tc159_recovery_resumes_an_interrupted_postcommit_rollback() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let mut prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    prepared
        .register_helper(77, "registered-start-token")
        .expect("register helper");
    let mut marker = commit_prepared_transaction(&prepared);

    marker.phase = Phase::RollingBack;
    write_marker_atomic(prepared.marker_path(), &marker).expect("rolling back");
    let binary_index = marker.targets.len() - 1;
    restore_existing(
        &backup_path(
            prepared.install_dir(),
            &marker.transaction_id,
            TargetRole::Binary,
        ),
        &current_exe,
        prepared.install_dir(),
        TargetRole::Binary,
    )
    .expect("restore binary");
    marker.targets[binary_index].state = TargetState::RolledBack;
    write_marker_atomic(prepared.marker_path(), &marker).expect("partial rollback marker");

    let outcome = recover_transaction(prepared.marker_path(), &TestProcessProbe::none_alive())
        .expect("resume recovery");

    assert_eq!(outcome, RecoveryOutcome::RolledBack);
    assert_old_bundle(&fixture.root, &current_exe);
    assert!(!prepared.marker_path().exists());
    assert!(!prepared.lock_path().exists());
}

#[test]
fn tc159_parent_wait_timeout_mutates_no_installation_target() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let mut prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    prepared
        .register_helper(77, "matching-start-token")
        .expect("register");
    acknowledge_registered_helper(
        prepared.marker_path(),
        77,
        "matching-start-token",
        prepared.helper_path(),
    )
    .expect("ack");
    let mut process = TestProcessControl::parent_wait_timeout();
    let mut failures = NoFailure;

    let result = execute_registered_transaction(
        prepared.marker_path(),
        "matching-start-token",
        &mut process,
        &mut failures,
    );

    assert!(result.is_err());
    assert_old_bundle(&fixture.root, &current_exe);
    assert_eq!(process.restart_calls(), 0);
}

#[test]
fn tc159_recovery_defers_while_registered_helper_is_live() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let mut prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    prepared
        .register_helper(77, "matching-start-token")
        .expect("register");
    let probe = TestProcessProbe::matching_live(77);

    let outcome = recover_transaction(prepared.marker_path(), &probe).expect("recover");

    assert_eq!(outcome, RecoveryOutcome::Deferred);
    assert!(!prepared.ack_path().exists());
    assert_old_bundle(&fixture.root, &current_exe);
}

#[test]
fn tc159_headless_restart_handoff_outlives_normal_startup_deadline_regression() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let mut prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    prepared
        .register_helper(77, "matching-start-token")
        .expect("register");
    acknowledge_registered_helper(
        prepared.marker_path(),
        77,
        "matching-start-token",
        prepared.helper_path(),
    )
    .expect("ack");
    let mut marker = read_marker(prepared.marker_path()).expect("marker");
    marker.phase = Phase::ApplyingSidecars;
    write_marker_atomic(prepared.marker_path(), &marker).expect("applying sidecars");
    for index in 0..marker.targets.len() {
        if marker.targets[index].role == TargetRole::Binary {
            marker.phase = Phase::BinaryIntent;
            write_marker_atomic(prepared.marker_path(), &marker).expect("binary intent");
        }
        marker.targets[index].state = TargetState::Intent;
        write_marker_atomic(prepared.marker_path(), &marker).expect("intent");
        apply_one_target(prepared.install_dir(), &marker, index).expect("apply");
        marker.targets[index].state = TargetState::Applied;
        write_marker_atomic(prepared.marker_path(), &marker).expect("applied");
    }
    marker.phase = Phase::BinaryCommitted;
    write_marker_atomic(prepared.marker_path(), &marker).expect("committed");

    let tick = std::cell::Cell::new(0u64);
    let probe = TimedHelperProbe {
        helper_pid: 77,
        clock_tick: &tick,
        helper_exits_at_tick: 6,
    };
    let started = std::time::Instant::now();
    let normal = recover_transaction_until_deadline(
        prepared.marker_path(),
        &probe,
        STARTUP_RECOVERY_WAIT,
        || {
            let current = tick.get();
            tick.set(current + 1);
            started + Duration::from_secs(current)
        },
        |_| {},
    )
    .expect("bounded normal startup recovery");

    assert_eq!(normal, RecoveryOutcome::Deferred);
    assert!(prepared.marker_path().exists());
    assert!(prepared.lock_path().exists());

    tick.set(0);
    let handoff = recover_internal_restart_handoff_until_deadline(
        prepared.marker_path(),
        &probe,
        INTERNAL_RESTART_RECOVERY_WAIT,
        || {
            let current = tick.get();
            tick.set(current + 1);
            started + Duration::from_secs(current)
        },
        |_| {},
    )
    .expect("headless restart handoff recovery");

    assert_eq!(handoff, RecoveryOutcome::Committed);
    assert_eq!(
        fs::read(&current_exe).expect("updated binary"),
        b"new-binary"
    );
    assert!(!prepared.marker_path().exists());
    assert!(!prepared.lock_path().exists());
    assert!(!prepared.ack_path().exists());
    assert!(!prepared.helper_path().exists());
}

#[test]
fn tc159_headless_handoff_waits_through_transient_helper_identity_failure_regression() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let mut prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "10112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    prepared
        .register_helper(77, "matching-start-token")
        .expect("register");
    acknowledge_registered_helper(
        prepared.marker_path(),
        77,
        "matching-start-token",
        prepared.helper_path(),
    )
    .expect("ack");
    let marker = commit_prepared_transaction(&prepared);
    let marker_before = fs::read(prepared.marker_path()).expect("marker evidence");
    let binary_backup = backup_path(
        prepared.install_dir(),
        &marker.transaction_id,
        TargetRole::Binary,
    );

    let tick = std::cell::Cell::new(0u64);
    let identity_queries = std::cell::Cell::new(0usize);
    let probe = TransientHelperIdentityProbe {
        helper_pid: 77,
        clock_tick: &tick,
        helper_exits_at_tick: 4,
        identity_queries: &identity_queries,
    };

    let normal = recover_transaction(prepared.marker_path(), &probe).expect("normal recovery");
    assert_eq!(normal, RecoveryOutcome::Ambiguous);
    assert_eq!(identity_queries.get(), 1);
    assert_eq!(
        fs::read(prepared.marker_path()).expect("preserved marker"),
        marker_before
    );
    assert!(binary_backup.exists());

    tick.set(0);
    identity_queries.set(0);
    let started = std::time::Instant::now();
    let handoff = recover_internal_restart_handoff_until_deadline(
        prepared.marker_path(),
        &probe,
        INTERNAL_RESTART_RECOVERY_WAIT,
        || {
            let current = tick.get();
            tick.set(current + 1);
            started + Duration::from_secs(current)
        },
        |_| {
            assert_eq!(
                fs::read(prepared.marker_path()).expect("handoff marker unchanged"),
                marker_before
            );
            assert!(prepared.lock_path().exists());
            assert!(prepared.ack_path().exists());
            assert!(prepared.helper_path().exists());
            assert!(binary_backup.exists());
        },
    )
    .expect("headless handoff recovery");

    assert_eq!(handoff, RecoveryOutcome::Committed);
    assert_eq!(identity_queries.get(), 0);
    assert_eq!(
        fs::read(&current_exe).expect("updated binary"),
        b"new-binary"
    );
    assert!(!prepared.marker_path().exists());
    assert!(!prepared.lock_path().exists());
    assert!(!prepared.ack_path().exists());
    assert!(!prepared.helper_path().exists());
    assert!(!binary_backup.exists());
}

#[test]
fn tc159_recovery_defers_for_live_parent_before_any_artifact_mutation() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    let marker = read_marker(prepared.marker_path()).expect("marker");
    let temp = marker_temp_path(prepared.install_dir(), &marker.transaction_id);
    fs::write(&temp, serde_json::to_vec(&marker).expect("serialize")).expect("marker temp");
    let probe = TestProcessProbe {
        live_pid: Some(42),
        executable_matches: false,
    };

    let outcome = recover_transaction(prepared.marker_path(), &probe).expect("recover");

    assert_eq!(outcome, RecoveryOutcome::Deferred);
    assert!(temp.exists(), "live parent artifacts must remain untouched");
    assert_old_bundle(&fixture.root, &current_exe);
}

#[test]
fn tc159_live_helper_identity_mismatch_is_ambiguous_without_artifact_cleanup() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let mut prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    prepared
        .register_helper(77, "matching-start-token")
        .expect("register");
    let marker = read_marker(prepared.marker_path()).expect("marker");
    let temp = marker_temp_path(prepared.install_dir(), &marker.transaction_id);
    fs::write(&temp, serde_json::to_vec(&marker).expect("serialize")).expect("marker temp");
    let probe = TestProcessProbe {
        live_pid: Some(77),
        executable_matches: false,
    };

    let outcome = recover_transaction(prepared.marker_path(), &probe).expect("recover");

    assert_eq!(outcome, RecoveryOutcome::Ambiguous);
    assert!(
        temp.exists(),
        "mismatched live process evidence must remain"
    );
    assert!(prepared.marker_path().exists());
    assert!(prepared.lock_path().exists());
    assert_old_bundle(&fixture.root, &current_exe);
}

#[test]
fn tc159_binary_intent_with_complete_new_hashes_promotes_committed_bundle() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    let mut prepared = prepared;
    prepared
        .register_helper(77, "registered-start-token")
        .expect("register helper");
    let mut marker = read_marker(prepared.marker_path()).expect("marker");
    marker.phase = Phase::ApplyingSidecars;
    write_marker_atomic(prepared.marker_path(), &marker).expect("applying sidecars");
    for index in 0..marker.targets.len() {
        if marker.targets[index].role == TargetRole::Binary {
            marker.phase = Phase::BinaryIntent;
            write_marker_atomic(prepared.marker_path(), &marker).expect("binary intent");
        }
        marker.targets[index].state = TargetState::Intent;
        write_marker_atomic(prepared.marker_path(), &marker).expect("intent");
        apply_one_target(prepared.install_dir(), &marker, index).expect("apply");
        marker.targets[index].state = TargetState::Applied;
        write_marker_atomic(prepared.marker_path(), &marker).expect("applied");
    }
    let outcome = recover_transaction(prepared.marker_path(), &TestProcessProbe::none_alive())
        .expect("recover");

    assert_eq!(outcome, RecoveryOutcome::Committed);
    assert_eq!(fs::read(&current_exe).unwrap(), b"new-binary");
    assert!(!prepared.marker_path().exists());
    assert!(!prepared.lock_path().exists());
}

#[test]
fn tc159_ambiguous_hash_state_preserves_recovery_evidence() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    fs::write(fixture.root.join("README.txt"), b"unknown-content").expect("tamper");

    let outcome = recover_transaction(prepared.marker_path(), &TestProcessProbe::none_alive())
        .expect("recovery outcome");

    assert_eq!(outcome, RecoveryOutcome::Ambiguous);
    assert!(prepared.marker_path().exists());
    assert!(prepared.lock_path().exists());
    assert!(prepared.new_paths().iter().all(|path| path.exists()));
}

#[test]
fn tc159_startup_recovery_reports_fixed_evidence_paths_for_ambiguous_state() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        u32::MAX,
    )
    .expect("prepare");
    fs::write(fixture.root.join("README.txt"), b"unknown-content").expect("tamper");

    let err = recover_current_installation(&current_exe)
        .expect_err("ambiguous startup recovery must require operator attention");
    let message = err.to_string();

    assert!(message.contains("docs/UPDATER_RECOVERY.md"));
    assert!(message.contains(MARKER_FILE_NAME));
    assert!(message.contains(LOCK_FILE_NAME));
    assert!(prepared.marker_path().exists());
    assert!(prepared.lock_path().exists());
}

#[test]
fn tc159_orphan_preparation_with_unverifiable_artifacts_preserves_evidence() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let mut prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    let owned_paths = prepared.new_paths();
    let helper = prepared.helper_path().to_path_buf();
    fs::remove_file(prepared.marker_path()).expect("simulate pre-marker crash");
    prepared.disarm();

    let err = recover_orphan_preparation(
        &fixture.root.canonicalize().expect("install dir"),
        &TestProcessProbe::none_alive(),
    )
    .expect_err("unverifiable orphan artifacts require operator recovery");

    assert!(err.to_string().contains("preserved"));
    assert_old_bundle(&fixture.root, &current_exe);
    assert!(owned_paths.iter().all(|path| path.exists()));
    assert!(helper.exists());
    assert!(fixture.root.join(LOCK_FILE_NAME).exists());
}

#[test]
fn tc159_orphan_lock_without_other_artifacts_is_removed_after_owner_exit() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let mut prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    for path in prepared.new_paths() {
        fs::remove_file(path).expect("remove prepared fixture");
    }
    fs::remove_file(prepared.helper_path()).expect("remove helper fixture");
    fs::remove_file(prepared.marker_path()).expect("remove marker fixture");
    prepared.disarm();

    let outcome = recover_orphan_preparation(
        &fixture.root.canonicalize().expect("install dir"),
        &TestProcessProbe::none_alive(),
    )
    .expect("recover lone orphan lock");

    assert_eq!(outcome, RecoveryOutcome::RolledBack);
    assert_old_bundle(&fixture.root, &current_exe);
    assert!(!fixture.root.join(LOCK_FILE_NAME).exists());
}

#[test]
fn tc159_invalid_marker_transition_is_ambiguous_and_preserves_evidence() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    let mut marker = read_marker(prepared.marker_path()).expect("marker");
    marker.phase = Phase::BinaryCommitted;
    fs::write(
        prepared.marker_path(),
        serde_json::to_vec(&marker).expect("serialize invalid marker"),
    )
    .expect("tamper marker");

    let outcome = recover_transaction(prepared.marker_path(), &TestProcessProbe::none_alive())
        .expect("invalid marker is classified without mutation");

    assert_eq!(outcome, RecoveryOutcome::Ambiguous);
    assert!(prepared.marker_path().exists());
    assert!(prepared.lock_path().exists());
    assert!(prepared.new_paths().iter().all(|path| path.exists()));
    assert_old_bundle(&fixture.root, &current_exe);
}

#[test]
fn tc159_non_file_marker_is_ambiguous_and_preserves_lock() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    fs::remove_file(prepared.marker_path()).expect("remove marker fixture");
    fs::create_dir(prepared.marker_path()).expect("replace marker with directory");

    let outcome = recover_transaction(prepared.marker_path(), &TestProcessProbe::none_alive())
        .expect("non-file marker is classified without mutation");

    assert_eq!(outcome, RecoveryOutcome::Ambiguous);
    assert!(prepared.marker_path().is_dir());
    assert!(prepared.lock_path().exists());
    assert_old_bundle(&fixture.root, &current_exe);
}

#[test]
fn tc159_marker_update_revalidates_destination_type_before_mutation() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    let marker = read_marker(prepared.marker_path()).expect("marker");
    fs::remove_file(prepared.marker_path()).expect("remove marker fixture");
    fs::create_dir(prepared.marker_path()).expect("replace marker with directory");

    let err = write_marker_atomic(prepared.marker_path(), &marker)
        .expect_err("marker replacement must reject a non-file destination");

    assert!(err.to_string().contains("replacement target"));
    assert!(prepared.marker_path().is_dir());
    assert!(prepared.lock_path().exists());
    assert_old_bundle(&fixture.root, &current_exe);
}

#[test]
fn tc159_cleanup_hash_mismatch_is_ambiguous_and_preserves_evidence() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    fs::write(prepared.helper_path(), b"tampered-helper").expect("tamper helper");

    let outcome = recover_transaction(prepared.marker_path(), &TestProcessProbe::none_alive())
        .expect("cleanup mismatch is classified without deletion");

    assert_eq!(outcome, RecoveryOutcome::Ambiguous);
    assert!(prepared.marker_path().exists());
    assert!(prepared.lock_path().exists());
    assert!(prepared.helper_path().exists());
    assert_old_bundle(&fixture.root, &current_exe);
}

#[test]
fn tc159_rollback_rejects_tampered_backup_even_when_target_is_already_old() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    let backup = backup_path(
        prepared.install_dir(),
        "00112233445566778899aabbccddeeff",
        TargetRole::Readme,
    );
    fs::write(&backup, b"tampered-backup").expect("tamper backup");

    let outcome = recover_transaction(prepared.marker_path(), &TestProcessProbe::none_alive())
        .expect("tampered backup is classified without deletion");

    assert_eq!(outcome, RecoveryOutcome::Ambiguous);
    assert_eq!(fs::read(&backup).expect("backup"), b"tampered-backup");
    assert!(prepared.marker_path().exists());
    assert!(prepared.lock_path().exists());
    assert_old_bundle(&fixture.root, &current_exe);
}

#[test]
fn tc159_rollback_revalidates_backup_type_before_reverse_mutation() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    let backup = backup_path(
        prepared.install_dir(),
        "00112233445566778899aabbccddeeff",
        TargetRole::Readme,
    );
    fs::create_dir(&backup).expect("replace backup with directory");

    let outcome = recover_transaction(prepared.marker_path(), &TestProcessProbe::none_alive())
        .expect("non-file rollback backup is classified without deletion");

    assert_eq!(outcome, RecoveryOutcome::Ambiguous);
    assert!(backup.is_dir());
    assert!(prepared.marker_path().exists());
    assert!(prepared.lock_path().exists());
    assert_old_bundle(&fixture.root, &current_exe);
}

#[test]
fn tc159_rollback_rehashes_target_and_backup_immediately_before_mutation() {
    let fixture = Fixture::new();
    let current_exe = fixture.current_exe();
    let prepared = prepare_transaction_with_id(
        &current_exe,
        fixture.sources(),
        "00112233445566778899aabbccddeeff",
        42,
    )
    .expect("prepare");
    let marker = read_marker(prepared.marker_path()).expect("marker");
    let record = marker.targets[0].clone();
    let target = prepared.install_dir().join("README.txt");
    let backup = backup_path(
        prepared.install_dir(),
        &marker.transaction_id,
        TargetRole::Readme,
    );
    fs::write(&backup, b"old-readme").expect("backup fixture");

    let target_err = revalidate_rollback_hashes(
        prepared.install_dir(),
        &marker,
        &target,
        &backup,
        &record,
        Some(&record.new_hash),
        record.old_hash.as_deref(),
    )
    .expect_err("changed target hash must stop reverse mutation");
    assert!(
        target_err.to_string().contains("target hash changed"),
        "unexpected error: {target_err:#}"
    );

    fs::write(&backup, b"changed-after-branch-check").expect("change backup");
    let backup_err = revalidate_rollback_hashes(
        prepared.install_dir(),
        &marker,
        &target,
        &backup,
        &record,
        record.old_hash.as_deref(),
        record.old_hash.as_deref(),
    )
    .expect_err("changed backup hash must stop reverse mutation");
    assert!(
        backup_err.to_string().contains("backup hash changed"),
        "unexpected error: {backup_err:#}"
    );
    assert_eq!(fs::read(&target).expect("target"), b"old-readme");
    assert_eq!(
        fs::read(&backup).expect("backup"),
        b"changed-after-branch-check"
    );
}

#[cfg(not(target_os = "macos"))]
#[test]
fn tc159_process_executable_identity_matches_the_current_test_process() {
    let current = std::env::current_exe().expect("current test executable");
    assert!(process_executable_matches(std::process::id(), &current));
}

#[cfg(target_os = "windows")]
#[test]
fn tc160_windows_file_replace_preserves_the_old_dummy_file_as_backup() {
    let root = staging::test_unique_update_temp_dir().expect("root");
    let source = root.join("source.new");
    let target = root.join("target.bin");
    let backup = root.join("target.backup");
    fs::write(&source, b"new").expect("source");
    fs::write(&target, b"old").expect("target");

    replace_existing(&source, &target, &backup).expect("File.Replace");

    assert_eq!(fs::read(&target).expect("target"), b"new");
    assert_eq!(fs::read(&backup).expect("backup"), b"old");
    assert!(!source.exists());
    fs::remove_dir_all(root).expect("cleanup");
}

#[cfg(target_os = "windows")]
#[test]
fn tc171_regression_windows_file_replace_does_not_require_powershell_on_path() {
    let _env_lock = crate::env_var_test_lock()
        .lock()
        .expect("env var test lock");
    let root = staging::test_unique_update_temp_dir().expect("root");
    let isolated_path = root.join("isolated-path");
    let source = root.join("source.new");
    let target = root.join("target.bin");
    let backup = root.join("target.backup");
    fs::create_dir(&isolated_path).expect("isolated PATH");
    fs::write(&source, b"new").expect("source");
    fs::write(&target, b"old").expect("target");

    let path_guard = PathEnvGuard::isolate_to(&isolated_path);
    let result = windows_file_replace(&source, &target, Some(&backup));
    drop(path_guard);

    result.expect("in-process File.Replace must not depend on powershell.exe");
    assert_eq!(fs::read(&target).expect("target"), b"new");
    assert_eq!(fs::read(&backup).expect("backup"), b"old");
    assert!(!source.exists());
    fs::remove_dir_all(root).expect("cleanup");
}

#[cfg(target_os = "windows")]
#[test]
fn tc171_regression_windows_file_replace_supports_no_backup_boundary() {
    let root = staging::test_unique_update_temp_dir().expect("root");
    let source = root.join("source.new");
    let target = root.join("target.bin");
    fs::write(&source, b"new").expect("source");
    fs::write(&target, b"old").expect("target");

    windows_file_replace(&source, &target, None).expect("File.Replace without backup");

    assert_eq!(fs::read(&target).expect("target"), b"new");
    assert!(!source.exists());
    fs::remove_dir_all(root).expect("cleanup");
}

#[cfg(target_os = "windows")]
#[test]
fn tc171_regression_windows_file_replace_failure_preserves_source() {
    let root = staging::test_unique_update_temp_dir().expect("root");
    let source = root.join("source.new");
    let missing_target = root.join("missing-target.bin");
    let backup = root.join("target.backup");
    fs::write(&source, b"new").expect("source");

    let error = windows_file_replace(&source, &missing_target, Some(&backup))
        .expect_err("File.Replace must fail when the target is missing");

    assert!(!error.to_string().is_empty());
    assert_eq!(fs::read(&source).expect("source remains"), b"new");
    assert!(!missing_target.exists());
    assert!(!backup.exists());
    fs::remove_dir_all(root).expect("cleanup");
}

#[cfg(target_os = "windows")]
#[test]
fn tc171_regression_windows_file_replace_preserves_verbatim_path_prefix() {
    let path = Path::new(r"\\?\C:\very-long\update-target.bin");
    let encoded = windows_replace_wide_path(path).expect("encode verbatim path");
    let expected = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();

    assert_eq!(encoded, expected);
}

#[cfg(target_os = "windows")]
#[test]
fn tc171_regression_windows_file_replace_rejects_interior_nul() {
    let path = PathBuf::from(std::ffi::OsString::from_wide(&[
        b'C' as u16,
        b':' as u16,
        b'\\' as u16,
        0,
        b'x' as u16,
    ]));

    let error = windows_replace_wide_path(&path).expect_err("interior NUL must be rejected");

    assert!(error.to_string().contains("NUL"));
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn tc160_linux_synced_rename_preserves_the_old_dummy_file_as_backup() {
    let root = staging::test_unique_update_temp_dir().expect("root");
    let source = root.join("source.new");
    let target = root.join("target.bin");
    let backup = root.join("target.backup");
    fs::write(&source, b"new").expect("source");
    fs::write(&target, b"old").expect("target");

    replace_existing(&source, &target, &backup).expect("synced rename");

    assert_eq!(fs::read(&target).expect("target"), b"new");
    assert_eq!(fs::read(&backup).expect("backup"), b"old");
    assert!(!source.exists());
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn regression_manual_self_update_process_environment_contract() {
    let helper = include_str!("../../../../scripts/manual-self-update-test.ps1");

    assert!(helper.contains("$psi.CreateNoWindow = $false"));
    assert!(helper.contains("$psi.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Normal"));
    assert!(helper.contains("$psi.EnvironmentVariables['LOCALAPPDATA'] = $LocalAppDataDir"));
    assert!(helper.contains("$psi.EnvironmentVariables['APPDATA'] = $RoamingAppDataDir"));
    assert!(helper.contains("$psi.EnvironmentVariables['USERPROFILE'] = $UserProfileDir"));
    assert!(!helper.contains("Remove-Item Env:FLISTWALKER_UPDATE_SIGNING_KEY_HEX"));
    assert!(
        helper.contains("$psi.EnvironmentVariables.Remove('FLISTWALKER_UPDATE_SIGNING_KEY_HEX')")
    );
    assert!(
        helper.find("$psi.EnvironmentVariables.Remove('FLISTWALKER_UPDATE_SIGNING_KEY_HEX')")
            < helper.find("[System.Diagnostics.Process]::Start($psi)")
    );
}

#[cfg(unix)]
#[test]
fn tc159_dangling_recovery_evidence_cannot_be_treated_as_absent() {
    for name in [MARKER_FILE_NAME, LOCK_FILE_NAME] {
        let fixture = Fixture::new();
        let evidence = fixture.root.join(name);
        std::os::unix::fs::symlink("missing", &evidence).unwrap();
        assert!(recover_current_installation(&fixture.current_exe()).is_err());
        assert_eq!(fs::read_link(evidence).unwrap(), Path::new("missing"));
    }
}

#[test]
fn tc159_startup_recovery_guides_on_orphans_and_changed_file_types() {
    for orphan in [false, true] {
        let fixture = Fixture::new();
        let current_exe = fixture.current_exe();
        let mut prepared = prepare_transaction_with_id(
            &current_exe,
            fixture.sources(),
            "00112233445566778899aabbccddeeff",
            u32::MAX,
        )
        .unwrap();
        if orphan {
            fs::remove_file(prepared.marker_path()).unwrap();
        } else {
            let readme = fixture.root.join("README.txt");
            fs::remove_file(&readme).unwrap();
            fs::create_dir(&readme).unwrap();
        }
        prepared.disarm();
        let err = recover_current_installation(&current_exe).expect_err("cannot recover");
        let msg = err.to_string();
        assert!(msg.contains("docs/UPDATER_RECOVERY.md"), "{msg}");
        assert!(
            msg.contains(if orphan { "preserved" } else { "README.txt" }),
            "{msg}"
        );
        assert!(prepared.lock_path().exists());
        assert_eq!(prepared.marker_path().exists(), !orphan);
    }
}

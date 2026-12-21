//! Exercise the real binary's private indexing entrypoint before normal startup.
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn fixture(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "fw-process-{name}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}
fn request(limit: usize) -> Value {
    json!({"request_id":41,"tab_id":7,"use_filelist":false,"include_files":true,"include_dirs":true,"max_depth":null,"follow_links":false,"complete_walker_snapshot":false,"settings":{"walker_max_entries":limit,"walker_metrics":false,"walker_adaptive_initial_limit":null,"walker_adaptive_max_limit":null}})
}
fn run(root: &Path, request: Value) -> Vec<Value> {
    run_binary(env!("CARGO_BIN_EXE_flistwalker"), root, request)
}
fn run_binary(binary: &str, root: &Path, request: Value) -> Vec<Value> {
    let mut child = Command::new(binary)
        .arg("--internal-index-worker-v1")
        .arg(root)
        .arg(request.to_string())
        .env("RUST_LOG", "trace")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "child status {status}");
            break;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("private indexing child hung");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    let mut frames: Vec<Value> = Vec::new();
    while !bytes.is_empty() {
        assert!(bytes.len() >= 4);
        let size = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        assert!(size <= 8 * 1024 * 1024 && bytes.len() >= 4 + size);
        frames.push(serde_json::from_slice(&bytes[4..4 + size]).unwrap());
        bytes.drain(..4 + size);
    }
    for (i, frame) in frames.iter().enumerate() {
        assert_eq!(frame["version"], 1);
        assert_eq!(frame["request_id"], 41);
        assert_eq!(frame["tab_id"], 7);
        assert_eq!(frame["sequence"], i);
    }
    frames
}
#[test]
fn hidden_index_worker_runs_before_normal_config_startup() {
    let root = fixture("startup");
    std::fs::write(root.join("alpha.txt"), "alpha").unwrap();
    let frames = run(&root, request(50));
    assert!(frames.iter().any(|f| f["event"]["type"] == "started"));
    assert_eq!(frames.last().unwrap()["event"]["type"], "finished");
    assert!(!root.join(".flistwalker_config.json").exists());
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn hidden_index_worker_uses_effective_settings_snapshot() {
    let root = fixture("settings");
    for i in 0..10 {
        std::fs::write(root.join(format!("file-{i}")), "").unwrap();
    }
    let frames = run(&root, request(2));
    assert!(frames
        .iter()
        .any(|f| f["event"]["type"] == "truncated" && f["event"]["limit"] == 2));
    std::fs::remove_dir_all(root).unwrap();
}
// macOS APFS rejects ill-formed UTF-8 file names. The native codec roundtrip
// remains tested on macOS without asking the filesystem to create one.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn hidden_index_worker_preserves_native_non_unicode_paths() {
    use std::os::unix::ffi::OsStringExt;
    let base = fixture("native");
    let root = base.join(std::ffi::OsString::from_vec(b"root-\xff".to_vec()));
    std::fs::create_dir(&root).unwrap();
    let name = std::ffi::OsString::from_vec(b"file-\xfe".to_vec());
    let path = root.join(name);
    std::fs::write(&path, "").unwrap();
    let frames = run(&root, request(50));
    use std::os::unix::ffi::OsStrExt;
    let expected = json!(path.as_os_str().as_bytes());
    assert!(frames.iter().any(|f| f["event"]["entries"]
        .as_array()
        .is_some_and(|es| es.iter().any(|e| e["path"] == expected))));
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn fw_hidden_index_worker_dispatches_before_public_cli() {
    let root = fixture("fw");
    std::fs::write(root.join("alpha.txt"), "").unwrap();
    let frames = run_binary(env!("CARGO_BIN_EXE_fw"), &root, request(10));
    assert_eq!(frames.last().unwrap()["event"]["type"], "finished");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn hidden_index_worker_reports_missing_root_as_failure() {
    let base = fixture("missing-root");
    let mut req = request(50);
    req["use_filelist"] = json!(true);
    let frames = run(&base.join("missing"), req);
    assert_eq!(frames.last().unwrap()["event"]["type"], "failed");
    assert!(!frames.iter().any(|f| f["event"]["type"] == "finished"));
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn hidden_index_worker_reports_non_directory_root_as_failure() {
    let base = fixture("non-directory-root");
    let root = base.join("ordinary-file");
    std::fs::write(&root, "data").unwrap();
    let frames = run(&root, request(50));
    assert_eq!(frames.last().unwrap()["event"]["type"], "failed");
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn complete_walker_returns_the_scanned_root_identity_even_when_empty() {
    let root = fixture("complete-walker");
    let mut req = request(50);
    req["complete_walker_snapshot"] = true.into();
    let frames = run(&root, req);
    assert_eq!(frames.last().unwrap()["event"]["type"], "finished");
    let snapshot = frames
        .iter()
        .rev()
        .find(|f| f["event"]["type"] == "snapshot")
        .unwrap();
    let identity = &snapshot["event"]["walked_root"];
    assert!(identity[0]
        .as_array()
        .is_some_and(|units| !units.is_empty()));
    assert!(identity[1].is_object());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn ordinary_walker_only_offers_complete_untruncated_results_for_reuse() {
    let root = fixture("reuse-walker");
    std::fs::create_dir(root.join("dir")).unwrap();
    std::fs::write(root.join("file.txt"), "").unwrap();
    let reusable = |req| {
        let frames = run(&root, req);
        assert_eq!(frames.last().unwrap()["event"]["type"], "finished");
        frames
            .iter()
            .any(|frame| !frame["event"]["walked_root"].is_null())
    };
    assert!(reusable(request(2)));
    assert!(!reusable(request(1)));
    for flag in ["include_files", "include_dirs"] {
        let mut partial = request(50);
        partial[flag] = false.into();
        assert!(!reusable(partial));
    }
    let mut limited = request(50);
    limited["max_depth"] = 1.into();
    assert!(!reusable(limited));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn required_filelist_worker_never_emits_walker_rows() {
    let root = fixture("strict");
    std::fs::write(root.join("prototype"), []).unwrap();
    let mut req = request(50);
    req["use_filelist"] = true.into();
    req["require_filelist"] = true.into();
    let frames = run(&root, req.clone());
    assert_eq!(frames.last().unwrap()["event"]["type"], "failed");
    assert!(!frames.iter().any(|f| f["event"]["type"] == "started"));
    std::fs::write(root.join("FileList.txt"), "official\n").unwrap();
    let frames = run(&root, req);
    assert_eq!(frames.last().unwrap()["event"]["type"], "finished");
    assert_eq!(
        frames.last().unwrap()["event"]["source"]["type"],
        "file_list"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_235_binary_request_streams_native_path_with_control_sequence() {
    assert_binary_path(false);
}

#[test]
fn tc_235_binary_request_can_negotiate_lossless_utf8_paths() {
    assert_binary_path(true);
}

fn assert_binary_path(utf8: bool) {
    // The two protocols can run concurrently on the same clock tick.
    let root = fixture(if utf8 { "binary-utf8" } else { "binary-native" })
        .canonicalize()
        .unwrap();
    let path = root.join("資料.bin");
    std::fs::write(&path, []).unwrap();
    let mut req = request(10);
    req["binary_entries"] = true.into();
    if utf8 {
        req["utf8_entries"] = true.into();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_flistwalker"))
        .arg("--internal-index-worker-v1")
        .arg(&root)
        .arg(req.to_string())
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let mut bytes = output.stdout.as_slice();
    let mut sequence = 0u64;
    let mut batches = 0;
    let mut finished = false;
    while !bytes.is_empty() {
        assert!(!finished);
        let len = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let frame = &bytes[4..4 + len];
        bytes = &bytes[4 + len..];
        let magic = if utf8 { b"FWB2" } else { b"FWB1" };
        if frame.starts_with(magic) {
            #[cfg(unix)]
            let native = {
                use std::os::unix::ffi::OsStrExt;
                path.as_os_str().as_bytes().to_vec()
            };
            #[cfg(windows)]
            let native = {
                use std::os::windows::ffi::OsStrExt;
                path.as_os_str()
                    .encode_wide()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>()
            };
            // Independent golden frame for one Walker file.
            let native = if utf8 {
                path.to_str().unwrap().as_bytes().to_vec()
            } else {
                native
            };
            let mut expected = magic.to_vec();
            expected.push(0);
            expected.extend(41u64.to_le_bytes());
            expected.extend(7u64.to_le_bytes());
            expected.extend(sequence.to_le_bytes());
            expected.extend(1u16.to_le_bytes());
            expected.extend((native.len() as u32).to_le_bytes());
            expected.extend([0, 1]);
            expected.extend(native);
            assert_eq!(frame, expected);
            batches += 1;
        } else {
            let control: Value = serde_json::from_slice(frame).unwrap();
            assert_eq!(control["sequence"], sequence);
            finished = control["event"]["type"] == "finished";
        }
        sequence += 1;
    }
    assert_eq!(batches, 1);
    assert!(finished);
    std::fs::remove_dir_all(root).unwrap();
}

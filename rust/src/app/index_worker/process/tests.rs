use super::*;
use crate::app::index_mailbox::IndexResponseMailbox;
use crate::indexer::MaxDepth;
use std::collections::HashMap;

fn request(id: u64) -> IndexRequest {
    IndexRequest {
        request_id: id,
        tab_id: id,
        root: std::env::temp_dir(),
        use_filelist: false,
        include_files: true,
        include_dirs: true,
        max_depth: MaxDepth::unlimited(),
        follow_links: false,
        complete_walker_snapshot: false,
    }
}
fn sink(req: &IndexRequest, shutdown: Arc<AtomicBool>) -> MailboxResponseSink {
    MailboxResponseSink {
        preparation: Default::default(),
        filelist: Default::default(),
        request_id: req.request_id,
        root: req.root.clone(),
        tab_id: req.tab_id,
        mailbox: Arc::new(IndexResponseMailbox::with_data_capacity(1)),
        shutdown,
        latest_request_ids: Arc::new(Mutex::new(HashMap::from([(req.tab_id, req.request_id)]))),
    }
}
#[test]
fn tc_235_cached_child_and_shared_worker_check_tab_and_request() {
    use super::super::RequestGeneration;
    let fixed = ChildGeneration {
        tab_id: 1,
        request_id: 2,
    };
    let live = Mutex::new(HashMap::from([(1, 2)]));
    let mut req = request(1);
    for (tab, id, expected) in [(1, 1, false), (2, 2, false), (1, 2, true)] {
        req.tab_id = tab;
        req.request_id = id;
        assert_eq!(fixed.matches(&req), expected);
        assert_eq!(live.matches(&req), expected);
    }
    live.lock().unwrap().insert(1, 3);
    assert!(!live.matches(&req));
    assert!(fixed.matches(&req));
}

#[test]
fn tc_235_required_filelist_rejects_a_walker_start_before_any_data() {
    let mut req = request(1);
    req.use_filelist = true;
    let mut sink = sink(&req, Arc::new(AtomicBool::new(false)));
    Arc::get_mut(&mut sink.mailbox).unwrap().require_filelist = true;
    let captured = Request::capture(&req, &sink.mailbox);
    assert!(captured.binary_entries);
    assert_eq!(captured.utf8_entries, cfg!(windows));
    assert!(captured.prefix_entries);
    let mut legacy = serde_json::to_value(&captured).unwrap();
    legacy.as_object_mut().unwrap().remove("prefix_entries");
    assert!(
        !serde_json::from_value::<Request>(legacy)
            .unwrap()
            .prefix_entries
    );
    let snapshot = serde_json::to_string(&captured).unwrap();
    assert!(
        serde_json::from_str::<Request>(&snapshot)
            .unwrap()
            .require_filelist
    );
    let start = Frame {
        shared_root: None,
        version: 1,
        request_id: req.request_id,
        tab_id: req.tab_id,
        sequence: 0,
        event: Event::Started {
            source: Source::Walker,
        },
    };
    assert!(Protocol::new().accept(start, &req, &sink).is_err());
}

#[test]
fn tc_235_decoder_handles_a_large_read_straddling_a_maximum_frame() {
    let mut writer = ChildWriter::new(Vec::new(), 11, 7);
    let mut first = writer
        .serialize_event(Event::Phase {
            phase: "index".into(),
        })
        .unwrap();
    // Whitespace pads the JSON payload to its exact limit. Leave one
    // byte outstanding when the next pipe read arrives.
    first.resize(wire::MAX_FRAME, b' ');
    writer.write_frame(&first).unwrap();
    let split = writer.output.len() - 1;
    for _ in 0..3 {
        writer
            .write_binary_entries(vec![data_entry("a".repeat(30000))], false, true)
            .unwrap();
    }
    let (head, tail) = writer.output.split_at(split);
    assert!(tail.len() > 65536 && tail.len() < 128 * 1024);
    let mut decoder = Decoder::default();
    for chunk in head.chunks(16 * 1024) {
        decoder
            .consume(chunk, || true, |_| panic!("partial frame"))
            .unwrap();
    }
    let mut seq = Vec::new();
    decoder
        .consume(
            tail,
            || true,
            |f| {
                seq.push(f.sequence);
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(seq, [0, 1, 2, 3]);
    assert!(decoder.is_empty());
    // Stop at the first rejection, even when more frames are ready.
    let mut count = 0;
    let mut decoder = Decoder::default();
    assert!(decoder
        .consume(
            &tail[1..],
            || true,
            |_| {
                count += 1;
                Err("superseded".into())
            }
        )
        .is_err());
    assert_eq!(count, 1);
    let mut slices = 0;
    let mut d = Decoder::default();
    assert!(d
        .consume(
            &tail[1..],
            || {
                slices += 1;
                slices == 1
            },
            |_| panic!("read past cancellation")
        )
        .is_err());
    assert_eq!(slices, 2);
    assert!(Decoder::default()
        .push(&vec![0; wire::MAX_FRAME + 4 + 16 * 1024 + 1])
        .is_err());
}

#[test]
fn tc_235_decoder_bounds_fragmentation_and_native_roundtrip() {
    let mut d = Decoder::default();
    d.push(&[0xff, 0xff, 0xff, 0x7f]).unwrap();
    assert!(d.next().is_err());
    let frame = Frame {
        shared_root: None,
        version: 1,
        request_id: 1,
        tab_id: 1,
        sequence: 0,
        event: Event::Phase {
            phase: "Resolving root".into(),
        },
    };
    let bytes = serde_json::to_vec(&frame).unwrap();
    let mut wire = (bytes.len() as u32).to_le_bytes().to_vec();
    wire.extend(bytes);
    let mut d = Decoder::default();
    for byte in wire {
        d.push(&[byte]).unwrap();
    }
    assert_eq!(d.next().unwrap().unwrap().sequence, 0);
    assert!(d.is_empty());
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(b"native-\xff".to_vec()))
    };
    #[cfg(windows)]
    let path = {
        use std::os::windows::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_wide(&[65, 0xd800]))
    };
    let encoded = wire::NativePath::encode(&path).unwrap();
    assert_eq!(encoded.decode().unwrap(), path);
}
#[test]
fn tc_235_protocol_rejects_wrong_identity_order_and_invalid_kind() {
    let shutdown = Arc::new(AtomicBool::new(false));
    let req = request(1);
    let sink = sink(&req, shutdown);
    let frame = |id, sequence, event| Frame {
        shared_root: None,
        version: 1,
        request_id: id,
        tab_id: 1,
        sequence,
        event,
    };
    let mut p = Protocol::new();
    assert!(p
        .accept(
            frame(
                2,
                0,
                Event::Phase {
                    phase: "wrong".into()
                }
            ),
            &req,
            &sink
        )
        .is_err());
    let mut p = Protocol::new();
    assert!(p
        .accept(frame(1, 0, Event::Batch { entries: vec![] }), &req, &sink)
        .is_err());
    let mut p = Protocol::new();
    let _ = sink.mailbox.try_recv();
    p.accept(
        frame(
            1,
            0,
            Event::Started {
                source: Source::Walker,
            },
        ),
        &req,
        &sink,
    )
    .unwrap();
    assert!(p
        .accept(
            frame(
                1,
                1,
                Event::Started {
                    source: Source::Walker
                }
            ),
            &req,
            &sink
        )
        .is_err());
    let mut p = Protocol::new();
    let _ = sink.mailbox.try_recv();
    p.accept(
        frame(
            1,
            0,
            Event::Started {
                source: Source::Walker,
            },
        ),
        &req,
        &sink,
    )
    .unwrap();
    assert!(p
        .accept(
            frame(
                1,
                1,
                Event::Finished {
                    source: Source::Walker
                }
            ),
            &req,
            &sink
        )
        .is_err());
    let entry: wire::Entry =
        serde_json::from_value(serde_json::json!({"path":[65],"kind":99,"kind_known":true}))
            .unwrap();
    assert!(p
        .accept(
            frame(
                1,
                2,
                Event::Batch {
                    entries: vec![entry]
                }
            ),
            &req,
            &sink
        )
        .is_err());
}

#[cfg(unix)]
#[test]
fn tc_235_real_supervisor_recovers_stalls_crashes_partial_frames_and_backpressure() {
    // One matrix owns these global budgets to keep concurrent assertions exact.
    let shutdown = Arc::new(AtomicBool::new(false));
    struct ShutdownOnExit(Arc<AtomicBool>);
    impl Drop for ShutdownOnExit {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
            let deadline = Instant::now() + Duration::from_secs(1);
            while PHYSICAL.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
                thread::sleep(POLL);
            }
        }
    }
    let _shutdown_on_exit = ShutdownOnExit(Arc::clone(&shutdown));
    let (pool, reaper) = ProcessPool::new(shutdown.clone());
    let wait_until = |f: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !f() {
            assert!(Instant::now() < deadline, "bounded supervisor wait expired");
            thread::sleep(POLL);
        }
    };
    let mut running = Vec::new();
    let mut cancels = Vec::new();
    let mut started = Vec::new();
    for id in [101, 102] {
        let req = request(id);
        let sink = sink(&req, shutdown.clone());
        cancels.push(sink.latest_request_ids.clone());
        started.push(Arc::clone(&sink.mailbox));
        let frame = Frame {
            shared_root: None,
            version: 1,
            request_id: id,
            tab_id: id,
            sequence: 0,
            event: Event::Phase {
                phase: "Fixture waiting".into(),
            },
        };
        let bytes = serde_json::to_vec(&frame).unwrap();
        let mut wire = (bytes.len() as u32).to_le_bytes().to_vec();
        wire.extend(bytes);
        let script = format!("import os,time;os.write(1,bytes({wire:?}));time.sleep(60)");
        let pool = pool.clone();
        running.push(thread::spawn(move || {
            pool.run_command(&req, &sink, Command::new("python3").arg("-c").arg(script))
        }));
    }
    wait_until(&|| {
        started.iter().all(|mailbox| {
            mailbox
                .worker_phase()
                .is_some_and(|(phase, _)| phase == "Fixture waiting")
        })
    });
    assert_eq!(ACTIVE.load(Ordering::Acquire), 2);
    assert_eq!(PHYSICAL.load(Ordering::Acquire), 2);
    // Lack of output alone must not cancel a slow but healthy operation.
    thread::sleep(Duration::from_millis(80));
    assert_eq!(ACTIVE.load(Ordering::Acquire), 2);
    for cancel in cancels {
        cancel.lock().unwrap().clear();
    }
    for handle in running {
        assert_eq!(handle.join().unwrap().unwrap_err(), "superseded");
    }
    wait_until(&|| PHYSICAL.load(Ordering::Acquire) == 0);
    // Healthy response follows two stuck children through the same supervisor.
    let req = request(103);
    let s = sink(&req, shutdown.clone());
    let events = [
        Event::Started {
            source: Source::Walker,
        },
        Event::Snapshot {
            filelist_from_cache: false,
            warnings: Vec::new(),
            walked_root: None,
            reusable_walker: false,
            source: Source::Walker,
            baseline: FileObservation::Unavailable,
            current: FileObservation::Unavailable,
        },
        Event::Finished {
            source: Source::Walker,
        },
    ];
    let mut bytes = Vec::new();
    for (sequence, event) in events.into_iter().enumerate() {
        let b = serde_json::to_vec(&Frame {
            shared_root: None,
            version: 1,
            request_id: 103,
            tab_id: 103,
            sequence: sequence as u64,
            event,
        })
        .unwrap();
        bytes.extend_from_slice(&(b.len() as u32).to_le_bytes());
        bytes.extend(b);
    }
    let script = format!("import os;os.write(1,bytes({bytes:?}))");
    let outcome = pool
        .run_command(&req, &s, Command::new("python3").arg("-c").arg(script))
        .unwrap();
    assert_eq!(outcome, ProcessOutcome::Completed);
    assert_eq!(outcome.label(), "completed");
    assert!(s.mailbox.has_terminal_response());
    let failed_frame = Frame {
        shared_root: None,
        version: 1,
        request_id: 103,
        tab_id: 103,
        sequence: 0,
        event: Event::Failed {
            error: "unavailable root".into(),
        },
    };
    let failed_bytes = serde_json::to_vec(&failed_frame).unwrap();
    let mut failed_wire = (failed_bytes.len() as u32).to_le_bytes().to_vec();
    failed_wire.extend(failed_bytes);
    let failed_script = format!("import os;os.write(1,bytes({failed_wire:?}))");
    let failed_sink = sink(&req, shutdown.clone());
    let outcome = pool
        .run_command(
            &req,
            &failed_sink,
            Command::new("python3").arg("-c").arg(failed_script),
        )
        .unwrap();
    assert_eq!(outcome, ProcessOutcome::Failed);
    assert_eq!(outcome.label(), "failed");
    assert!(failed_sink.mailbox.has_terminal_response());
    // A terminal frame commits only after successful exit. A completed/closed
    // child has a finite exit deadline, unlike a quiet active traversal.
    for (tail, expected) in [
        ("import sys;sys.exit(7)", "exited unexpectedly"),
        ("import time;time.sleep(60)", "did not close output"),
    ] {
        let s = sink(&req, shutdown.clone());
        let script = format!("import os;os.write(1,bytes({bytes:?}));{tail}");
        let start = Instant::now();
        assert!(pool
            .run_command(&req, &s, Command::new("python3").arg("-c").arg(script))
            .unwrap_err()
            .contains(expected));
        assert!(!s.mailbox.has_terminal_response());
        assert!(start.elapsed() < Duration::from_secs(3));
    }
    let s = sink(&req, shutdown.clone());
    assert!(pool
        .run_command(
            &req,
            &s,
            Command::new("python3")
                .arg("-c")
                .arg("import os,time;os.close(1);time.sleep(60)")
        )
        .unwrap_err()
        .contains("did not close output"));
    for (script, expected) in [
        (
            "import os;os.write(1,b'\\x08\\x00\\x00\\x00{')",
            "partial IPC",
        ),
        ("import sys;sys.exit(7)", "exited unexpectedly"),
        (
            "import os;os.write(1,b'\\xff\\xff\\xff\\x7f')",
            "frame length",
        ),
    ] {
        let req = request(104);
        let s = sink(&req, shutdown.clone());
        assert!(pool
            .run_command(&req, &s, Command::new("python3").arg("-c").arg(script))
            .unwrap_err()
            .contains(expected));
    }
    // Stale generation aborts even while mailbox backpressure blocks publication.
    let req = request(105);
    let s = sink(&req, shutdown.clone());
    let cancel = s.latest_request_ids.clone();
    let mailbox = Arc::clone(&s.mailbox);
    let events = [
        Event::Started {
            source: Source::Walker,
        },
        Event::Batch { entries: vec![] },
        Event::Batch { entries: vec![] },
    ];
    let mut bytes = Vec::new();
    for (sequence, event) in events.into_iter().enumerate() {
        let b = serde_json::to_vec(&Frame {
            shared_root: None,
            version: 1,
            request_id: 105,
            tab_id: 105,
            sequence: sequence as u64,
            event,
        })
        .unwrap();
        bytes.extend_from_slice(&(b.len() as u32).to_le_bytes());
        bytes.extend(b);
    }
    let script = format!("import os,time;os.write(1,bytes({bytes:?}));time.sleep(60)");
    let p = pool.clone();
    let h = thread::spawn(move || {
        p.run_command(&req, &s, Command::new("python3").arg("-c").arg(script))
    });
    wait_until(&|| mailbox.full_observed());
    cancel.lock().unwrap().clear();
    assert_eq!(h.join().unwrap().unwrap_err(), "superseded");
    wait_until(&|| PHYSICAL.load(Ordering::Acquire) == 0);
    // Inject four unreaped leases: admission must fail explicitly, without spawn.
    let held = (0..4)
        .map(|_| Lease::acquire(&PHYSICAL, 4).unwrap())
        .collect::<Vec<_>>();
    let req = request(106);
    let s = sink(&req, shutdown.clone());
    assert!(pool
        .run_command(&req, &s, Command::new("sleep").arg("60"))
        .unwrap_err()
        .contains("capacity exhausted"));
    assert_eq!(PHYSICAL.load(Ordering::Acquire), 4);
    drop(held);
    // Repeated Refresh cancellation retains no orphan/lease after reap.
    for id in 110..120 {
        let req = request(id);
        let s = sink(&req, shutdown.clone());
        let cancel = s.latest_request_ids.clone();
        let p = pool.clone();
        let h = thread::spawn(move || p.run_command(&req, &s, Command::new("sleep").arg("60")));
        wait_until(&|| PHYSICAL.load(Ordering::Acquire) == 1);
        cancel.lock().unwrap().clear();
        assert_eq!(h.join().unwrap().unwrap_err(), "superseded");
        wait_until(&|| PHYSICAL.load(Ordering::Acquire) == 0);
    }
    // Orderly shutdown reaps a real child, verified by its OS process id.
    let pid_path = std::env::temp_dir().join(format!("fw-index-child-pid-{}", std::process::id()));
    let script = format!(
        "import os,time;open({:?},'w').write(str(os.getpid())+chr(10));time.sleep(60)",
        pid_path.to_str().unwrap()
    );
    let req = request(130);
    let s = sink(&req, shutdown.clone());
    let p = pool.clone();
    let h = thread::spawn(move || {
        p.run_command(&req, &s, Command::new("python3").arg("-c").arg(script))
    });
    wait_until(&|| {
        std::fs::read_to_string(&pid_path)
            .ok()
            .is_some_and(|text| text.ends_with('\n') && text.trim().parse::<i32>().is_ok())
    });
    let pid = std::fs::read_to_string(&pid_path)
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    shutdown.store(true, Ordering::Release);
    assert_eq!(h.join().unwrap().unwrap_err(), "superseded");
    reaper.join().unwrap();
    assert!(
        pool.reaper.retired.load(Ordering::Acquire),
        "every reaper exit must publish retirement before a late owner can enqueue"
    );
    let late_child = Command::new("sleep").arg("60").spawn().unwrap();
    let late_lease = Lease::acquire(&PHYSICAL, 4).unwrap();
    pool.reaper.retain_unconfirmed(ReapItem {
        child: late_child,
        output: PollableOutput::pair().unwrap().0,
        _lease: late_lease,
    });
    assert!(pool.reaper.pending.lock().unwrap().is_empty());
    assert_eq!(retained_children().lock().unwrap().len(), 1);
    assert_eq!(PHYSICAL.load(Ordering::Acquire), 1);
    drop(pool);
    let (cleanup, cleanup_reaper) = ProcessPool::new(Arc::new(AtomicBool::new(true)));
    cleanup_reaper.join().unwrap();
    drop(cleanup);
    // SAFETY: signal zero only observes existence of this known test child.
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
    std::fs::remove_file(pid_path).unwrap();
    assert_eq!(PHYSICAL.load(Ordering::Acquire), 0);
    assert_eq!(ACTIVE.load(Ordering::Acquire), 0);
}

fn data_entry(path: impl Into<PathBuf>) -> IndexEntry {
    IndexEntry {
        path: path.into(),
        kind: crate::entry::EntryKind::file(),
        kind_known: true,
    }
}

fn assert_v1_data_frames(entries: Vec<IndexEntry>, replace: bool, counts: &[usize]) {
    let total = entries.len();
    let mut expected = Vec::new();
    let mut offset = 0;
    for (i, count) in counts.iter().enumerate() {
        let batch = entries[offset..offset + count]
            .iter()
            .cloned()
            .map(|entry| wire::Entry::encode(entry).unwrap())
            .collect();
        offset += count;
        let event = if replace && i == 0 {
            Event::ReplaceAll { entries: batch }
        } else {
            Event::Batch { entries: batch }
        };
        let data = serde_json::to_vec(&Frame {
            shared_root: None,
            version: 1,
            request_id: u64::MAX,
            tab_id: 123,
            sequence: 99 + i as u64,
            event,
        })
        .unwrap();
        expected.extend_from_slice(&(data.len() as u32).to_le_bytes());
        expected.extend_from_slice(&data);
    }
    assert_eq!(offset, total);
    wire::SERIALIZED_ENTRIES.with(|count| count.set(0));
    let mut writer = ChildWriter::new(Vec::new(), u64::MAX, 123);
    writer.sequence = 99;
    writer.write_entries(entries, replace).unwrap();
    assert_eq!(writer.sequence, 99 + counts.len() as u64);
    assert_eq!(wire::SERIALIZED_ENTRIES.with(|count| count.get()), total);
    assert!(
        writer.output == expected,
        "length prefix or v1 JSON frame bytes changed"
    );
}

#[test]
fn tc_235_data_frames_serialize_each_entry_once() {
    let mut entries = (0..1024)
        .map(|i| data_entry(format!("folder/資料-{i}")))
        .collect::<Vec<_>>();
    #[cfg(unix)]
    let native = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![0xff, b'x'])
    };
    #[cfg(windows)]
    let native = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0xd800, 0x5c, 0x6f22])
    };
    entries.push(IndexEntry {
        path: native.into(),
        kind: crate::entry::EntryKind::link_unknown(),
        kind_known: false,
    });
    assert_v1_data_frames(entries.clone(), true, &[1024, 1]);
    entries.pop();
    assert_v1_data_frames(entries, false, &[1024]);
    assert_v1_data_frames(Vec::new(), false, &[]);
    assert_v1_data_frames(Vec::new(), true, &[0]);
}

#[test]
fn tc_235_data_frames_split_only_above_one_mib_of_entry_bytes() {
    fn encoded_len(path: &str) -> usize {
        serde_json::to_vec(&wire::Entry::encode(data_entry(path)).unwrap())
            .unwrap()
            .len()
    }
    let long_path = "a".repeat(20_000);
    let first_bytes = 16 * encoded_len(&long_path);
    // Each extra 'a' is ",97" in the native-unit array on both platforms.
    // Replacing one with 'x' adds exactly one byte (120 instead of 97).
    for target in [1_048_575, 1_048_576, 1_048_577] {
        let remainder = target - first_bytes - encoded_len("a");
        let mut last = "a".repeat(1 + remainder / 3);
        last.replace_range(..remainder % 3, &"x".repeat(remainder % 3));
        assert_eq!(first_bytes + encoded_len(&last), target);
        let mut entries = vec![data_entry(&long_path); 16];
        entries.push(data_entry(last));
        entries.push(data_entry("tail"));
        let counts = if target <= 1_048_576 {
            [17, 1]
        } else {
            [16, 2]
        };
        assert_v1_data_frames(entries, true, &counts);
    }
}

#[test]
fn tc_235_data_writer_retains_native_path_frame_and_sequence_limits() {
    let maximum_path = "a".repeat(65_536);
    assert_v1_data_frames(vec![data_entry(&maximum_path)], false, &[1]);
    let mut writer = ChildWriter::new(Vec::new(), 7, 11);
    assert!(writer
        .write_entries(vec![data_entry(maximum_path + "a")], false)
        .is_err());
    assert_eq!(writer.sequence, 0);
    assert!(writer.output.is_empty());
    writer.sequence = u64::MAX;
    assert!(writer.write_entries(Vec::new(), true).is_err());
    assert!(writer.output.is_empty());

    let data = vec![0; wire::MAX_FRAME + 1];
    let mut writer = ChildWriter::new(std::io::sink(), 7, 11);
    assert!(writer.write_frame(&data).is_err());
    assert_eq!(writer.sequence, 0);
    writer.write_frame(&data[..wire::MAX_FRAME]).unwrap();
    assert_eq!(writer.sequence, 1);
}

#[test]
fn tc_235_large_replace_all_splits_by_bytes_without_reordering() {
    let prefix = "segment/".repeat(500);
    let entries = (0..1024)
        .map(|i| IndexEntry {
            path: PathBuf::from(format!("{prefix}{i}")),
            kind: crate::entry::EntryKind::file(),
            kind_known: true,
        })
        .collect();
    let mut count = 0;
    let mut frames = 0;
    let mut writer = ChildWriter::new(Vec::new(), 7, 11);
    writer.write_entries(entries, true).unwrap();
    let mut remaining = writer.output.as_slice();
    while !remaining.is_empty() {
        let len = u32::from_le_bytes(remaining[..4].try_into().unwrap()) as usize;
        let frame: Frame = serde_json::from_slice(&remaining[4..4 + len]).unwrap();
        remaining = &remaining[4 + len..];
        let event = frame.event;
        let bytes = serde_json::to_vec(&event).unwrap();
        assert!(bytes.len() < 2 * 1024 * 1024, "bounded serialization chunk");
        let entries = match event {
            Event::ReplaceAll { entries } => {
                assert_eq!(frames, 0);
                entries
            }
            Event::Batch { entries } => {
                assert!(frames > 0);
                entries
            }
            _ => panic!("unexpected data frame"),
        };
        for entry in entries {
            assert_eq!(
                entry.decode().unwrap().path,
                PathBuf::from(format!("{prefix}{count}"))
            );
            count += 1;
        }
        frames += 1;
    }
    assert_eq!(count, 1024);
    assert!(frames > 1);
}

#[test]
fn walker_reuse_requires_an_untruncated_full_request_across_ipc() {
    let root = std::env::temp_dir().canonicalize().unwrap();
    let walked = crate::indexer::WalkedRoot::capture(&root).unwrap();
    for (files, truncated, valid) in [
        (true, false, true),
        (false, false, false),
        (true, true, false),
    ] {
        let mut req = request(5);
        req.root = root.clone();
        req.include_files = files;
        req.follow_links = true;
        let sink = sink(&req, Arc::new(AtomicBool::new(false)));
        let mut protocol = Protocol::new();
        let mut sequence = 0;
        let mut send = |event| {
            let frame = Frame {
                shared_root: None,
                version: 1,
                request_id: 5,
                tab_id: 5,
                sequence,
                event,
            };
            sequence += 1;
            protocol.accept(frame, &req, &sink)
        };
        send(Event::Started {
            source: Source::Walker,
        })
        .unwrap();
        sink.mailbox.try_recv().unwrap();
        if truncated {
            send(Event::Truncated { limit: 10 }).unwrap();
            sink.mailbox.try_recv().unwrap();
        }
        let result = send(Event::Snapshot {
            filelist_from_cache: false,
            warnings: Vec::new(),
            reusable_walker: true,
            walked_root: Some((
                wire::NativePath::encode(&root).unwrap(),
                walked.identity.clone(),
            )),
            source: Source::Walker,
            baseline: FileObservation::Unavailable,
            current: FileObservation::Unavailable,
        });
        assert_eq!(result.is_ok(), valid);
        if valid {
            let snapshot = sink.mailbox.snapshot().unwrap();
            assert_eq!(snapshot.walked_root.as_ref(), Some(&walked));
            assert_eq!(snapshot.reusable_walker_follow_links, Some(true));
        }
    }
}

#[test]
fn tc_165_partial_ipc_only_accepts_scoped_creation_warnings() {
    let root = std::env::temp_dir().canonicalize().unwrap();
    let walked = crate::indexer::WalkedRoot::capture(&root).unwrap();
    for (creation, reusable, files, path, valid) in [
        (true, false, true, "hidden/item", true),
        (false, false, true, "hidden/item", false),
        (true, true, true, "hidden/item", false),
        (true, false, false, "hidden/item", false),
        (true, false, true, "../outside", false),
        (true, false, true, "", false),
    ] {
        let mut req = request(5);
        req.root = root.clone();
        req.complete_walker_snapshot = creation;
        req.include_files = files;
        let sink = sink(&req, Arc::new(AtomicBool::new(false)));
        let mut protocol = Protocol::new();
        let mut send = |sequence, event| {
            protocol.accept(
                Frame {
                    shared_root: None,
                    version: 1,
                    request_id: 5,
                    tab_id: 5,
                    sequence,
                    event,
                },
                &req,
                &sink,
            )
        };
        send(
            0,
            Event::Started {
                source: Source::Walker,
            },
        )
        .unwrap();
        sink.mailbox.try_recv().unwrap();
        let result = send(
            1,
            Event::Snapshot {
                filelist_from_cache: false,
                warnings: vec![crate::indexer::auto::Warning {
                    path: path.into(),
                    reason: "access denied".into(),
                }],
                reusable_walker: reusable,
                walked_root: Some((
                    wire::NativePath::encode(&root).unwrap(),
                    walked.identity.clone(),
                )),
                source: Source::Walker,
                baseline: FileObservation::Unavailable,
                current: FileObservation::Unavailable,
            },
        );
        assert_eq!(result.is_ok(), valid);
        if valid {
            let snapshot = sink.mailbox.snapshot().unwrap();
            assert!(snapshot.reusable_walker_follow_links.is_none());
            assert_eq!(snapshot.walked_root.unwrap().warnings.path(0), path);
        }
    }
}

#[test]
fn tc_165_warning_frames_are_complete_bounded_and_final() {
    use crate::indexer::auto::{Warning, MAX_WARNINGS};
    let root = std::env::temp_dir().canonicalize().unwrap();
    let walked = crate::indexer::WalkedRoot::capture(&root).unwrap();
    for (total, n) in [(MAX_WARNINGS + 1, 1), (257, 256), (257, 257), (4_096, 4096)] {
        let mut req = request(5);
        req.root = root.clone();
        req.complete_walker_snapshot = true;
        let sink = sink(&req, Arc::new(AtomicBool::new(false)));
        let mut protocol = Protocol::new();
        let mut sequence = 0;
        let mut bytes = 0;
        let mut send = |event| {
            let frame = Frame {
                shared_root: None,
                version: 1,
                request_id: 5,
                tab_id: 5,
                sequence,
                event,
            };
            sequence += 1;
            let payload = serde_json::to_vec(&frame).unwrap();
            bytes += payload.len();
            let mut decoder = wire::Decoder::default();
            decoder.push(&(payload.len() as u32).to_le_bytes()).unwrap();
            decoder.push(&payload).unwrap();
            protocol.accept(decoder.next().unwrap().unwrap(), &req, &sink)
        };
        send(Event::Started {
            source: Source::Walker,
        })
        .unwrap();
        sink.mailbox.try_recv().unwrap();
        for start in (0..n).step_by(wire::WARNING_CHUNK) {
            let rows = (start..n.min(start + wire::WARNING_CHUNK))
                .map(|i| Warning {
                    path: format!("{i}/{}", "x".repeat(2050)),
                    reason: "denied".into(),
                })
                .collect();
            let result = send(Event::ScanWarnings { total, rows });
            if total > MAX_WARNINGS {
                assert!(result.is_err());
                break;
            }
            result.unwrap();
        }
        if total > MAX_WARNINGS {
            continue;
        }
        let snapshot = || Event::Snapshot {
            filelist_from_cache: false,
            warnings: vec![],
            reusable_walker: false,
            walked_root: Some((
                wire::NativePath::encode(&root).unwrap(),
                walked.identity.clone(),
            )),
            source: Source::Walker,
            baseline: FileObservation::Unavailable,
            current: FileObservation::Unavailable,
        };
        if n < total {
            assert!(send(snapshot()).is_err());
            continue;
        }
        send(snapshot()).unwrap();
        assert_eq!(
            sink.mailbox
                .snapshot()
                .unwrap()
                .walked_root
                .unwrap()
                .warnings
                .len(),
            total
        );
        assert!(
            send(snapshot()).is_err(),
            "a second snapshot would erase warnings"
        );
        if n == 4096 {
            assert!(bytes > wire::MAX_FRAME);
        }
    }
}

#[test]
fn tc_235_output_wait_wakes_on_fragments_timeout_and_close() {
    let (mut input, mut writer) = PollableOutput::pair().unwrap();
    // A quiet worker must return control for cancellation, without becoming EOF.
    let start = Instant::now();
    assert_eq!(input.read_for(POLL).unwrap(), None);
    assert!(start.elapsed() < Duration::from_secs(1));
    let producer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(25));
        writer.write_all(b"abc").unwrap();
        writer.write_all(b"def").unwrap();
    });
    // Stretch the cancellation interval to make a fixed sleep observable
    // without a sub-millisecond timing assertion. Drain data before EOF.
    let start = Instant::now();
    let mut data = Vec::new();
    loop {
        match input.read_for(Duration::from_secs(3)).unwrap() {
            Some([]) => break,
            Some(bytes) => data.extend_from_slice(bytes),
            None => panic!("no readiness notification for data or EOF"),
        }
        assert!(data.len() <= 6);
    }
    producer.join().unwrap();
    assert_eq!(data, b"abcdef");
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn tc_235_exit_after_eof_preserves_the_status_and_returns_before_the_poll_deadline() {
    // A child that has finished writing normally exits very soon. Use a
    // stretched cancellation interval to distinguish a fixed sleep without
    // relying on sub-millisecond scheduler precision.
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--list", "--exact", "tc_235_no_such_test"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    wait_after_eof(&child, true, Duration::from_secs(3));
    let elapsed = start.elapsed();
    #[cfg(windows)]
    let observed = child.try_wait().unwrap();
    assert!(child.wait().unwrap().success());
    #[cfg(windows)]
    assert!(observed.is_some(), "expected a signaled child handle");
    assert!(
        elapsed < Duration::from_secs(2),
        "fixed post-EOF wait: {elapsed:?}"
    );
}

#[test]
fn tc_235_quiet_pipe_can_be_reclaimed_while_writer_is_open() {
    let (mut input, writer) = PollableOutput::pair().unwrap();
    assert_eq!(input.read_for(POLL).unwrap(), None);
    // Move the outstanding operation to another thread as the reaper does.
    thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !input.cancel_and_poll() {
            assert!(
                Instant::now() < deadline,
                "pending pipe read did not cancel"
            );
            thread::sleep(POLL);
        }
        assert!(input.cancel_and_poll());
    })
    .join()
    .unwrap();
    drop(writer);
}

#[test]
fn tc_235_cached_prefix_rejects_unexpected_root_or_batch_before_publication() {
    for (case, count) in [
        "wrong root",
        "invalid last kind",
        "disabled",
        "unannounced",
        "overflow",
        "replaced",
        "valid",
    ]
    .into_iter()
    .flat_map(|case| [32, wire::MAX_ENTRIES].map(|n| (case, n)))
    {
        let mut req = request(1);
        req.root = PathBuf::from("base/long-directory-name");
        req.use_filelist = case != "disabled";
        let sink = sink(&req, Arc::new(AtomicBool::new(false)));
        let mut protocol = Protocol::new();
        let mut writer = ChildWriter::new(Vec::new(), 1, 1);
        let mut decoder = Decoder::default();
        let start = Event::Started {
            source: Source::encode(&IndexSource::FileList(req.root.join("FileList.txt"))).unwrap(),
        };
        writer
            .write_frame(&writer.serialize_event(start).unwrap())
            .unwrap();
        if case != "unannounced" {
            writer
                .write_cache_capacity(
                    if case == "overflow" {
                        count - 1
                    } else {
                        count * 2
                    },
                    true,
                )
                .unwrap();
        }
        if case == "replaced" {
            writer
                .write_binary_entries(vec![data_entry("replacement")], true, false)
                .unwrap();
        }
        decoder
            .consume(
                &writer.output,
                || true,
                |frame| protocol.accept(frame, &req, &sink),
            )
            .unwrap();
        assert!(matches!(
            sink.mailbox.try_recv(),
            Some(IndexResponse::Started { .. })
        ));
        if case == "replaced" {
            assert!(matches!(
                sink.mailbox.try_recv(),
                Some(IndexResponse::ReplaceAll { .. })
            ));
        }
        writer.output.clear();
        // A read may begin while assembly is enabled, then arrive after
        // the assembly has stopped. All protocol checks still apply.
        decoder.pack_cache = count == wire::MAX_ENTRIES;
        let rows = vec![data_entry(req.root.join("file")); count];
        assert!(writer.try_write_cached_prefix(&rows, &req.root).unwrap());
        if case == "wrong root" {
            let offset = writer.output.windows(4).position(|w| w == b"base").unwrap();
            writer.output[offset] = b'c';
        } else if case == "invalid last kind" {
            // The final suffix follows a kind byte and the known flag.
            let suffix = rows[count - 1].path.as_os_str().len() - req.root.as_os_str().len();
            let kind = writer.output.len() - suffix - 2;
            writer.output[kind] = u8::MAX;
        }
        let result = decoder.consume(
            &writer.output,
            || true,
            |frame| protocol.accept(frame, &req, &sink),
        );
        if case == "valid" {
            result.unwrap();
            assert!(
                matches!(sink.mailbox.try_recv(), Some(IndexResponse::Batch { entries, .. }) if entries.len() == count)
            );
        } else {
            assert!(result.is_err(), "accepted {case}");
            protocol.flush_cache(&sink).unwrap();
            assert!(sink.mailbox.try_recv().is_none(), "published {case}");
        }
    }
}

#[test]
fn tc_235_cache_capacity_is_a_bounded_hint_before_the_first_batch() {
    let mut req = request(1);
    req.use_filelist = true;
    let file = req.root.join("FileList.txt");
    for (source, rows, valid) in [
        (IndexSource::FileList(file.clone()), 1, false),
        (IndexSource::Walker, 20_000, false),
        (IndexSource::FileList(file.clone()), 0, false),
        (IndexSource::FileList(file.clone()), 5_000_001, false),
        (IndexSource::FileList(file.clone()), 20_000, true),
    ] {
        let sink = sink(&req, Arc::new(AtomicBool::new(false)));
        let mut p = Protocol::new();
        let frame = |sequence, event| Frame {
            shared_root: None,
            version: 1,
            request_id: 1,
            tab_id: 1,
            sequence,
            event,
        };
        let hint = || {
            serde_json::from_value::<Event>(
                serde_json::json!({"type":"cache_capacity","rows":rows}),
            )
            .unwrap()
        };
        p.accept(
            frame(
                0,
                Event::Started {
                    source: Source::encode(&source).unwrap(),
                },
            ),
            &req,
            &sink,
        )
        .unwrap();
        if rows == 1 {
            p.accept(frame(1, Event::Batch { entries: vec![] }), &req, &sink)
                .unwrap();
            assert!(p.accept(frame(2, hint()), &req, &sink).is_err());
            continue;
        }
        assert_eq!(p.accept(frame(1, hint()), &req, &sink).is_ok(), valid);
        if valid {
            assert!(p.accept(frame(2, hint()), &req, &sink).is_err());
            assert_eq!(sink.mailbox.take_cache_rows(), Some(rows));
            assert_eq!(sink.mailbox.take_cache_rows(), None);
            assert!(matches!(
                sink.mailbox.try_recv(),
                Some(IndexResponse::Started { .. })
            ));
            assert!(
                sink.mailbox.try_recv().is_none(),
                "capacity must not be counted as data"
            );
        }
    }
}

#[test]
fn tc_235_cached_frames_pair_after_first_and_flush_before_replacement() {
    let mut req = request(1);
    req.use_filelist = true;
    let mut sink = sink(&req, Arc::new(AtomicBool::new(false)));
    sink.mailbox = Arc::new(IndexResponseMailbox::new());
    let mut p = Protocol::new();
    let mut sequence = 0;
    let mut send = |p: &mut Protocol, event| {
        let frame = Frame {
            shared_root: None,
            version: 1,
            request_id: 1,
            tab_id: 1,
            sequence,
            event,
        };
        sequence += 1;
        p.accept(frame, &req, &sink).unwrap();
    };
    let batch = |name: &str| Event::Batch {
        entries: (0..1024)
            .map(|_| {
                wire::Entry::encode(IndexEntry {
                    path: name.into(),
                    kind: crate::entry::EntryKind::file(),
                    kind_known: false,
                })
                .unwrap()
            })
            .collect(),
    };
    send(
        &mut p,
        Event::Started {
            source: Source::encode(&IndexSource::FileList(req.root.join("FileList.txt"))).unwrap(),
        },
    );
    send(&mut p, Event::CacheCapacity { rows: 10000 });
    assert!(matches!(
        sink.mailbox.try_recv(),
        Some(IndexResponse::Started { .. })
    ));
    let take = || match sink.mailbox.try_recv().unwrap() {
        IndexResponse::Batch { entries, .. } => entries,
        _ => panic!("expected batch"),
    };
    send(&mut p, batch("first"));
    assert_eq!(take().len(), 1024);
    send(&mut p, batch("second"));
    send(&mut p, batch("third"));
    let pair = take();
    assert_eq!(pair.len(), 2048);
    assert_eq!(pair[1023].path, Path::new("second"));
    assert_eq!(pair[1024].path, Path::new("third"));
    send(&mut p, batch("idle"));
    assert!(sink.mailbox.try_recv().is_none());
    p.flush_cache(&sink).unwrap();
    assert_eq!(take()[0].path, Path::new("idle"));
    p.flush_cache(&sink).unwrap();
    assert!(sink.mailbox.try_recv().is_none());
    send(&mut p, batch("fourth"));
    send(&mut p, Event::ReplaceAll { entries: vec![] });
    assert_eq!(take()[0].path, Path::new("fourth"));
    assert!(matches!(
        sink.mailbox.try_recv(),
        Some(IndexResponse::ReplaceAll { .. })
    ));
    send(&mut p, batch("replacement"));
    assert_eq!(take().len(), 1024);
}

fn cache_sink(req: &IndexRequest, prepared: bool) -> MailboxResponseSink {
    use crate::app::index_mailbox::{FileListFilter, IgnorePlan};
    let mut sink = sink(req, Arc::new(AtomicBool::new(false)));
    sink.mailbox = Arc::new(IndexResponseMailbox::new());
    if prepared {
        assert!(sink
            .mailbox
            .ignore_plan
            .set(IgnorePlan {
                filelist_filter: Some(FileListFilter {
                    files: true,
                    dirs: true,
                    enabled: false,
                    ignore_case: true
                }),
                previous: Default::default(),
                reload: false,
                inherited: false,
            })
            .is_ok());
    }
    sink
}

#[test]
fn tc_235_cached_packed_fallback_in_one_read_counts_each_frame_once() {
    const FRAMES: usize = 128;
    let mut req = request(1);
    req.root = PathBuf::from("base/long-directory-name");
    req.use_filelist = true;
    let sink = cache_sink(&req, true);
    let mut protocol = Protocol::new();
    let mut decoder = Decoder::default();
    let mut writer = ChildWriter::new(Vec::new(), req.request_id, req.tab_id);
    let start = Event::Started {
        source: Source::encode(&IndexSource::FileList(req.root.join("FileList.txt"))).unwrap(),
    };
    writer
        .write_frame(&writer.serialize_event(start).unwrap())
        .unwrap();
    writer
        .write_cache_capacity(FRAMES * wire::MAX_ENTRIES, true)
        .unwrap();
    decoder
        .consume(
            &writer.output,
            || true,
            |frame| protocol.accept(frame, &req, &sink),
        )
        .unwrap();
    assert!(matches!(
        sink.mailbox.try_recv(),
        Some(IndexResponse::Started { .. })
    ));
    sink.mailbox.allow_assembly(50, false);

    let frame_rows = |i: usize| {
        let mut row = data_entry(req.root.join(i.to_string()));
        row.kind_known = false;
        vec![row; wire::MAX_ENTRIES]
    };
    let mut next = 0;
    for i in 0..FRAMES {
        if i == 3 {
            continue; // Already part of the read completing frame 2.
        }
        writer.output.clear();
        decoder.follow_cache(&protocol);
        assert!(writer
            .try_write_cached_prefix(&frame_rows(i), &req.root)
            .unwrap());
        if i == 2 {
            // The first packed frame ends assembly. The next arrived in the
            // same read, so its decoder still uses the earlier packing mode.
            assert!(protocol.wants_packed_rows());
            sink.mailbox.decline_assembly();
            let split = writer.output.len() - 1;
            decoder.push(&writer.output[..split]).unwrap();
            writer.output.drain(..split);
            assert!(writer
                .try_write_cached_prefix(&frame_rows(3), &req.root)
                .unwrap());
            assert!(writer.output.len() <= wire::READ_SLICE);
        }
        let mut packed = 0;
        decoder
            .consume(
                &writer.output,
                || true,
                |frame| {
                    if matches!(frame.event, Event::Packed { .. }) {
                        packed += 1;
                    }
                    protocol.accept(frame, &req, &sink)
                },
            )
            .unwrap();
        if i == 2 {
            assert_eq!(packed, 2);
            assert!(!sink.mailbox.assembling());
        }
        while let Some(response) = sink.mailbox.try_recv() {
            let IndexResponse::Batch { entries, .. } = response else {
                panic!("expected batch")
            };
            for chunk in entries.chunks(wire::MAX_ENTRIES) {
                assert_eq!(chunk.len(), wire::MAX_ENTRIES);
                let path = req.root.join(next.to_string());
                assert!(chunk.iter().all(|entry| entry.path == path));
                next += 1;
            }
        }
    }
    assert_eq!(next, FRAMES);
    // The exact announced count must fit, and one more shared frame must fail.
    writer.output.clear();
    assert!(writer
        .try_write_cached_prefix(&frame_rows(FRAMES), &req.root)
        .unwrap());
    let extra = decoder.consume(
        &writer.output,
        || true,
        |frame| protocol.accept(frame, &req, &sink),
    );
    assert_eq!(extra.unwrap_err(), "unexpected index IPC cache prefix");
    assert!(!sink.mailbox.has_payload());
}

#[test]
fn tc_235_cached_handoff_uses_spare_bytes_only_for_small_rows_under_pressure() {
    use crate::entry::EntryKind;
    let mut req = request(1);
    req.use_filelist = true;
    use End::{Drain, FailAfterDrain, HintSwitch, Hinted, Quiet, Replace, Saturated, Timeout};
    enum End {
        Timeout,
        Replace,
        Drain,
        Saturated,
        FailAfterDrain,
        Hinted,
        HintSwitch,
        Quiet,
    }
    let run = |prepared: bool, special: usize, long: bool, count: usize, end: End| {
        let sink = cache_sink(&req, prepared);
        let mut protocol = Protocol::new();
        let mut sequence = 0;
        let mut send = |protocol: &mut Protocol, event| {
            let frame = Frame {
                shared_root: None,
                version: 1,
                request_id: 1,
                tab_id: 1,
                sequence,
                event,
            };
            sequence += 1;
            protocol.accept(frame, &req, &sink).unwrap();
        };
        send(
            &mut protocol,
            Event::Started {
                source: Source::encode(&IndexSource::FileList(req.root.join("FileList.txt")))
                    .unwrap(),
            },
        );
        send(&mut protocol, Event::CacheCapacity { rows: 30_000 });
        assert!(matches!(
            sink.mailbox.try_recv(),
            Some(IndexResponse::Started { .. })
        ));
        let mut drained = Vec::new();
        for frame in 1..=count {
            // Four batches are queued and frames 8 and 9 are held. The GUI
            // takes the first batch before the next compact frame arrives.
            if frame == 10 && matches!(end, Drain) {
                drained.push(sink.mailbox.try_recv().unwrap());
            }
            if frame == 17 && matches!(end, HintSwitch) {
                // Leave the mailbox under pressure when frame 18 loses its hints.
                for _ in 0..2 {
                    drained.push(sink.mailbox.try_recv().unwrap());
                }
            }
            if (frame == 21 && matches!(end, Saturated | Quiet | FailAfterDrain))
                || (frame == 17 && matches!(end, Hinted))
            {
                // Eight slots filled at frame 19 (15 with hints). The next
                // frame saw saturation before the GUI drains the queue.
                while let Some(response) = sink.mailbox.try_recv() {
                    drained.push(response);
                }
                assert_eq!(drained.len(), 8);
                if matches!(end, Quiet) {
                    protocol.flush_cache(&sink).unwrap();
                }
            }
            let path = if long && frame == special {
                "x".repeat(1024)
            } else {
                frame.to_string()
            };
            let kind = if matches!(end, Hinted) || (matches!(end, HintSwitch) && frame < 18) {
                EntryKind::filelist_hint(1 + (frame % 5) as u8).unwrap()
            } else if !long && frame == special {
                EntryKind::filelist_hint(1).unwrap()
            } else {
                EntryKind::file()
            };
            let row = IndexEntry {
                path: path.into(),
                kind,
                kind_known: false,
            };
            send(
                &mut protocol,
                Event::Batch {
                    entries: (0..1024)
                        .map(|_| wire::Entry::encode(row.clone()).unwrap())
                        .collect(),
                },
            );
        }
        if matches!(end, Replace) {
            send(&mut protocol, Event::ReplaceAll { entries: vec![] });
        } else if matches!(end, FailAfterDrain) {
            send(
                &mut protocol,
                Event::Failed {
                    error: "fixture failed".into(),
                },
            );
            assert!(!sink.mailbox.has_terminal_response());
            assert_eq!(
                protocol.publish_terminal(&sink).unwrap(),
                ProcessOutcome::Failed
            );
        } else {
            protocol.flush_cache(&sink).unwrap();
        }
        let mut sizes = Vec::new();
        let mut next = 1;
        for msg in drained
            .into_iter()
            .chain(std::iter::from_fn(|| sink.mailbox.try_recv()))
        {
            match msg {
                IndexResponse::Batch { entries, .. } => {
                    sizes.push(entries.len() / 1024);
                    for frame in entries.chunks(1024) {
                        assert_eq!(frame.len(), 1024);
                        if matches!(end, Hinted) {
                            assert_eq!(
                                frame[0].kind,
                                EntryKind::filelist_hint(1 + (next % 5) as u8).unwrap()
                            );
                            assert!(!frame[0].kind_known);
                        }
                        if !long || next != special {
                            assert_eq!(frame[0].path, PathBuf::from(next.to_string()));
                        }
                        next += 1;
                    }
                }
                IndexResponse::ReplaceAll { .. } if matches!(end, Replace) => sizes.push(0),
                IndexResponse::Failed { error, .. } if matches!(end, FailAfterDrain) => {
                    assert_eq!(error, "fixture failed");
                    sizes.push(0);
                }
                _ => panic!("unexpected response"),
            }
        }
        assert_eq!(next, count + 1);
        sizes
    };
    let first = [1, 2, 2, 2, 3, 3, 3, 3];
    let after_full = |special, long, count| {
        let sizes = run(true, special, long, count, Saturated);
        assert_eq!(&sizes[..8], &first);
        sizes[8..].to_vec()
    };
    assert_eq!(after_full(0, false, 27), [4, 4]);
    assert_eq!(
        run(true, 0, false, 23, Hinted),
        [1, 2, 2, 2, 2, 2, 2, 2, 4, 4]
    );
    assert_eq!(
        run(true, 0, false, 18, HintSwitch),
        [1, 2, 2, 2, 2, 2, 2, 2, 2, 1]
    );
    assert_eq!(&run(true, 0, false, 24, Quiet)[8..], &[1, 2, 2]);
    assert_eq!(after_full(0, false, 22), [3]);
    assert_eq!(&run(true, 0, false, 22, FailAfterDrain)[8..], &[3, 0]);
    for long in [true, false] {
        for special in 20..=22 {
            assert_eq!(after_full(special, long, 23), [2, 2]);
        }
        assert_eq!(after_full(23, long, 23), [3, 1]);
    }
    // First four occupied slots reach the early repaint threshold.
    assert_eq!(run(true, 0, false, 13, Timeout), [1, 2, 2, 2, 3, 3]);
    assert_eq!(run(false, 0, false, 13, Timeout), [1, 2, 2, 2, 2, 2, 2]);
    assert_eq!(run(true, 0, false, 10, Drain), [1, 2, 2, 2, 2, 1]);
    for special in 8..=10 {
        for long in [true, false] {
            assert_eq!(run(true, special, long, 10, Timeout), [1, 2, 2, 2, 2, 1]);
        }
    }
    assert_eq!(run(true, 0, false, 9, Timeout), [1, 2, 2, 2, 2]);
    assert_eq!(run(true, 0, false, 9, Replace), [1, 2, 2, 2, 2, 0]);
}

#[test]
fn tc_235_cached_assembly_progresses_past_the_mailbox_without_gui_row_work() {
    let mut req = request(1);
    req.use_filelist = true;
    let sink = cache_sink(&req, true);
    let mut protocol = Protocol::new();
    let mut seq = 0;
    let mut send = |event| {
        let root = if matches!(&event, Event::Batch { .. }) {
            Some(req.root.as_os_str().as_encoded_bytes().to_vec())
        } else {
            None
        };
        let frame = Frame {
            shared_root: root,
            version: 1,
            request_id: 1,
            tab_id: 1,
            sequence: seq,
            event,
        };
        seq += 1;
        protocol.accept(frame, &req, &sink).unwrap();
    };
    send(Event::Started {
        source: Source::encode(&IndexSource::FileList(req.root.join("FileList.txt"))).unwrap(),
    });
    send(Event::CacheCapacity { rows: 2_000_000 });
    assert!(matches!(
        sink.mailbox.try_recv(),
        Some(IndexResponse::Started { .. })
    ));
    sink.mailbox.allow_assembly(50, false);
    use eframe::egui;
    let ctx = egui::Context::default();
    for _ in 0..4 {
        let _ = ctx.run_ui(egui::RawInput::default(), |_| {});
    }
    let (wake, wakes) = std::sync::mpsc::channel();
    ctx.set_request_repaint_callback(move |e| {
        if e.delay.is_zero() {
            let _ = wake.send(e.viewport_id);
        }
    });
    for chunk in 0..40 {
        // Stop at the first unexpected data batch, never block the test on Full.
        if chunk > 0 {
            assert!(
                !sink.mailbox.has_payload(),
                "additional rows require GUI ingestion at {chunk}"
            );
        }
        let entries = (0..1024)
            .map(|row| {
                wire::Entry::encode(IndexEntry {
                    path: req.root.join(format!("{chunk}/{row}")),
                    kind: if row == 1 {
                        crate::entry::EntryKind::filelist_hint(2).unwrap()
                    } else {
                        crate::entry::EntryKind::file()
                    },
                    kind_known: false,
                })
                .unwrap()
            })
            .collect();
        send(Event::Batch { entries });
        if chunk == 0 {
            let Some(IndexResponse::Batch { entries, .. }) = sink.mailbox.try_recv() else {
                panic!("missing page")
            };
            assert_eq!(entries.len(), 1024);
            sink.mailbox.repaint_on_progress(&ctx, true);
        }
        if chunk == 32 {
            assert_eq!(wakes.try_recv().ok(), Some(egui::ViewportId::ROOT));
        }
        assert!(wakes.try_recv().is_err());
    }
    // A tab switch during a gap in IPC also resumes ordered publication.
    sink.mailbox.decline_assembly();
    thread::scope(|scope| {
        let worker = scope.spawn(|| protocol.flush_cache(&sink));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut chunk = 1;
        while !worker.is_finished() || sink.mailbox.has_payload() {
            if Instant::now() >= deadline {
                sink.mailbox.close();
                panic!("stalled replay");
            }
            if let Some(IndexResponse::Batch { entries, .. }) = sink.mailbox.try_recv() {
                assert_eq!(entries.len(), 1024);
                assert_eq!(entries[0].path, req.root.join(format!("{chunk}/0")));
                assert_eq!(
                    entries[1].entry_kind(),
                    crate::entry::EntryKind::filelist_hint(2)
                );
                assert_eq!(entries[2].entry_kind(), None);
                assert_eq!(entries[1023].path, req.root.join(format!("{chunk}/1023")));
                chunk += 1;
            }
            thread::yield_now();
        }
        worker.join().unwrap().unwrap();
        assert_eq!(chunk, 40);
    });
    assert!(!sink.mailbox.assembling());
}

#[test]
fn tc_235_cached_assembly_overlaps_preparation_and_drains_before_fallback() {
    use crate::app::index_mailbox::{FileListFilter, IgnorePlan};
    #[derive(Clone, Copy)]
    enum End {
        NoFilter,
        Excluded,
        Probe,
        Sparse,
        StaleSend,
        Literal,
        Glob,
        Superseded,
        Failed,
        LongPath,
        Demoted,
    }
    // Each pass must acquire the single helper again, including after an
    // aborted request with two batches outstanding.
    for (end, binary) in [
        End::NoFilter,
        End::Literal,
        End::Glob,
        End::Excluded,
        End::Probe,
        End::Sparse,
        End::StaleSend,
        End::Superseded,
        End::Failed,
        End::LongPath,
        End::Demoted,
    ]
    .into_iter()
    .flat_map(|end| [(end, false), (end, true)])
    {
        let mut req = request(3);
        req.use_filelist = true;
        let mut sink = sink(&req, Arc::new(AtomicBool::new(false)));
        sink.mailbox = Arc::new(IndexResponseMailbox::new());
        let mut rules = crate::ignore_list::IgnoreRules::from(vec![String::from("skip-me")]);
        if matches!(end, End::Literal | End::Glob) {
            rules.legacy.clear();
            let name = if matches!(end, End::Literal) {
                regex::escape("skip-me")
            } else {
                String::from("skip[^/]*")
            };
            rules.patterns =
                crate::ignore_list::Patterns::compile(&[(format!("(?:^|/){name}$"), false)])
                    .unwrap();
        }
        if matches!(end, End::Probe) {
            rules.patterns =
                crate::ignore_list::Patterns::compile(&[(String::from("(?:^|/)r-2-1$"), true)])
                    .unwrap();
        }
        assert!(sink
            .mailbox
            .ignore_plan
            .set(IgnorePlan {
                filelist_filter: Some(FileListFilter {
                    files: true,
                    dirs: true,
                    enabled: !matches!(end, End::NoFilter),
                    ignore_case: true,
                }),
                previous: Arc::new(rules),
                reload: false,
                inherited: false,
            })
            .is_ok());
        let mut protocol = Protocol::new();
        let mut seq = 0;
        let mut send = |protocol: &mut Protocol, event| {
            if binary {
                if let Event::Batch { entries } = event {
                    let rows = entries
                        .into_iter()
                        .map(|e| e.decode().unwrap())
                        .collect::<Vec<_>>();
                    let mut writer = ChildWriter::new(Vec::new(), req.request_id, req.tab_id);
                    writer.sequence = seq;
                    assert!(writer.try_write_cached_prefix(&rows, &req.root).unwrap());
                    seq = writer.sequence;
                    let mut decoder = Decoder::default();
                    decoder.follow_cache(protocol);
                    // The second frame is packed. Leave expansion on
                    // the receiver if there is no helper or if it must
                    // also handle wildcards or directory rules.
                    if seq == 4
                        && matches!(end, End::NoFilter | End::Probe | End::Literal | End::Glob)
                    {
                        assert!(decoder.pack_cache);
                        assert_eq!(decoder.defer_root, matches!(end, End::Literal));
                    }
                    decoder
                        .consume(
                            &writer.output,
                            || true,
                            |frame| {
                                if seq == 4 && matches!(end, End::Literal | End::Glob) {
                                    let Event::Packed { rows } = &frame.event else {
                                        panic!("expected a mixed packed frame")
                                    };
                                    assert_eq!(
                                        rows.has_deferred_root(),
                                        matches!(end, End::Literal)
                                    );
                                }
                                protocol.accept(frame, &req, &sink)
                            },
                        )
                        .unwrap();
                    return;
                }
            }
            let root = matches!(event, Event::Batch { .. })
                .then(|| req.root.as_os_str().as_encoded_bytes().to_vec());
            let frame = Frame {
                shared_root: root,
                version: 1,
                request_id: 3,
                tab_id: 3,
                sequence: seq,
                event,
            };
            seq += 1;
            protocol.accept(frame, &req, &sink).unwrap();
        };
        send(
            &mut protocol,
            Event::Started {
                source: Source::encode(&IndexSource::FileList(req.root.join("FileList.txt")))
                    .unwrap(),
            },
        );
        send(&mut protocol, Event::CacheCapacity { rows: 2_000_000 });
        assert!(matches!(
            sink.mailbox.try_recv(),
            Some(IndexResponse::Started { .. })
        ));
        sink.mailbox.allow_assembly(50, false);
        let batch = |chunk: usize, long: bool| Event::Batch {
            entries: (0..1024)
                .map(|n| {
                    let name = if n == 0
                        || (matches!(end, End::Sparse) && chunk < 2)
                        || (matches!(end, End::Excluded) && chunk < 4)
                    {
                        String::from("skip-me")
                    } else if long && n == 1 {
                        "x".repeat(257)
                    } else {
                        format!("r-{chunk}-{n}")
                    };
                    wire::Entry::encode(IndexEntry {
                        path: req.root.join(name),
                        kind: if (matches!(end, End::NoFilter) && chunk == 0)
                            || (matches!(end, End::Literal | End::Glob) && chunk == 1 && n == 0)
                        {
                            crate::entry::EntryKind::file()
                        } else {
                            crate::entry::EntryKind::filelist_hint(1).unwrap()
                        },
                        kind_known: false,
                    })
                    .unwrap()
                })
                .collect(),
        };
        send(&mut protocol, batch(0, false));
        assert!(matches!(
            sink.mailbox.try_recv(),
            Some(IndexResponse::Batch { .. })
        ));
        let progress = || sink.mailbox.assembly_progress_for_test().unwrap();
        if matches!(end, End::NoFilter) {
            // An unfiltered first page without hints needs no helper.
            // Later packed frames can carry hints, including on replay.
            assert!(protocol.wants_packed_rows());
            send(&mut protocol, batch(1, false));
            assert_eq!(progress(), (2048, 2048));
            assert!(!sink.mailbox.has_payload());
            sink.mailbox.decline_assembly();
            protocol.flush_cache(&sink).unwrap();
            let Some(IndexResponse::Batch { entries, .. }) = sink.mailbox.try_recv() else {
                panic!("missing unfiltered replay")
            };
            assert_eq!(entries.len(), 1024);
            assert_eq!(entries[0].path, req.root.join("skip-me"));
            assert_eq!(entries[1023].path, req.root.join("r-1-1023"));
            assert_eq!(
                entries[2].entry_kind(),
                crate::entry::EntryKind::filelist_hint(1)
            );
            assert!(!sink.mailbox.assembling());
            assert!(!sink.mailbox.has_payload());
            continue;
        }
        if matches!(end, End::Excluded) {
            // Stop duplicating at four batches, but retain the fifth in
            // the worker. A control frame forces handoff with no GUI.
            for i in 1..=4 {
                send(&mut protocol, batch(i, false));
            }
            protocol.flush_cache(&sink).unwrap();
            assert!(sink.mailbox.assembling());
            assert_eq!(progress(), (5120, 1023));
            assert!(protocol.wants_packed_rows());
            send(
                &mut protocol,
                Event::Phase {
                    phase: "drain".into(),
                },
            );
            assert!(!sink.mailbox.assembling());
            for i in 1..=4 {
                let frame = sink.mailbox.try_recv_admitted(true, usize::MAX).unwrap();
                let IndexResponse::Batch { entries, .. } = frame.response else {
                    panic!("missing page")
                };
                assert_eq!(entries.len(), 1024);
                let prepared = frame.prepared.unwrap();
                if i < 4 {
                    assert!(prepared.visible.is_empty());
                } else {
                    assert_eq!(prepared.visible.len(), 1023);
                    assert_eq!(prepared.visible[0].path, req.root.join("r-4-1"));
                    assert_eq!(entries[1023].path, req.root.join("r-4-1023"));
                }
            }
            assert!(!sink.mailbox.has_payload());
            continue;
        }
        if matches!(end, End::Sparse) {
            assert_eq!(progress(), (1024, 0));
            assert!(!protocol.wants_packed_rows());
            for i in 1..=2 {
                send(&mut protocol, batch(i, false));
                let Some(IndexResponse::Batch { entries, .. }) = sink.mailbox.try_recv() else {
                    panic!("page frame {i} must not wait for later rows");
                };
                assert_eq!(entries.len(), 1024);
                assert_eq!(
                    entries[2].path,
                    req.root.join(if i == 1 { "skip-me" } else { "r-2-2" })
                );
            }
            assert_eq!(progress(), (3072, 1023));
            for i in 3..7 {
                send(&mut protocol, batch(i, false));
            }
            assert_eq!(progress(), (5120, 3069));
            assert!(!sink.mailbox.has_payload());
            sink.mailbox.decline_assembly();
            protocol.flush_cache(&sink).unwrap();
            for i in 3..7 {
                let Some(IndexResponse::Batch { entries, .. }) = sink.mailbox.try_recv() else {
                    panic!("lost a replay frame");
                };
                assert_eq!(entries[2].path, req.root.join(format!("r-{i}-2")));
            }
            assert!(!sink.mailbox.has_payload());
            assert!(!sink.mailbox.assembling());
            continue;
        }
        assert_eq!(progress(), (1024, 1023));
        assert!(protocol.wants_packed_rows());
        // Read ahead, but do not count an in-flight frame as visible.
        send(&mut protocol, batch(1, false));
        assert_eq!(progress(), (1024, 1023));
        protocol.flush_cache(&sink).unwrap();
        assert_eq!(progress(), (2048, 2046));
        if matches!(end, End::Probe) {
            // A directory rule alone should not prevent assembly. The
            // first positive probe must still reach the original publisher.
            let mut event = batch(2, false);
            let Event::Batch { entries } = &mut event else {
                unreachable!()
            };
            let path = req.root.join("r-2-1");
            entries[1] = wire::Entry::encode(IndexEntry {
                path: path.clone(),
                kind: crate::entry::EntryKind::dir(),
                kind_known: false,
            })
            .unwrap();
            send(&mut protocol, event);
            protocol.flush_cache(&sink).unwrap();
            assert!(!sink.mailbox.assembling());
            let replay = sink.mailbox.try_recv_admitted(true, usize::MAX).unwrap();
            let marker = sink.mailbox.try_recv_admitted(true, usize::MAX).unwrap();
            assert_eq!(
                replay.prepared.unwrap().visible[0].path,
                req.root.join("r-1-1")
            );
            let IndexResponse::Batch { entries, .. } = marker.response else {
                panic!("missing probe")
            };
            assert_eq!(entries[1].path, path);
            assert_eq!(entries[1].entry_kind(), None);
            let prepared = marker.prepared.unwrap();
            assert_eq!(prepared.visible.len(), 1022);
            assert_eq!(prepared.visible[0].path, req.root.join("r-2-2"));
            let rules = sink.mailbox.loaded_rules.get().unwrap();
            assert!(rules.is_directory_parts(&path, None));
            assert!(!rules.for_new_index().is_directory_parts(&path, None));
            assert!(!sink.mailbox.has_payload());
            continue;
        }
        if matches!(end, End::StaleSend) {
            sink.latest_request_ids
                .lock()
                .unwrap()
                .insert(req.tab_id, 4);
            let next = Frame {
                shared_root: Some(req.root.as_os_str().as_encoded_bytes().to_vec()),
                version: 1,
                request_id: req.request_id,
                tab_id: req.tab_id,
                sequence: seq,
                event: batch(2, false),
            };
            assert_eq!(
                protocol.accept(next, &req, &sink).unwrap_err(),
                "superseded"
            );
            assert_eq!(progress(), (2048, 2046));
            continue;
        }
        for i in 2..6 {
            send(&mut protocol, batch(i, false));
        }
        assert_eq!(progress(), (4 * 1024, 4 * 1023));
        let last = match end {
            End::NoFilter | End::Sparse | End::StaleSend | End::Probe | End::Excluded => {
                unreachable!()
            }
            End::Superseded => {
                sink.latest_request_ids
                    .lock()
                    .unwrap()
                    .insert(req.tab_id, 4);
                assert_eq!(protocol.flush_cache(&sink).unwrap_err(), "superseded");
                drop(protocol);
                assert!(!sink.mailbox.assembling());
                assert!(!sink.mailbox.has_payload());
                continue;
            }
            End::Failed => {
                send(
                    &mut protocol,
                    Event::Failed {
                        error: String::from("interrupted"),
                    },
                );
                assert!(!sink.mailbox.assembling());
                assert!(!sink.mailbox.has_payload());
                continue;
            }
            End::LongPath => {
                send(&mut protocol, batch(6, true));
                assert_eq!(progress(), (7 * 1024, 7 * 1023));
                6
            }
            End::Demoted | End::Literal | End::Glob => 5,
        };
        sink.mailbox.decline_assembly();
        protocol.flush_cache(&sink).unwrap();
        for i in 1..=last {
            let Some(IndexResponse::Batch { entries, .. }) = sink.mailbox.try_recv() else {
                panic!("missing replay batch {i}");
            };
            assert_eq!(entries[2].path, req.root.join(format!("r-{i}-2")));
            assert_eq!(entries[0].path, req.root.join("skip-me"));
            if i == 1 && matches!(end, End::Literal | End::Glob) {
                assert_eq!(entries[0].entry_kind(), None);
                assert_eq!(
                    entries[1].entry_kind(),
                    crate::entry::EntryKind::filelist_hint(1)
                );
            }
            if i == 6 {
                assert_eq!(entries[1].path, req.root.join("x".repeat(257)));
            }
        }
        assert!(!sink.mailbox.has_payload());
        assert!(!sink.mailbox.assembling());
    }
}

#[test]
fn tc_235_cache_hit_snapshot_keeps_the_monitored_source() {
    let mut req = request(1);
    req.use_filelist = true;
    let file = IndexSource::FileList(req.root.join("FileList.txt"));
    for selected in [file, IndexSource::Walker] {
        let sink = sink(&req, Arc::new(AtomicBool::new(false)));
        let mut protocol = Protocol::new();
        let mut send = |sequence, event| {
            let frame = Frame {
                shared_root: None,
                version: 1,
                request_id: req.request_id,
                tab_id: req.tab_id,
                sequence,
                event,
            };
            let bytes = serde_json::to_vec(&frame).unwrap();
            protocol.accept(serde_json::from_slice(&bytes).unwrap(), &req, &sink)
        };
        let source = Source::encode(&selected).unwrap();
        send(
            0,
            Event::Started {
                source: source.clone(),
            },
        )
        .unwrap();
        let result = send(
            1,
            Event::Snapshot {
                filelist_from_cache: true,
                warnings: Vec::new(),
                reusable_walker: false,
                walked_root: None,
                source,
                baseline: FileObservation::Unavailable,
                current: FileObservation::Unavailable,
            },
        );
        if selected == IndexSource::Walker {
            assert!(result.is_err());
        } else {
            result.unwrap();
            let snapshot = sink.mailbox.snapshot().unwrap();
            assert!(snapshot.filelist_from_cache);
            assert_eq!(snapshot.source, selected);
        }
    }
}

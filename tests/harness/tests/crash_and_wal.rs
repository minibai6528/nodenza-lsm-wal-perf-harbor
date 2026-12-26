// SPDX-License-Identifier: MIT
use std::fs;
use std::sync::Arc;

use nodenza_lsm::manifest::ManifestState;
use nodenza_lsm::sstable::{sstable_filename, SstableMeta};
use nodenza_lsm::wal::{wal_filename, WAL_MAGIC};
use nodenza_lsm::{DurableFs, EngineMetrics, FaultPoint, FileKind, LsmEngine};
use nodenza_lsm_eval_harness::{fast_test_config, fresh_test_dir};

#[test]
fn test_07_power_loss_preserves_all_acked_wal_writes() {
    let dir = fresh_test_dir("t07");
    let mut cfg = fast_test_config();
    cfg.memtable_max_bytes = 512 * 1024; // stay in WAL/memtable (no flush)

    let metrics = EngineMetrics::new();
    let fs_handle = Arc::new(DurableFs::open_dir(&dir, metrics, true).unwrap());
    let db = LsmEngine::open_with_fs(Arc::clone(&fs_handle), cfg.clone()).unwrap();

    for i in 0..60 {
        db.put(
            format!("dur_{i:03}").as_bytes(),
            format!("payload_{i:03}").as_bytes(),
        )
        .unwrap();
    }
    let snap_metrics = db.metrics();
    assert!(
        snap_metrics.wal_fsyncs_total > 0,
        "durable writes MUST issue real WAL fsyncs"
    );
    drop(db);

    // Truncates any bytes not explicitly synced via DurableFs::sync_file.
    fs_handle.simulate_power_loss().unwrap();

    let recovered = LsmEngine::open(&dir, cfg).unwrap();
    for i in 0..60 {
        assert_eq!(
            recovered.get(format!("dur_{i:03}").as_bytes()).unwrap(),
            Some(format!("payload_{i:03}").into_bytes()),
            "acknowledged write dur_{i:03} lost after power loss"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_08_wal_torn_crc32_tail_truncation() {
    let dir = fresh_test_dir("t08");
    let mut cfg = fast_test_config();
    cfg.memtable_max_bytes = 512 * 1024;

    let fs_handle = Arc::new(DurableFs::open_dir(&dir, EngineMetrics::new(), true).unwrap());
    let db = LsmEngine::open_with_fs(Arc::clone(&fs_handle), cfg.clone()).unwrap();
    for i in 0..20 {
        db.put(format!("t_{i:02}").as_bytes(), format!("v_{i:02}").as_bytes())
            .unwrap();
    }
    drop(db);

    let wal_name = wal_filename(1);
    let clean_len = fs_handle.file_len(&wal_name).unwrap();
    // Append partial/torn frame header + half payload.
    let mut torn = Vec::new();
    torn.extend_from_slice(&WAL_MAGIC.to_le_bytes());
    torn.extend_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
    torn.extend_from_slice(&64u32.to_le_bytes());
    torn.extend_from_slice(b"partial_uncommitted_bytes");
    fs_handle.corrupt_append_torn_tail(&wal_name, &torn).unwrap();
    assert!(fs_handle.file_len(&wal_name).unwrap() > clean_len);

    let recovered = LsmEngine::open(&dir, cfg.clone()).unwrap();
    assert_eq!(
        fs::metadata(dir.join(&wal_name)).unwrap().len(),
        clean_len,
        "torn WAL tail must be truncated cleanly on recovery"
    );
    for i in 0..20 {
        assert_eq!(
            recovered.get(format!("t_{i:02}").as_bytes()).unwrap(),
            Some(format!("v_{i:02}").into_bytes())
        );
    }
    // Subsequent writes after truncation must persist cleanly.
    recovered.put(b"after_trunc", b"ok").unwrap();
    drop(recovered);
    let reopened = LsmEngine::open(&dir, cfg).unwrap();
    assert_eq!(reopened.get(b"after_trunc").unwrap(), Some(b"ok".to_vec()));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_09_wal_corrupted_crc_payload_tail_truncation() {
    let dir = fresh_test_dir("t09");
    let mut cfg = fast_test_config();
    cfg.memtable_max_bytes = 512 * 1024;

    let fs_handle = Arc::new(DurableFs::open_dir(&dir, EngineMetrics::new(), true).unwrap());
    let db = LsmEngine::open_with_fs(Arc::clone(&fs_handle), cfg.clone()).unwrap();
    for i in 0..15 {
        db.put(format!("c_{i:02}").as_bytes(), b"good").unwrap();
    }
    drop(db);

    let wal_name = wal_filename(1);
    let clean_len = fs_handle.file_len(&wal_name).unwrap();
    // Full-length frame with corrupted CRC32 checksum.
    let payload = [0u8; 25];
    let bad_crc = crc32fast::hash(&payload) ^ 0x00FF_0001;
    let mut corrupt_frame = Vec::new();
    corrupt_frame.extend_from_slice(&WAL_MAGIC.to_le_bytes());
    corrupt_frame.extend_from_slice(&bad_crc.to_le_bytes());
    corrupt_frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    corrupt_frame.extend_from_slice(&payload);
    fs_handle
        .corrupt_append_torn_tail(&wal_name, &corrupt_frame)
        .unwrap();

    let recovered = LsmEngine::open(&dir, cfg).unwrap();
    assert_eq!(fs::metadata(dir.join(&wal_name)).unwrap().len(), clean_len);
    for i in 0..15 {
        assert_eq!(
            recovered.get(format!("c_{i:02}").as_bytes()).unwrap(),
            Some(b"good".to_vec())
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_10_fault_before_wal_sync_loses_unacked_keeps_acked() {
    let dir = fresh_test_dir("t10");
    let mut cfg = fast_test_config();
    cfg.memtable_max_bytes = 512 * 1024;

    let fs_handle = Arc::new(DurableFs::open_dir(&dir, EngineMetrics::new(), true).unwrap());
    let db = LsmEngine::open_with_fs(Arc::clone(&fs_handle), cfg.clone()).unwrap();
    for i in 0..10 {
        db.put(format!("ok_{i}").as_bytes(), b"acked").unwrap();
    }
    fs_handle.set_fault(FaultPoint::FailBeforeWalSync);
    let err = db.put(b"unacked_key", b"should_fail");
    assert!(err.is_err(), "put must NOT acknowledge if WAL sync fails");
    drop(db);

    fs_handle.simulate_power_loss().unwrap();
    let recovered = LsmEngine::open(&dir, cfg).unwrap();
    for i in 0..10 {
        assert_eq!(
            recovered.get(format!("ok_{i}").as_bytes()).unwrap(),
            Some(b"acked".to_vec())
        );
    }
    assert_eq!(recovered.get(b"unacked_key").unwrap(), None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_11_fault_before_sst_sync_keeps_manifest_consistent() {
    let dir = fresh_test_dir("t11");
    let mut cfg = fast_test_config();
    cfg.memtable_max_bytes = 512 * 1024;

    let fs_handle = Arc::new(DurableFs::open_dir(&dir, EngineMetrics::new(), true).unwrap());
    let db = LsmEngine::open_with_fs(Arc::clone(&fs_handle), cfg.clone()).unwrap();
    for i in 0..20 {
        db.put(format!("f1_{i:02}").as_bytes(), b"flushed").unwrap();
    }
    db.flush().unwrap();

    for i in 0..20 {
        db.put(format!("f2_{i:02}").as_bytes(), b"wal_only").unwrap();
    }
    fs_handle.set_fault(FaultPoint::FailBeforeSstSync);
    assert!(db.flush().is_err(), "flush must fail when SST sync faults");
    drop(db);

    fs_handle.simulate_power_loss().unwrap();
    let recovered = LsmEngine::open(&dir, cfg).unwrap();
    for i in 0..20 {
        assert_eq!(
            recovered.get(format!("f1_{i:02}").as_bytes()).unwrap(),
            Some(b"flushed".to_vec())
        );
        assert_eq!(
            recovered.get(format!("f2_{i:02}").as_bytes()).unwrap(),
            Some(b"wal_only".to_vec())
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_12_manifest_refuses_unsynced_sstable_and_detects_corruption() {
    let dir = fresh_test_dir("t12");
    let fs_handle = Arc::new(DurableFs::open_dir(&dir, EngineMetrics::new(), true).unwrap());

    // Create an unsynced SSTable file and verify ManifestState::commit rejects it.
    let sst_rel = sstable_filename(99);
    fs_handle
        .write_new(&sst_rel, FileKind::Sstable, b"unsynced_data")
        .unwrap();
    let mut manifest = ManifestState::default();
    manifest.levels[0].push(SstableMeta {
        id: 99,
        level: 0,
        file_size: 13,
        entry_count: 1,
        min_key: b"a".to_vec(),
        max_key: b"a".to_vec(),
        min_seq: 1,
        max_seq: 1,
    });
    assert!(
        manifest.commit(&fs_handle).is_err(),
        "manifest must refuse commit referencing unsynced SSTable"
    );

    // Also test corrupt SSTable data block detection.
    let dir2 = fresh_test_dir("t12b");
    let db = LsmEngine::open(&dir2, fast_test_config()).unwrap();
    db.put(b"corrupt_me", b"value_12345").unwrap();
    db.flush().unwrap();
    drop(db);

    let sst_path = dir2.join(sstable_filename(1));
    let mut bytes = fs::read(&sst_path).unwrap();
    bytes[6] ^= 0xFF; // flip data block byte
    fs::write(&sst_path, &bytes).unwrap();

    let reopened = LsmEngine::open(&dir2, fast_test_config()).unwrap();
    assert!(
        reopened.get(b"corrupt_me").is_err(),
        "corrupted SSTable block must fail CRC32 check"
    );
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&dir2);
}

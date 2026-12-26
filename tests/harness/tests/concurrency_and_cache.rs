// SPDX-License-Identifier: MIT
use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Barrier};
use std::thread;

use nodenza_lsm::{DurableFs, EngineMetrics, LsmEngine};
use nodenza_lsm_eval_harness::{fast_test_config, fresh_test_dir};

#[test]
fn test_19_concurrent_group_commit_durability_after_crash() {
    let dir = fresh_test_dir("t19");
    let mut cfg = fast_test_config();
    cfg.memtable_max_bytes = 512 * 1024;
    let fs_handle = Arc::new(DurableFs::open_dir(&dir, EngineMetrics::new(), true).unwrap());
    let db = LsmEngine::open_with_fs(Arc::clone(&fs_handle), cfg.clone()).unwrap();

    let threads = 16usize;
    let per_thread = 25usize;
    let barrier = Arc::new(Barrier::new(threads));
    thread::scope(|s| {
        for tid in 0..threads {
            let b = Arc::clone(&barrier);
            let eng = db.clone();
            s.spawn(move || {
                b.wait();
                for j in 0..per_thread {
                    let k = format!("mt_{tid:02}_{j:03}");
                    let v = format!("val_{tid:02}_{j:03}");
                    eng.put(k.as_bytes(), v.as_bytes()).unwrap();
                }
            });
        }
    });
    assert!(db.metrics().wal_fsyncs_total > 0);
    drop(db);

    fs_handle.simulate_power_loss().unwrap();
    let recovered = LsmEngine::open(&dir, cfg).unwrap();
    for tid in 0..threads {
        for j in 0..per_thread {
            let k = format!("mt_{tid:02}_{j:03}");
            let v = format!("val_{tid:02}_{j:03}");
            assert_eq!(
                recovered.get(k.as_bytes()).unwrap(),
                Some(v.into_bytes()),
                "concurrent acked write {k} lost after power loss"
            );
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_20_concurrent_writers_and_range_scans_no_stale_or_enoent() {
    let dir = fresh_test_dir("t20");
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();
    for i in 0..100 {
        db.put(format!("cw_{i:03}").as_bytes(), b"init_payload_0123456789")
            .unwrap();
    }
    db.flush().unwrap();

    let barrier = Arc::new(Barrier::new(10));
    thread::scope(|s| {
        for wid in 0..6usize {
            let b = Arc::clone(&barrier);
            let eng = db.clone();
            s.spawn(move || {
                b.wait();
                for step in 0..80usize {
                    let idx = (wid * 17 + step * 7) % 100;
                    let k = format!("cw_{idx:03}");
                    if step % 9 == 0 {
                        eng.delete(k.as_bytes()).unwrap();
                    } else {
                        let v = format!("w{wid}_s{step:03}_payload_0123456789abcdef");
                        eng.put(k.as_bytes(), v.as_bytes()).unwrap();
                    }
                }
            });
        }
        for _rid in 0..4usize {
            let b = Arc::clone(&barrier);
            let eng = db.clone();
            s.spawn(move || {
                b.wait();
                for _ in 0..60 {
                    let snap = eng.snapshot();
                    let rows = snap.scan(b"cw_000", b"cw_999").unwrap();
                    for pair in rows.windows(2) {
                        assert!(pair[0].0 < pair[1].0, "concurrent scan not strictly sorted");
                    }
                    if let Some((k, v)) = rows.first() {
                        assert_eq!(snap.get(k).unwrap(), Some(v.clone()));
                    }
                }
            });
        }
    });
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_21_block_cache_invalidation_on_overwrite_and_compaction() {
    let dir = fresh_test_dir("t21");
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();

    for i in 0..80 {
        db.put(format!("ci_{i:03}").as_bytes(), b"version_one_payload")
            .unwrap();
    }
    db.flush().unwrap();
    // Warm reads to populate block cache.
    for i in 0..80 {
        assert_eq!(
            db.get(format!("ci_{i:03}").as_bytes()).unwrap(),
            Some(b"version_one_payload".to_vec())
        );
    }

    for i in 0..80 {
        db.put(format!("ci_{i:03}").as_bytes(), b"version_two_payload")
            .unwrap();
    }
    db.flush().unwrap();
    db.compact().unwrap();

    for i in 0..80 {
        assert_eq!(
            db.get(format!("ci_{i:03}").as_bytes()).unwrap(),
            Some(b"version_two_payload".to_vec()),
            "stale block cache entry observed after compaction"
        );
    }
    let rows = db.scan(b"ci_000", b"ci_999").unwrap();
    assert_eq!(rows.len(), 80);
    assert!(rows.iter().all(|(_, v)| v == b"version_two_payload"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_22_multi_snapshot_stripe_compaction_correctness() {
    let dir = fresh_test_dir("t22");
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();

    db.put(b"ms", b"v1").unwrap();
    db.flush().unwrap();
    let s1 = db.snapshot();

    db.put(b"ms", b"v2").unwrap();
    db.flush().unwrap();
    let s2 = db.snapshot();

    db.delete(b"ms").unwrap();
    db.flush().unwrap();
    let s3 = db.snapshot();

    db.put(b"ms", b"v4").unwrap();
    db.flush().unwrap();
    db.compact().unwrap();

    assert_eq!(s1.get(b"ms").unwrap(), Some(b"v1".to_vec()));
    assert_eq!(s2.get(b"ms").unwrap(), Some(b"v2".to_vec()));
    assert_eq!(s3.get(b"ms").unwrap(), None);
    assert_eq!(db.get(b"ms").unwrap(), Some(b"v4".to_vec()));

    // Drop middle snapshot first, re-compact, verify s1 and s3 intact.
    drop(s2);
    db.compact().unwrap();
    assert_eq!(s1.get(b"ms").unwrap(), Some(b"v1".to_vec()));
    assert_eq!(s3.get(b"ms").unwrap(), None);
    drop(s1);
    db.compact().unwrap();
    assert_eq!(s3.get(b"ms").unwrap(), None);
    assert_eq!(db.get(b"ms").unwrap(), Some(b"v4".to_vec()));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_23_reopen_loads_sstable_blocks_and_preserves_deletes() {
    let dir = fresh_test_dir("t23");
    {
        let db = LsmEngine::open(&dir, fast_test_config()).unwrap();
        for i in 0..100 {
            db.put(format!("ro_{i:03}").as_bytes(), b"cold_disk_value_123456")
                .unwrap();
        }
        db.flush().unwrap();
        for i in 0..25 {
            db.delete(format!("ro_{i:03}").as_bytes()).unwrap();
        }
        db.flush().unwrap();
    }

    let reopened = LsmEngine::open(&dir, fast_test_config()).unwrap();
    for i in 25..100 {
        assert_eq!(
            reopened.get(format!("ro_{i:03}").as_bytes()).unwrap(),
            Some(b"cold_disk_value_123456".to_vec())
        );
    }
    for i in 0..25 {
        assert_eq!(reopened.get(format!("ro_{i:03}").as_bytes()).unwrap(), None);
    }
    assert!(
        reopened.metrics().sstable_block_reads_total > 0,
        "cold reopen hits must read real SSTable data blocks from disk"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_24_stress_random_model_equivalence() {
    let dir = fresh_test_dir("t24");
    let cfg = fast_test_config();
    let mut fs_handle = Arc::new(DurableFs::open_dir(&dir, EngineMetrics::new(), true).unwrap());
    let mut db = LsmEngine::open_with_fs(Arc::clone(&fs_handle), cfg.clone()).unwrap();
    let mut model: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();

    let mut state = 771_122u64;
    let mut next_u64 = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };

    for step in 0..1_200usize {
        let r = next_u64();
        let key_idx = (r % 180) as usize;
        let key = format!("rk_{key_idx:03}").into_bytes();
        match (r >> 16) % 10 {
            0..=4 => {
                let val = format!("v_{step}_{key_idx}_padding_0123456789").into_bytes();
                db.put(&key, &val).unwrap();
                model.insert(key, val);
            }
            5..=6 => {
                db.delete(&key).unwrap();
                model.remove(&key);
            }
            7..=8 => {
                assert_eq!(db.get(&key).unwrap(), model.get(&key).cloned());
            }
            _ => {
                let lo = (key_idx).min(150);
                let hi = lo + 25;
                let s = format!("rk_{lo:03}").into_bytes();
                let e = format!("rk_{hi:03}").into_bytes();
                let expected: Vec<(Vec<u8>, Vec<u8>)> = model
                    .range(s.clone()..e.clone())
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                assert_eq!(db.scan(&s, &e).unwrap(), expected);
            }
        }
        if step > 0 && step % 400 == 0 {
            drop(db);
            fs_handle.simulate_power_loss().unwrap();
            fs_handle = Arc::new(DurableFs::open_dir(&dir, EngineMetrics::new(), true).unwrap());
            db = LsmEngine::open_with_fs(Arc::clone(&fs_handle), cfg.clone()).unwrap();
        }
    }

    let expected_all: Vec<(Vec<u8>, Vec<u8>)> = model.into_iter().collect();
    assert_eq!(db.scan(b"rk_000", b"rk_999").unwrap(), expected_all);
    let _ = fs::remove_dir_all(&dir);
}

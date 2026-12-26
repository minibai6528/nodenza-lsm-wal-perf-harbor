// SPDX-License-Identifier: MIT
use std::collections::BTreeMap;
use std::fs;

use nodenza_lsm::LsmEngine;
use nodenza_lsm_eval_harness::{fast_test_config, fresh_test_dir};

#[test]
fn test_13_snapshot_isolation_reads_and_scans() {
    let dir = fresh_test_dir("t13");
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();

    db.put(b"a", b"v1").unwrap();
    db.put(b"b", b"v1").unwrap();
    let s1 = db.snapshot();

    db.put(b"a", b"v2").unwrap();
    db.delete(b"b").unwrap();
    db.put(b"c", b"v2").unwrap();
    let s2 = db.snapshot();

    db.put(b"a", b"v3").unwrap();
    db.flush().unwrap();

    assert_eq!(s1.get(b"a").unwrap(), Some(b"v1".to_vec()));
    assert_eq!(s1.get(b"b").unwrap(), Some(b"v1".to_vec()));
    assert_eq!(s1.get(b"c").unwrap(), None);
    assert_eq!(
        s1.scan(b"a", b"z").unwrap(),
        vec![(b"a".to_vec(), b"v1".to_vec()), (b"b".to_vec(), b"v1".to_vec())]
    );

    assert_eq!(s2.get(b"a").unwrap(), Some(b"v2".to_vec()));
    assert_eq!(s2.get(b"b").unwrap(), None);
    assert_eq!(s2.get(b"c").unwrap(), Some(b"v2".to_vec()));
    assert_eq!(
        s2.scan(b"a", b"z").unwrap(),
        vec![(b"a".to_vec(), b"v2".to_vec()), (b"c".to_vec(), b"v2".to_vec())]
    );

    assert_eq!(db.get(b"a").unwrap(), Some(b"v3".to_vec()));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_14_snapshot_retains_overwritten_versions_across_compaction() {
    let dir = fresh_test_dir("t14");
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();

    for i in 0..40 {
        db.put(format!("k_{i:02}").as_bytes(), b"old_val").unwrap();
    }
    db.flush().unwrap();
    let snap = db.snapshot();

    for gen in 1..=4 {
        for i in 0..40 {
            db.put(
                format!("k_{i:02}").as_bytes(),
                format!("new_val_{gen}").as_bytes(),
            )
            .unwrap();
        }
        db.flush().unwrap();
        db.compact().unwrap();
    }

    for i in 0..40 {
        assert_eq!(
            snap.get(format!("k_{i:02}").as_bytes()).unwrap(),
            Some(b"old_val".to_vec())
        );
        assert_eq!(
            db.get(format!("k_{i:02}").as_bytes()).unwrap(),
            Some(b"new_val_4".to_vec())
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_15_snapshot_retains_tombstone_preventing_resurrection() {
    let dir = fresh_test_dir("t15");
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();

    for i in 0..30 {
        db.put(format!("del_{i:02}").as_bytes(), b"alive_v1").unwrap();
    }
    db.flush().unwrap();
    db.compact().unwrap();

    let snap_alive = db.snapshot();
    for i in 0..30 {
        db.delete(format!("del_{i:02}").as_bytes()).unwrap();
    }
    db.flush().unwrap();
    db.compact().unwrap();

    // Active snapshot must still observe alive_v1, while latest must observe None.
    for i in 0..30 {
        let k = format!("del_{i:02}");
        assert_eq!(
            snap_alive.get(k.as_bytes()).unwrap(),
            Some(b"alive_v1".to_vec())
        );
        assert_eq!(
            db.get(k.as_bytes()).unwrap(),
            None,
            "tombstone must remain intact above older version while snapshot active"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_16_tombstone_gc_after_snapshot_release() {
    let dir = fresh_test_dir("t16");
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();

    for i in 0..80 {
        db.put(format!("gc_{i:03}").as_bytes(), &[0x78u8; 80]).unwrap();
    }
    db.flush().unwrap();
    let snap = db.snapshot();

    for i in 0..70 {
        db.delete(format!("gc_{i:03}").as_bytes()).unwrap();
    }
    db.flush().unwrap();
    db.compact().unwrap();
    assert_eq!(snap.get(b"gc_000").unwrap(), Some(vec![0x78u8; 80]));
    drop(snap);

    db.compact().unwrap();
    for i in 0..70 {
        assert_eq!(db.get(format!("gc_{i:03}").as_bytes()).unwrap(), None);
    }
    for i in 70..80 {
        assert_eq!(
            db.get(format!("gc_{i:03}").as_bytes()).unwrap(),
            Some(vec![0x78u8; 80])
        );
    }
    drop(db);

    let reopened = LsmEngine::open(&dir, fast_test_config()).unwrap();
    assert_eq!(reopened.scan(b"gc_000", b"gc_999").unwrap().len(), 10);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_17_bloom_filter_indexes_tombstones_no_resurrection() {
    let dir = fresh_test_dir("t17");
    let mut cfg = fast_test_config();
    cfg.l0_compaction_trigger = 10; // keep tombstone SSTable in L0 above L1!

    let db = LsmEngine::open(&dir, cfg.clone()).unwrap();
    for i in 0..200 {
        db.put(
            format!("bt_{i:04}").as_bytes(),
            format!("live_{i:04}").as_bytes(),
        )
        .unwrap();
    }
    db.flush().unwrap();
    db.compact().unwrap(); // pushes live keys to L1

    for i in 0..100 {
        db.delete(format!("bt_{i:04}").as_bytes()).unwrap();
    }
    db.flush().unwrap(); // tombstones live in L0 SSTable with Bloom filter

    for i in 0..100 {
        assert_eq!(
            db.get(format!("bt_{i:04}").as_bytes()).unwrap(),
            None,
            "tombstone omitted from Bloom filter resurrected deleted key bt_{i:04}"
        );
    }
    for i in 100..200 {
        assert_eq!(
            db.get(format!("bt_{i:04}").as_bytes()).unwrap(),
            Some(format!("live_{i:04}").into_bytes())
        );
    }

    drop(db);
    let reopened = LsmEngine::open(&dir, cfg).unwrap();
    for i in 0..100 {
        assert_eq!(
            reopened.get(format!("bt_{i:04}").as_bytes()).unwrap(),
            None,
            "reopened Bloom filter resurrected deleted key bt_{i:04}"
        );
    }
    for i in 100..200 {
        assert_eq!(
            reopened.get(format!("bt_{i:04}").as_bytes()).unwrap(),
            Some(format!("live_{i:04}").into_bytes())
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_18_leveled_compaction_global_key_order_and_persistence() {
    let dir = fresh_test_dir("t18");
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();
    let mut model: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();

    for round in 0..8usize {
        for i in 0..120usize {
            let key = format!("ord_{:04}", (i * 37 + round * 13) % 250).into_bytes();
            if (i + round) % 5 == 0 {
                db.delete(&key).unwrap();
                model.remove(&key);
            } else {
                let val = format!("r{round}_i{i}_payload_0123456789abcdef").into_bytes();
                db.put(&key, &val).unwrap();
                model.insert(key, val);
            }
        }
    }

    let expected: Vec<(Vec<u8>, Vec<u8>)> = model.into_iter().collect();
    assert_eq!(db.scan(b"ord_", b"ord_zzzz").unwrap(), expected);
    drop(db);

    let reopened = LsmEngine::open(&dir, fast_test_config()).unwrap();
    assert_eq!(reopened.scan(b"ord_", b"ord_zzzz").unwrap(), expected);
    let _ = fs::remove_dir_all(&dir);
}

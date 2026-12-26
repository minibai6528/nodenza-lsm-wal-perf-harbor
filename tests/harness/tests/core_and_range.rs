// SPDX-License-Identifier: MIT
use std::fs;

use nodenza_lsm::LsmEngine;
use nodenza_lsm_eval_harness::{fast_test_config, fresh_test_dir};

#[test]
fn test_01_basic_put_get_overwrite_delete() {
    let dir = fresh_test_dir("t01");
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();

    assert_eq!(db.get(b"missing").unwrap(), None);
    db.put(b"k1", b"v1").unwrap();
    db.put(b"k2", b"v2").unwrap();
    assert_eq!(db.get(b"k1").unwrap(), Some(b"v1".to_vec()));

    db.put(b"k1", b"v1_updated").unwrap();
    assert_eq!(db.get(b"k1").unwrap(), Some(b"v1_updated".to_vec()));

    db.flush().unwrap();
    assert_eq!(db.get(b"k1").unwrap(), Some(b"v1_updated".to_vec()));

    db.delete(b"k1").unwrap();
    assert_eq!(db.get(b"k1").unwrap(), None);
    db.flush().unwrap();
    assert_eq!(db.get(b"k1").unwrap(), None);

    db.put(b"k1", b"v1_reborn").unwrap();
    assert_eq!(db.get(b"k1").unwrap(), Some(b"v1_reborn".to_vec()));
    assert_eq!(db.get(b"k2").unwrap(), Some(b"v2".to_vec()));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_02_empty_and_binary_keys_values() {
    let dir = fresh_test_dir("t02");
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();

    let big_val = vec![0xABu8; 6_000];
    db.put(b"", b"empty_key_val").unwrap();
    db.put(b"empty_val_key", b"").unwrap();
    db.put(&[0x00, 0xFF, 0x01, 0xFE], &big_val).unwrap();
    db.put(b"prefix", b"short").unwrap();
    db.put(b"prefix_longer", b"long").unwrap();
    db.flush().unwrap();

    drop(db);
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();
    assert_eq!(db.get(b"").unwrap(), Some(b"empty_key_val".to_vec()));
    assert_eq!(db.get(b"empty_val_key").unwrap(), Some(Vec::new()));
    assert_eq!(db.get(&[0x00, 0xFF, 0x01, 0xFE]).unwrap(), Some(big_val));
    assert_eq!(db.get(b"prefix").unwrap(), Some(b"short".to_vec()));
    assert_eq!(db.get(b"prefix_longer").unwrap(), Some(b"long".to_vec()));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_03_range_scan_bounds_and_order() {
    let dir = fresh_test_dir("t03");
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();

    for i in (0..60).rev() {
        let k = format!("k_{i:03}");
        let v = format!("v_{i:03}");
        db.put(k.as_bytes(), v.as_bytes()).unwrap();
        if i % 20 == 0 {
            db.flush().unwrap();
        }
    }

    assert!(db.scan(b"k_020", b"k_020").unwrap().is_empty());
    assert!(db.scan(b"k_030", b"k_010").unwrap().is_empty());

    let rows = db.scan(b"k_010", b"k_025").unwrap();
    assert_eq!(rows.len(), 15);
    for (offset, (k, v)) in rows.iter().enumerate() {
        let idx = 10 + offset;
        assert_eq!(k, format!("k_{idx:03}").as_bytes());
        assert_eq!(v, format!("v_{idx:03}").as_bytes());
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_04_range_scan_hides_tombstones_and_older_versions() {
    let dir = fresh_test_dir("t04");
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();

    for i in 0..30 {
        db.put(format!("r_{i:02}").as_bytes(), b"gen1").unwrap();
    }
    db.flush().unwrap();

    for i in (0..30).step_by(2) {
        db.delete(format!("r_{i:02}").as_bytes()).unwrap();
    }
    db.flush().unwrap();

    for i in (1..30).step_by(2) {
        db.put(format!("r_{i:02}").as_bytes(), b"gen2").unwrap();
    }

    let rows = db.scan(b"r_00", b"r_99").unwrap();
    assert_eq!(rows.len(), 15);
    for (idx, (k, v)) in rows.into_iter().enumerate() {
        let expected_i = idx * 2 + 1;
        assert_eq!(k, format!("r_{expected_i:02}").as_bytes());
        assert_eq!(v, b"gen2");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_05_flush_and_reopen_persistence() {
    let dir = fresh_test_dir("t05");
    {
        let db = LsmEngine::open(&dir, fast_test_config()).unwrap();
        for i in 0..120 {
            db.put(
                format!("p_{i:04}").as_bytes(),
                format!("val_{i:04}").as_bytes(),
            )
            .unwrap();
        }
        db.flush().unwrap();
        for i in 0..40 {
            db.delete(format!("p_{i:04}").as_bytes()).unwrap();
        }
        db.flush().unwrap();
    }

    let reopened = LsmEngine::open(&dir, fast_test_config()).unwrap();
    for i in 0..40 {
        assert_eq!(reopened.get(format!("p_{i:04}").as_bytes()).unwrap(), None);
    }
    for i in 40..120 {
        assert_eq!(
            reopened.get(format!("p_{i:04}").as_bytes()).unwrap(),
            Some(format!("val_{i:04}").into_bytes())
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_06_put_batch_atomicity_and_ordering() {
    let dir = fresh_test_dir("t06");
    let db = LsmEngine::open(&dir, fast_test_config()).unwrap();

    let batch1: Vec<(Vec<u8>, Option<Vec<u8>>)> = (0..25)
        .map(|i| (format!("b_{i:02}").into_bytes(), Some(format!("v1_{i:02}").into_bytes())))
        .collect();
    db.put_batch(&batch1).unwrap();

    let batch2 = vec![
        (b"b_05".to_vec(), Some(b"v2_05".to_vec())),
        (b"b_06".to_vec(), None),
        (b"b_07".to_vec(), Some(b"v2_07".to_vec())),
    ];
    db.put_batch(&batch2).unwrap();
    drop(db);

    let reopened = LsmEngine::open(&dir, fast_test_config()).unwrap();
    assert_eq!(reopened.get(b"b_05").unwrap(), Some(b"v2_05".to_vec()));
    assert_eq!(reopened.get(b"b_06").unwrap(), None);
    assert_eq!(reopened.get(b"b_07").unwrap(), Some(b"v2_07".to_vec()));
    assert_eq!(reopened.get(b"b_24").unwrap(), Some(b"v1_24".to_vec()));
    let _ = fs::remove_dir_all(&dir);
}

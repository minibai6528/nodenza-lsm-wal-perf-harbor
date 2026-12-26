// SPDX-License-Identifier: MIT
//! Shared helpers for hidden evaluation integration tests.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use nodenza_lsm::LsmConfig;

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn fresh_test_dir(tag: &str) -> PathBuf {
    let n = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "nodenza_eval_{tag}_{}_{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test dir");
    dir
}

pub fn fast_test_config() -> LsmConfig {
    LsmConfig {
        memtable_max_bytes: 4 * 1024,
        l0_compaction_trigger: 3,
        target_sstable_bytes: 8 * 1024,
        level_max_bytes_base: 32 * 1024,
        block_cache_capacity: 32,
        bloom_bits_per_key: 12,
        wal_group_commit_max_batch: 16,
        wal_group_commit_delay_us: 300,
        os_fsync: true,
    }
}

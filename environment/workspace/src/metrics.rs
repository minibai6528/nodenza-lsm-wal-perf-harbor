// SPDX-License-Identifier: MIT
//! Deterministic engine counters and JSON snapshot formatting.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::clock::{bump_thread_sst_probes, thread_sst_probes_now, VirtualClock};

#[derive(Debug)]
pub struct EngineMetrics {
    pub clock: Arc<VirtualClock>,
    point_gets_total: AtomicU64,
    point_hits_total: AtomicU64,
    point_misses_total: AtomicU64,
    sstable_probes_total: AtomicU64,
    sstable_probes_on_hit: AtomicU64,
    sstable_probes_on_miss: AtomicU64,
    sstable_block_reads_total: AtomicU64,
    acked_writes_total: AtomicU64,
    wal_fsyncs_total: AtomicU64,
    wal_bytes_written: AtomicU64,
    sst_fsyncs_total: AtomicU64,
    manifest_fsyncs_total: AtomicU64,
    flush_bytes_written: AtomicU64,
    compaction_bytes_written: AtomicU64,
    compaction_runs: AtomicU64,
    lock_acquisitions_total: AtomicU64,
    lock_hold_samples: Mutex<Vec<u64>>,
}

impl EngineMetrics {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            clock: Arc::new(VirtualClock::new()),
            point_gets_total: AtomicU64::new(0),
            point_hits_total: AtomicU64::new(0),
            point_misses_total: AtomicU64::new(0),
            sstable_probes_total: AtomicU64::new(0),
            sstable_probes_on_hit: AtomicU64::new(0),
            sstable_probes_on_miss: AtomicU64::new(0),
            sstable_block_reads_total: AtomicU64::new(0),
            acked_writes_total: AtomicU64::new(0),
            wal_fsyncs_total: AtomicU64::new(0),
            wal_bytes_written: AtomicU64::new(0),
            sst_fsyncs_total: AtomicU64::new(0),
            manifest_fsyncs_total: AtomicU64::new(0),
            flush_bytes_written: AtomicU64::new(0),
            compaction_bytes_written: AtomicU64::new(0),
            compaction_runs: AtomicU64::new(0),
            lock_acquisitions_total: AtomicU64::new(0),
            lock_hold_samples: Mutex::new(Vec::with_capacity(8192)),
        })
    }

    pub fn thread_sst_probes(&self) -> u64 {
        thread_sst_probes_now()
    }

    pub fn record_sstable_block_read(&self) {
        self.sstable_block_reads_total
            .fetch_add(1, Ordering::Relaxed);
        bump_thread_sst_probes();
    }

    pub fn record_point_get(&self, is_hit: bool, probes: u64) {
        self.point_gets_total.fetch_add(1, Ordering::Relaxed);
        self.sstable_probes_total
            .fetch_add(probes, Ordering::Relaxed);
        if is_hit {
            self.point_hits_total.fetch_add(1, Ordering::Relaxed);
            self.sstable_probes_on_hit
                .fetch_add(probes, Ordering::Relaxed);
        } else {
            self.point_misses_total.fetch_add(1, Ordering::Relaxed);
            self.sstable_probes_on_miss
                .fetch_add(probes, Ordering::Relaxed);
        }
    }

    pub fn record_acked_writes(&self, n: u64) {
        self.acked_writes_total.fetch_add(n, Ordering::Relaxed);
    }
    pub fn record_wal_bytes(&self, b: u64) {
        self.wal_bytes_written.fetch_add(b, Ordering::Relaxed);
    }
    pub fn record_wal_fsync(&self) {
        self.wal_fsyncs_total.fetch_add(1, Ordering::Relaxed);
    }
    pub fn record_sst_fsync(&self) {
        self.sst_fsyncs_total.fetch_add(1, Ordering::Relaxed);
    }
    pub fn record_manifest_fsync(&self) {
        self.manifest_fsyncs_total.fetch_add(1, Ordering::Relaxed);
    }
    pub fn record_flush_bytes(&self, b: u64) {
        self.flush_bytes_written.fetch_add(b, Ordering::Relaxed);
    }
    pub fn record_compaction_bytes(&self, b: u64) {
        self.compaction_bytes_written
            .fetch_add(b, Ordering::Relaxed);
    }
    pub fn record_compaction_run(&self) {
        self.compaction_runs.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_lock_hold(&self, ticks: u64) {
        self.lock_acquisitions_total.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut guard) = self.lock_hold_samples.lock() {
            guard.push(ticks.max(1));
        }
    }

    pub fn snapshot(&self) -> MetricsSnapshot {
        let gets = self.point_gets_total.load(Ordering::Relaxed);
        let hits = self.point_hits_total.load(Ordering::Relaxed);
        let misses = self.point_misses_total.load(Ordering::Relaxed);
        let probes = self.sstable_probes_total.load(Ordering::Relaxed);
        let probes_hit = self.sstable_probes_on_hit.load(Ordering::Relaxed);
        let probes_miss = self.sstable_probes_on_miss.load(Ordering::Relaxed);
        let acked = self.acked_writes_total.load(Ordering::Relaxed);
        let wal_fsyncs = self.wal_fsyncs_total.load(Ordering::Relaxed);
        let flush_b = self.flush_bytes_written.load(Ordering::Relaxed);
        let compact_b = self.compaction_bytes_written.load(Ordering::Relaxed);

        let (p50, p99, max_hold) = match self.lock_hold_samples.lock() {
            Ok(s) if !s.is_empty() => {
                let mut v = s.clone();
                v.sort_unstable();
                let n = v.len();
                (v[(n - 1) * 50 / 100], v[(n - 1) * 99 / 100], v[n - 1])
            }
            _ => (0, 0, 0),
        };

        MetricsSnapshot {
            point_gets_total: gets,
            point_hits_total: hits,
            point_misses_total: misses,
            sstable_probes_total: probes,
            sstable_probes_on_hit: probes_hit,
            sstable_probes_on_miss: probes_miss,
            sstable_block_reads_total: self.sstable_block_reads_total.load(Ordering::Relaxed),
            sstable_probes_per_miss: ratio(probes_miss, misses),
            sstable_probes_per_hit: ratio(probes_hit, hits),
            acked_writes_total: acked,
            wal_fsyncs_total: wal_fsyncs,
            wal_bytes_written: self.wal_bytes_written.load(Ordering::Relaxed),
            wal_fsyncs_per_ack: ratio(wal_fsyncs, acked),
            sst_fsyncs_total: self.sst_fsyncs_total.load(Ordering::Relaxed),
            manifest_fsyncs_total: self.manifest_fsyncs_total.load(Ordering::Relaxed),
            flush_bytes_written: flush_b,
            compaction_bytes_written: compact_b,
            compaction_runs: self.compaction_runs.load(Ordering::Relaxed),
            compaction_write_amp: ratio(flush_b + compact_b, flush_b),
            lock_acquisitions_total: self.lock_acquisitions_total.load(Ordering::Relaxed),
            p50_lock_hold_ticks: p50,
            p99_lock_hold_ticks: p99,
            max_lock_hold_ticks: max_hold,
            virtual_ticks_total: self.clock.global_now(),
        }
    }
}

fn ratio(num: u64, den: u64) -> f64 {
    if den > 0 {
        num as f64 / den as f64
    } else {
        0.0
    }
}

#[derive(Debug, Clone)]
pub struct MetricsSnapshot {
    pub point_gets_total: u64,
    pub point_hits_total: u64,
    pub point_misses_total: u64,
    pub sstable_probes_total: u64,
    pub sstable_probes_on_hit: u64,
    pub sstable_probes_on_miss: u64,
    pub sstable_block_reads_total: u64,
    pub sstable_probes_per_miss: f64,
    pub sstable_probes_per_hit: f64,
    pub acked_writes_total: u64,
    pub wal_fsyncs_total: u64,
    pub wal_bytes_written: u64,
    pub wal_fsyncs_per_ack: f64,
    pub sst_fsyncs_total: u64,
    pub manifest_fsyncs_total: u64,
    pub flush_bytes_written: u64,
    pub compaction_bytes_written: u64,
    pub compaction_runs: u64,
    pub compaction_write_amp: f64,
    pub lock_acquisitions_total: u64,
    pub p50_lock_hold_ticks: u64,
    pub p99_lock_hold_ticks: u64,
    pub max_lock_hold_ticks: u64,
    pub virtual_ticks_total: u64,
}

impl MetricsSnapshot {
    pub fn to_json_fields(&self) -> String {
        format!(
            concat!(
                "  \"point_gets_total\": {},\n  \"point_hits_total\": {},\n  \"point_misses_total\": {},\n",
                "  \"sstable_probes_total\": {},\n  \"sstable_probes_on_hit\": {},\n  \"sstable_probes_on_miss\": {},\n",
                "  \"sstable_block_reads_total\": {},\n  \"sstable_probes_per_miss\": {:.6},\n  \"sstable_probes_per_hit\": {:.6},\n",
                "  \"acked_writes_total\": {},\n  \"wal_fsyncs_total\": {},\n  \"wal_bytes_written\": {},\n",
                "  \"wal_fsyncs_per_ack\": {:.6},\n  \"sst_fsyncs_total\": {},\n  \"manifest_fsyncs_total\": {},\n",
                "  \"flush_bytes_written\": {},\n  \"compaction_bytes_written\": {},\n  \"compaction_runs\": {},\n",
                "  \"compaction_write_amp\": {:.6},\n  \"lock_acquisitions_total\": {},\n  \"p50_lock_hold_ticks\": {},\n",
                "  \"p99_lock_hold_ticks\": {},\n  \"max_lock_hold_ticks\": {},\n  \"virtual_ticks_total\": {}"
            ),
            self.point_gets_total, self.point_hits_total, self.point_misses_total,
            self.sstable_probes_total, self.sstable_probes_on_hit, self.sstable_probes_on_miss,
            self.sstable_block_reads_total, self.sstable_probes_per_miss, self.sstable_probes_per_hit,
            self.acked_writes_total, self.wal_fsyncs_total, self.wal_bytes_written,
            self.wal_fsyncs_per_ack, self.sst_fsyncs_total, self.manifest_fsyncs_total,
            self.flush_bytes_written, self.compaction_bytes_written, self.compaction_runs,
            self.compaction_write_amp, self.lock_acquisitions_total, self.p50_lock_hold_ticks,
            self.p99_lock_hold_ticks, self.max_lock_hold_ticks, self.virtual_ticks_total,
        )
    }
}

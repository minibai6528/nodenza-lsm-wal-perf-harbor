// SPDX-License-Identifier: MIT
//! LSM-tree storage engine public API.
//! Baseline holds a coarse lock across WAL sync, reads, flushes, and compaction.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use crate::clock::{TrackedMutex, TICKS_MEM_OP};
use crate::compaction::{run_full_compaction, TableList};
use crate::durable_fs::DurableFs;
use crate::manifest::{ManifestState, NUM_LEVELS};
use crate::memtable::MemTable;
use crate::metrics::{EngineMetrics, MetricsSnapshot};
use crate::sstable::{sstable_filename, SstableBuilder, SstableReader};
use crate::wal::{recover_wal_segments, wal_filename, WalWriter};
use crate::{EntryKind, InternalEntry, LsmConfig, Result, SeqNo, SnapshotId};

struct EngineState {
    active_mem: MemTable,
    levels: Vec<TableList>,
    next_sst_id: u64,
    active_wal_id: u64,
    next_wal_id: u64,
    min_wal_id: u64,
    last_seq: SeqNo,
    next_snapshot_id: SnapshotId,
    active_snapshots: BTreeMap<SnapshotId, SeqNo>,
}

struct LsmInner {
    fs: Arc<DurableFs>,
    metrics: Arc<EngineMetrics>,
    config: LsmConfig,
    state: TrackedMutex<EngineState>,
}

#[derive(Clone)]
pub struct LsmEngine {
    inner: Arc<LsmInner>,
}

pub struct Snapshot {
    inner: Arc<LsmInner>,
    id: SnapshotId,
    seq: SeqNo,
}

impl Snapshot {
    pub fn seq(&self) -> SeqNo {
        self.seq
    }
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.inner.get_at(key, Some(self.seq))
    }
    pub fn scan(&self, start: &[u8], end: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.inner.scan_at(start, end, Some(self.seq))
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        self.inner.state.lock().active_snapshots.remove(&self.id);
    }
}

impl LsmEngine {
    pub fn open(dir: impl AsRef<Path>, config: LsmConfig) -> Result<Self> {
        let fs = Arc::new(DurableFs::open_dir(
            dir,
            EngineMetrics::new(),
            config.os_fsync,
        )?);
        Self::open_with_fs(fs, config)
    }

    pub fn open_with_fs(fs: Arc<DurableFs>, config: LsmConfig) -> Result<Self> {
        let metrics = Arc::clone(fs.metrics());
        let manifest = ManifestState::load_or_init(&fs)?;
        let mut levels = vec![Vec::new(); manifest.levels.len().max(NUM_LEVELS)];
        for (lvl_idx, metas) in manifest.levels.iter().enumerate() {
            for meta in metas {
                levels[lvl_idx].push(Arc::new(SstableReader::open(&fs, meta.clone())?));
            }
        }
        let (wal_entries, max_wal_id) = recover_wal_segments(&fs, manifest.min_wal_id)?;
        let mut active_mem = MemTable::new();
        let mut last_seq = manifest.last_seq;
        for entry in wal_entries {
            last_seq = last_seq.max(entry.seq);
            active_mem.insert(entry);
        }
        let active_wal_id = max_wal_id.max(manifest.min_wal_id);
        let state = EngineState {
            active_mem,
            levels,
            next_sst_id: manifest.next_sst_id,
            active_wal_id,
            next_wal_id: manifest.next_wal_id.max(active_wal_id + 1),
            min_wal_id: manifest.min_wal_id,
            last_seq,
            next_snapshot_id: 1,
            active_snapshots: BTreeMap::new(),
        };
        Ok(Self {
            inner: Arc::new(LsmInner {
                state: TrackedMutex::new(state, Arc::clone(&metrics)),
                fs,
                metrics,
                config,
            }),
        })
    }

    pub fn put(&self, key: &[u8], value: &[u8]) -> Result<SeqNo> {
        self.write_one(key, EntryKind::Put, value)
    }
    pub fn delete(&self, key: &[u8]) -> Result<SeqNo> {
        self.write_one(key, EntryKind::Delete, &[])
    }
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.inner.get_at(key, None)
    }
    pub fn scan(&self, start: &[u8], end: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        self.inner.scan_at(start, end, None)
    }
    pub fn flush(&self) -> Result<()> {
        let mut st = self.inner.state.lock();
        self.inner.flush_locked(&mut st)
    }
    pub fn compact(&self) -> Result<()> {
        let mut st = self.inner.state.lock();
        self.inner.compact_locked(&mut st)
    }
    pub fn metrics(&self) -> MetricsSnapshot {
        self.inner.metrics.snapshot()
    }
    pub fn fs(&self) -> Arc<DurableFs> {
        Arc::clone(&self.inner.fs)
    }
    pub fn sstable_count(&self) -> usize {
        self.inner.state.lock().levels.iter().map(Vec::len).sum()
    }
    pub fn level_counts(&self) -> Vec<usize> {
        self.inner
            .state
            .lock()
            .levels
            .iter()
            .map(Vec::len)
            .collect()
    }
    pub fn block_cache_len(&self) -> usize {
        0
    }

    pub fn put_batch(&self, ops: &[(Vec<u8>, Option<Vec<u8>>)]) -> Result<SeqNo> {
        let mut last = 0;
        for (k, v) in ops {
            last = match v {
                Some(val) => self.put(k, val)?,
                None => self.delete(k)?,
            };
        }
        Ok(last)
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut st = self.inner.state.lock();
        let (id, seq) = (st.next_snapshot_id, st.last_seq);
        st.next_snapshot_id += 1;
        st.active_snapshots.insert(id, seq);
        Snapshot {
            inner: Arc::clone(&self.inner),
            id,
            seq,
        }
    }

    fn write_one(&self, key: &[u8], kind: EntryKind, value: &[u8]) -> Result<SeqNo> {
        let mut st = self.inner.state.lock();
        let seq = st.last_seq + 1;
        let entry = InternalEntry {
            key: key.to_vec(),
            seq,
            kind,
            value: value.to_vec(),
        };
        WalWriter::append_and_sync_single(&self.inner.fs, st.active_wal_id, &entry)?;
        st.last_seq = seq;
        st.active_mem.insert(entry);
        self.inner.metrics.clock.advance(TICKS_MEM_OP);
        self.inner.metrics.record_acked_writes(1);
        if st.active_mem.approx_bytes() >= self.inner.config.memtable_max_bytes {
            self.inner.flush_locked(&mut st)?;
            self.inner.compact_locked(&mut st)?;
        }
        Ok(seq)
    }
}

impl LsmInner {
    fn get_at(&self, key: &[u8], snapshot_seq: Option<SeqNo>) -> Result<Option<Vec<u8>>> {
        let st = self.state.lock();
        let snap_seq = snapshot_seq.unwrap_or(st.last_seq);
        let before = self.metrics.thread_sst_probes();
        self.metrics.clock.advance(TICKS_MEM_OP);
        if let Some(entry) = st.active_mem.get(key, snap_seq) {
            return Ok(self.finish_get(entry_to_option(entry), 0));
        }
        for reader in st.levels[0].iter().rev() {
            if let Some(entry) = reader.get(&self.fs, key, snap_seq)? {
                return Ok(self.finish_get(
                    entry_to_option(entry),
                    self.metrics.thread_sst_probes() - before,
                ));
            }
        }
        for level in st.levels.iter().skip(1) {
            for reader in level {
                if let Some(entry) = reader.get(&self.fs, key, snap_seq)? {
                    return Ok(self.finish_get(
                        entry_to_option(entry),
                        self.metrics.thread_sst_probes() - before,
                    ));
                }
            }
        }
        Ok(self.finish_get(None, self.metrics.thread_sst_probes() - before))
    }

    fn finish_get(&self, val: Option<Vec<u8>>, probes: u64) -> Option<Vec<u8>> {
        self.metrics.record_point_get(val.is_some(), probes);
        val
    }

    fn scan_at(
        &self,
        start: &[u8],
        end: &[u8],
        snapshot_seq: Option<SeqNo>,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        if start >= end {
            return Ok(Vec::new());
        }
        let st = self.state.lock();
        let snap_seq = snapshot_seq.unwrap_or(st.last_seq);
        let mut all = st.active_mem.scan_entries(start, end, snap_seq);
        for level in &st.levels {
            for reader in level {
                all.extend(reader.scan_entries(&self.fs, start, end, snap_seq)?);
            }
        }
        Ok(resolve_visible_scan(all))
    }

    fn flush_locked(&self, st: &mut EngineState) -> Result<()> {
        if st.active_mem.is_empty() {
            return Ok(());
        }
        let sst_id = st.next_sst_id;
        st.next_sst_id += 1;
        let meta = SstableBuilder::build_and_sync(
            &self.fs,
            sst_id,
            0,
            &st.active_mem.iter_all(),
            &self.config,
        )?;
        self.metrics.record_flush_bytes(meta.file_size);
        st.levels[0].push(Arc::new(SstableReader::open(&self.fs, meta)?));
        let old_wal = st.active_wal_id;
        st.active_wal_id = st.next_wal_id;
        st.next_wal_id += 1;
        st.min_wal_id = st.active_wal_id;
        st.active_mem.clear();
        self.commit_manifest_locked(st)?;
        let _ = self.fs.remove_file(&wal_filename(old_wal));
        Ok(())
    }

    fn compact_locked(&self, st: &mut EngineState) -> Result<()> {
        let snaps: Vec<SeqNo> = st.active_snapshots.values().copied().collect();
        if let Some(out) =
            run_full_compaction(&self.fs, &st.levels, &snaps, st.next_sst_id, &self.config)?
        {
            st.levels = out.new_levels;
            st.next_sst_id = out.next_sst_id;
            self.metrics.record_compaction_bytes(out.bytes_written);
            self.metrics.record_compaction_run();
            self.commit_manifest_locked(st)?;
            for old_id in out.retired_ids {
                let _ = self.fs.remove_file(&sstable_filename(old_id));
            }
        }
        Ok(())
    }

    fn commit_manifest_locked(&self, st: &EngineState) -> Result<()> {
        ManifestState {
            next_sst_id: st.next_sst_id,
            next_wal_id: st.next_wal_id,
            min_wal_id: st.min_wal_id,
            last_seq: st.last_seq,
            levels: st
                .levels
                .iter()
                .map(|l| l.iter().map(|r| r.meta.clone()).collect())
                .collect(),
        }
        .commit(&self.fs)
    }
}

fn entry_to_option(entry: InternalEntry) -> Option<Vec<u8>> {
    match entry.kind {
        EntryKind::Put => Some(entry.value),
        EntryKind::Delete => None,
    }
}

fn resolve_visible_scan(mut entries: Vec<InternalEntry>) -> Vec<(Vec<u8>, Vec<u8>)> {
    entries.sort_by(|a, b| a.key.cmp(&b.key).then_with(|| b.seq.cmp(&a.seq)));
    let mut out = Vec::new();
    let mut i = 0;
    while i < entries.len() {
        if entries[i].kind == EntryKind::Put {
            out.push((entries[i].key.clone(), entries[i].value.clone()));
        }
        let key = &entries[i].key;
        while i < entries.len() && &entries[i].key == key {
            i += 1;
        }
    }
    out
}

// SPDX-License-Identifier: MIT
//! LSM compaction planner and MVCC snapshot-aware merge executor.
//! Baseline performs coarse full-file compaction rewriting all L0 and L1 SSTables.

use std::sync::Arc;

use crate::durable_fs::DurableFs;
use crate::sstable::{SstableBuilder, SstableMeta, SstableReader};
use crate::{EntryKind, InternalEntry, LsmConfig, Result, SeqNo};

pub type TableList = Vec<Arc<SstableReader>>;

pub struct CompactionOutput {
    pub new_levels: Vec<TableList>,
    pub retired_ids: Vec<u64>,
    pub next_sst_id: u64,
    pub bytes_written: u64,
}

/// Merges entries in `(key ASC, seq DESC)` order, preserving versions visible to
/// active snapshots and dropping tombstones strictly below `oldest_active_snapshot`
/// only when no deeper level overlaps the key.
pub fn merge_and_filter_entries<F>(
    mut entries: Vec<InternalEntry>,
    active_snapshots: &[SeqNo],
    can_drop_tombstone: F,
) -> Vec<InternalEntry>
where
    F: Fn(&[u8]) -> bool,
{
    entries.sort_by(|a, b| a.key.cmp(&b.key).then_with(|| b.seq.cmp(&a.seq)));
    entries.dedup_by(|a, b| a.key == b.key && a.seq == b.seq);

    let mut snaps = active_snapshots.to_vec();
    snaps.sort_unstable();
    snaps.dedup();
    let oldest_snap = snaps.first().copied();

    let mut out = Vec::with_capacity(entries.len());
    let mut i = 0;
    while i < entries.len() {
        let key_start = i;
        while i < entries.len() && entries[i].key == entries[key_start].key {
            i += 1;
        }
        let mut kept = Vec::new();
        let mut last_stripe = None;
        for entry in &entries[key_start..i] {
            let stripe = snaps.partition_point(|&s| s < entry.seq);
            if last_stripe != Some(stripe) {
                kept.push(entry.clone());
                last_stripe = Some(stripe);
            }
        }
        if let Some(last) = kept.last() {
            let below_oldest = oldest_snap.map_or(true, |oldest| last.seq < oldest);
            if last.kind == EntryKind::Delete && below_oldest && can_drop_tombstone(&last.key) {
                kept.pop();
            }
        }
        out.extend(kept);
    }
    out
}

/// Splits sorted entries into SSTables without splitting versions of the same key.
pub fn write_sorted_sstables(
    fs: &DurableFs,
    level: usize,
    entries: &[InternalEntry],
    next_sst_id: &mut u64,
    config: &LsmConfig,
) -> Result<(TableList, u64)> {
    let mut tables = Vec::new();
    let mut total_bytes = 0u64;
    let mut i = 0;
    while i < entries.len() {
        let start = i;
        let mut chunk_bytes = 0usize;
        while i < entries.len() {
            let key = &entries[i].key;
            while i < entries.len() && &entries[i].key == key {
                chunk_bytes += entries[i].approx_size();
                i += 1;
            }
            if chunk_bytes >= config.target_sstable_bytes {
                break;
            }
        }
        let sst_id = *next_sst_id;
        *next_sst_id += 1;
        let meta = SstableBuilder::build_and_sync(fs, sst_id, level, &entries[start..i], config)?;
        total_bytes += meta.file_size;
        tables.push(Arc::new(SstableReader::open(fs, meta)?));
    }
    Ok((tables, total_bytes))
}

/// Baseline coarse full-file compaction rewriting all L0 and L1 SSTables.
pub fn run_full_compaction(
    fs: &DurableFs,
    levels: &[TableList],
    active_snapshots: &[SeqNo],
    mut next_sst_id: u64,
    config: &LsmConfig,
) -> Result<Option<CompactionOutput>> {
    if levels.is_empty() || levels[0].len() < config.l0_compaction_trigger {
        return Ok(None);
    }
    let mut inputs = Vec::new();
    let mut retired_ids = Vec::new();
    for lvl in levels.iter().take(2) {
        for reader in lvl {
            inputs.extend(reader.iter_all(fs)?);
            retired_ids.push(reader.meta.id);
        }
    }
    let deeper: Vec<&SstableMeta> = levels
        .iter()
        .skip(2)
        .flat_map(|lvl| lvl.iter().map(|r| &r.meta))
        .collect();
    let merged = merge_and_filter_entries(inputs, active_snapshots, |key| {
        !deeper.iter().any(|m| m.overlaps_key(key))
    });
    let (new_l1, bytes_written) = write_sorted_sstables(fs, 1, &merged, &mut next_sst_id, config)?;
    let mut new_levels = levels.to_vec();
    new_levels[0].clear();
    if new_levels.len() > 1 {
        new_levels[1] = new_l1;
    }
    Ok(Some(CompactionOutput {
        new_levels,
        retired_ids,
        next_sst_id,
        bytes_written,
    }))
}

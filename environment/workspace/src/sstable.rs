// SPDX-License-Identifier: MIT
//! Immutable sorted string table (SSTable).
//! Baseline writes empty filter blocks and probes data blocks without Bloom filtering.

use std::cmp::Ordering;

use crate::clock::TICKS_SST_ENTRY;
use crate::codec::{
    decode_data_block, decode_footer, decode_index_block, encode_data_block, encode_footer,
    encode_index_block, FOOTER_LEN,
};
pub use crate::codec::{BlockHandle, SstableMeta, SST_MAGIC};
use crate::durable_fs::{DurableFs, FileKind};
use crate::{InternalEntry, LsmConfig, LsmError, Result, SeqNo};

const TARGET_BLOCK_BYTES: usize = 4096;

pub fn sstable_filename(id: u64) -> String {
    format!("sst_{id:06}.sst")
}

pub struct SstableBuilder;

impl SstableBuilder {
    /// Writes sorted `(key ASC, seq DESC)` entries to a new SSTable and fsyncs it.
    pub fn build_and_sync(
        fs: &DurableFs,
        id: u64,
        level: usize,
        entries: &[InternalEntry],
        _config: &LsmConfig,
    ) -> Result<SstableMeta> {
        if entries.is_empty() {
            return Err(LsmError::InvalidState("cannot build empty sstable".into()));
        }
        let mut file_buf = Vec::new();
        let mut index = Vec::new();
        let (mut min_seq, mut max_seq) = (u64::MAX, 0u64);

        let mut i = 0;
        while i < entries.len() {
            let block_offset = file_buf.len() as u64;
            let first_key = entries[i].key.clone();
            let mut last_key = first_key.clone();
            let mut block_entries = Vec::new();
            let mut block_bytes = 0usize;

            while i < entries.len() {
                let key_group = &entries[i].key;
                while i < entries.len() && &entries[i].key == key_group {
                    let e = &entries[i];
                    min_seq = min_seq.min(e.seq);
                    max_seq = max_seq.max(e.seq);
                    last_key = e.key.clone();
                    block_bytes += e.approx_size();
                    block_entries.push(e);
                    i += 1;
                }
                if block_bytes >= TARGET_BLOCK_BYTES {
                    break;
                }
            }

            let block = encode_data_block(&block_entries);
            index.push(BlockHandle {
                first_key,
                last_key,
                offset: block_offset,
                len: block.len() as u32,
            });
            file_buf.extend_from_slice(&block);
        }

        let index_offset = file_buf.len() as u64;
        let idx_bytes = encode_index_block(&index);
        file_buf.extend_from_slice(&idx_bytes);

        let filter_offset = file_buf.len() as u64;
        let footer = encode_footer(
            index_offset,
            idx_bytes.len() as u32,
            filter_offset,
            0,
            entries.len() as u64,
            min_seq,
        );
        file_buf.extend_from_slice(&footer);

        let rel = sstable_filename(id);
        fs.write_new(&rel, FileKind::Sstable, &file_buf)?;
        fs.sync_file(&rel, FileKind::Sstable)?;
        fs.metrics()
            .clock
            .advance(entries.len() as u64 * TICKS_SST_ENTRY);

        Ok(SstableMeta {
            id,
            level,
            file_size: file_buf.len() as u64,
            entry_count: entries.len() as u64,
            min_key: entries.first().unwrap().key.clone(),
            max_key: entries.last().unwrap().key.clone(),
            min_seq,
            max_seq,
        })
    }
}

#[derive(Debug, Clone)]
pub struct SstableReader {
    pub meta: SstableMeta,
    index: Vec<BlockHandle>,
}

impl SstableReader {
    pub fn open(fs: &DurableFs, meta: SstableMeta) -> Result<Self> {
        let rel = sstable_filename(meta.id);
        let file_len = fs.file_len(&rel)?;
        if file_len < FOOTER_LEN as u64 {
            return Err(LsmError::Corruption(format!("sstable too small: {rel}")));
        }
        let footer = fs.read_sstable_meta(&rel, file_len - FOOTER_LEN as u64, FOOTER_LEN)?;
        let (index_offset, index_len, _, _) = decode_footer(&footer)?;
        let idx_bytes = fs.read_sstable_meta(&rel, index_offset, index_len as usize)?;
        let index = decode_index_block(&idx_bytes)?;
        Ok(Self { meta, index })
    }

    /// Baseline point lookup: probes disk without Bloom filter or fence pruning.
    pub fn get(
        &self,
        fs: &DurableFs,
        key: &[u8],
        snapshot_seq: SeqNo,
    ) -> Result<Option<InternalEntry>> {
        if self.index.is_empty() {
            return Ok(None);
        }
        let idx = self.find_candidate_block(key).unwrap_or(0);
        for entry in self.read_block(fs, &self.index[idx])? {
            match entry.key.as_slice().cmp(key) {
                Ordering::Less => continue,
                Ordering::Equal if entry.seq <= snapshot_seq => return Ok(Some(entry)),
                Ordering::Equal => continue,
                Ordering::Greater => break,
            }
        }
        Ok(None)
    }

    pub fn scan_entries(
        &self,
        fs: &DurableFs,
        start: &[u8],
        end: &[u8],
        snapshot_seq: SeqNo,
    ) -> Result<Vec<InternalEntry>> {
        if start >= end || !self.meta.overlaps_range(start, end) {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for handle in &self.index {
            if handle.last_key.as_slice() < start {
                continue;
            }
            if handle.first_key.as_slice() >= end {
                break;
            }
            for e in self.read_block(fs, handle)? {
                if e.key.as_slice() >= start && e.key.as_slice() < end && e.seq <= snapshot_seq {
                    out.push(e);
                }
            }
        }
        Ok(out)
    }

    pub fn iter_all(&self, fs: &DurableFs) -> Result<Vec<InternalEntry>> {
        let mut out = Vec::with_capacity(self.meta.entry_count as usize);
        for handle in &self.index {
            out.extend(self.read_block(fs, handle)?);
        }
        Ok(out)
    }

    fn find_candidate_block(&self, key: &[u8]) -> Option<usize> {
        let pos = self.index.partition_point(|h| h.last_key.as_slice() < key);
        if pos < self.index.len() && self.index[pos].first_key.as_slice() <= key {
            Some(pos)
        } else {
            None
        }
    }

    fn read_block(&self, fs: &DurableFs, handle: &BlockHandle) -> Result<Vec<InternalEntry>> {
        let rel = sstable_filename(self.meta.id);
        decode_data_block(&fs.read_sstable_block(&rel, handle.offset, handle.len as usize)?)
    }
}

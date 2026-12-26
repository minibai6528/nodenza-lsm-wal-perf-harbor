// SPDX-License-Identifier: MIT
//! Durable leveled version manifest with CRC32 verification and atomic rename.

use crate::codec::{push_bytes, Cursor, SstableMeta};
use crate::durable_fs::{DurableFs, FileKind};
use crate::sstable::sstable_filename;
use crate::{LsmError, Result, SeqNo};

pub const MANIFEST_FILE: &str = "MANIFEST";
const MANIFEST_TMP: &str = "MANIFEST.tmp";
const MANIFEST_MAGIC: &[u8; 4] = b"NMNF";
pub const NUM_LEVELS: usize = 3;

#[derive(Debug, Clone)]
pub struct ManifestState {
    pub next_sst_id: u64,
    pub next_wal_id: u64,
    pub min_wal_id: u64,
    pub last_seq: SeqNo,
    pub levels: Vec<Vec<SstableMeta>>,
}

impl Default for ManifestState {
    fn default() -> Self {
        Self {
            next_sst_id: 1,
            next_wal_id: 2,
            min_wal_id: 1,
            last_seq: 0,
            levels: vec![Vec::new(); NUM_LEVELS],
        }
    }
}

impl ManifestState {
    pub fn load_or_init(fs: &DurableFs) -> Result<Self> {
        if !fs.exists(MANIFEST_FILE) {
            return Ok(Self::default());
        }
        Self::decode(&fs.read_all(MANIFEST_FILE)?)
    }

    /// Persists manifest atomically ONLY after verifying all referenced SSTables are fsynced.
    pub fn commit(&self, fs: &DurableFs) -> Result<()> {
        for level in &self.levels {
            for meta in level {
                let rel = sstable_filename(meta.id);
                if !fs.exists(&rel) || !fs.is_synced(&rel) {
                    return Err(LsmError::InvalidState(format!(
                        "manifest commit refused before sstable fsync: {rel}"
                    )));
                }
            }
        }
        let encoded = self.encode();
        fs.write_new(MANIFEST_TMP, FileKind::Manifest, &encoded)?;
        fs.sync_file(MANIFEST_TMP, FileKind::Manifest)?;
        fs.rename_durable(MANIFEST_TMP, MANIFEST_FILE, FileKind::Manifest)
    }

    fn encode(&self) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&self.next_sst_id.to_le_bytes());
        body.extend_from_slice(&self.next_wal_id.to_le_bytes());
        body.extend_from_slice(&self.min_wal_id.to_le_bytes());
        body.extend_from_slice(&self.last_seq.to_le_bytes());
        body.extend_from_slice(&(self.levels.len() as u32).to_le_bytes());
        for level in &self.levels {
            body.extend_from_slice(&(level.len() as u32).to_le_bytes());
            for meta in level {
                body.extend_from_slice(&meta.id.to_le_bytes());
                body.extend_from_slice(&(meta.level as u32).to_le_bytes());
                body.extend_from_slice(&meta.file_size.to_le_bytes());
                body.extend_from_slice(&meta.entry_count.to_le_bytes());
                body.extend_from_slice(&meta.min_seq.to_le_bytes());
                body.extend_from_slice(&meta.max_seq.to_le_bytes());
                push_bytes(&mut body, &meta.min_key);
                push_bytes(&mut body, &meta.max_key);
            }
        }
        let crc = crc32fast::hash(&body);
        let mut out = Vec::with_capacity(8 + body.len());
        out.extend_from_slice(MANIFEST_MAGIC);
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    fn decode(raw: &[u8]) -> Result<Self> {
        if raw.len() < 8 || &raw[0..4] != MANIFEST_MAGIC {
            return Err(LsmError::Corruption("invalid manifest magic".into()));
        }
        let stored_crc = u32::from_le_bytes(raw[4..8].try_into().unwrap());
        let body = &raw[8..];
        if crc32fast::hash(body) != stored_crc {
            return Err(LsmError::Corruption("manifest checksum mismatch".into()));
        }
        let mut c = Cursor::new(body);
        let next_sst_id = c.read_u64()?;
        let next_wal_id = c.read_u64()?;
        let min_wal_id = c.read_u64()?;
        let last_seq = c.read_u64()?;
        let num_levels = c.read_u32()? as usize;
        let mut levels = Vec::with_capacity(num_levels.max(NUM_LEVELS));
        for _ in 0..num_levels {
            let count = c.read_u32()? as usize;
            let mut metas = Vec::with_capacity(count);
            for _ in 0..count {
                metas.push(SstableMeta {
                    id: c.read_u64()?,
                    level: c.read_u32()? as usize,
                    file_size: c.read_u64()?,
                    entry_count: c.read_u64()?,
                    min_seq: c.read_u64()?,
                    max_seq: c.read_u64()?,
                    min_key: c.read_bytes()?,
                    max_key: c.read_bytes()?,
                });
            }
            levels.push(metas);
        }
        while levels.len() < NUM_LEVELS {
            levels.push(Vec::new());
        }
        Ok(Self {
            next_sst_id,
            next_wal_id,
            min_wal_id,
            last_seq,
            levels,
        })
    }
}

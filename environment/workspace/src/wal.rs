// SPDX-License-Identifier: MIT
//! CRC32-framed write-ahead log (baseline: per-write synchronous fsync).

use crate::codec::{push_bytes, Cursor};
use crate::durable_fs::{DurableFs, FileKind};
use crate::{EntryKind, InternalEntry, LsmError, Result};

pub const WAL_MAGIC: u32 = 0x4E57_414C; // "NWAL"
const WAL_HEADER_LEN: usize = 12;

pub fn wal_filename(wal_id: u64) -> String {
    format!("wal_{wal_id:06}.log")
}

pub fn parse_wal_id(name: &str) -> Option<u64> {
    name.strip_prefix("wal_")?
        .strip_suffix(".log")?
        .parse()
        .ok()
}

pub fn encode_wal_entry(entry: &InternalEntry, out: &mut Vec<u8>) {
    let mut payload = Vec::with_capacity(17 + entry.key.len() + entry.value.len());
    payload.extend_from_slice(&entry.seq.to_le_bytes());
    payload.push(entry.kind as u8);
    push_bytes(&mut payload, &entry.key);
    push_bytes(&mut payload, &entry.value);

    let checksum = crc32fast::hash(&payload);
    out.extend_from_slice(&WAL_MAGIC.to_le_bytes());
    out.extend_from_slice(&checksum.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
}

pub fn decode_wal_entries(data: &[u8]) -> (Vec<InternalEntry>, u64, bool) {
    let mut entries = Vec::new();
    let mut offset = 0usize;
    let mut had_torn_tail = false;

    while offset < data.len() {
        if data.len() - offset < WAL_HEADER_LEN {
            had_torn_tail = true;
            break;
        }
        let magic = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
        let crc = u32::from_le_bytes(data[offset + 4..offset + 8].try_into().unwrap());
        let len = u32::from_le_bytes(data[offset + 8..offset + 12].try_into().unwrap()) as usize;
        if magic != WAL_MAGIC || data.len() - offset < WAL_HEADER_LEN + len {
            had_torn_tail = true;
            break;
        }
        let payload = &data[offset + WAL_HEADER_LEN..offset + WAL_HEADER_LEN + len];
        if crc32fast::hash(payload) != crc {
            had_torn_tail = true;
            break;
        }
        match decode_payload(payload) {
            Ok(entry) => {
                entries.push(entry);
                offset += WAL_HEADER_LEN + len;
            }
            Err(_) => {
                had_torn_tail = true;
                break;
            }
        }
    }
    (entries, offset as u64, had_torn_tail)
}

fn decode_payload(payload: &[u8]) -> Result<InternalEntry> {
    let mut c = Cursor::new(payload);
    let seq = c.read_u64()?;
    let kind = EntryKind::from_u8(c.read_u8()?)?;
    let key = c.read_bytes()?;
    let value = c.read_bytes()?;
    if 17 + key.len() + value.len() != payload.len() {
        return Err(LsmError::Corruption("wal trailing bytes".into()));
    }
    Ok(InternalEntry {
        key,
        seq,
        kind,
        value,
    })
}

/// Baseline synchronous WAL writer issuing one fsync per acknowledged write.
pub struct WalWriter;

impl WalWriter {
    pub fn append_and_sync_single(
        fs: &DurableFs,
        wal_id: u64,
        entry: &InternalEntry,
    ) -> Result<()> {
        let rel = wal_filename(wal_id);
        let mut buf = Vec::with_capacity(WAL_HEADER_LEN + entry.approx_size());
        encode_wal_entry(entry, &mut buf);
        fs.append(&rel, FileKind::Wal, &buf)?;
        fs.sync_file(&rel, FileKind::Wal)
    }
}

/// Replays all WAL segments with `id >= min_wal_id`, truncating any torn CRC32 tail.
pub fn recover_wal_segments(fs: &DurableFs, min_wal_id: u64) -> Result<(Vec<InternalEntry>, u64)> {
    let mut wal_ids: Vec<u64> = fs
        .list_files()?
        .into_iter()
        .filter_map(|name| parse_wal_id(&name))
        .filter(|id| *id >= min_wal_id)
        .collect();
    wal_ids.sort_unstable();

    let mut recovered = Vec::new();
    let mut max_wal_id = min_wal_id;
    for wal_id in wal_ids {
        max_wal_id = max_wal_id.max(wal_id);
        let rel = wal_filename(wal_id);
        let raw = fs.read_all(&rel)?;
        let (entries, valid_len, had_torn_tail) = decode_wal_entries(&raw);
        if had_torn_tail {
            fs.truncate_and_sync(&rel, FileKind::Wal, valid_len)?;
        }
        recovered.extend(entries);
    }
    Ok((recovered, max_wal_id))
}

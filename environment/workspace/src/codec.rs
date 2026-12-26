// SPDX-License-Identifier: MIT
//! Shared CRC32-verified binary framing helpers for SSTables and manifests.

use crate::{EntryKind, InternalEntry, LsmError, Result, SeqNo};

pub const SST_MAGIC: u32 = 0x4E53_5354; // "NSST"
pub const FOOTER_LEN: usize = 48;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SstableMeta {
    pub id: u64,
    pub level: usize,
    pub file_size: u64,
    pub entry_count: u64,
    pub min_key: Vec<u8>,
    pub max_key: Vec<u8>,
    pub min_seq: SeqNo,
    pub max_seq: SeqNo,
}

impl SstableMeta {
    pub fn overlaps_key(&self, key: &[u8]) -> bool {
        key >= self.min_key.as_slice() && key <= self.max_key.as_slice()
    }

    pub fn overlaps_range(&self, start: &[u8], end: &[u8]) -> bool {
        !(self.max_key.as_slice() < start || self.min_key.as_slice() >= end)
    }

    pub fn overlaps_meta(&self, other: &SstableMeta) -> bool {
        !(self.max_key < other.min_key || other.max_key < self.min_key)
    }
}

#[derive(Debug, Clone)]
pub struct BlockHandle {
    pub first_key: Vec<u8>,
    pub last_key: Vec<u8>,
    pub offset: u64,
    pub len: u32,
}

pub struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub fn read_u8(&mut self) -> Result<u8> {
        if self.pos >= self.buf.len() {
            return Err(LsmError::Corruption("truncated u8".into()));
        }
        let v = self.buf[self.pos];
        self.pos += 1;
        Ok(v)
    }

    pub fn read_u32(&mut self) -> Result<u32> {
        if self.pos + 4 > self.buf.len() {
            return Err(LsmError::Corruption("truncated u32".into()));
        }
        let v = u32::from_le_bytes(self.buf[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        Ok(v)
    }

    pub fn read_u64(&mut self) -> Result<u64> {
        if self.pos + 8 > self.buf.len() {
            return Err(LsmError::Corruption("truncated u64".into()));
        }
        let v = u64::from_le_bytes(self.buf[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;
        Ok(v)
    }

    pub fn read_bytes(&mut self) -> Result<Vec<u8>> {
        let len = self.read_u32()? as usize;
        if self.pos + len > self.buf.len() {
            return Err(LsmError::Corruption("truncated slice".into()));
        }
        let out = self.buf[self.pos..self.pos + len].to_vec();
        self.pos += len;
        Ok(out)
    }
}

pub fn push_bytes(out: &mut Vec<u8>, slice: &[u8]) {
    out.extend_from_slice(&(slice.len() as u32).to_le_bytes());
    out.extend_from_slice(slice);
}

pub fn verify_trailing_crc32<'a>(raw: &'a [u8], label: &str) -> Result<&'a [u8]> {
    if raw.len() < 8 {
        return Err(LsmError::Corruption(format!("{label} too short")));
    }
    let body = &raw[..raw.len() - 4];
    let stored = u32::from_le_bytes(raw[raw.len() - 4..].try_into().unwrap());
    if crc32fast::hash(body) != stored {
        return Err(LsmError::Corruption(format!("{label} crc32 mismatch")));
    }
    Ok(body)
}

pub fn encode_data_block(entries: &[&InternalEntry]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for e in entries {
        body.extend_from_slice(&e.seq.to_le_bytes());
        body.push(e.kind as u8);
        push_bytes(&mut body, &e.key);
        push_bytes(&mut body, &e.value);
    }
    let crc = crc32fast::hash(&body);
    body.extend_from_slice(&crc.to_le_bytes());
    body
}

pub fn decode_data_block(raw: &[u8]) -> Result<Vec<InternalEntry>> {
    let body = verify_trailing_crc32(raw, "data block")?;
    let mut c = Cursor::new(body);
    let count = c.read_u32()? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let seq = c.read_u64()?;
        let kind = EntryKind::from_u8(c.read_u8()?)?;
        let key = c.read_bytes()?;
        let value = c.read_bytes()?;
        out.push(InternalEntry {
            key,
            seq,
            kind,
            value,
        });
    }
    Ok(out)
}

pub fn encode_index_block(handles: &[BlockHandle]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(handles.len() as u32).to_le_bytes());
    for h in handles {
        push_bytes(&mut body, &h.first_key);
        push_bytes(&mut body, &h.last_key);
        body.extend_from_slice(&h.offset.to_le_bytes());
        body.extend_from_slice(&h.len.to_le_bytes());
    }
    let crc = crc32fast::hash(&body);
    body.extend_from_slice(&crc.to_le_bytes());
    body
}

pub fn decode_index_block(raw: &[u8]) -> Result<Vec<BlockHandle>> {
    let body = verify_trailing_crc32(raw, "index block")?;
    let mut c = Cursor::new(body);
    let count = c.read_u32()? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(BlockHandle {
            first_key: c.read_bytes()?,
            last_key: c.read_bytes()?,
            offset: c.read_u64()?,
            len: c.read_u32()?,
        });
    }
    Ok(out)
}

pub fn encode_footer(
    index_offset: u64,
    index_len: u32,
    filter_offset: u64,
    filter_len: u32,
    entry_count: u64,
    min_seq: u64,
) -> [u8; FOOTER_LEN] {
    let mut out = [0u8; FOOTER_LEN];
    out[0..8].copy_from_slice(&index_offset.to_le_bytes());
    out[8..12].copy_from_slice(&index_len.to_le_bytes());
    out[12..20].copy_from_slice(&filter_offset.to_le_bytes());
    out[20..24].copy_from_slice(&filter_len.to_le_bytes());
    out[24..32].copy_from_slice(&entry_count.to_le_bytes());
    out[32..40].copy_from_slice(&min_seq.to_le_bytes());
    let crc = crc32fast::hash(&out[0..40]);
    out[40..44].copy_from_slice(&crc.to_le_bytes());
    out[44..48].copy_from_slice(&SST_MAGIC.to_le_bytes());
    out
}

pub fn decode_footer(raw: &[u8]) -> Result<(u64, u32, u64, u32)> {
    if raw.len() != FOOTER_LEN {
        return Err(LsmError::Corruption("invalid footer len".into()));
    }
    if u32::from_le_bytes(raw[44..48].try_into().unwrap()) != SST_MAGIC {
        return Err(LsmError::Corruption("invalid sstable magic".into()));
    }
    if crc32fast::hash(&raw[0..40]) != u32::from_le_bytes(raw[40..44].try_into().unwrap()) {
        return Err(LsmError::Corruption("sstable footer crc32 mismatch".into()));
    }
    Ok((
        u64::from_le_bytes(raw[0..8].try_into().unwrap()),
        u32::from_le_bytes(raw[8..12].try_into().unwrap()),
        u64::from_le_bytes(raw[12..20].try_into().unwrap()),
        u32::from_le_bytes(raw[20..24].try_into().unwrap()),
    ))
}

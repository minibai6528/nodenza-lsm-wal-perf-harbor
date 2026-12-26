// SPDX-License-Identifier: MIT
//! Clean-room LSM-tree storage engine with deterministic I/O instrumentation.
//! Immutable core modules: `lib`, `clock`, `metrics`, `durable_fs`, `codec`.
//! Optimization edit scope: `lsm`, `memtable`, `sstable`, `compaction`, `wal`, `manifest`.

pub mod clock;
pub mod codec;
pub mod compaction;
pub mod durable_fs;
pub mod lsm;
pub mod manifest;
pub mod memtable;
pub mod metrics;
pub mod sstable;
pub mod wal;

use std::fmt;
use std::io;

pub use clock::{TrackedMutex, TrackedMutexGuard, VirtualClock};
pub use durable_fs::{DurableFs, FaultPoint, FileKind};
pub use lsm::{LsmEngine, Snapshot};
pub use metrics::{EngineMetrics, MetricsSnapshot};

pub type SeqNo = u64;
pub type SnapshotId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EntryKind {
    Put = 1,
    Delete = 2,
}

impl EntryKind {
    pub fn from_u8(raw: u8) -> Result<Self> {
        match raw {
            1 => Ok(Self::Put),
            2 => Ok(Self::Delete),
            other => Err(LsmError::Corruption(format!("invalid entry kind: {other}"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InternalEntry {
    pub key: Vec<u8>,
    pub seq: SeqNo,
    pub kind: EntryKind,
    pub value: Vec<u8>,
}

impl InternalEntry {
    pub fn put(key: Vec<u8>, seq: SeqNo, value: Vec<u8>) -> Self {
        Self {
            key,
            seq,
            kind: EntryKind::Put,
            value,
        }
    }

    pub fn delete(key: Vec<u8>, seq: SeqNo) -> Self {
        Self {
            key,
            seq,
            kind: EntryKind::Delete,
            value: Vec::new(),
        }
    }

    pub fn approx_size(&self) -> usize {
        self.key.len() + self.value.len() + 24
    }
}

#[derive(Debug, Clone)]
pub struct LsmConfig {
    pub memtable_max_bytes: usize,
    pub l0_compaction_trigger: usize,
    pub target_sstable_bytes: usize,
    pub level_max_bytes_base: usize,
    pub block_cache_capacity: usize,
    pub bloom_bits_per_key: usize,
    pub wal_group_commit_max_batch: usize,
    pub wal_group_commit_delay_us: u64,
    pub os_fsync: bool,
}

impl Default for LsmConfig {
    fn default() -> Self {
        Self {
            memtable_max_bytes: 24 * 1024,
            l0_compaction_trigger: 4,
            target_sstable_bytes: 52 * 1024,
            level_max_bytes_base: 512 * 1024,
            block_cache_capacity: 64,
            bloom_bits_per_key: 12,
            wal_group_commit_max_batch: 16,
            wal_group_commit_delay_us: 1500,
            os_fsync: true,
        }
    }
}

#[derive(Debug, Clone)]
pub enum LsmError {
    Io(String),
    Corruption(String),
    FaultInjected(&'static str),
    InvalidState(String),
}

impl fmt::Display for LsmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "io error: {msg}"),
            Self::Corruption(msg) => write!(f, "corruption error: {msg}"),
            Self::FaultInjected(tag) => write!(f, "fault injected: {tag}"),
            Self::InvalidState(msg) => write!(f, "invalid state: {msg}"),
        }
    }
}

impl std::error::Error for LsmError {}

impl From<io::Error> for LsmError {
    fn from(err: io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, LsmError>;

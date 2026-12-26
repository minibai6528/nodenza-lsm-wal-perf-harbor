// SPDX-License-Identifier: MIT
//! Ordered in-memory write buffer keyed by `(user_key ASC, seq DESC)`.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::ops::Bound;

use crate::{EntryKind, InternalEntry, SeqNo};

type MemKey = (Vec<u8>, Reverse<SeqNo>);
type MemVal = (EntryKind, Vec<u8>);

#[derive(Debug, Clone, Default)]
pub struct MemTable {
    entries: BTreeMap<MemKey, MemVal>,
    approx_bytes: usize,
}

impl MemTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, entry: InternalEntry) {
        self.approx_bytes += entry.approx_size();
        self.entries
            .insert((entry.key, Reverse(entry.seq)), (entry.kind, entry.value));
    }

    pub fn get(&self, key: &[u8], snapshot_seq: SeqNo) -> Option<InternalEntry> {
        let start = (key.to_vec(), Reverse(snapshot_seq));
        let end = (key.to_vec(), Reverse(0));
        self.entries
            .range(start..=end)
            .next()
            .map(|((k, Reverse(seq)), (kind, val))| InternalEntry {
                key: k.clone(),
                seq: *seq,
                kind: *kind,
                value: val.clone(),
            })
    }

    pub fn scan_entries(
        &self,
        start: &[u8],
        end: &[u8],
        snapshot_seq: SeqNo,
    ) -> Vec<InternalEntry> {
        if start >= end {
            return Vec::new();
        }
        let lo = Bound::Included((start.to_vec(), Reverse(u64::MAX)));
        let hi = Bound::Excluded((end.to_vec(), Reverse(u64::MAX)));
        self.entries
            .range((lo, hi))
            .filter(|((_, Reverse(seq)), _)| *seq <= snapshot_seq)
            .map(|((k, Reverse(seq)), (kind, val))| InternalEntry {
                key: k.clone(),
                seq: *seq,
                kind: *kind,
                value: val.clone(),
            })
            .collect()
    }

    pub fn iter_all(&self) -> Vec<InternalEntry> {
        self.entries
            .iter()
            .map(|((k, Reverse(seq)), (kind, val))| InternalEntry {
                key: k.clone(),
                seq: *seq,
                kind: *kind,
                value: val.clone(),
            })
            .collect()
    }

    pub fn approx_bytes(&self) -> usize {
        self.approx_bytes
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.approx_bytes = 0;
    }
}

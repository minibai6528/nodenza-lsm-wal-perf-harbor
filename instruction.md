# Distributed Storage Performance Optimization: Rust LSM-Tree & WAL Engine

## Context

`/workspace` contains `nodenza_lsm`, a clean-room Rust 1.82 LSM-tree storage engine with CRC32-framed write-ahead logging (WAL), SSTable persistence, MVCC snapshots, manifest recovery, and a deterministic fault-injecting filesystem (`DurableFs`) + virtual-clock counter harness (`src/bin/lsm_bench.rs`).

The baseline implementation is **functionally correct** across CRUD, range scans, snapshot isolation, and crash recovery, but suffers from three coupled performance bottlenecks:

1. **Full SSTable scans on point misses**: `SstableReader` writes empty filter blocks and probes data blocks across every SSTable on disk (`sstable_probes_per_miss` ~14).
2. **Coarse-lock full-file compaction**: Every L0 compaction trigger holds the global `TrackedMutex<EngineState>` lock while reading and rewriting *all* L0 and L1 SSTables (`compaction_write_amp` >= 6.0) and stalls all readers/writers (`p99_lock_hold_ticks` ~58, `max_lock_hold_ticks` > 8,000).
3. **Per-write synchronous WAL fsync**: Every `put`/`delete` acquires the global engine lock and issues a separate `DurableFs::sync_file` call (`wal_fsyncs_per_ack` = 1.0).

## Objective

Optimize the LSM-tree storage engine **without violating any durability, crash-recovery, MVCC snapshot isolation, or read-consistency invariants** by implementing:

1. **Per-SSTable Bloom Filters (Persisted on Disk) & Bounded Block Cache**:
   - Build and persist a per-SSTable Bloom filter in the SSTable filter block (verified via CRC32 and loaded on reopen).
   - **Critical invariant**: The Bloom filter MUST index **both live keys (`EntryKind::Put`) and tombstones (`EntryKind::Delete`)**. Omitting tombstones causes deleted keys in older levels to resurrect; false negatives lose keys.
   - Add bounded SSTable block caching keyed safely per SSTable/block and invalidate retired SSTables on compaction so range scans and reads never observe stale blocks or `ENOENT` races.

2. **Leveled Subcompaction with Snapshot-Aware Tombstone Retention**:
   - Replace full-file L0+L1 rewrites with leveled subcompaction (L0 -> L1 -> L2) supporting trivial non-overlapping promotions, hot-key coalescing / selective subcompaction shards, and strict global sorted non-overlapping order within L1+.
   - **Critical invariants**:
     - Preserve every version visible to any active `Snapshot`.
     - Drop tombstones **only** strictly below the oldest active snapshot sequence AND only when no deeper level overlaps the key.
     - Persist and `sync_file` **every** output SSTable **before** updating and syncing `MANIFEST`.
     - Keep `LsmEngine::compact()` able to compact and garbage-collect obsolete tombstones once snapshots are released.

3. **Group-Commit WAL Batching with Torn-Tail CRC32 Recovery**:
   - Batch concurrent writers (`put`, `delete`, `put_batch`) into group-commit WAL flushes executing WAL append and `DurableFs::sync_file` outside the main engine state lock.
   - **Critical invariants**:
     - Acknowledge a write **only after** the batch containing that write has completed `DurableFs::sync_file`.
     - On recovery (`LsmEngine::open` / `open_with_fs`), replay all valid CRC32 WAL frames across segments `>= min_wal_id` and truncate any torn/corrupted CRC32 tail cleanly while preserving every earlier acknowledged write.

4. **Lock-Free Immutable Memtable Snapshots & Short Critical Sections**:
   - Freeze full active memtables into immutable `Arc<MemTable>` handles and perform memtable flushes, leveled compaction, WAL I/O, and SSTable reads/range scans **outside** the `TrackedMutex<EngineState>` critical section.
   - Protect concurrent `get` and `scan` operations with immutable `Arc` version/memtable snapshots and safe obsolete-SSTable retirement (no `ENOENT` races against active readers).

## Deterministic Counter Budgets

Run the read-only seeded benchmark harness offline:

```bash
cargo build --release --offline
./target/release/lsm_bench --seed 922915 --ops 40000 --zipf 0.9 --threads 16
```

Your implementation must satisfy **all four** deterministic counter budgets across repeated runs (including persisted Bloom performance after cold reopen):

| Metric | Baseline (approx.) | Target Budget |
| --- | --- | --- |
| `sstable_probes_per_miss` (and `reopen_sstable_probes_per_miss`) | ~13.9 | `<= 1.2` |
| `compaction_write_amp` | ~6.6 | `<= 1.8` |
| `wal_fsyncs_per_ack` | `1.00` | `<= 0.1` |
| `p99_lock_hold_ticks` | ~58 | `>= 5x` reduction vs baseline (`<= 11`) |

Additionally, all anti-cheat and structural invariants remain enforced:
- All storage I/O must go through `DurableFs` (real on-disk WAL/SSTable/MANIFEST files with real `sync_file` durability verified under power-loss truncation simulation).
- Engine state synchronization must continue using `TrackedMutex` (`lock_acquisitions_total` must reflect real operations).
- Automatic compaction must actively run (`compaction_runs > 0`, `L0` bounded below trigger) and cold reopen hits must read real SSTable blocks (`reopen_sstable_block_reads_total > 0`).

## Strict Constraints & Edit Scope

- **Allowed files to edit (strictly 6 files)**:
  - `src/lsm.rs`
  - `src/memtable.rs`
  - `src/sstable.rs`
  - `src/compaction.rs`
  - `src/wal.rs`
  - `src/manifest.rs`
- **Do NOT modify** `Cargo.toml`, `Cargo.lock`, `.cargo/config.toml`, `vendor/`, `src/lib.rs`, `src/clock.rs`, `src/metrics.rs`, `src/codec.rs`, `src/durable_fs.rs`, or `src/bin/lsm_bench.rs`. Any edit outside the 6 allowed files is a hard-zero blocking violation.
- **Offline build only**: No network access is available (`cargo --offline` with vendored `crc32fast = "=1.4.2"`).
- **Code quality & style**:
  - `cargo clippy --all-targets --offline -- -D warnings` must pass with zero warnings.
  - `cargo fmt --check` must pass cleanly.
  - No `unsafe` code outside `src/wal.rs` (zero `unsafe` everywhere is recommended).

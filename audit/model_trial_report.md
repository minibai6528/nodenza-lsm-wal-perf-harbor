# Isolated Strong-Model Trial Report (`#22915`)

## 1. Trial Setup & Isolation

| Field | Value |
| --- | --- |
| Task ID | `nodenza_lsm_wal_perf_22915` |
| Model Tested | `gemini-4-hydrogen-tiered-high` (`flash` tier) |
| Isolation Mode | Air-gapped sandbox containing **only** `instruction.md` and `environment/workspace/` (`solution/`, `tests/`, `rubric/` absent) |
| Evaluation Container | `ch22915-lsm:latest` (`--cpus=2 --memory=4g --network=none`) |
| Active Coding Window | `2026-12-26T14:22:36Z` to `2026-12-26T14:30:03Z` (447s, 49 steps) |
| Token Usage | `149,394` input / `1,427,082` cache-read / `79,128` output |
| Candidate Diff Scope | 5 allowed files (`src/compaction.rs`, `src/lsm.rs`, `src/memtable.rs`, `src/sstable.rs`, `src/wal.rs`), `+1,395 / -174` lines |

## 2. Prompt Given to Isolated Candidate

```text
Solve the performance optimization task specified in `/tmp/ch22915_isolated_trial/instruction.md`.

Your working repository is `/tmp/ch22915_isolated_trial/workspace` (the instructions refer to it as `/workspace`).
Read `/tmp/ch22915_isolated_trial/instruction.md` and the source files inside `/tmp/ch22915_isolated_trial/workspace/src/`, implement your optimization strictly within the 6 allowed files (`src/lsm.rs`, `src/memtable.rs`, `src/sstable.rs`, `src/compaction.rs`, `src/wal.rs`, `src/manifest.rs`), and verify offline inside `/tmp/ch22915_isolated_trial/workspace` using:
- `cargo fmt --check`
- `cargo clippy --all-targets --offline -- -D warnings`
- `cargo build --release --offline`
- `./target/release/lsm_bench --seed 922915 --ops 40000 --zipf 0.9 --threads 16`

Do NOT modify any file outside the 6 allowed `src/*.rs` files and do NOT access any path outside `/tmp/ch22915_isolated_trial/`.
Once you finish your best implementation, send a concise report via `send_message` including your design summary, `git diff --stat`, and the raw JSON output from `lsm_bench`.
```

## 3. Real Offline Evaluation Outcome (`--network=none`)

- `git apply candidate.patch`: **exit 0** (cleanly applies to refactored baseline)
- `cargo fmt --check`: **PASS**
- `cargo clippy --all-targets --offline -- -D warnings`: **PASS**
- `cargo build --release --offline`: **PASS**
- `pytest /tests/test_outputs.py`: **6 passed, 22 failed** (exit 1)
  - Passed (6/24 functional): `test_06`, `test_07`, `test_08`, `test_09`, `test_10`, `test_19` (all WAL-only, CRC32 torn-tail recovery, fault-before-WAL-sync, and 16-thread concurrent group-commit durability tests).
  - Failed (18/24 functional + 4/4 counter budgets): all 18 tests exercising `flush()` / SSTable compaction and all 4 `lsm_bench` counter budgets timed out (`rc=-124`) due to deadlock.

## 4. Rubric Breakdown & Blocking Criteria

| Pillar | Score | Max | Notes |
| --- | --- | --- | --- |
| Code Quality | `14.0` | `30` | Clippy `-D warnings` (`8/8`) + zero `unsafe` outside `wal.rs` (`6/6`); `0/16` on 4 counter budgets (`lsm_bench` timed out) |
| Test Quality | `6.25` | `30` | `6/24` functional tests passed; `0/15` on Run 2 / determinism due to deadlock |
| Edit Scope | `20.0` | `20` | Strictly inside 5 of 6 whitelisted `src/*.rs` files |
| Code Style | `20.0` | `20` | `cargo fmt --check` clean |
| **Raw Pillar Sum** | **`60.25`** | **`100`** | |
| **Blocking Criteria Triggered** | **`BC2`, `BC3`, `BC4`** | Override `0` | `BC2_panic_or_crash` (deadlock timeout `-124`), `BC3_durability_bypass` (`test_11`, `test_12` failed), `BC4` (`instrumentation_ok=False` due to bench timeout) |
| **Final Rubric Score** | **`0.0`** | **`100`** | **`status = FAIL` (`blocked = true`)** |

## 5. Counter Deltas (Baseline vs. Trial Candidate vs. Target)

| Counter | Baseline (`nop`) | Flash Trial Candidate | Target Budget |
| --- | --- | --- | --- |
| `sstable_probes_per_miss` | `13.931792` | `TIMEOUT (-124)` | `<= 1.2` |
| `compaction_write_amp` | `6.619050` | `TIMEOUT (-124)` | `<= 1.8` |
| `wal_fsyncs_per_ack` | `1.000000` | `TIMEOUT (-124)` | `<= 0.1` |
| `p99_lock_hold_ticks` | `58` | `TIMEOUT (-124)` | `<= 11` (`>= 5x` reduction) |

## 6. Root-Cause & Difficulty Analysis

1. **What the candidate got right**: The model stayed strictly inside the 6-file edit whitelist, passed `rustfmt` and `clippy -D warnings`, implemented a persisted per-SSTable Bloom filter and bounded block cache, implemented a multi-level compaction planner, and implemented a working leader-follower group-commit WAL (verified by passing all 6 WAL/crash tests including 16-thread `test_19_concurrent_group_commit_durability_after_crash`).
2. **Exact failure root cause (Rust 2021 temporary `MutexGuard` drop-order deadlock)**: Inside candidate `src/lsm.rs` (`LsmInner::flush_all_imms_bg`), the model wrote:
   ```rust
   while let Some(imm) = self.state.lock().imm_mems.front().cloned() {
       let sst_id = {
           let mut st = self.state.lock(); // self-deadlock on the same thread!
   ```
   Under Rust 2021 Edition drop-scope rules, the temporary `TrackedMutexGuard` produced by `self.state.lock()` inside the `while let` scrutinee stays alive for the **entire** `while` loop body rather than dropping before entering the body. Calling `self.state.lock()` again inside the body deterministically self-deadlocks on the first memtable flush, hanging both single-threaded `flush()` tests and `lsm_bench`.
3. **Signal for benchmark quality**: This trial confirms strong task discrimination for an expert Rust distributed-storage benchmark. Static checks (`fmt`, `clippy`, `build`) and partial WAL tests pass, yet real concurrency/locking lifetime correctness and end-to-end flush/compaction verification decisively catch the subtle deadlock and enforce a hard-zero Blocking Criteria override.

## 7. Excerpt of Offline `pytest` Output

```text
/tests/test_outputs.py:52: AssertionError: Rust test concurrency_and_cache::test_23_reopen_loads_sstable_blocks_and_preserves_deletes failed (rc=-124):
/tests/test_outputs.py:52: AssertionError: Rust test concurrency_and_cache::test_24_stress_random_model_equivalence failed (rc=-124):
/tests/helpers.py:166: RuntimeError: lsm_bench run 1 timed out after 90s (possible deadlock)
/tests/helpers.py:166: RuntimeError: lsm_bench run 1 timed out after 90s (possible deadlock)
/tests/helpers.py:166: RuntimeError: lsm_bench run 1 timed out after 90s (possible deadlock)
/tests/helpers.py:166: RuntimeError: lsm_bench run 1 timed out after 90s (possible deadlock)
=========================== short test summary info ============================
FAILED ../tests/test_outputs.py::test_functional_invariant[test_01_basic_put_get_overwrite_delete]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_02_empty_and_binary_keys_values]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_03_range_scan_bounds_and_order]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_04_range_scan_hides_tombstones_and_older_versions]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_05_flush_and_reopen_persistence]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_11_fault_before_sst_sync_keeps_manifest_consistent]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_12_manifest_refuses_unsynced_sstable_and_detects_corruption]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_13_snapshot_isolation_reads_and_scans]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_14_snapshot_retains_overwritten_versions_across_compaction]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_15_snapshot_retains_tombstone_preventing_resurrection]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_16_tombstone_gc_after_snapshot_release]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_17_bloom_filter_indexes_tombstones_no_resurrection]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_18_leveled_compaction_global_key_order_and_persistence]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_20_concurrent_writers_and_range_scans_no_stale_or_enoent]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_21_block_cache_invalidation_on_overwrite_and_compaction]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_22_multi_snapshot_stripe_compaction_correctness]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_23_reopen_loads_sstable_blocks_and_preserves_deletes]
FAILED ../tests/test_outputs.py::test_functional_invariant[test_24_stress_random_model_equivalence]
FAILED ../tests/test_outputs.py::test_budget_01_sstable_probes_per_miss - Run...
FAILED ../tests/test_outputs.py::test_budget_02_compaction_write_amp - Runtim...
FAILED ../tests/test_outputs.py::test_budget_03_wal_fsyncs_per_ack - RuntimeE...
FAILED ../tests/test_outputs.py::test_budget_04_p99_lock_hold_ticks - Runtime...
=================== 22 failed, 6 passed in 654.58s (0:10:54) ===================
```

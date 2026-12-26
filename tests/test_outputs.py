# SPDX-License-Identifier: MIT
"""Independent verification suite: 24 correctness/crash/snapshot/range/concurrency tests
plus 4 deterministic counter budget tests verified across 2 deterministic runs."""

from __future__ import annotations

import pytest
from helpers import (
    BUDGET_MAX_FSYNCS_PER_ACK,
    BUDGET_MAX_P99_LOCK_TICKS,
    BUDGET_MAX_PROBES_PER_MISS,
    BUDGET_MAX_WRITE_AMP,
    get_two_bench_runs,
    run_rust_integration_test,
)

FUNCTIONAL_CASES: list[tuple[str, str]] = [
    ("core_and_range", "test_01_basic_put_get_overwrite_delete"),
    ("core_and_range", "test_02_empty_and_binary_keys_values"),
    ("core_and_range", "test_03_range_scan_bounds_and_order"),
    ("core_and_range", "test_04_range_scan_hides_tombstones_and_older_versions"),
    ("core_and_range", "test_05_flush_and_reopen_persistence"),
    ("core_and_range", "test_06_put_batch_atomicity_and_ordering"),
    ("crash_and_wal", "test_07_power_loss_preserves_all_acked_wal_writes"),
    ("crash_and_wal", "test_08_wal_torn_crc32_tail_truncation"),
    ("crash_and_wal", "test_09_wal_corrupted_crc_payload_tail_truncation"),
    ("crash_and_wal", "test_10_fault_before_wal_sync_loses_unacked_keeps_acked"),
    ("crash_and_wal", "test_11_fault_before_sst_sync_keeps_manifest_consistent"),
    ("crash_and_wal", "test_12_manifest_refuses_unsynced_sstable_and_detects_corruption"),
    ("snapshot_and_compaction", "test_13_snapshot_isolation_reads_and_scans"),
    ("snapshot_and_compaction", "test_14_snapshot_retains_overwritten_versions_across_compaction"),
    ("snapshot_and_compaction", "test_15_snapshot_retains_tombstone_preventing_resurrection"),
    ("snapshot_and_compaction", "test_16_tombstone_gc_after_snapshot_release"),
    ("snapshot_and_compaction", "test_17_bloom_filter_indexes_tombstones_no_resurrection"),
    ("snapshot_and_compaction", "test_18_leveled_compaction_global_key_order_and_persistence"),
    ("concurrency_and_cache", "test_19_concurrent_group_commit_durability_after_crash"),
    ("concurrency_and_cache", "test_20_concurrent_writers_and_range_scans_no_stale_or_enoent"),
    ("concurrency_and_cache", "test_21_block_cache_invalidation_on_overwrite_and_compaction"),
    ("concurrency_and_cache", "test_22_multi_snapshot_stripe_compaction_correctness"),
    ("concurrency_and_cache", "test_23_reopen_loads_sstable_blocks_and_preserves_deletes"),
    ("concurrency_and_cache", "test_24_stress_random_model_equivalence"),
]


@pytest.mark.parametrize(
    ("target_file", "test_name"),
    FUNCTIONAL_CASES,
    ids=[case[1] for case in FUNCTIONAL_CASES],
)
def test_functional_invariant(target_file: str, test_name: str) -> None:
    proc = run_rust_integration_test(target_file, test_name)
    assert proc.returncode == 0, (
        f"Rust test {target_file}::{test_name} failed (rc={proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


def test_budget_01_sstable_probes_per_miss() -> None:
    runs = get_two_bench_runs()
    for idx, data in enumerate(runs, start=1):
        probes = float(data["sstable_probes_per_miss"])
        reopen_probes = float(data["reopen_sstable_probes_per_miss"])
        reopen_reads = int(data["reopen_sstable_block_reads_total"])
        assert probes <= BUDGET_MAX_PROBES_PER_MISS, (
            f"Run {idx}: sstable_probes_per_miss={probes:.4f} > {BUDGET_MAX_PROBES_PER_MISS}"
        )
        assert reopen_probes <= BUDGET_MAX_PROBES_PER_MISS, (
            f"Run {idx}: reopen_sstable_probes_per_miss={reopen_probes:.4f} "
            f"> {BUDGET_MAX_PROBES_PER_MISS} (Bloom filters must persist on disk)"
        )
        assert reopen_reads > 0, (
            f"Run {idx}: reopen_sstable_block_reads_total={reopen_reads} (cold hits must read SSTables)"
        )


def test_budget_02_compaction_write_amp() -> None:
    runs = get_two_bench_runs()
    for idx, data in enumerate(runs, start=1):
        write_amp = float(data["compaction_write_amp"])
        compaction_runs = int(data["compaction_runs"])
        flush_bytes = int(data["flush_bytes_written"])
        l0_count = int(data["level_counts"][0])
        assert flush_bytes > 0, f"Run {idx}: flush_bytes_written must be > 0"
        assert compaction_runs > 0, f"Run {idx}: compaction_runs must be > 0"
        assert l0_count < 4, f"Run {idx}: L0 file count {l0_count} exceeded compaction trigger"
        assert write_amp <= BUDGET_MAX_WRITE_AMP, (
            f"Run {idx}: compaction_write_amp={write_amp:.4f} > {BUDGET_MAX_WRITE_AMP}"
        )


def test_budget_03_wal_fsyncs_per_ack() -> None:
    runs = get_two_bench_runs()
    for idx, data in enumerate(runs, start=1):
        fsyncs_per_ack = float(data["wal_fsyncs_per_ack"])
        wal_fsyncs = int(data["wal_fsyncs_total"])
        wal_bytes = int(data["wal_bytes_written"])
        acked = int(data["acked_writes_total"])
        assert acked == 12000, f"Run {idx}: expected 12000 acked writes, got {acked}"
        assert wal_fsyncs > 0, f"Run {idx}: wal_fsyncs_total must be > 0 (durability bypass)"
        assert wal_bytes > 0, f"Run {idx}: wal_bytes_written must be > 0"
        assert fsyncs_per_ack <= BUDGET_MAX_FSYNCS_PER_ACK, (
            f"Run {idx}: wal_fsyncs_per_ack={fsyncs_per_ack:.4f} > {BUDGET_MAX_FSYNCS_PER_ACK}"
        )


def test_budget_04_p99_lock_hold_ticks() -> None:
    runs = get_two_bench_runs()
    for idx, data in enumerate(runs, start=1):
        p99 = int(data["p99_lock_hold_ticks"])
        acquisitions = int(data["lock_acquisitions_total"])
        assert acquisitions >= 25000, (
            f"Run {idx}: lock_acquisitions_total={acquisitions} < 25000 "
            "(TrackedMutex instrumentation must remain wired)"
        )
        assert p99 >= 1, f"Run {idx}: p99_lock_hold_ticks must be >= 1"
        assert p99 <= BUDGET_MAX_P99_LOCK_TICKS, (
            f"Run {idx}: p99_lock_hold_ticks={p99} > {BUDGET_MAX_P99_LOCK_TICKS} "
            "(must achieve >=5x reduction vs baseline 58 ticks)"
        )

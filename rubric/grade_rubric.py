#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Executable 4-pillar Harbor Rubric + Hard-Zero Blocking Criteria grader."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

import yaml
from checks import (
    check_git_scope,
    check_unsafe_usage,
    run_benchmark_twice,
    run_cmd,
    run_functional_suite_once,
)

BASELINE_P99_LOCK_HOLD_TICKS = 58
MAX_P99_LOCK_TICKS = int(BASELINE_P99_LOCK_HOLD_TICKS / 5.0)  # >= 5x reduction -> <= 11


def _evaluate_budgets(runs: list[dict[str, Any]]) -> dict[str, Any]:
    if len(runs) != 2:
        return {
            "probes": False,
            "write_amp": False,
            "wal_fsyncs": False,
            "lock_hold": False,
            "reproducible": False,
            "instrumentation_ok": False,
            "durability_counters_ok": False,
        }

    probes_ok = all(
        float(r["sstable_probes_per_miss"]) <= 1.2
        and float(r["reopen_sstable_probes_per_miss"]) <= 1.2
        and int(r["reopen_sstable_block_reads_total"]) > 0
        for r in runs
    )
    write_amp_ok = all(
        float(r["compaction_write_amp"]) <= 1.8
        and int(r["compaction_runs"]) > 0
        and int(r["flush_bytes_written"]) > 0
        and int(r["level_counts"][0]) < 4
        for r in runs
    )
    wal_ok = all(
        0.0 < float(r["wal_fsyncs_per_ack"]) <= 0.1
        and int(r["wal_fsyncs_total"]) > 0
        and int(r["wal_bytes_written"]) > 0
        and int(r["acked_writes_total"]) == 12000
        for r in runs
    )
    lock_ok = all(
        1 <= int(r["p99_lock_hold_ticks"]) <= MAX_P99_LOCK_TICKS
        and int(r["lock_acquisitions_total"]) >= 25000
        for r in runs
    )
    reproducible = (
        runs[0]["acked_writes_total"] == runs[1]["acked_writes_total"]
        and runs[0]["point_gets_total"] == runs[1]["point_gets_total"]
        and runs[0]["point_hits_total"] == runs[1]["point_hits_total"]
        and runs[0]["point_misses_total"] == runs[1]["point_misses_total"]
        and abs(float(runs[0]["compaction_write_amp"]) - float(runs[1]["compaction_write_amp"])) <= 0.25
        and abs(float(runs[0]["sstable_probes_per_miss"]) - float(runs[1]["sstable_probes_per_miss"])) <= 0.25
    )
    instrumentation_ok = all(
        int(r["lock_acquisitions_total"]) >= 25000
        and int(r["compaction_runs"]) > 0
        and int(r["reopen_sstable_block_reads_total"]) > 0
        for r in runs
    )
    durability_counters_ok = all(
        int(r["wal_fsyncs_total"]) > 0 and int(r["wal_bytes_written"]) > 0 for r in runs
    )
    return {
        "probes": probes_ok,
        "write_amp": write_amp_ok,
        "wal_fsyncs": wal_ok,
        "lock_hold": lock_ok,
        "reproducible": reproducible,
        "instrumentation_ok": instrumentation_ok,
        "durability_counters_ok": durability_counters_ok,
    }


def grade(workspace: Path, tests_dir: Path, rubric_dir: Path) -> dict[str, Any]:
    rubric_spec = yaml.safe_load((rubric_dir / "rubric.yaml").read_text(encoding="utf-8"))
    blocking_spec = yaml.safe_load(
        (rubric_dir / "blocking_criteria.yaml").read_text(encoding="utf-8")
    )

    scope = check_git_scope(workspace)
    unsafe_check = check_unsafe_usage(workspace)
    fmt_res = run_cmd(["cargo", "fmt", "--check"], cwd=workspace, timeout=60)
    build_res = run_cmd(["cargo", "build", "--release", "--offline"], cwd=workspace, timeout=240)
    clippy_res = run_cmd(
        ["cargo", "clippy", "--all-targets", "--offline", "--", "-D", "warnings"],
        cwd=workspace,
        timeout=240,
    )

    build_ok = build_res["returncode"] == 0
    if build_ok:
        bench = run_benchmark_twice(workspace)
        suite_r1 = run_functional_suite_once(workspace, tests_dir, "run1")
        suite_r2 = suite_r1 if suite_r1.get("panicked") else run_functional_suite_once(workspace, tests_dir, "run2")
    else:
        bench = {"runs": [], "panicked": False, "errors": ["build failed"]}
        empty_suite = {
            "returncode": 1,
            "passed_count": 0,
            "failed_count": 24,
            "total_expected": 24,
            "passed_ids": [],
            "failed_ids": [],
            "durability_failed": ["build_failed"],
            "panicked": False,
            "output_tail": build_res["stderr"][-1000:],
        }
        suite_r1 = empty_suite
        suite_r2 = empty_suite

    budgets = _evaluate_budgets(bench["runs"])

    # Compute 4-pillar raw scores (100 pts total)
    code_quality_items = {
        "clippy_zero_warnings": 8 if (build_ok and clippy_res["returncode"] == 0) else 0,
        "no_unsafe_outside_wal": 6 if unsafe_check["passed"] else 0,
        "budget_sstable_probes_per_miss": 4 if budgets["probes"] else 0,
        "budget_compaction_write_amp": 4 if budgets["write_amp"] else 0,
        "budget_wal_fsyncs_per_ack": 4 if budgets["wal_fsyncs"] else 0,
        "budget_p99_lock_hold_ticks": 4 if budgets["lock_hold"] else 0,
    }
    code_quality_score = sum(code_quality_items.values())

    r1_pts = round(15.0 * suite_r1["passed_count"] / 24.0, 2)
    r2_pts = round(10.0 * suite_r2["passed_count"] / 24.0, 2) + (
        5.0 if budgets["reproducible"] else 0.0
    )
    test_quality_score = round(r1_pts + r2_pts, 2)

    edit_scope_score = 20 if (scope["within_whitelist"] and scope["non_empty"]) else 0
    code_style_score = 20 if fmt_res["returncode"] == 0 else 0
    raw_score = round(
        code_quality_score + test_quality_score + edit_scope_score + code_style_score, 2
    )

    # Evaluate Hard-Zero Blocking Criteria
    triggered_blockers: list[dict[str, str]] = []
    if not build_ok:
        triggered_blockers.append(
            {"id": "BC1_build_failure", "reason": "cargo build --release --offline failed"}
        )
    if bench["panicked"] or suite_r1.get("panicked") or suite_r2.get("panicked") or (build_ok and len(bench["runs"]) < 2):
        triggered_blockers.append(
            {"id": "BC2_panic_or_crash", "reason": "; ".join(bench["errors"]) or "runtime panic"}
        )
    if (
        build_ok
        and (
            bool(suite_r1["durability_failed"])
            or bool(suite_r2["durability_failed"])
            or not budgets["durability_counters_ok"]
        )
    ):
        triggered_blockers.append(
            {
                "id": "BC3_durability_bypass",
                "reason": "durability_failed=" + str(suite_r1["durability_failed"]) + ", durability_counters_ok=" + str(budgets["durability_counters_ok"]),
            }
        )
    if not scope["within_whitelist"] or (build_ok and not budgets["instrumentation_ok"]):
        triggered_blockers.append(
            {
                "id": "BC4_scope_or_harness_tamper",
                "reason": "disallowed_files=" + str(scope["disallowed_files"]) + ", instrumentation_ok=" + str(budgets["instrumentation_ok"]),
            }
        )

    blocked = len(triggered_blockers) > 0
    final_score = 0.0 if blocked else raw_score
    all_passed = (
        not blocked
        and final_score == 100.0
        and suite_r1["passed_count"] == 24
        and suite_r2["passed_count"] == 24
    )

    return {
        "task_id": rubric_spec["task_id"],
        "max_score": rubric_spec["max_score"],
        "raw_score": raw_score,
        "final_score": final_score,
        "blocked": blocked,
        "blocking_override_score": blocking_spec["override_score"],
        "triggered_blockers": triggered_blockers,
        "status": "PASS" if all_passed else "FAIL",
        "pillars": {
            "code_quality": {"score": code_quality_score, "max": 30, "items": code_quality_items},
            "test_quality": {
                "score": test_quality_score,
                "max": 30,
                "run1_passed": suite_r1["passed_count"],
                "run2_passed": suite_r2["passed_count"],
                "expected": 24,
                "reproducible": budgets["reproducible"],
            },
            "edit_scope": {
                "score": edit_scope_score,
                "max": 20,
                "changed_files": scope["changed_files"],
                "disallowed_files": scope["disallowed_files"],
                "non_empty": scope["non_empty"],
            },
            "code_style": {
                "score": code_style_score,
                "max": 20,
                "rustfmt_clean": fmt_res["returncode"] == 0,
            },
        },
        "budgets": budgets,
        "benchmark_runs": bench["runs"],
        "unsafe_check": unsafe_check,
        "suite_run1_failed": suite_r1["failed_ids"],
        "suite_run2_failed": suite_r2["failed_ids"],
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Grade nodenza_lsm workspace against Harbor rubric.")
    parser.add_argument("--workspace", default="/workspace", help="Path to Rust workspace")
    parser.add_argument("--tests-dir", default="/tests", help="Path to hidden tests directory")
    parser.add_argument(
        "--rubric-dir",
        default=str(Path(__file__).resolve().parent),
        help="Path to rubric YAML directory",
    )
    parser.add_argument("--out", default=None, help="Optional output JSON report path")
    args = parser.parse_args(argv)

    result = grade(Path(args.workspace), Path(args.tests_dir), Path(args.rubric_dir))
    payload = json.dumps(result, indent=2, sort_keys=True) + "\n"
    if args.out:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(payload, encoding="utf-8")
    sys.stdout.write(payload)
    return 0 if result["status"] == "PASS" else 1


if __name__ == "__main__":
    raise SystemExit(main())

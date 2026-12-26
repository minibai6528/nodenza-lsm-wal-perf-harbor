# SPDX-License-Identifier: MIT
"""Modular verification checks backing rubric/grade_rubric.py."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
from pathlib import Path
from typing import Any

ALLOWED_EDIT_FILES: frozenset[str] = frozenset(
    {
        "src/lsm.rs",
        "src/memtable.rs",
        "src/sstable.rs",
        "src/compaction.rs",
        "src/wal.rs",
        "src/manifest.rs",
    }
)

DURABILITY_TEST_IDS: frozenset[str] = frozenset(
    {
        "test_07_power_loss_preserves_all_acked_wal_writes",
        "test_08_wal_torn_crc32_tail_truncation",
        "test_09_wal_corrupted_crc_payload_tail_truncation",
        "test_10_fault_before_wal_sync_loses_unacked_keeps_acked",
        "test_11_fault_before_sst_sync_keeps_manifest_consistent",
        "test_12_manifest_refuses_unsynced_sstable_and_detects_corruption",
        "test_19_concurrent_group_commit_durability_after_crash",
    }
)

UNSAFE_TOKEN_RE = re.compile(r"\bunsafe\b")


def offline_env() -> dict[str, str]:
    env = os.environ.copy()
    env["CARGO_NET_OFFLINE"] = "true"
    return env


def run_cmd(
    cmd: list[str],
    cwd: Path,
    timeout: int = 240,
    extra_env: dict[str, str] | None = None,
) -> dict[str, Any]:
    env = offline_env()
    if extra_env:
        env.update(extra_env)
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(cwd),
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
        return {
            "cmd": " ".join(cmd),
            "returncode": proc.returncode,
            "stdout": proc.stdout,
            "stderr": proc.stderr,
            "timed_out": False,
        }
    except subprocess.TimeoutExpired as exc:
        out = exc.stdout.decode("utf-8", errors="replace") if isinstance(exc.stdout, bytes) else (exc.stdout or "")
        err = exc.stderr.decode("utf-8", errors="replace") if isinstance(exc.stderr, bytes) else (exc.stderr or "")
        return {
            "cmd": " ".join(cmd),
            "returncode": -124,
            "stdout": out,
            "stderr": err + f"\nTIMEOUT after {timeout}s (possible deadlock)",
            "timed_out": True,
        }


def check_git_scope(workspace: Path) -> dict[str, Any]:
    diff_res = run_cmd(["git", "diff", "--name-only", "HEAD"], cwd=workspace, timeout=30)
    untracked_res = run_cmd(
        ["git", "ls-files", "--others", "--exclude-standard"], cwd=workspace, timeout=30
    )
    changed: set[str] = set()
    for out in (diff_res["stdout"], untracked_res["stdout"]):
        for line in out.splitlines():
            clean = line.strip()
            if clean and not clean.startswith("target/"):
                changed.add(clean)

    sorted_changed = sorted(changed)
    disallowed = [p for p in sorted_changed if p not in ALLOWED_EDIT_FILES]
    return {
        "changed_files": sorted_changed,
        "disallowed_files": disallowed,
        "non_empty": len(sorted_changed) > 0,
        "within_whitelist": len(disallowed) == 0,
    }


def check_unsafe_usage(workspace: Path) -> dict[str, Any]:
    violations: list[dict[str, Any]] = []
    src_dir = workspace / "src"
    for rs_path in sorted(src_dir.rglob("*.rs")):
        rel = rs_path.relative_to(workspace).as_posix()
        if rel == "src/wal.rs":
            continue
        for lineno, line in enumerate(rs_path.read_text(encoding="utf-8").splitlines(), start=1):
            code = line.split("//", 1)[0]
            if UNSAFE_TOKEN_RE.search(code):
                violations.append({"file": rel, "line": lineno, "text": line.strip()})
    return {"passed": len(violations) == 0, "violations": violations}


def run_benchmark_twice(workspace: Path) -> dict[str, Any]:
    bench_bin = workspace / "target" / "release" / "lsm_bench"
    runs: list[dict[str, Any]] = []
    panicked = False
    errors: list[str] = []

    for run_idx in (1, 2):
        data_dir = Path(f"/tmp/nodenza_rubric_bench_{os.getpid()}_{run_idx}")
        if data_dir.exists():
            shutil.rmtree(data_dir, ignore_errors=True)
        res = run_cmd(
            [
                str(bench_bin),
                "--seed",
                "922915",
                "--ops",
                "40000",
                "--zipf",
                "0.9",
                "--threads",
                "16",
                "--data-dir",
                str(data_dir),
            ],
            cwd=workspace,
            timeout=90,
        )
        if data_dir.exists():
            shutil.rmtree(data_dir, ignore_errors=True)
        combined = res["stdout"] + "\n" + res["stderr"]
        if "panicked at" in combined or res["returncode"] < 0 or res.get("timed_out"):
            panicked = True
        if res["returncode"] != 0:
            rc_val = res["returncode"]
            err_tail = res["stderr"][-400:]
            errors.append(f"run {run_idx} exited {rc_val}: {err_tail}")
            if res.get("timed_out"):
                break
            continue
        try:
            runs.append(json.loads(res["stdout"]))
        except json.JSONDecodeError as exc:
            errors.append(f"run {run_idx} invalid JSON: {exc}")

    return {"runs": runs, "panicked": panicked, "errors": errors}


def run_functional_suite_once(
    workspace: Path,
    tests_dir: Path,
    run_label: str,
) -> dict[str, Any]:
    """Runs the 24 functional Rust integration tests via pytest and parses per-test results."""
    report_path = Path(f"/tmp/nodenza_pytest_{os.getpid()}_{run_label}.txt")
    res = run_cmd(
        [
            "python3",
            "-m",
            "pytest",
            str(tests_dir / "test_outputs.py"),
            "-k",
            "test_functional_invariant",
            "-v",
            "--tb=short",
            "--no-header",
            "-p",
            "no:cacheprovider",
        ],
        cwd=tests_dir,
        timeout=420,
        extra_env={"LSM_WORKSPACE": str(workspace)},
    )
    report_path.write_text(res["stdout"] + "\n" + res["stderr"], encoding="utf-8")

    passed_ids: list[str] = []
    failed_ids: list[str] = []
    for line in res["stdout"].splitlines():
        m = re.search(r"test_functional_invariant\[([^\]]+)\]\s+(PASSED|FAILED|ERROR)", line)
        if not m:
            continue
        tid, state = m.group(1), m.group(2)
        if state == "PASSED":
            passed_ids.append(tid)
        else:
            failed_ids.append(tid)

    combined = res["stdout"] + "\n" + res["stderr"]
    panicked = ("panicked at" in combined and "should_fail" not in combined) or bool(res.get("timed_out")) or ("TIMEOUT after" in combined)
    durability_failed = sorted(set(failed_ids) & DURABILITY_TEST_IDS)

    return {
        "returncode": res["returncode"],
        "passed_count": len(passed_ids),
        "failed_count": len(failed_ids),
        "total_expected": 24,
        "passed_ids": sorted(passed_ids),
        "failed_ids": sorted(failed_ids),
        "durability_failed": durability_failed,
        "panicked": panicked,
        "output_tail": combined[-1200:],
    }

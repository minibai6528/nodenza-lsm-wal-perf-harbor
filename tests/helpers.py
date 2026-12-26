# SPDX-License-Identifier: MIT
"""Offline build and execution helpers for nodenza_lsm Harbor tests."""

from __future__ import annotations

import functools
import json
import os
import shutil
import subprocess
from pathlib import Path
from typing import Any

WORKSPACE = Path(os.environ.get("LSM_WORKSPACE", "/workspace"))
TESTS_DIR = Path(__file__).resolve().parent
HARNESS_SRC = TESTS_DIR / "harness"
HARNESS_STAGE = Path("/tmp/nodenza_lsm_eval_stage")

BASELINE_P99_LOCK_HOLD_TICKS = 58
BUDGET_MAX_PROBES_PER_MISS = 1.2
BUDGET_MAX_WRITE_AMP = 1.8
BUDGET_MAX_FSYNCS_PER_ACK = 0.1
BUDGET_MIN_LOCK_REDUCTION = 5.0
BUDGET_MAX_P99_LOCK_TICKS = int(BASELINE_P99_LOCK_HOLD_TICKS / BUDGET_MIN_LOCK_REDUCTION)


def _offline_env() -> dict[str, str]:
    env = os.environ.copy()
    env["CARGO_NET_OFFLINE"] = "true"
    return env


@functools.lru_cache(maxsize=1)
def build_eval_harness() -> Path:
    """Stages and compiles the hidden Rust integration test crate without modifying /workspace."""
    if HARNESS_STAGE.exists():
        shutil.rmtree(HARNESS_STAGE)
    shutil.copytree(HARNESS_SRC, HARNESS_STAGE)

    cargo_toml = HARNESS_STAGE / "Cargo.toml"
    cargo_toml.write_text(
        cargo_toml.read_text(encoding="utf-8").replace("/workspace", str(WORKSPACE)),
        encoding="utf-8",
    )

    cargo_cfg_dir = HARNESS_STAGE / ".cargo"
    cargo_cfg_dir.mkdir(parents=True, exist_ok=True)
    vendor_dir = WORKSPACE / "vendor"
    (cargo_cfg_dir / "config.toml").write_text(
        "[source.crates-io]\n"
        "replace-with = \"vendored-sources\"\n\n"
        "[source.vendored-sources]\n"
        f"directory = \"{vendor_dir}\"\n",
        encoding="utf-8",
    )

    # Share release/dev target artifacts outside /workspace to keep workspace git clean.
    env = _offline_env()
    env["CARGO_TARGET_DIR"] = "/tmp/nodenza_eval_target"

    proc = subprocess.run(
        ["cargo", "test", "--offline", "--no-run"],
        cwd=str(HARNESS_STAGE),
        env=env,
        capture_output=True,
        text=True,
        timeout=240,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"failed to compile eval harness (rc={proc.returncode}):\n"
            f"{proc.stdout}\n{proc.stderr}"
        )
    return HARNESS_STAGE


def run_rust_integration_test(target_file: str, test_name: str) -> subprocess.CompletedProcess[str]:
    """Executes one named Rust integration test from the staged hidden harness."""
    stage = build_eval_harness()
    env = _offline_env()
    env["CARGO_TARGET_DIR"] = "/tmp/nodenza_eval_target"
    cmd = [
        "cargo",
        "test",
        "--offline",
        "--test",
        target_file,
        test_name,
        "--",
        "--exact",
        "--nocapture",
    ]
    try:
        return subprocess.run(
            cmd,
            cwd=str(stage),
            env=env,
            capture_output=True,
            text=True,
            timeout=15,
            check=False,
        )
    except subprocess.TimeoutExpired:
        return subprocess.CompletedProcess(
            args=cmd,
            returncode=-124,
            stdout="",
            stderr=f"TIMEOUT after 15s running {target_file}::{test_name} (possible deadlock)",
        )


@functools.lru_cache(maxsize=1)
def build_release_bench() -> Path:
    """Builds the workspace release binary cleanly offline."""
    proc = subprocess.run(
        ["cargo", "build", "--release", "--offline", "--bin", "lsm_bench"],
        cwd=str(WORKSPACE),
        env=_offline_env(),
        capture_output=True,
        text=True,
        timeout=240,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"failed to build lsm_bench (rc={proc.returncode}):\n"
            f"{proc.stdout}\n{proc.stderr}"
        )
    return WORKSPACE / "target" / "release" / "lsm_bench"


def run_single_bench(run_index: int) -> dict[str, Any]:
    """Runs one deterministic seeded Zipf 0.9 40k-op benchmark and parses JSON counters."""
    bench_bin = build_release_bench()
    data_dir = Path(f"/tmp/nodenza_bench_run_{os.getpid()}_{run_index}")
    if data_dir.exists():
        shutil.rmtree(data_dir)

    cmd = [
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
    ]
    try:
        proc = subprocess.run(
            cmd,
            cwd=str(WORKSPACE),
            env=_offline_env(),
            capture_output=True,
            text=True,
            timeout=90,
            check=False,
        )
    except subprocess.TimeoutExpired:
        if data_dir.exists():
            shutil.rmtree(data_dir, ignore_errors=True)
        raise RuntimeError(f"lsm_bench run {run_index} timed out after 90s (possible deadlock)")
    if data_dir.exists():
        shutil.rmtree(data_dir, ignore_errors=True)
    if proc.returncode != 0:
        raise RuntimeError(
            f"lsm_bench run {run_index} failed (rc={proc.returncode}):\n"
            f"{proc.stdout}\n{proc.stderr}"
        )
    return json.loads(proc.stdout)


@functools.lru_cache(maxsize=1)
def get_two_bench_runs() -> tuple[dict[str, Any], dict[str, Any]]:
    """Executes 2 independent deterministic runs of lsm_bench."""
    return (run_single_bench(1), run_single_bench(2))

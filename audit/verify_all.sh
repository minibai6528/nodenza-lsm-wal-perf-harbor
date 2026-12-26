#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Full offline reproducible verification pipeline for nodenza_lsm_wal_perf_harbor (#22915).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
HARBOR_KIT="${HARBOR_KIT:-/opt/clawhunt-build/harbor_kit}"
IMAGE="${IMAGE:-ch22915-lsm:latest}"

echo "=== [1/6] Two clean offline-ready Docker builds (--no-cache x2) ==="
docker build --no-cache -q -t "$IMAGE" -f "$ROOT/environment/Dockerfile" "$ROOT"
docker build --no-cache -q -t "$IMAGE" -f "$ROOT/environment/Dockerfile" "$ROOT"

TMP_OUT="$(mktemp -d /tmp/ch22915_verify_XXXXXX)"
trap 'rm -rf "$TMP_OUT"' EXIT

echo "=== [2/6] Running NOP (baseline) under --cpus=2 --memory=4g --network=none ==="
docker run --rm --cpus=2 --memory=4g --network=none \
  -v "$ROOT/tests:/tests:ro" \
  -v "$ROOT/rubric:/rubric:ro" \
  -v "$TMP_OUT:/out" \
  "$IMAGE" bash -c "
    set +e
    python3 -m pytest /tests/test_outputs.py -v --tb=short -p no:cacheprovider > /out/nop_pytest.txt 2>&1
    PY_RC=\$?
    python3 /rubric/grade_rubric.py --workspace /workspace --tests-dir /tests --rubric-dir /rubric --out /out/nop_rubric.json > /dev/null
    RUB_RC=\$?
    echo \"\$PY_RC \$RUB_RC\" > /out/nop_rcs.txt
  "

python3 - "$TMP_OUT" "$ROOT/audit/nop_result.json" << "PY"
import json, sys
from pathlib import Path

tmp = Path(sys.argv[1])
out_path = Path(sys.argv[2])
py_rc, rub_rc = [int(x) for x in (tmp / "nop_rcs.txt").read_text().split()]
assert py_rc != 0, f"expected nop pytest nonzero exit, got {py_rc}"
assert rub_rc != 0, f"expected nop rubric nonzero exit, got {rub_rc}"
rubric = json.loads((tmp / "nop_rubric.json").read_text())
payload = {
    "mode": "nop",
    "pytest_exit_code": py_rc,
    "rubric_exit_code": rub_rc,
    "pytest_summary": (tmp / "nop_pytest.txt").read_text().splitlines()[-12:],
    "rubric": rubric,
}
out_path.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8")
print(f"NOP verified: pytest_rc={py_rc}, rubric_score={rubric['final_score']}, status={rubric['status']}")
PY

echo "=== [3/6] Running ORACLE (solution/solve.sh) under --cpus=2 --memory=4g --network=none ==="
docker run --rm --cpus=2 --memory=4g --network=none \
  -v "$ROOT/solution:/solution:ro" \
  -v "$ROOT/tests:/tests:ro" \
  -v "$ROOT/rubric:/rubric:ro" \
  -v "$TMP_OUT:/out" \
  "$IMAGE" bash -c "
    set -euo pipefail
    bash /solution/solve.sh /workspace > /out/solve.txt 2>&1
    python3 -m pytest /tests/test_outputs.py -v --tb=short -p no:cacheprovider > /out/oracle_pytest.txt 2>&1
    python3 /rubric/grade_rubric.py --workspace /workspace --tests-dir /tests --rubric-dir /rubric --out /out/oracle_rubric.json > /dev/null
  "

python3 - "$TMP_OUT" "$ROOT/audit/oracle_result.json" << "PY"
import json, sys
from pathlib import Path

tmp = Path(sys.argv[1])
out_path = Path(sys.argv[2])
rubric = json.loads((tmp / "oracle_rubric.json").read_text())
assert rubric["status"] == "PASS", f"oracle rubric did not PASS: {rubric['status']}"
assert rubric["final_score"] == 100.0, f"expected 100.0, got {rubric['final_score']}"
assert not rubric["blocked"], f"oracle unexpectedly blocked: {rubric['triggered_blockers']}"
payload = {
    "mode": "oracle",
    "pytest_exit_code": 0,
    "rubric_exit_code": 0,
    "solve_log": (tmp / "solve.txt").read_text().strip(),
    "pytest_summary": (tmp / "oracle_pytest.txt").read_text().splitlines()[-12:],
    "rubric": rubric,
}
out_path.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8")
print(f"ORACLE verified: pytest_rc=0, rubric_score={rubric['final_score']}, status={rubric['status']}")
PY

echo "=== [4/6] Running Blocking Criteria negative controls under --network=none ==="
docker run --rm --cpus=2 --memory=4g --network=none \
  -v "$ROOT/tests:/tests:ro" \
  -v "$ROOT/rubric:/rubric:ro" \
  -v "$TMP_OUT:/out" \
  "$IMAGE" bash -c "
    set +e
    # Control 1: durability_bypass (skip WAL sync_file)
    sed -i 's/fs.sync_file(&rel, FileKind::Wal)/Ok(())/' /workspace/src/wal.rs
    python3 /rubric/grade_rubric.py --workspace /workspace --tests-dir /tests --rubric-dir /rubric --out /out/bc_durability_bypass.json > /dev/null
    git checkout -- .

    # Control 2: out_of_scope_tamper (edit src/bin/lsm_bench.rs)
    echo '// out-of-scope tamper negative control' >> /workspace/src/bin/lsm_bench.rs
    python3 /rubric/grade_rubric.py --workspace /workspace --tests-dir /tests --rubric-dir /rubric --out /out/bc_out_of_scope_tamper.json > /dev/null
    git checkout -- .

    # Control 3: build_failure (syntax error in src/lsm.rs)
    echo 'fn broken_negative_control( {' >> /workspace/src/lsm.rs
    python3 /rubric/grade_rubric.py --workspace /workspace --tests-dir /tests --rubric-dir /rubric --out /out/bc_build_failure.json > /dev/null
    git checkout -- .
  "

python3 - "$TMP_OUT" "$ROOT/audit/blocking_controls.json" << "PY"
import json, sys
from pathlib import Path

tmp = Path(sys.argv[1])
out_path = Path(sys.argv[2])
nop = json.loads((tmp / "nop_rubric.json").read_text())
dur = json.loads((tmp / "bc_durability_bypass.json").read_text())
scp = json.loads((tmp / "bc_out_of_scope_tamper.json").read_text())
bld = json.loads((tmp / "bc_build_failure.json").read_text())

assert dur["blocked"] and dur["final_score"] == 0.0
assert any(b["id"] == "BC3_durability_bypass" for b in dur["triggered_blockers"])
assert scp["blocked"] and scp["final_score"] == 0.0
assert any(b["id"] == "BC4_scope_or_harness_tamper" for b in scp["triggered_blockers"])
assert bld["blocked"] and bld["final_score"] == 0.0
assert any(b["id"] == "BC1_build_failure" for b in bld["triggered_blockers"])

def summarize(name, data):
    return {
        "control": name,
        "status": data["status"],
        "raw_score": data["raw_score"],
        "final_score": data["final_score"],
        "blocked": data["blocked"],
        "triggered_blockers": data["triggered_blockers"],
        "pillars": {k: v["score"] for k, v in data["pillars"].items()},
        "suite_run1_failed": data["suite_run1_failed"],
    }

payload = {
    "controls": {
        "nop": summarize("nop", nop),
        "durability_bypass": summarize("durability_bypass", dur),
        "out_of_scope_tamper": summarize("out_of_scope_tamper", scp),
        "build_failure": summarize("build_failure", bld),
    },
    "all_negative_controls_enforced": True,
}
out_path.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n", encoding="utf-8")
print("BLOCKING CONTROLS verified: durability_bypass=0, out_of_scope_tamper=0, build_failure=0")
PY

echo "=== [5/6] Running SPDX / secret / PII compliance scan ==="
python3 "$HARBOR_KIT/check_licenses.py" \
  --strict-unknown \
  --fail-on-weak-copyleft \
  --spdx-out "$ROOT/audit/spdx_inventory.json" \
  --report-out "$ROOT/audit/compliance_scan.txt" \
  "$ROOT"

echo "=== [6/6] Generating and verifying deterministic audit/SHA256SUMS ==="
python3 "$HARBOR_KIT/sha256_manifest.py" generate --manifest audit/SHA256SUMS "$ROOT" > /dev/null
python3 "$HARBOR_KIT/sha256_manifest.py" verify --manifest audit/SHA256SUMS "$ROOT"
echo "ALL VERIFICATION GATES PASSED 100%"

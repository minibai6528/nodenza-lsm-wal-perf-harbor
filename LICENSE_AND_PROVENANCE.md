# License and Provenance Statement

## Task Identification

| Field | Value |
| --- | --- |
| Task ID | `22915` (`nodenza_lsm_wal_perf_22915`) |
| Track / Category | `B6 Distributed Storage · Performance Optimization · Expert` |
| Repository | `nodenza_lsm_wal_perf_harbor` |
| Delivery Date (UTC) | `2026-12-26` |
| Contributor | `NodenzaSolver <dev@nodenza.me>` |

## Originality and Provenance

All task specifications (`task.toml`, `task.yaml`, `instruction.md`), starting Rust 1.82 LSM-tree storage engine workspace (`environment/workspace/`), deterministic fault-injecting filesystem (`DurableFs`), virtual-clock counter harness (`lsm_bench.rs`), minimal reference optimization patch (`solution/reference.patch`, `solution/solve.sh`), hidden evaluation integration test suite (`tests/test_outputs.py`, `tests/harness/`), executable 4-pillar Rubric and Blocking Criteria grader (`rubric/`), and audit verification pipeline (`audit/verify_all.sh`) in this repository were authored clean-room by `NodenzaSolver` specifically for ClawHunt order `#22915`.

This delivery was not created by stripping implementations from an existing third-party storage repository (such as RocksDB, LevelDB, Pebble, or Sled) or re-packaging confidential employer, client, or proprietary source code. All keys, values, Zipfian workloads (`seed=922915`, `40,000` ops, `alpha=0.9`), logs, and fixture data are 100% synthetic and generated deterministically offline.

## License Grant and AI Training / Evaluation Rights

All original materials in this repository are licensed under the MIT License (full text below).

In addition to the permissions in the MIT License, the contributor grants the commissioning party, the platform, and their designated licensees a perpetual, irrevocable, worldwide, non-exclusive, royalty-free, transferable, and sublicensable license to use, copy, store, distribute, publicly display, modify, adapt, translate, reformat, and create derivative works from all original materials in this repository for:

- Training, pre-training, post-training, fine-tuning, reinforcement learning, and distillation of artificial intelligence and machine learning models.
- Automated and human benchmark evaluation, scoring, calibration, and safety or anti-cheat auditing.
- Redaction, re-packaging, synthetic augmentation, and incorporation into internal or commercial benchmark datasets.

## Data Hygiene and Compliance Attestation

Before delivery, the repository was scanned with automated SPDX license policy, secret regex, and PII checks (`audit/compliance_scan.txt` and `audit/spdx_inventory.json`). The contributor attests that this repository contains:

- No real production data, customer records, or internal corporate logs.
- No live credentials, API tokens, cloud access keys, GitHub personal access tokens, or private cryptographic keys.
- No real personal identifying information (phone numbers, national ID numbers, physical addresses, or private emails).
- No unauthorized third-party proprietary code, paid assets without redistribution rights, or copyleft dependencies (zero GPL, AGPL, LGPL, MPL, SSPL, or unresolved licenses).

## Third-Party Dependencies and Assets

All external packages and container runtimes used in this repository are strictly permissive and documented below. See `audit/spdx_inventory.json` for the machine-readable inventory.

| Component | Version | Ecosystem | SPDX License | Source URL | Usage Scope |
| --- | --- | --- | --- | --- | --- |
| `rust` (official image `rust:1.82.0-bookworm`) | `1.82.0` | Docker / Rust | `MIT OR Apache-2.0` | https://github.com/rust-lang/rust | Pinned offline build & test toolchain (`rustc`, `cargo`, `clippy`, `rustfmt`) |
| `crc32fast` | `1.4.2` | Rust (vendored) | `MIT OR Apache-2.0` | https://crates.io/crates/crc32fast | Hardware-accelerated CRC32 checksums for WAL, SSTable blocks, Bloom filters, and MANIFEST |
| `cfg-if` | `1.0.5` | Rust (vendored transitive) | `MIT OR Apache-2.0` | https://crates.io/crates/cfg-if | Compile-time target feature selection required by `crc32fast` |
| `python3` (Debian Bookworm) | `3.11.2` | Python | `PSF-2.0` | https://www.python.org/ | Test runner and Rubric grader runtime |
| `pytest` | `8.3.4` | Python (offline wheel) | `MIT` | https://pypi.org/project/pytest/ | Independent evaluation suite runner |
| `PyYAML` | `6.0.2` | Python (offline wheel) | `MIT` | https://pypi.org/project/PyYAML/ | Parsing `rubric/rubric.yaml` and `rubric/blocking_criteria.yaml` |
| `pluggy` | `1.7.0` | Python (offline wheel transitive) | `MIT` | https://pypi.org/project/pluggy/ | Transitive plugin dependency of `pytest` |
| `iniconfig` | `2.3.1` | Python (offline wheel transitive) | `MIT` | https://pypi.org/project/iniconfig/ | Transitive INI parser dependency of `pytest` |
| `packaging` | `26.4` | Python (offline wheel transitive) | `Apache-2.0 OR BSD-2-Clause` | https://pypi.org/project/packaging/ | Transitive version/marker dependency of `pytest` |

## Verification Artifacts

- `audit/nop_result.json`: Baseline (`nop`) offline Docker verification log (24/24 functional pass, 0/4 counter budgets pass, exit nonzero).
- `audit/oracle_result.json`: Reference (`solution/solve.sh`) offline Docker verification log (28/28 tests pass across 2 deterministic runs, 100/100 Rubric PASS).
- `audit/blocking_controls.json`: Hard-zero negative control verification (`nop`, `durability_bypass`, `out_of_scope_tamper`, `build_failure`).
- `audit/model_trial_run.json` & `audit/model_trial_report.md`: Isolated strong-model trial run record, raw patch, test logs, Rubric breakdown, and gap analysis.
- `audit/compliance_scan.txt` & `audit/spdx_inventory.json`: Zero-hit automated license, secret, and PII scan outputs.
- `audit/SHA256SUMS`: Deterministic SHA-256 integrity manifest covering repository files.

## MIT License

Copyright (c) 2026 NodenzaSolver

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

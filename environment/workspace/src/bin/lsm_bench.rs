// SPDX-License-Identifier: MIT
//! Deterministic seeded Zipf 0.9 LSM benchmark and counter harness.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use std::{env, fs, thread};

use nodenza_lsm::{LsmConfig, LsmEngine};

type WriteOp = (Vec<u8>, Option<Vec<u8>>);

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
    }
}

struct ZipfSampler(Vec<f64>);

impl ZipfSampler {
    fn new(n: usize, alpha: f64) -> Self {
        let mut cdf = Vec::with_capacity(n);
        let mut sum = 0.0;
        for rank in 1..=n {
            sum += 1.0 / (rank as f64).powf(alpha);
            cdf.push(sum);
        }
        for v in &mut cdf {
            *v /= sum;
        }
        Self(cdf)
    }

    fn sample(&self, rng: &mut SplitMix64) -> usize {
        let u = rng.next_f64();
        self.0.partition_point(|&c| c < u).min(self.0.len() - 1)
    }
}

struct BenchArgs {
    seed: u64,
    ops: usize,
    zipf: f64,
    threads: usize,
    data_dir: PathBuf,
}

fn parse_args() -> BenchArgs {
    let (mut seed, mut ops, mut zipf, mut threads) = (922_915u64, 40_000usize, 0.9f64, 16usize);
    let mut data_dir = env::temp_dir().join(format!("nodenza_lsm_bench_{}", std::process::id()));
    let args: Vec<String> = env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--seed" => {
                seed = args[i + 1].parse().expect("bad --seed");
                i += 2;
            }
            "--ops" => {
                ops = args[i + 1].parse().expect("bad --ops");
                i += 2;
            }
            "--zipf" => {
                zipf = args[i + 1].parse().expect("bad --zipf");
                i += 2;
            }
            "--threads" => {
                threads = args[i + 1].parse().expect("bad --threads");
                i += 2;
            }
            "--data-dir" => {
                data_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            other => panic!("unknown arg: {other}"),
        }
    }
    BenchArgs {
        seed,
        ops,
        zipf,
        threads: threads.max(1),
        data_dir,
    }
}

fn format_key(idx: usize) -> Vec<u8> {
    format!("p{:02}/k_{:05}", idx / 500, idx % 500).into_bytes()
}

fn format_miss_key(idx: usize) -> Vec<u8> {
    format!(
        "p{:02}/k_{:05}m{:02}",
        idx % 12,
        (idx / 12) % 500,
        idx / 6000
    )
    .into_bytes()
}

fn format_value(idx: usize, gen: u32) -> Vec<u8> {
    format!("val_idx={idx:05}_gen={gen:04}_payload=0123456789abcdef0123456789abcdef0123456789abcdef01234567")
        .into_bytes()
}

fn run_write_waves(engine: &LsmEngine, waves: &[Vec<WriteOp>], threads: usize) {
    for wave in waves {
        let n = wave.len().min(threads);
        if n == 0 {
            continue;
        }
        let barrier = Arc::new(Barrier::new(n));
        thread::scope(|s| {
            for (k, v) in wave.iter().take(n) {
                let (b, eng) = (Arc::clone(&barrier), engine.clone());
                s.spawn(move || {
                    b.wait();
                    match v {
                        Some(val) => eng.put(k, val).expect("put failed"),
                        None => eng.delete(k).expect("delete failed"),
                    };
                });
            }
        });
    }
}

fn main() {
    let args = parse_args();
    let _ = fs::remove_dir_all(&args.data_dir);
    fs::create_dir_all(&args.data_dir).expect("create bench dir");

    let config = LsmConfig {
        wal_group_commit_max_batch: args.threads,
        wal_group_commit_delay_us: 2000,
        ..LsmConfig::default()
    };
    let engine = LsmEngine::open(&args.data_dir, config.clone()).expect("open engine");
    let key_space = 6_000usize;
    let init_writes = (args.ops * 3 / 20).min(key_space);
    let mix_writes = args.ops * 3 / 20;
    let miss_ops = (args.ops * 9) / 20;
    let hit_ops = args.ops / 5;
    let scan_ops = args.ops - init_writes - mix_writes - miss_ops - hit_ops;

    let mut rng = SplitMix64(args.seed);
    let zipf = ZipfSampler::new(key_space, args.zipf);
    let mut model: BTreeMap<Vec<u8>, Option<Vec<u8>>> = BTreeMap::new();

    // Phase 1: Sorted shard bulk load in synchronized 16-thread waves.
    let mut p1_waves = Vec::new();
    let mut wave = Vec::with_capacity(args.threads);
    for idx in 0..init_writes {
        let (k, v) = (format_key(idx), format_value(idx, 1));
        model.insert(k.clone(), Some(v.clone()));
        wave.push((k, Some(v)));
        if wave.len() == args.threads {
            p1_waves.push(std::mem::take(&mut wave));
        }
    }
    if !wave.is_empty() {
        p1_waves.push(wave);
    }
    run_write_waves(&engine, &p1_waves, args.threads);

    // Phase 2A: Zipf 0.9 updates + deletes in synchronized disjoint-key waves.
    let mut p2_waves = Vec::new();
    let mut cur_wave: Vec<WriteOp> = Vec::with_capacity(args.threads);
    let mut wave_keys = HashSet::with_capacity(args.threads);
    let mut gen_counter = 2u32;
    while p2_waves.len() * args.threads + cur_wave.len() < mix_writes {
        let rank = zipf.sample(&mut rng);
        if !wave_keys.insert(rank) {
            continue;
        }
        let k = format_key(rank);
        let op = if rng.next_u64() % 8 == 0 {
            model.insert(k.clone(), None);
            (k, None)
        } else {
            let v = format_value(rank, gen_counter);
            gen_counter = gen_counter.wrapping_add(1);
            model.insert(k.clone(), Some(v.clone()));
            (k, Some(v))
        };
        cur_wave.push(op);
        if cur_wave.len() == args.threads {
            p2_waves.push(std::mem::take(&mut cur_wave));
            wave_keys.clear();
        }
    }
    if !cur_wave.is_empty() {
        p2_waves.push(cur_wave);
    }
    run_write_waves(&engine, &p2_waves, args.threads);

    let snap = engine.snapshot();
    for i in 0..miss_ops {
        assert!(engine.get(&format_miss_key(i)).expect("miss get").is_none());
    }
    for _ in 0..hit_ops {
        let rank = zipf.sample(&mut rng);
        let k = format_key(rank);
        assert_eq!(
            engine.get(&k).expect("hit get"),
            model.get(&k).cloned().flatten()
        );
    }
    for s in 0..scan_ops {
        let (shard, lo) = (s % 12, (s * 7) % 480);
        let start = format!("p{shard:02}/k_{lo:05}").into_bytes();
        let end = format!("p{shard:02}/k_{:05}", lo + 12).into_bytes();
        for (k, v) in snap.scan(&start, &end).expect("scan") {
            assert!(k >= start && k < end);
            assert_eq!(Some(v), model.get(&k).cloned().flatten());
        }
    }

    drop(snap);
    let main_metrics = engine.metrics();
    let (sst_cnt, lvl_cnts, cache_len) = (
        engine.sstable_count(),
        engine.level_counts(),
        engine.block_cache_len(),
    );
    drop(engine);

    let reopened = LsmEngine::open(&args.data_dir, config).expect("reopen");
    for i in 0..2_000usize {
        assert!(reopened
            .get(&format_miss_key(i + 50_000))
            .expect("reopen miss")
            .is_none());
    }
    let mut reopen_live = 0usize;
    for idx in (0..init_writes).step_by(16) {
        let k = format_key(idx);
        let expected = model.get(&k).cloned().flatten();
        assert_eq!(reopened.get(&k).expect("reopen hit"), expected);
        if expected.is_some() {
            reopen_live += 1;
        }
    }
    let rm = reopened.metrics();
    drop(reopened);
    let _ = fs::remove_dir_all(&args.data_dir);

    println!(
        "{{\n  \"seed\": {},\n  \"ops\": {},\n  \"zipf\": {:.2},\n  \"threads\": {},\n  \"sstable_count\": {},\n  \"level_counts\": {:?},\n  \"block_cache_len\": {},\n{},\n  \"reopen_live_checked\": {},\n  \"reopen_sstable_probes_per_miss\": {:.6},\n  \"reopen_sstable_probes_per_hit\": {:.6},\n  \"reopen_sstable_block_reads_total\": {}\n}}",
        args.seed, args.ops, args.zipf, args.threads, sst_cnt, lvl_cnts, cache_len,
        main_metrics.to_json_fields(), reopen_live,
        rm.sstable_probes_per_miss, rm.sstable_probes_per_hit, rm.sstable_block_reads_total
    );
}

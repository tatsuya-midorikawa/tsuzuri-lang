#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;
use std::hint::black_box;
use std::process::ExitCode;
use std::time::Instant;

const FNV_OFFSET: u32 = 2166136261;
const FNV_PRIME: u32 = 16777619;

#[inline]
fn next_state(state: u64) -> u64 {
    state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407)
}

#[inline]
fn fold_val(total: u64, value: u64) -> u64 {
    total.wrapping_mul(31).wrapping_add(value)
}

#[inline]
fn fnv1a_step(h: u32, v: u32) -> u32 {
    (h ^ v).wrapping_mul(FNV_PRIME)
}

#[inline]
fn fnv1a_u64(h: u32, u: u64) -> u32 {
    let h1 = fnv1a_step(h, (u & 0xffffffff) as u32);
    fnv1a_step(h1, ((u >> 32) & 0xffffffff) as u32)
}

fn random_keys(size: usize) -> Vec<u64> {
    let mut keys = Vec::with_capacity(size);
    let mut state: u64 = 88172645463325252;
    for _ in 0..size {
        state = next_state(state);
        keys.push(state >> 20);
    }
    keys
}

fn filled(keys: &[u64]) -> BTreeMap<u64, u64> {
    let mut map = BTreeMap::new();
    for &k in keys {
        map.insert(k, k & 1023);
    }
    map
}

fn asc_hash(map: &BTreeMap<u64, u64>) -> u32 {
    let mut h = FNV_OFFSET;
    for (&k, &v) in map {
        h = fnv1a_u64(fnv1a_u64(h, k), v);
    }
    h
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        return ExitCode::from(2);
    }
    let cmd = args[1].as_str();
    let size: usize = args[2].parse().expect("size");

    if cmd == "verify" {
        let keys = random_keys(size);
        let mut map = filled(&keys);
        let ins_len = map.len();
        let ins_hash = asc_hash(&map);
        let mut lkp_total = 0u64;
        for &k in &keys {
            lkp_total = fold_val(lkp_total, map.get(&k).copied().unwrap_or(0));
        }
        for i in (0..size).step_by(2) {
            map.remove(&keys[i]);
        }
        let half_len = map.len();
        let half_hash = asc_hash(&map);
        let mut asc = BTreeMap::new();
        for i in 0..size {
            asc.insert(i as i64, 1i64);
        }
        println!(
            "{{\"size\":{},\"insert_len\":{},\"insert_hash\":{},\"half_delete_len\":{},\"half_delete_hash\":{},\"lookup_checksum\":\"{}\",\"asc_len\":{}}}",
            size, ins_len, ins_hash, half_len, half_hash, lkp_total, asc.len()
        );
        return ExitCode::SUCCESS;
    }

    if cmd == "insert_random" {
        let keys = random_keys(size);
        let map = filled(&keys);
        black_box(map.len());
        return ExitCode::SUCCESS;
    }

    if cmd == "lib-bench" {
        if args.len() != 5 {
            return ExitCode::from(2);
        }
        let warmups: isize = args[3].parse().expect("warmups");
        let samples: usize = args[4].parse().expect("samples");
        let keys = random_keys(size);
        let mut t_ins = Vec::with_capacity(samples);
        let mut t_lkp = Vec::with_capacity(samples);
        let mut t_rem = Vec::with_capacity(samples);
        let mut t_asc = Vec::with_capacity(samples);

        let mut ins_len = 0usize;
        for i in -warmups..(samples as isize) {
            let t0 = Instant::now();
            let map = filled(black_box(&keys));
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            ins_len = map.len();
            black_box(ins_len);
            if i >= 0 {
                t_ins.push(dt);
            }
        }

        let base_map = filled(&keys);
        let mut lkp_total = 0u64;
        for i in -warmups..(samples as isize) {
            let t0 = Instant::now();
            let mut total = 0u64;
            for &k in &keys {
                total = fold_val(total, base_map.get(&k).copied().unwrap_or(0));
            }
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            lkp_total = total;
            black_box(total);
            if i >= 0 {
                t_lkp.push(dt);
            }
        }

        let mut rem_len = 0usize;
        for i in -warmups..(samples as isize) {
            let mut map = filled(&keys);
            let t0 = Instant::now();
            for &k in &keys {
                map.remove(&k);
            }
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            rem_len = map.len();
            black_box(rem_len);
            if i >= 0 {
                t_rem.push(dt);
            }
        }

        let mut asc_len = 0usize;
        for i in -warmups..(samples as isize) {
            let t0 = Instant::now();
            let mut map = BTreeMap::new();
            for idx in 0..size {
                map.insert(idx as i64, 1i64);
            }
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            asc_len = map.len();
            black_box(asc_len);
            if i >= 0 {
                t_asc.push(dt);
            }
        }

        let fmt = |v: &[f64]| -> String {
            let parts: Vec<String> = v.iter().map(|x| format!("{x:.6}")).collect();
            format!("[{}]", parts.join(","))
        };
        println!(
            "{{\"size\":{},\"insert_len\":{},\"lookup_checksum\":\"{}\",\"remove_len\":{},\"asc_len\":{},\"insert_random_ms\":{},\"lookup_random_ms\":{},\"remove_random_ms\":{},\"insert_ascending_ms\":{}}}",
            size, ins_len, lkp_total, rem_len, asc_len,
            fmt(&t_ins), fmt(&t_lkp), fmt(&t_rem), fmt(&t_asc),
        );
        return ExitCode::SUCCESS;
    }

    ExitCode::from(2)
}

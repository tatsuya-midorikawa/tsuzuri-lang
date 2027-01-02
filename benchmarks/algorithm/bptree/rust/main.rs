#![forbid(unsafe_code)]

mod bptree;

use bptree::{fnv1a_i64, fnv1a_step, BpTree, FNV_OFFSET};
use std::env;
use std::fmt::Write as FmtWrite;
use std::fs;
use std::hint::black_box;
use std::process::ExitCode;
use std::time::Instant;

fn decode_records(buf: &[u8]) -> (Vec<i64>, Vec<i64>) {
    let n = buf.len() / 16;
    let mut keys = Vec::with_capacity(n);
    let mut vals = Vec::with_capacity(n);
    for i in 0..n {
        let o = i * 16;
        let k = i64::from_le_bytes(buf[o..o + 8].try_into().unwrap());
        let v = i64::from_le_bytes(buf[o + 8..o + 16].try_into().unwrap());
        keys.push(k);
        vals.push(v);
    }
    (keys, vals)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        return ExitCode::from(2);
    }

    match args[1].as_str() {
        "check" => {
            if args.len() != 4 {
                return ExitCode::from(2);
            }
            let text = fs::read_to_string(&args[2]).expect("read bundle");
            let mut lines = text.lines();
            let count: usize = lines.next().expect("count").trim().parse().expect("count");
            let mut out = String::new();
            for _ in 0..count {
                let line = lines.next().unwrap_or("");
                let mut tree = BpTree::with_capacity(64);
                let mut op_h = FNV_OFFSET;
                let mut it = line.split_whitespace();
                while let Some(op) = it.next() {
                    match op {
                        "I" => {
                            let k: i64 = it.next().unwrap().parse().unwrap();
                            let v: i64 = it.next().unwrap().parse().unwrap();
                            tree.insert(k, v);
                        }
                        "R" => {
                            let a: i64 = it.next().unwrap().parse().unwrap();
                            let b: i64 = it.next().unwrap().parse().unwrap();
                            let step: i64 = it.next().unwrap().parse().unwrap();
                            let mut k = a;
                            if step > 0 {
                                while k <= b {
                                    tree.insert(k, k.wrapping_mul(3).wrapping_add(7));
                                    k += step;
                                }
                            } else {
                                while k >= b {
                                    tree.insert(k, k.wrapping_mul(3).wrapping_add(7));
                                    k += step;
                                }
                            }
                        }
                        "D" => {
                            let k: i64 = it.next().unwrap().parse().unwrap();
                            tree.remove(k);
                        }
                        "DR" => {
                            let a: i64 = it.next().unwrap().parse().unwrap();
                            let b: i64 = it.next().unwrap().parse().unwrap();
                            let step: i64 = it.next().unwrap().parse().unwrap();
                            let mut k = a;
                            if step > 0 {
                                while k <= b {
                                    tree.remove(k);
                                    k += step;
                                }
                            } else {
                                while k >= b {
                                    tree.remove(k);
                                    k += step;
                                }
                            }
                        }
                        "G" => {
                            let k: i64 = it.next().unwrap().parse().unwrap();
                            match tree.lookup(k) {
                                Some(v) => op_h = fnv1a_i64(fnv1a_step(op_h, 1), v),
                                None => op_h = fnv1a_step(op_h, 0),
                            }
                        }
                        "S" => {
                            let k: i64 = it.next().unwrap().parse().unwrap();
                            let lim: usize = it.next().unwrap().parse().unwrap();
                            let mut sh = FNV_OFFSET;
                            let cnt = tree.scan_into(k, lim, &mut sh);
                            op_h = fnv1a_step(fnv1a_step(op_h, cnt as u32), sh);
                        }
                        _ => {}
                    }
                }
                let st = tree.stats();
                writeln!(out, "{} {} {} {} {}", st.count, st.leaves, st.height, st.checksum, op_h).unwrap();
            }
            fs::write(&args[3], out).expect("write out");
            ExitCode::SUCCESS
        }
        "rss" => {
            if args.len() != 5 {
                return ExitCode::from(2);
            }
            let corpus = fs::read(&args[3]).expect("read corpus");
            let expected: usize = args[4].parse().expect("expected");
            let (keys, vals) = decode_records(&corpus);
            let mut tree = BpTree::with_capacity(keys.len());
            for i in 0..keys.len() {
                tree.insert(keys[i], vals[i]);
            }
            for i in (0..keys.len()).step_by(2) {
                tree.remove(keys[i]);
            }
            if args[2] == "update" {
                let st = tree.stats();
                black_box(st.checksum);
                if st.leaves == expected { ExitCode::SUCCESS } else { ExitCode::from(1) }
            } else {
                let (sc, sh) = tree.run_scan_batch(&keys);
                black_box(sh);
                if sc == expected { ExitCode::SUCCESS } else { ExitCode::from(1) }
            }
        }
        "bench" => {
            if args.len() != 5 {
                return ExitCode::from(2);
            }
            let corpus = fs::read(&args[2]).expect("read corpus");
            let warmups: isize = args[3].parse().expect("warmups");
            let samples: usize = args[4].parse().expect("samples");
            let (keys, vals) = decode_records(&corpus);

            let mut verify = BpTree::with_capacity(keys.len());
            for i in 0..keys.len() {
                verify.insert(keys[i], vals[i]);
            }
            let ins_st = verify.stats();
            for i in (0..keys.len()).step_by(2) {
                verify.remove(keys[i]);
            }
            let del_st = verify.stats();

            let mut t_upd = Vec::with_capacity(samples);
            let mut t_lkp = Vec::with_capacity(samples);
            let mut t_scn = Vec::with_capacity(samples);

            for i in -warmups..(samples as isize) {
                let t0 = Instant::now();
                let mut tr = BpTree::with_capacity(keys.len());
                for k in 0..keys.len() {
                    tr.insert(keys[k], vals[k]);
                }
                for k in (0..keys.len()).step_by(2) {
                    tr.remove(keys[k]);
                }
                let dt = t0.elapsed().as_secs_f64() * 1000.0;
                black_box(tr.len());
                if i >= 0 {
                    t_upd.push(dt);
                }
            }

            let mut lkp_misses = 0usize;
            let mut lkp_csum = 0u32;
            for i in -warmups..(samples as isize) {
                let t0 = Instant::now();
                let (m, h) = verify.run_lookup_batch(black_box(&keys));
                let dt = t0.elapsed().as_secs_f64() * 1000.0;
                black_box((m, h));
                lkp_misses = m;
                lkp_csum = h;
                if i >= 0 {
                    t_lkp.push(dt);
                }
            }

            let mut scn_count = 0usize;
            let mut scn_csum = 0u32;
            for i in -warmups..(samples as isize) {
                let t0 = Instant::now();
                let (c, h) = verify.run_scan_batch(black_box(&keys));
                let dt = t0.elapsed().as_secs_f64() * 1000.0;
                black_box((c, h));
                scn_count = c;
                scn_csum = h;
                if i >= 0 {
                    t_scn.push(dt);
                }
            }

            let fmt_arr = |v: &[f64]| -> String {
                let parts: Vec<String> = v.iter().map(|x| format!("{x:.6}")).collect();
                format!("[{}]", parts.join(","))
            };
            println!(
                "{{\"raw_bytes\":{},\"record_count\":{},\"insert_count\":{},\"insert_leaves\":{},\"insert_height\":{},\"insert_checksum\":{},\"delete_count\":{},\"delete_leaves\":{},\"delete_height\":{},\"delete_checksum\":{},\"lookup_misses\":{},\"lookup_checksum\":{},\"scan_count\":{},\"scan_checksum\":{},\"update_ms\":{},\"lookup_ms\":{},\"scan_ms\":{}}}",
                corpus.len(),
                keys.len(),
                ins_st.count,
                ins_st.leaves,
                ins_st.height,
                ins_st.checksum,
                del_st.count,
                del_st.leaves,
                del_st.height,
                del_st.checksum,
                lkp_misses,
                lkp_csum,
                scn_count,
                scn_csum,
                fmt_arr(&t_upd),
                fmt_arr(&t_lkp),
                fmt_arr(&t_scn),
            );
            ExitCode::SUCCESS
        }
        _ => ExitCode::from(2),
    }
}

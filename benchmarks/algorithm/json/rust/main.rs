#![forbid(unsafe_code)]

mod json;

use std::env;
use std::fs;
use std::hint::black_box;
use std::process::ExitCode;
use std::time::Instant;

fn read_uint_until(buf: &[u8], pos: &mut usize, delim: u8) -> usize {
    let mut v = 0usize;
    while *pos < buf.len() && buf[*pos] != delim {
        v = v * 10 + (buf[*pos] - b'0') as usize;
        *pos += 1;
    }
    if *pos < buf.len() {
        *pos += 1;
    }
    v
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
            let bundle = fs::read(&args[2]).expect("read bundle");
            let mut pos = 0usize;
            let count = read_uint_until(&bundle, &mut pos, b'\n');
            let mut out = Vec::with_capacity(bundle.len() + 256);
            for _ in 0..count {
                let is_parse = bundle[pos] == b'p';
                while pos < bundle.len() && bundle[pos] != b' ' {
                    pos += 1;
                }
                pos += 1;
                let clen = read_uint_until(&bundle, &mut pos, b'\n');
                let slice = &bundle[pos..pos + clen];
                pos += clen + 1;
                if is_parse {
                    match json::parse(slice) {
                        Ok(v) => {
                            out.extend_from_slice(b"OK ");
                            out.extend_from_slice(&json::encode_value(&v));
                            out.push(b'\n');
                        }
                        Err(()) => out.extend_from_slice(b"ERR\n"),
                    }
                } else {
                    match json::decode_orders(slice) {
                        Ok(ords) => {
                            out.extend_from_slice(b"OK ");
                            out.extend_from_slice(&json::encode_orders(&ords));
                            out.push(b'\n');
                        }
                        Err(()) => out.extend_from_slice(b"ERR\n"),
                    }
                }
            }
            fs::write(&args[3], out).expect("write check output");
            ExitCode::SUCCESS
        }
        "rss" => {
            if args.len() != 5 {
                return ExitCode::from(2);
            }
            let corpus = fs::read(&args[3]).expect("read corpus");
            let expected: usize = args[4].parse().expect("expected");
            if args[2] == "parse" {
                let tree = match json::parse(&corpus) {
                    Ok(v) => v,
                    Err(()) => return ExitCode::from(1),
                };
                let (nc, h) = json::hash_value(&tree);
                black_box(h);
                if nc == expected { ExitCode::SUCCESS } else { ExitCode::from(1) }
            } else {
                let ords = match json::decode_orders(&corpus) {
                    Ok(v) => v,
                    Err(()) => return ExitCode::from(1),
                };
                black_box(json::hash_orders(&ords));
                if ords.len() == expected { ExitCode::SUCCESS } else { ExitCode::from(1) }
            }
        }
        "bench" => {
            if args.len() != 5 {
                return ExitCode::from(2);
            }
            let corpus = fs::read(&args[2]).expect("read corpus");
            let warmups: isize = args[3].parse().expect("warmups");
            let samples: usize = args[4].parse().expect("samples");
            let mut t_parse = Vec::with_capacity(samples);
            let mut t_decode = Vec::with_capacity(samples);
            let mut t_encode = Vec::with_capacity(samples);

            let mut last_tree = json::Value::Null;
            for i in -warmups..(samples as isize) {
                last_tree = json::Value::Null;
                let t0 = Instant::now();
                last_tree = match json::parse(black_box(&corpus)) {
                    Ok(v) => v,
                    Err(()) => return ExitCode::from(1),
                };
                let dt = t0.elapsed().as_secs_f64() * 1000.0;
                black_box(&last_tree);
                if i >= 0 {
                    t_parse.push(dt);
                }
            }
            let (node_count, parse_csum) = json::hash_value(&last_tree);
            drop(last_tree);

            let mut last_orders = Vec::new();
            for i in -warmups..(samples as isize) {
                last_orders.clear();
                let t0 = Instant::now();
                last_orders = match json::decode_orders(black_box(&corpus)) {
                    Ok(v) => v,
                    Err(()) => return ExitCode::from(1),
                };
                let dt = t0.elapsed().as_secs_f64() * 1000.0;
                black_box(last_orders.len());
                if i >= 0 {
                    t_decode.push(dt);
                }
            }
            let order_count = last_orders.len();
            let decode_csum = json::hash_orders(&last_orders);

            let mut last_enc = Vec::new();
            for i in -warmups..(samples as isize) {
                last_enc.clear();
                let t0 = Instant::now();
                last_enc = json::encode_orders(black_box(&last_orders));
                let dt = t0.elapsed().as_secs_f64() * 1000.0;
                black_box(last_enc.len());
                if i >= 0 {
                    t_encode.push(dt);
                }
            }
            let encode_csum = json::hash_bytes(&last_enc);

            let fmt_arr = |v: &[f64]| -> String {
                let parts: Vec<String> = v.iter().map(|x| format!("{x:.6}")).collect();
                format!("[{}]", parts.join(","))
            };
            println!(
                "{{\"raw_bytes\":{},\"node_count\":{},\"parse_checksum\":{},\"order_count\":{},\"decode_checksum\":{},\"encoded_bytes\":{},\"encode_checksum\":{},\"parse_ms\":{},\"decode_ms\":{},\"encode_ms\":{}}}",
                corpus.len(),
                node_count,
                parse_csum,
                order_count,
                decode_csum,
                last_enc.len(),
                encode_csum,
                fmt_arr(&t_parse),
                fmt_arr(&t_decode),
                fmt_arr(&t_encode),
            );
            ExitCode::SUCCESS
        }
        _ => ExitCode::from(2),
    }
}

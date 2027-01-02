#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::env;
use std::fs;
use std::process::ExitCode;
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::Instant;

const TRANSFER_CAP: usize = 1024;
const CHUNK_CAP: usize = 64;
const CHUNK_BYTES: usize = 65536;
const SHARD_COUNT: usize = 64;

#[inline]
fn mix_value(x: i64) -> i64 {
    (x * 1_664_525 + 1_013_904_223) & 0x7fff_ffff
}

fn run_channel_transfer(workers: usize, count: i64) -> i64 {
    let (tx, rx) = mpsc::sync_channel::<i64>(TRANSFER_CAP);
    let rx = Mutex::new(rx);
    let (res_tx, res_rx) = mpsc::sync_channel::<i64>(workers);

    thread::scope(|scope| {
        for _ in 0..workers {
            let rx_ref = &rx;
            let res_tx = res_tx.clone();
            scope.spawn(move || {
                let mut acc = 0i64;
                loop {
                    let item = match rx_ref.lock().unwrap().recv() {
                        Ok(v) => v,
                        Err(_) => break,
                    };
                    acc += mix_value(item);
                }
                res_tx.send(acc).unwrap();
            });
        }
        drop(res_tx);
        for i in 0..count {
            tx.send(i).unwrap();
        }
        drop(tx);
        let mut total = 0i64;
        for _ in 0..workers {
            total += res_rx.recv().unwrap();
        }
        total
    })
}

fn send_chunks(data: &[u8], tx: mpsc::SyncSender<(usize, usize)>) {
    let len = data.len();
    let mut pos = 0usize;
    while pos < len {
        let mut end = pos + CHUNK_BYTES;
        if end >= len {
            end = len;
        } else {
            while end < len && data[end] != b'\n' {
                end += 1;
            }
            if end < len {
                end += 1;
            }
        }
        tx.send((pos, end)).unwrap();
        pos = end;
    }
}

#[inline]
fn parse_line(data: &[u8], pos: usize, end: usize) -> (i64, i64, usize) {
    let mut i = pos;
    let mut uid = 0i64;
    while i < end && data[i] != b',' {
        uid = uid * 10 + (data[i] - b'0') as i64;
        i += 1;
    }
    if i < end {
        i += 1;
    }
    while i < end && data[i] != b',' {
        i += 1;
    }
    if i < end {
        i += 1;
    }
    let mut amount = 0i64;
    while i < end && data[i] != b'\n' {
        amount = amount * 10 + (data[i] - b'0') as i64;
        i += 1;
    }
    if i < end {
        i += 1;
    }
    (uid, amount, i)
}

fn parse_chunk_local(data: &[u8], start: usize, end: usize, table: &mut HashMap<i64, i64>) {
    let mut i = start;
    while i < end {
        let (uid, amount, next) = parse_line(data, i, end);
        *table.entry(uid).or_insert(0) += amount;
        i = next;
    }
}

fn map_checksum(table: &HashMap<i64, i64>) -> i64 {
    let mut total = 0i64;
    for (&k, &v) in table {
        total += (k + 1) * v;
    }
    total
}

fn run_log_aggregate(workers: usize, data: &[u8]) -> i64 {
    let (tx, rx) = mpsc::sync_channel::<(usize, usize)>(CHUNK_CAP);
    let rx = Mutex::new(rx);
    let (res_tx, res_rx) = mpsc::sync_channel::<HashMap<i64, i64>>(workers);

    thread::scope(|scope| {
        for _ in 0..workers {
            let rx_ref = &rx;
            let res_tx = res_tx.clone();
            scope.spawn(move || {
                let mut local = HashMap::new();
                loop {
                    let (start, end) = match rx_ref.lock().unwrap().recv() {
                        Ok(chunk) => chunk,
                        Err(_) => break,
                    };
                    parse_chunk_local(data, start, end, &mut local);
                }
                res_tx.send(local).unwrap();
            });
        }
        drop(res_tx);
        send_chunks(data, tx);
        let mut merged = res_rx.recv().unwrap();
        for _ in 1..workers {
            let part = res_rx.recv().unwrap();
            for (k, v) in part {
                *merged.entry(k).or_insert(0) += v;
            }
        }
        map_checksum(&merged)
    })
}

fn parse_chunk_shared(
    data: &[u8],
    start: usize,
    end: usize,
    shards: &[Mutex<HashMap<i64, i64>>],
) {
    let mut i = start;
    while i < end {
        let (uid, amount, next) = parse_line(data, i, end);
        let shard_idx = (uid & 63) as usize;
        let mut guard = shards[shard_idx].lock().unwrap();
        *guard.entry(uid).or_insert(0) += amount;
        i = next;
    }
}

fn run_shared_table(workers: usize, data: &[u8]) -> i64 {
    let shards: Vec<Mutex<HashMap<i64, i64>>> = (0..SHARD_COUNT)
        .map(|_| Mutex::new(HashMap::new()))
        .collect();
    let (tx, rx) = mpsc::sync_channel::<(usize, usize)>(CHUNK_CAP);
    let rx = Mutex::new(rx);

    thread::scope(|scope| {
        for _ in 0..workers {
            let rx_ref = &rx;
            let shards_ref = &shards;
            scope.spawn(move || loop {
                let (start, end) = match rx_ref.lock().unwrap().recv() {
                    Ok(chunk) => chunk,
                    Err(_) => break,
                };
                parse_chunk_shared(data, start, end, shards_ref);
            });
        }
        send_chunks(data, tx);
    });

    let mut total = 0i64;
    for shard in &shards {
        let guard = shard.lock().unwrap();
        total += map_checksum(&guard);
    }
    total
}

fn run_workload(workload: &str, workers: usize, count: i64, data: &[u8]) -> Option<i64> {
    match workload {
        "channel_transfer" => Some(run_channel_transfer(workers, count)),
        "log_aggregate" => Some(run_log_aggregate(workers, data)),
        "shared_table" => Some(run_shared_table(workers, data)),
        _ => None,
    }
}

fn fmt_ms(vals: &[f64]) -> String {
    let items: Vec<String> = vals.iter().map(|v| format!("{v:.6}")).collect();
    format!("[{}]", items.join(","))
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        return ExitCode::from(2);
    }
    match args[1].as_str() {
        "once" => {
            if args.len() != 6 {
                return ExitCode::from(2);
            }
            let workload = args[2].as_str();
            let Ok(workers) = args[3].parse::<usize>() else {
                return ExitCode::from(2);
            };
            if workers == 0 {
                return ExitCode::from(2);
            }
            let Ok(expected) = args[5].parse::<i64>() else {
                return ExitCode::from(2);
            };
            let (count, data) = if workload == "channel_transfer" {
                let Ok(c) = args[4].parse::<i64>() else {
                    return ExitCode::from(2);
                };
                (c, Vec::new())
            } else {
                match fs::read(&args[4]) {
                    Ok(bytes) => (0, bytes),
                    Err(_) => return ExitCode::from(1),
                }
            };
            let Some(actual) = run_workload(workload, workers, count, &data) else {
                return ExitCode::from(2);
            };
            if actual == expected {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        "bench" => {
            if args.len() != 7 {
                return ExitCode::from(2);
            }
            let workload = args[2].as_str();
            let Ok(workers) = args[3].parse::<usize>() else {
                return ExitCode::from(2);
            };
            let Ok(warmups) = args[5].parse::<isize>() else {
                return ExitCode::from(2);
            };
            let Ok(samples) = args[6].parse::<usize>() else {
                return ExitCode::from(2);
            };
            if workers == 0 || warmups < 0 || samples == 0 {
                return ExitCode::from(2);
            }
            let (count, data) = if workload == "channel_transfer" {
                let Ok(c) = args[4].parse::<i64>() else {
                    return ExitCode::from(2);
                };
                (c, Vec::new())
            } else {
                match fs::read(&args[4]) {
                    Ok(bytes) => (0, bytes),
                    Err(_) => return ExitCode::from(1),
                }
            };
            let mut times = vec![0.0f64; samples];
            let mut checksum: Option<i64> = None;
            for i in (-warmups)..(samples as isize) {
                let t0 = Instant::now();
                let Some(got) = run_workload(workload, workers, count, &data) else {
                    return ExitCode::from(2);
                };
                let dt = t0.elapsed().as_secs_f64() * 1000.0;
                if let Some(prev) = checksum {
                    if got != prev {
                        return ExitCode::from(1);
                    }
                } else {
                    checksum = Some(got);
                }
                if i >= 0 {
                    times[i as usize] = dt;
                }
            }
            println!(
                "{{\"checksum\":{},\"samples_ms\":{}}}",
                checksum.unwrap(),
                fmt_ms(&times)
            );
            ExitCode::SUCCESS
        }
        _ => ExitCode::from(2),
    }
}

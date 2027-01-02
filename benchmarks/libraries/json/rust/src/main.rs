#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::hint::black_box;
use std::process::ExitCode;
use std::time::Instant;

const FNV_OFFSET: u32 = 2166136261;
const FNV_PRIME: u32 = 16777619;

#[derive(Serialize, Deserialize)]
struct Customer {
    id: i64,
    name: String,
    email: String,
}

#[derive(Serialize, Deserialize)]
struct Item {
    sku: String,
    title: String,
    qty: i64,
    unit_price: f64,
}

#[derive(Serialize, Deserialize)]
struct Order {
    id: i64,
    customer: Customer,
    items: Vec<Item>,
    status: String,
    note: String,
    created_at: i64,
    paid: bool,
    coupon: Option<String>,
    tags: Vec<String>,
}

#[derive(Deserialize)]
struct DupProbe {
    a: i64,
}

#[inline]
fn fnv1a_step(h: u32, v: u32) -> u32 {
    (h ^ v).wrapping_mul(FNV_PRIME)
}

#[inline]
fn fnv1a_u64(mut h: u32, u: u64) -> u32 {
    h = fnv1a_step(h, (u & 0xffffffff) as u32);
    fnv1a_step(h, ((u >> 32) & 0xffffffff) as u32)
}

#[inline]
fn fnv1a_bytes(mut h: u32, bs: &[u8]) -> u32 {
    h = fnv1a_step(h, bs.len() as u32);
    for &b in bs {
        h = fnv1a_step(h, b as u32);
    }
    h
}

fn visit_value(v: &serde_json::Value, nodes: &mut usize, num_sum: &mut f64, str_bytes: &mut usize) {
    *nodes += 1;
    match v {
        serde_json::Value::Null | serde_json::Value::Bool(_) => {}
        serde_json::Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                *num_sum += f;
            }
        }
        serde_json::Value::String(s) => *str_bytes += s.len(),
        serde_json::Value::Array(arr) => {
            for item in arr {
                visit_value(item, nodes, num_sum, str_bytes);
            }
        }
        serde_json::Value::Object(map) => {
            for (k, val) in map {
                *str_bytes += k.len();
                visit_value(val, nodes, num_sum, str_bytes);
            }
        }
    }
}

fn hash_orders(orders: &[Order]) -> u32 {
    let mut h = fnv1a_step(FNV_OFFSET, orders.len() as u32);
    for o in orders {
        h = fnv1a_u64(h, o.id as u64);
        h = fnv1a_u64(h, o.customer.id as u64);
        h = fnv1a_bytes(h, o.customer.name.as_bytes());
        h = fnv1a_bytes(h, o.customer.email.as_bytes());
        h = fnv1a_step(h, o.items.len() as u32);
        for it in &o.items {
            h = fnv1a_bytes(h, it.sku.as_bytes());
            h = fnv1a_bytes(h, it.title.as_bytes());
            h = fnv1a_u64(h, it.qty as u64);
            h = fnv1a_u64(h, it.unit_price.to_bits());
        }
        h = fnv1a_bytes(h, o.status.as_bytes());
        h = fnv1a_bytes(h, o.note.as_bytes());
        h = fnv1a_u64(h, o.created_at as u64);
        h = fnv1a_step(h, if o.paid { 1 } else { 0 });
        match &o.coupon {
            Some(c) => {
                h = fnv1a_step(h, 1);
                h = fnv1a_bytes(h, c.as_bytes());
            }
            None => h = fnv1a_step(h, 0),
        }
        h = fnv1a_step(h, o.tags.len() as u32);
        for t in &o.tags {
            h = fnv1a_bytes(h, t.as_bytes());
        }
    }
    h
}

fn run_probe() -> ExitCode {
    let p_utf8 = match serde_json::from_slice::<serde_json::Value>(&[b'"', 0xff, 0xfe, b'"']) {
        Ok(_) => "accepted",
        Err(_) => "error",
    };
    let p_sur = match serde_json::from_str::<serde_json::Value>("\"\\ud800\"") {
        Ok(_) => "accepted",
        Err(_) => "error",
    };
    let p_max = match serde_json::from_str::<i64>("9223372036854775807") {
        Ok(v) => format!("ok:{v}"),
        Err(_) => "error".to_owned(),
    };
    let ovf_tree = match serde_json::from_str::<serde_json::Value>("9223372036854775808") {
        Ok(_) => "ok",
        Err(_) => "error",
    };
    let ovf_typed = match serde_json::from_str::<i64>("9223372036854775808") {
        Ok(_) => "ok",
        Err(_) => "error",
    };
    let d257 = format!("{}{}", "[".repeat(257), "]".repeat(257));
    let p_d257 = match serde_json::from_str::<serde_json::Value>(&d257) {
        Ok(_) => "ok",
        Err(_) => "error",
    };
    let dup_tree = match serde_json::from_str::<serde_json::Value>("{\"a\":1,\"a\":2}") {
        Ok(v) => format!("last:{}", v["a"]),
        Err(_) => "error".to_owned(),
    };
    let dup_typed = match serde_json::from_str::<DupProbe>("{\"a\":1,\"a\":2}") {
        Ok(v) => format!("last:{}", v.a),
        Err(_) => "error".to_owned(),
    };
    println!(
        "{{\"invalid_utf8\":\"{p_utf8}\",\"lone_surrogate\":\"{p_sur}\",\"i64_max\":\"{p_max}\",\"i64_overflow\":\"tree:{ovf_tree} typed_i64:{ovf_typed}\",\"depth_257\":\"{p_d257}\",\"duplicate_keys\":\"tree:{dup_tree} typed:{dup_typed}\"}}"
    );
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        return ExitCode::from(2);
    }
    if args[1] == "probe" {
        return run_probe();
    }
    if args[1] != "bench" || args.len() != 5 {
        return ExitCode::from(2);
    }
    let corpus = fs::read(&args[2]).expect("read corpus");
    let warmups: isize = args[3].parse().expect("warmups");
    let samples: usize = args[4].parse().expect("samples");
    let mut t_visit = Vec::with_capacity(samples);
    let mut t_decode = Vec::with_capacity(samples);
    let mut t_encode = Vec::with_capacity(samples);

    let mut node_count = 0usize;
    let mut num_sum = 0.0f64;
    let mut str_bytes = 0usize;

    for i in -warmups..(samples as isize) {
        let t0 = Instant::now();
        let val: serde_json::Value = serde_json::from_slice(black_box(&corpus)).expect("tree parse");
        let mut nc = 0usize;
        let mut ns = 0.0f64;
        let mut sb = 0usize;
        visit_value(&val, &mut nc, &mut ns, &mut sb);
        let dt = t0.elapsed().as_secs_f64() * 1000.0;
        black_box((nc, ns, sb));
        node_count = nc;
        num_sum = ns;
        str_bytes = sb;
        if i >= 0 {
            t_visit.push(dt);
        }
    }

    let mut last_orders: Vec<Order> = Vec::new();
    for i in -warmups..(samples as isize) {
        last_orders.clear();
        let t0 = Instant::now();
        last_orders = serde_json::from_slice(black_box(&corpus)).expect("typed decode");
        let dt = t0.elapsed().as_secs_f64() * 1000.0;
        black_box(last_orders.len());
        if i >= 0 {
            t_decode.push(dt);
        }
    }
    let order_count = last_orders.len();
    let typed_csum = hash_orders(&last_orders);

    let mut last_enc: Vec<u8> = Vec::new();
    for i in -warmups..(samples as isize) {
        last_enc.clear();
        let t0 = Instant::now();
        last_enc = serde_json::to_vec(black_box(&last_orders)).expect("typed encode");
        let dt = t0.elapsed().as_secs_f64() * 1000.0;
        black_box(last_enc.len());
        if i >= 0 {
            t_encode.push(dt);
        }
    }
    let rt_orders: Vec<Order> = serde_json::from_slice(&last_enc).expect("roundtrip decode");
    let rt_csum = hash_orders(&rt_orders);

    let fmt_arr = |v: &[f64]| -> String {
        let parts: Vec<String> = v.iter().map(|x| format!("{x:.6}")).collect();
        format!("[{}]", parts.join(","))
    };
    println!(
        "{{\"raw_bytes\":{},\"node_count\":{},\"num_sum\":{:.17},\"str_bytes\":{},\"order_count\":{},\"typed_checksum\":{},\"roundtrip_checksum\":{},\"encoded_bytes\":{},\"tree_visit_ms\":{},\"typed_decode_ms\":{},\"typed_encode_ms\":{}}}",
        corpus.len(),
        node_count,
        num_sum,
        str_bytes,
        order_count,
        typed_csum,
        rt_csum,
        last_enc.len(),
        fmt_arr(&t_visit),
        fmt_arr(&t_decode),
        fmt_arr(&t_encode),
    );
    ExitCode::SUCCESS
}

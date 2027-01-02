import { readFileSync } from "node:fs";

const FNV_OFFSET = 2166136261;
const FNV_PRIME = 16777619;

function fnv1aStep(h, v) {
  return Math.imul((h ^ (v >>> 0)) >>> 0, FNV_PRIME) >>> 0;
}

function fnv1aU64(h, u) {
  const b = BigInt.asUintN(64, u);
  h = fnv1aStep(h, Number(b & 0xffffffffn) >>> 0);
  return fnv1aStep(h, Number((b >> 32n) & 0xffffffffn) >>> 0);
}

function fnv1aStr(h, s) {
  const bs = Buffer.from(s, "utf8");
  h = fnv1aStep(h, bs.length >>> 0);
  for (let i = 0; i < bs.length; i++) h = fnv1aStep(h, bs[i]);
  return h;
}

const dv = new DataView(new ArrayBuffer(8));
function f64Bits(x) {
  dv.setFloat64(0, x, true);
  return dv.getBigUint64(0, true);
}

function visitValue(v, acc) {
  acc.nodes++;
  if (v === null || typeof v === "boolean") return;
  if (typeof v === "number") {
    acc.numSum += v;
    return;
  }
  if (typeof v === "string") {
    acc.strBytes += Buffer.byteLength(v, "utf8");
    return;
  }
  if (Array.isArray(v)) {
    for (let i = 0; i < v.length; i++) visitValue(v[i], acc);
    return;
  }
  const keys = Object.keys(v);
  for (let i = 0; i < keys.length; i++) {
    acc.strBytes += Buffer.byteLength(keys[i], "utf8");
    visitValue(v[keys[i]], acc);
  }
}

function toTypedOrders(raw) {
  return raw.map((o) => ({
    id: o.id,
    customer: { id: o.customer.id, name: o.customer.name, email: o.customer.email },
    items: o.items.map((it) => ({ sku: it.sku, title: it.title, qty: it.qty, unit_price: it.unit_price })),
    status: o.status,
    note: o.note,
    created_at: o.created_at,
    paid: o.paid,
    coupon: o.coupon,
    tags: o.tags,
  }));
}

function hashOrders(orders) {
  let h = fnv1aStep(FNV_OFFSET, orders.length >>> 0);
  for (let i = 0; i < orders.length; i++) {
    const o = orders[i];
    h = fnv1aU64(h, BigInt(o.id));
    h = fnv1aU64(h, BigInt(o.customer.id));
    h = fnv1aStr(h, o.customer.name);
    h = fnv1aStr(h, o.customer.email);
    h = fnv1aStep(h, o.items.length >>> 0);
    for (let j = 0; j < o.items.length; j++) {
      const it = o.items[j];
      h = fnv1aStr(h, it.sku);
      h = fnv1aStr(h, it.title);
      h = fnv1aU64(h, BigInt(it.qty));
      h = fnv1aU64(h, f64Bits(it.unit_price));
    }
    h = fnv1aStr(h, o.status);
    h = fnv1aStr(h, o.note);
    h = fnv1aU64(h, BigInt(o.created_at));
    h = fnv1aStep(h, o.paid ? 1 : 0);
    if (o.coupon === null) h = fnv1aStep(h, 0);
    else h = fnv1aStr(fnv1aStep(h, 1), o.coupon);
    h = fnv1aStep(h, o.tags.length >>> 0);
    for (let j = 0; j < o.tags.length; j++) h = fnv1aStr(h, o.tags[j]);
  }
  return h >>> 0;
}

function runProbe() {
  let pUtf8 = "error";
  try {
    const s = JSON.parse(Buffer.from([0x22, 0xff, 0xfe, 0x22]).toString("utf8"));
    pUtf8 = s.includes("\ufffd") ? "replaced_fffd(decode)" : "accepted";
  } catch {
    pUtf8 = "error";
  }

  let pSur = "error";
  try {
    const s = JSON.parse('"\\ud800"');
    pSur = s.charCodeAt(0) === 0xd800 ? "accepted(utf16)" : "replaced";
  } catch {
    pSur = "error";
  }

  const maxV = JSON.parse("9223372036854775807");
  const pMax = `lossy_f64:${maxV}`;

  const ovfV = JSON.parse("9223372036854775808");
  const pOvf = `tree:ok(f64:${ovfV}) typed_i64:na`;

  let pD257 = "error";
  try {
    JSON.parse("[".repeat(257) + "]".repeat(257));
    pD257 = "ok";
  } catch {
    pD257 = "error";
  }

  const dup = JSON.parse('{"a":1,"a":2}');
  console.log(JSON.stringify({
    invalid_utf8: pUtf8,
    lone_surrogate: pSur,
    i64_max: pMax,
    i64_overflow: pOvf,
    depth_257: pD257,
    duplicate_keys: `tree:last:${dup.a} typed:na`,
  }));
}

const args = process.argv.slice(2);
if (args.length < 1) process.exit(2);
if (args[0] === "probe") {
  runProbe();
  process.exit(0);
}
if (args[0] !== "bench" || args.length !== 4) process.exit(2);

const rawBuf = readFileSync(args[1]);
const warmups = Number(args[2]);
const samples = Number(args[3]);
const tVisit = [];
const tEncode = [];
let sink = 0;

let nodeCount = 0;
let numSum = 0;
let strBytes = 0;
for (let i = -warmups; i < samples; i++) {
  const t0 = process.hrtime.bigint();
  const parsed = JSON.parse(rawBuf.toString("utf8"));
  const acc = { nodes: 0, numSum: 0, strBytes: 0 };
  visitValue(parsed, acc);
  const t1 = process.hrtime.bigint();
  nodeCount = acc.nodes;
  numSum = acc.numSum;
  strBytes = acc.strBytes;
  sink ^= nodeCount ^ strBytes;
  if (i >= 0) tVisit.push(Number(t1 - t0) / 1e6);
}

const orders = toTypedOrders(JSON.parse(rawBuf.toString("utf8")));
const typedCsum = hashOrders(orders);

let lastEnc = Buffer.alloc(0);
for (let i = -warmups; i < samples; i++) {
  const t0 = process.hrtime.bigint();
  const enc = Buffer.from(JSON.stringify(orders), "utf8");
  const t1 = process.hrtime.bigint();
  sink ^= enc.length;
  lastEnc = enc;
  if (i >= 0) tEncode.push(Number(t1 - t0) / 1e6);
}
const rtCsum = hashOrders(JSON.parse(lastEnc.toString("utf8")));
if (sink === -999999999) process.exit(3);

console.log(JSON.stringify({
  raw_bytes: rawBuf.length,
  node_count: nodeCount,
  num_sum: numSum,
  str_bytes: strBytes,
  order_count: orders.length,
  typed_checksum: typedCsum,
  roundtrip_checksum: rtCsum,
  encoded_bytes: lastEnc.length,
  tree_visit_ms: tVisit,
  typed_decode_ms: null,
  typed_encode_ms: tEncode,
}));

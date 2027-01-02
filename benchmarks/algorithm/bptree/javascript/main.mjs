import { readFileSync, writeFileSync } from "node:fs";
import { BpTree, FNV_OFFSET, fnv1aI64, fnv1aStep } from "./bptree.mjs";

function decodeRecords(buf) {
  const n = Math.floor(buf.length / 16);
  const keys = new BigInt64Array(n);
  const vals = new BigInt64Array(n);
  for (let i = 0; i < n; i++) {
    keys[i] = buf.readBigInt64LE(i * 16);
    vals[i] = buf.readBigInt64LE(i * 16 + 8);
  }
  return { keys, vals };
}

const args = process.argv.slice(2);
if (args.length < 1) process.exit(2);

if (args[0] === "check") {
  if (args.length !== 3) process.exit(2);
  const lines = readFileSync(args[1], "utf8").trimEnd().split(/\r?\n/);
  const count = Number(lines[0]);
  const out = [];
  for (let c = 0; c < count; c++) {
    const tree = new BpTree();
    let opH = FNV_OFFSET;
    const toks = lines[c + 1].trim() ? lines[c + 1].trim().split(/\s+/) : [];
    for (let i = 0; i < toks.length;) {
      const op = toks[i++];
      if (op === "I") {
        tree.insert(BigInt(toks[i++]), BigInt(toks[i++]));
      } else if (op === "R") {
        const a = BigInt(toks[i++]);
        const b = BigInt(toks[i++]);
        const step = BigInt(toks[i++]);
        if (step > 0n) for (let k = a; k <= b; k += step) tree.insert(k, k * 3n + 7n);
        else for (let k = a; k >= b; k += step) tree.insert(k, k * 3n + 7n);
      } else if (op === "D") {
        tree.remove(BigInt(toks[i++]));
      } else if (op === "DR") {
        const a = BigInt(toks[i++]);
        const b = BigInt(toks[i++]);
        const step = BigInt(toks[i++]);
        if (step > 0n) for (let k = a; k <= b; k += step) tree.remove(k);
        else for (let k = a; k >= b; k += step) tree.remove(k);
      } else if (op === "G") {
        const v = tree.lookup(BigInt(toks[i++]));
        if (v === null) opH = fnv1aStep(opH, 0);
        else opH = fnv1aI64(fnv1aStep(opH, 1), v);
      } else if (op === "S") {
        const k = BigInt(toks[i++]);
        const lim = Number(toks[i++]);
        const st = { h: FNV_OFFSET };
        const cnt = tree.scanInto(k, lim, st);
        opH = fnv1aStep(fnv1aStep(opH, cnt >>> 0), st.h >>> 0);
      }
    }
    const st = tree.stats();
    out.push(`${st.count} ${st.leaves} ${st.height} ${st.checksum} ${opH >>> 0}`);
  }
  writeFileSync(args[2], `${out.join("\n")}\n`, "utf8");
  process.exit(0);
}

if (args[0] === "rss") {
  if (args.length !== 4) process.exit(2);
  const corpus = readFileSync(args[2]);
  const expected = Number(args[3]);
  const { keys, vals } = decodeRecords(corpus);
  const tree = new BpTree();
  for (let i = 0; i < keys.length; i++) tree.insert(keys[i], vals[i]);
  for (let i = 0; i < keys.length; i += 2) tree.remove(keys[i]);
  if (args[1] === "update") {
    const st = tree.stats();
    if (st.leaves !== expected || st.checksum === 1) process.exit(1);
  } else {
    const res = tree.runScanBatch(keys);
    if (res.count !== expected || res.checksum === 1) process.exit(1);
  }
  process.exit(0);
}

if (args[0] === "bench") {
  if (args.length !== 4) process.exit(2);
  const corpus = readFileSync(args[1]);
  const warmups = Number(args[2]);
  const samples = Number(args[3]);
  const { keys, vals } = decodeRecords(corpus);

  const verify = new BpTree();
  for (let i = 0; i < keys.length; i++) verify.insert(keys[i], vals[i]);
  const insSt = verify.stats();
  for (let i = 0; i < keys.length; i += 2) verify.remove(keys[i]);
  const delSt = verify.stats();

  const tUpd = [];
  const tLkp = [];
  const tScn = [];
  let sink = 0;

  for (let i = -warmups; i < samples; i++) {
    const t0 = process.hrtime.bigint();
    const tr = new BpTree();
    for (let k = 0; k < keys.length; k++) tr.insert(keys[k], vals[k]);
    for (let k = 0; k < keys.length; k += 2) tr.remove(keys[k]);
    const t1 = process.hrtime.bigint();
    sink ^= tr.size;
    if (i >= 0) tUpd.push(Number(t1 - t0) / 1e6);
  }

  let lkpMisses = 0;
  let lkpCsum = 0;
  for (let i = -warmups; i < samples; i++) {
    const t0 = process.hrtime.bigint();
    const res = verify.runLookupBatch(keys);
    const t1 = process.hrtime.bigint();
    lkpMisses = res.misses;
    lkpCsum = res.checksum;
    sink ^= res.misses ^ res.checksum;
    if (i >= 0) tLkp.push(Number(t1 - t0) / 1e6);
  }

  let scnCount = 0;
  let scnCsum = 0;
  for (let i = -warmups; i < samples; i++) {
    const t0 = process.hrtime.bigint();
    const res = verify.runScanBatch(keys);
    const t1 = process.hrtime.bigint();
    scnCount = res.count;
    scnCsum = res.checksum;
    sink ^= res.count ^ res.checksum;
    if (i >= 0) tScn.push(Number(t1 - t0) / 1e6);
  }
  if (sink === -999999999) process.exit(3);

  console.log(JSON.stringify({
    raw_bytes: corpus.length,
    record_count: keys.length,
    insert_count: insSt.count,
    insert_leaves: insSt.leaves,
    insert_height: insSt.height,
    insert_checksum: insSt.checksum,
    delete_count: delSt.count,
    delete_leaves: delSt.leaves,
    delete_height: delSt.height,
    delete_checksum: delSt.checksum,
    lookup_misses: lkpMisses,
    lookup_checksum: lkpCsum,
    scan_count: scnCount,
    scan_checksum: scnCsum,
    update_ms: tUpd,
    lookup_ms: tLkp,
    scan_ms: tScn,
  }));
  process.exit(0);
}

process.exit(2);

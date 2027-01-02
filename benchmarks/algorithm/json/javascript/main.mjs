import { readFileSync, writeFileSync } from "node:fs";
import { decodeOrders, encodeOrders, encodeValue, hashBytes, hashOrders, hashValue, parseJson } from "./json.mjs";

function readUintUntil(buf, state, delim) {
  let v = 0;
  while (state.pos < buf.length && buf[state.pos] !== delim) {
    v = v * 10 + (buf[state.pos] - 0x30);
    state.pos++;
  }
  if (state.pos < buf.length) state.pos++;
  return v;
}

const args = process.argv.slice(2);
if (args.length < 1) process.exit(2);

if (args[0] === "check") {
  if (args.length !== 3) process.exit(2);
  const bundle = readFileSync(args[1]);
  const state = { pos: 0 };
  const count = readUintUntil(bundle, state, 0x0a);
  const chunks = [];
  for (let i = 0; i < count; i++) {
    const isParse = bundle[state.pos] === 0x70;
    while (state.pos < bundle.length && bundle[state.pos] !== 0x20) state.pos++;
    state.pos++;
    const clen = readUintUntil(bundle, state, 0x0a);
    const slice = bundle.subarray(state.pos, state.pos + clen);
    state.pos += clen + 1;
    try {
      if (isParse) {
        const v = parseJson(slice);
        chunks.push(Buffer.from(`OK ${encodeValue(v)}\n`, "utf8"));
      } else {
        const ords = decodeOrders(slice);
        chunks.push(Buffer.from("OK ", "ascii"), encodeOrders(ords), Buffer.from("\n", "ascii"));
      }
    } catch {
      chunks.push(Buffer.from("ERR\n", "ascii"));
    }
  }
  writeFileSync(args[2], Buffer.concat(chunks));
  process.exit(0);
}

if (args[0] === "rss") {
  if (args.length !== 4) process.exit(2);
  const corpus = readFileSync(args[2]);
  const expected = Number(args[3]);
  if (args[1] === "parse") {
    const tree = parseJson(corpus);
    const { nodes, checksum } = hashValue(tree);
    if (nodes !== expected || checksum === 1) process.exit(1);
  } else {
    const ords = decodeOrders(corpus);
    const csum = hashOrders(ords);
    if (ords.length !== expected || csum === 1) process.exit(1);
  }
  process.exit(0);
}

if (args[0] === "bench") {
  if (args.length !== 4) process.exit(2);
  const corpus = readFileSync(args[1]);
  const warmups = Number(args[2]);
  const samples = Number(args[3]);
  const tParse = [];
  const tDecode = [];
  const tEncode = [];
  let sink = 0;

  let lastTree = null;
  for (let i = -warmups; i < samples; i++) {
    const t0 = process.hrtime.bigint();
    const tree = parseJson(corpus);
    const t1 = process.hrtime.bigint();
    sink ^= tree.v ? tree.v.length : 1;
    lastTree = tree;
    if (i >= 0) tParse.push(Number(t1 - t0) / 1e6);
  }
  const { nodes: nodeCount, checksum: parseCsum } = hashValue(lastTree);
  lastTree = null;

  let lastOrders = null;
  for (let i = -warmups; i < samples; i++) {
    const t0 = process.hrtime.bigint();
    const ords = decodeOrders(corpus);
    const t1 = process.hrtime.bigint();
    sink ^= ords.length;
    lastOrders = ords;
    if (i >= 0) tDecode.push(Number(t1 - t0) / 1e6);
  }
  const orderCount = lastOrders.length;
  const decodeCsum = hashOrders(lastOrders);

  let lastEnc = null;
  for (let i = -warmups; i < samples; i++) {
    const t0 = process.hrtime.bigint();
    const enc = encodeOrders(lastOrders);
    const t1 = process.hrtime.bigint();
    sink ^= enc.length;
    lastEnc = enc;
    if (i >= 0) tEncode.push(Number(t1 - t0) / 1e6);
  }
  const encodeCsum = hashBytes(lastEnc);
  if (sink === -999999999) process.exit(3);

  const fmt = (arr) => `[${arr.map((x) => x.toFixed(6)).join(",")}]`;
  console.log(
    `{"raw_bytes":${corpus.length},"node_count":${nodeCount},"parse_checksum":${parseCsum},`
    + `"order_count":${orderCount},"decode_checksum":${decodeCsum},`
    + `"encoded_bytes":${lastEnc.length},"encode_checksum":${encodeCsum},`
    + `"parse_ms":${fmt(tParse)},"decode_ms":${fmt(tDecode)},"encode_ms":${fmt(tEncode)}}`,
  );
  process.exit(0);
}

process.exit(2);

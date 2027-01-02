// Deterministic 1 MiB / 64 KiB JSON order corpus, RFC 8259 i64-only reference parser/decoder/encoder
// oracle, 34 boundary cases, and float-price generator for `benchmarks/algorithm/json` and
// `benchmarks/libraries/json`.

export const DEFAULT_JSON_CORPUS_BYTES = 1_048_576; // 1 MiB
export const QUICK_JSON_CORPUS_BYTES = 65_536;      // 64 KiB
export const JSON_MAX_DEPTH = 256;

const I64_MIN = -(1n << 63n);
const I64_MAX = (1n << 63n) - 1n;

class SplitMix64 {
  constructor(seed = 0x545a_4a53_4f4e_3236n) {
    this.state = BigInt.asUintN(64, seed);
  }
  nextU64() {
    this.state = BigInt.asUintN(64, this.state + 0x9e3779b97f4a7c15n);
    let z = this.state;
    z = BigInt.asUintN(64, (z ^ (z >> 30n)) * 0xbf58476d1ce4e5b9n);
    z = BigInt.asUintN(64, (z ^ (z >> 27n)) * 0x94d049bb133111ebn);
    return BigInt.asUintN(64, z ^ (z >> 31n));
  }
  nextU32() {
    return Number(this.nextU64() & 0xffffffffn) >>> 0;
  }
}

/** 32-bit unsigned FNV-1a step. */
export function fnv1aStep(h, valU32) {
  return Math.imul((h ^ (valU32 >>> 0)) >>> 0, 16777619) >>> 0;
}

export function fnv1aI64(h, v) {
  const u = BigInt.asUintN(64, BigInt(v));
  h = fnv1aStep(h, Number(u & 0xffffffffn) >>> 0);
  h = fnv1aStep(h, Number((u >> 32n) & 0xffffffffn) >>> 0);
  return h;
}

export function fnv1aBytes(h, buf) {
  h = fnv1aStep(h, buf.length >>> 0);
  for (let i = 0; i < buf.length; i++) {
    h = fnv1aStep(h, buf[i]);
  }
  return h;
}

export function fnv1aUtf8(h, str) {
  return fnv1aBytes(h, Buffer.from(str, "utf8"));
}

// ---------------------------------------------------------------------------
// Canonical compact UTF-8 JSON encoder
// ---------------------------------------------------------------------------

export function encodeJsonString(str) {
  let out = '"';
  for (let i = 0; i < str.length; i++) {
    const code = str.charCodeAt(i);
    if (code === 0x22) out += '\\"';
    else if (code === 0x5c) out += "\\\\";
    else if (code === 0x08) out += "\\b";
    else if (code === 0x0c) out += "\\f";
    else if (code === 0x0a) out += "\\n";
    else if (code === 0x0d) out += "\\r";
    else if (code === 0x09) out += "\\t";
    else if (code < 0x20) out += `\\u00${code.toString(16).padStart(2, "0")}`;
    else out += str[i];
  }
  out += '"';
  return out;
}

export function encodeJsonValue(val) {
  switch (val.kind) {
    case "null":
      return "null";
    case "bool":
      return val.v ? "true" : "false";
    case "int":
      return val.v.toString();
    case "str":
      return encodeJsonString(val.v);
    case "arr":
      return `[${val.v.map(encodeJsonValue).join(",")}]`;
    case "obj":
      return `{${val.v.map(([k, v]) => `${encodeJsonString(k)}:${encodeJsonValue(v)}`).join(",")}}`;
    default:
      throw new Error(`unknown JSON value kind: ${val.kind}`);
  }
}

export function encodeOrders(orders) {
  const parts = new Array(orders.length);
  for (let i = 0; i < orders.length; i++) {
    const o = orders[i];
    const itemParts = new Array(o.items.length);
    for (let j = 0; j < o.items.length; j++) {
      const it = o.items[j];
      itemParts[j] = `{"sku":${encodeJsonString(it.sku)},"title":${encodeJsonString(it.title)},"qty":${it.qty.toString()},"unit_price":${it.unit_price.toString()}}`;
    }
    const tagParts = o.tags.map(encodeJsonString);
    const couponStr = o.coupon === null ? "null" : encodeJsonString(o.coupon);
    parts[i] =
      `{"id":${o.id.toString()}`
      + `,"customer":{"id":${o.customer.id.toString()},"name":${encodeJsonString(o.customer.name)},"email":${encodeJsonString(o.customer.email)}}`
      + `,"items":[${itemParts.join(",")}]`
      + `,"status":${encodeJsonString(o.status)}`
      + `,"note":${encodeJsonString(o.note)}`
      + `,"created_at":${o.created_at.toString()}`
      + `,"paid":${o.paid ? "true" : "false"}`
      + `,"coupon":${couponStr}`
      + `,"tags":[${tagParts.join(",")}]}`;
  }
  return `[${parts.join(",")}]`;
}

// ---------------------------------------------------------------------------
// Dedicated RFC 8259 i64-only UTF-8 JSON parser & typed decoder (oracle)
// ---------------------------------------------------------------------------

function isWs(b) {
  return b === 0x20 || b === 0x09 || b === 0x0a || b === 0x0d;
}

function hexVal(b) {
  if (b >= 0x30 && b <= 0x39) return b - 0x30;
  if (b >= 0x61 && b <= 0x66) return b - 0x61 + 10;
  if (b >= 0x41 && b <= 0x46) return b - 0x41 + 10;
  return -1;
}

function parseHex4(buf, pos) {
  if (pos + 4 > buf.length) return -1;
  const h0 = hexVal(buf[pos]);
  const h1 = hexVal(buf[pos + 1]);
  const h2 = hexVal(buf[pos + 2]);
  const h3 = hexVal(buf[pos + 3]);
  if (h0 < 0 || h1 < 0 || h2 < 0 || h3 < 0) return -1;
  return (h0 << 12) | (h1 << 8) | (h2 << 4) | h3;
}

function appendCodePointUtf8(bytes, cp) {
  if (cp <= 0x7f) {
    bytes.push(cp);
  } else if (cp <= 0x7ff) {
    bytes.push(0xc0 | (cp >> 6), 0x80 | (cp & 0x3f));
  } else if (cp <= 0xffff) {
    bytes.push(0xe0 | (cp >> 12), 0x80 | ((cp >> 6) & 0x3f), 0x80 | (cp & 0x3f));
  } else {
    bytes.push(
      0xf0 | (cp >> 18),
      0x80 | ((cp >> 12) & 0x3f),
      0x80 | ((cp >> 6) & 0x3f),
      0x80 | (cp & 0x3f),
    );
  }
}

class OracleParser {
  constructor(buf, maxDepth = JSON_MAX_DEPTH) {
    this.buf = buf;
    this.pos = 0;
    this.maxDepth = maxDepth;
  }

  skipWs() {
    while (this.pos < this.buf.length && isWs(this.buf[this.pos])) this.pos++;
  }

  parseString() {
    const buf = this.buf;
    if (this.pos >= buf.length || buf[this.pos] !== 0x22) throw new Error("expected '\"'");
    this.pos++;
    const out = [];
    while (this.pos < buf.length) {
      const b = buf[this.pos];
      if (b === 0x22) {
        this.pos++;
        return Buffer.from(out).toString("utf8");
      }
      if (b < 0x20) throw new Error("unescaped control character");
      if (b === 0x5c) {
        this.pos++;
        if (this.pos >= buf.length) throw new Error("truncated escape");
        const esc = buf[this.pos++];
        if (esc === 0x22) out.push(0x22);
        else if (esc === 0x5c) out.push(0x5c);
        else if (esc === 0x2f) out.push(0x2f);
        else if (esc === 0x62) out.push(0x08);
        else if (esc === 0x66) out.push(0x0c);
        else if (esc === 0x6e) out.push(0x0a);
        else if (esc === 0x72) out.push(0x0d);
        else if (esc === 0x74) out.push(0x09);
        else if (esc === 0x75) {
          const u1 = parseHex4(buf, this.pos);
          if (u1 < 0) throw new Error("invalid \\u escape");
          this.pos += 4;
          if (u1 >= 0xd800 && u1 <= 0xdbff) {
            if (this.pos + 6 > buf.length || buf[this.pos] !== 0x5c || buf[this.pos + 1] !== 0x75) {
              throw new Error("lone high surrogate");
            }
            const u2 = parseHex4(buf, this.pos + 2);
            if (u2 < 0xdc00 || u2 > 0xdfff) throw new Error("invalid low surrogate");
            this.pos += 6;
            const cp = 0x10000 + ((u1 - 0xd800) << 10) + (u2 - 0xdc00);
            appendCodePointUtf8(out, cp);
          } else if (u1 >= 0xdc00 && u1 <= 0xdfff) {
            throw new Error("lone low surrogate");
          } else {
            appendCodePointUtf8(out, u1);
          }
        } else {
          throw new Error("invalid escape");
        }
      } else if (b < 0x80) {
        out.push(b);
        this.pos++;
      } else if (b >= 0xc2 && b <= 0xdf) {
        if (this.pos + 1 >= buf.length) throw new Error("truncated UTF-8");
        const b1 = buf[this.pos + 1];
        if ((b1 & 0xc0) !== 0x80) throw new Error("invalid UTF-8");
        out.push(b, b1);
        this.pos += 2;
      } else if (b >= 0xe0 && b <= 0xef) {
        if (this.pos + 2 >= buf.length) throw new Error("truncated UTF-8");
        const b1 = buf[this.pos + 1];
        const b2 = buf[this.pos + 2];
        if ((b1 & 0xc0) !== 0x80 || (b2 & 0xc0) !== 0x80) throw new Error("invalid UTF-8");
        if (b === 0xe0 && b1 < 0xa0) throw new Error("overlong UTF-8");
        if (b === 0xed && b1 >= 0xa0) throw new Error("UTF-8 surrogate");
        out.push(b, b1, b2);
        this.pos += 3;
      } else if (b >= 0xf0 && b <= 0xf4) {
        if (this.pos + 3 >= buf.length) throw new Error("truncated UTF-8");
        const b1 = buf[this.pos + 1];
        const b2 = buf[this.pos + 2];
        const b3 = buf[this.pos + 3];
        if ((b1 & 0xc0) !== 0x80 || (b2 & 0xc0) !== 0x80 || (b3 & 0xc0) !== 0x80) throw new Error("invalid UTF-8");
        if (b === 0xf0 && b1 < 0x90) throw new Error("overlong UTF-8");
        if (b === 0xf4 && b1 > 0x8f) throw new Error("out of range UTF-8");
        out.push(b, b1, b2, b3);
        this.pos += 4;
      } else {
        throw new Error("invalid UTF-8 lead byte");
      }
    }
    throw new Error("unterminated string");
  }

  parseInt64() {
    const buf = this.buf;
    const start = this.pos;
    let neg = false;
    if (this.pos < buf.length && buf[this.pos] === 0x2d) {
      neg = true;
      this.pos++;
    }
    if (this.pos >= buf.length) throw new Error("truncated number");
    const first = buf[this.pos];
    if (first === 0x30) {
      this.pos++;
      if (this.pos < buf.length && buf[this.pos] >= 0x30 && buf[this.pos] <= 0x39) {
        throw new Error("leading zero");
      }
    } else if (first >= 0x31 && first <= 0x39) {
      while (this.pos < buf.length && buf[this.pos] >= 0x30 && buf[this.pos] <= 0x39) this.pos++;
    } else {
      throw new Error("invalid number");
    }
    if (this.pos < buf.length) {
      const next = buf[this.pos];
      if (next === 0x2e || next === 0x65 || next === 0x45) {
        throw new Error("non-integer number");
      }
    }
    const text = buf.subarray(start, this.pos).toString("ascii");
    const val = BigInt(text);
    if (val < I64_MIN || val > I64_MAX) throw new Error("i64 overflow");
    if (neg && val === 0n) return 0n;
    return val;
  }

  expectLiteral(lit) {
    for (let i = 0; i < lit.length; i++) {
      if (this.pos >= this.buf.length || this.buf[this.pos] !== lit.charCodeAt(i)) {
        throw new Error(`expected ${lit}`);
      }
      this.pos++;
    }
  }

  parseValue(depth) {
    this.skipWs();
    if (this.pos >= this.buf.length) throw new Error("unexpected EOF");
    const b = this.buf[this.pos];
    if (b === 0x6e) {
      this.expectLiteral("null");
      return { kind: "null" };
    }
    if (b === 0x74) {
      this.expectLiteral("true");
      return { kind: "bool", v: true };
    }
    if (b === 0x66) {
      this.expectLiteral("false");
      return { kind: "bool", v: false };
    }
    if (b === 0x22) {
      return { kind: "str", v: this.parseString() };
    }
    if (b === 0x2d || (b >= 0x30 && b <= 0x39)) {
      return { kind: "int", v: this.parseInt64() };
    }
    if (b === 0x5b) {
      if (depth + 1 > this.maxDepth) throw new Error("depth limit exceeded");
      this.pos++;
      this.skipWs();
      const arr = [];
      if (this.pos < this.buf.length && this.buf[this.pos] === 0x5d) {
        this.pos++;
        return { kind: "arr", v: arr };
      }
      for (;;) {
        arr.push(this.parseValue(depth + 1));
        this.skipWs();
        if (this.pos >= this.buf.length) throw new Error("unterminated array");
        if (this.buf[this.pos] === 0x5d) {
          this.pos++;
          return { kind: "arr", v: arr };
        }
        if (this.buf[this.pos] !== 0x2c) throw new Error("expected ',' or ']'");
        this.pos++;
      }
    }
    if (b === 0x7b) {
      if (depth + 1 > this.maxDepth) throw new Error("depth limit exceeded");
      this.pos++;
      this.skipWs();
      const entries = [];
      if (this.pos < this.buf.length && this.buf[this.pos] === 0x7d) {
        this.pos++;
        return { kind: "obj", v: entries };
      }
      for (;;) {
        this.skipWs();
        const k = this.parseString();
        this.skipWs();
        if (this.pos >= this.buf.length || this.buf[this.pos] !== 0x3a) throw new Error("expected ':'");
        this.pos++;
        const v = this.parseValue(depth + 1);
        entries.push([k, v]);
        this.skipWs();
        if (this.pos >= this.buf.length) throw new Error("unterminated object");
        if (this.buf[this.pos] === 0x7d) {
          this.pos++;
          return { kind: "obj", v: entries };
        }
        if (this.buf[this.pos] !== 0x2c) throw new Error("expected ',' or '}'");
        this.pos++;
      }
    }
    throw new Error(`unexpected byte 0x${b.toString(16)}`);
  }

  parseBool() {
    this.skipWs();
    if (this.pos >= this.buf.length) throw new Error("unexpected EOF");
    if (this.buf[this.pos] === 0x74) {
      this.expectLiteral("true");
      return true;
    }
    if (this.buf[this.pos] === 0x66) {
      this.expectLiteral("false");
      return false;
    }
    throw new Error("expected bool");
  }

  decodeCustomer(depth) {
    this.skipWs();
    if (this.pos >= this.buf.length || this.buf[this.pos] !== 0x7b) throw new Error("expected customer object");
    if (depth + 1 > this.maxDepth) throw new Error("depth limit exceeded");
    this.pos++;
    this.skipWs();
    let id = null;
    let name = null;
    let email = null;
    if (this.pos < this.buf.length && this.buf[this.pos] === 0x7d) {
      this.pos++;
      throw new Error("missing customer fields");
    }
    for (;;) {
      this.skipWs();
      const k = this.parseString();
      this.skipWs();
      if (this.pos >= this.buf.length || this.buf[this.pos] !== 0x3a) throw new Error("expected ':'");
      this.pos++;
      this.skipWs();
      if (k === "id") id = this.parseInt64();
      else if (k === "name") name = this.parseString();
      else if (k === "email") email = this.parseString();
      else this.parseValue(depth + 1);
      this.skipWs();
      if (this.pos >= this.buf.length) throw new Error("unterminated customer");
      if (this.buf[this.pos] === 0x7d) {
        this.pos++;
        break;
      }
      if (this.buf[this.pos] !== 0x2c) throw new Error("expected ',' or '}'");
      this.pos++;
    }
    if (id === null || name === null || email === null) throw new Error("missing customer field");
    return { id, name, email };
  }

  decodeItem(depth) {
    this.skipWs();
    if (this.pos >= this.buf.length || this.buf[this.pos] !== 0x7b) throw new Error("expected item object");
    if (depth + 1 > this.maxDepth) throw new Error("depth limit exceeded");
    this.pos++;
    this.skipWs();
    let sku = null;
    let title = null;
    let qty = null;
    let unit_price = null;
    if (this.pos < this.buf.length && this.buf[this.pos] === 0x7d) {
      this.pos++;
      throw new Error("missing item fields");
    }
    for (;;) {
      this.skipWs();
      const k = this.parseString();
      this.skipWs();
      if (this.pos >= this.buf.length || this.buf[this.pos] !== 0x3a) throw new Error("expected ':'");
      this.pos++;
      this.skipWs();
      if (k === "sku") sku = this.parseString();
      else if (k === "title") title = this.parseString();
      else if (k === "qty") qty = this.parseInt64();
      else if (k === "unit_price") unit_price = this.parseInt64();
      else this.parseValue(depth + 1);
      this.skipWs();
      if (this.pos >= this.buf.length) throw new Error("unterminated item");
      if (this.buf[this.pos] === 0x7d) {
        this.pos++;
        break;
      }
      if (this.buf[this.pos] !== 0x2c) throw new Error("expected ',' or '}'");
      this.pos++;
    }
    if (sku === null || title === null || qty === null || unit_price === null) throw new Error("missing item field");
    return { sku, title, qty, unit_price };
  }

  decodeItems(depth) {
    this.skipWs();
    if (this.pos >= this.buf.length || this.buf[this.pos] !== 0x5b) throw new Error("expected items array");
    if (depth + 1 > this.maxDepth) throw new Error("depth limit exceeded");
    this.pos++;
    this.skipWs();
    const items = [];
    if (this.pos < this.buf.length && this.buf[this.pos] === 0x5d) {
      this.pos++;
      return items;
    }
    for (;;) {
      items.push(this.decodeItem(depth + 1));
      this.skipWs();
      if (this.pos >= this.buf.length) throw new Error("unterminated items array");
      if (this.buf[this.pos] === 0x5d) {
        this.pos++;
        return items;
      }
      if (this.buf[this.pos] !== 0x2c) throw new Error("expected ',' or ']'");
      this.pos++;
    }
  }

  decodeTags(depth) {
    this.skipWs();
    if (this.pos >= this.buf.length || this.buf[this.pos] !== 0x5b) throw new Error("expected tags array");
    if (depth + 1 > this.maxDepth) throw new Error("depth limit exceeded");
    this.pos++;
    this.skipWs();
    const tags = [];
    if (this.pos < this.buf.length && this.buf[this.pos] === 0x5d) {
      this.pos++;
      return tags;
    }
    for (;;) {
      this.skipWs();
      tags.push(this.parseString());
      this.skipWs();
      if (this.pos >= this.buf.length) throw new Error("unterminated tags array");
      if (this.buf[this.pos] === 0x5d) {
        this.pos++;
        return tags;
      }
      if (this.buf[this.pos] !== 0x2c) throw new Error("expected ',' or ']'");
      this.pos++;
    }
  }

  decodeOrder(depth) {
    this.skipWs();
    if (this.pos >= this.buf.length || this.buf[this.pos] !== 0x7b) throw new Error("expected order object");
    if (depth + 1 > this.maxDepth) throw new Error("depth limit exceeded");
    this.pos++;
    this.skipWs();
    let id = null;
    let customer = null;
    let items = null;
    let status = null;
    let note = null;
    let created_at = null;
    let paid = null;
    let hasCoupon = false;
    let coupon = null;
    let tags = null;
    if (this.pos < this.buf.length && this.buf[this.pos] === 0x7d) {
      this.pos++;
      throw new Error("missing order fields");
    }
    for (;;) {
      this.skipWs();
      const k = this.parseString();
      this.skipWs();
      if (this.pos >= this.buf.length || this.buf[this.pos] !== 0x3a) throw new Error("expected ':'");
      this.pos++;
      this.skipWs();
      if (k === "id") id = this.parseInt64();
      else if (k === "customer") customer = this.decodeCustomer(depth + 1);
      else if (k === "items") items = this.decodeItems(depth + 1);
      else if (k === "status") status = this.parseString();
      else if (k === "note") note = this.parseString();
      else if (k === "created_at") created_at = this.parseInt64();
      else if (k === "paid") paid = this.parseBool();
      else if (k === "coupon") {
        hasCoupon = true;
        if (this.pos < this.buf.length && this.buf[this.pos] === 0x6e) {
          this.expectLiteral("null");
          coupon = null;
        } else {
          coupon = this.parseString();
        }
      } else if (k === "tags") tags = this.decodeTags(depth + 1);
      else this.parseValue(depth + 1);
      this.skipWs();
      if (this.pos >= this.buf.length) throw new Error("unterminated order");
      if (this.buf[this.pos] === 0x7d) {
        this.pos++;
        break;
      }
      if (this.buf[this.pos] !== 0x2c) throw new Error("expected ',' or '}'");
      this.pos++;
    }
    if (
      id === null || customer === null || items === null || status === null
      || note === null || created_at === null || paid === null || !hasCoupon || tags === null
    ) {
      throw new Error("missing required order field");
    }
    return { id, customer, items, status, note, created_at, paid, coupon, tags };
  }

  decodeOrders() {
    this.skipWs();
    if (this.pos >= this.buf.length || this.buf[this.pos] !== 0x5b) throw new Error("expected root array");
    this.pos++;
    this.skipWs();
    const orders = [];
    if (this.pos < this.buf.length && this.buf[this.pos] === 0x5d) {
      this.pos++;
      this.skipWs();
      if (this.pos !== this.buf.length) throw new Error("trailing tokens");
      return orders;
    }
    for (;;) {
      orders.push(this.decodeOrder(1));
      this.skipWs();
      if (this.pos >= this.buf.length) throw new Error("unterminated root array");
      if (this.buf[this.pos] === 0x5d) {
        this.pos++;
        break;
      }
      if (this.buf[this.pos] !== 0x2c) throw new Error("expected ',' or ']'");
      this.pos++;
    }
    this.skipWs();
    if (this.pos !== this.buf.length) throw new Error("trailing tokens");
    return orders;
  }
}

export function oracleParseJson(buf) {
  const parser = new OracleParser(buf);
  const val = parser.parseValue(0);
  parser.skipWs();
  if (parser.pos !== buf.length) throw new Error("trailing tokens");
  return val;
}

export function oracleDecodeOrders(buf) {
  const parser = new OracleParser(buf);
  return parser.decodeOrders();
}

export function hashJsonTree(val) {
  let nodes = 0;
  let h = 0x811c9dc5;
  const walk = (v) => {
    nodes++;
    switch (v.kind) {
      case "null":
        h = fnv1aStep(h, 1);
        break;
      case "bool":
        h = fnv1aStep(h, v.v ? 3 : 2);
        break;
      case "int":
        h = fnv1aStep(h, 4);
        h = fnv1aI64(h, v.v);
        break;
      case "str":
        h = fnv1aStep(h, 5);
        h = fnv1aUtf8(h, v.v);
        break;
      case "arr":
        h = fnv1aStep(h, 6);
        h = fnv1aStep(h, v.v.length >>> 0);
        for (let i = 0; i < v.v.length; i++) walk(v.v[i]);
        break;
      case "obj":
        h = fnv1aStep(h, 7);
        h = fnv1aStep(h, v.v.length >>> 0);
        for (let i = 0; i < v.v.length; i++) {
          h = fnv1aUtf8(h, v.v[i][0]);
          walk(v.v[i][1]);
        }
        break;
      default:
        throw new Error(`unknown node kind ${v.kind}`);
    }
  };
  walk(val);
  return { nodeCount: nodes, checksum: h >>> 0 };
}

export function hashOrders(orders) {
  let h = 0x811c9dc5;
  h = fnv1aStep(h, orders.length >>> 0);
  for (let i = 0; i < orders.length; i++) {
    const o = orders[i];
    h = fnv1aI64(h, o.id);
    h = fnv1aI64(h, o.customer.id);
    h = fnv1aUtf8(h, o.customer.name);
    h = fnv1aUtf8(h, o.customer.email);
    h = fnv1aStep(h, o.items.length >>> 0);
    for (let j = 0; j < o.items.length; j++) {
      const it = o.items[j];
      h = fnv1aUtf8(h, it.sku);
      h = fnv1aUtf8(h, it.title);
      h = fnv1aI64(h, it.qty);
      h = fnv1aI64(h, it.unit_price);
    }
    h = fnv1aUtf8(h, o.status);
    h = fnv1aUtf8(h, o.note);
    h = fnv1aI64(h, o.created_at);
    h = fnv1aStep(h, o.paid ? 1 : 0);
    if (o.coupon === null) {
      h = fnv1aStep(h, 0);
    } else {
      h = fnv1aStep(h, 1);
      h = fnv1aUtf8(h, o.coupon);
    }
    h = fnv1aStep(h, o.tags.length >>> 0);
    for (let j = 0; j < o.tags.length; j++) {
      h = fnv1aUtf8(h, o.tags[j]);
    }
  }
  return h >>> 0;
}

export function computeExpectedJsonMetrics(buf) {
  const tree = oracleParseJson(buf);
  const { nodeCount, checksum: parseChecksum } = hashJsonTree(tree);
  const orders = oracleDecodeOrders(buf);
  const decodeChecksum = hashOrders(orders);
  const encodedBuf = Buffer.from(encodeOrders(orders), "utf8");
  const encodeChecksum = fnv1aBytes(0x811c9dc5, encodedBuf) >>> 0;
  return {
    raw_bytes: buf.length,
    node_count: nodeCount,
    parse_checksum: parseChecksum >>> 0,
    order_count: orders.length,
    decode_checksum: decodeChecksum >>> 0,
    encoded_bytes: encodedBuf.length,
    encode_checksum: encodeChecksum >>> 0,
  };
}

// ---------------------------------------------------------------------------
// Deterministic corpus generator (integer unit_price for custom suite,
// decimal f64 unit_price for standard library comparison)
// ---------------------------------------------------------------------------

const ASCII_NAMES = [
  "Alice Vance", "Bob Miller", "Claire Sato", "David Kim", "Elena Rossi",
  "Frank Chen", "Grace Park", "Henry Okafor", "Iris Novak", "Jack Wilson",
];
const JP_NAMES = [
  "佐藤花子", "鈴木太郎", "高橋美咲", "田中健太", "伊藤葵",
  "渡辺翔太", "山本結衣", "中村陽斗", "小林さくら", "加藤蓮",
];
const ESCAPED_NAMES = [
  'O\\"Connor\\\\North',
  'Mina\\tKato\\u3042',
  'Riku \\"Ace\\"\\nLine2',
  'Yuki \\uD83D\\uDE00 Sato',
];
const ASCII_TITLES = [
  "Mechanical Keyboard", "USB-C Dock", "Thermal Mug", "LED Desk Lamp",
  "Wireless Mouse", "Noise Canceling Headset", "Notebook Set", "Coffee Grinder",
];
const JP_TITLES = [
  "有機抹茶ラテ粉", "静音メカニカル軸", "国産桧コースター", "携帯用保温ボトル",
  "東京焙煎ブレンド豆", "高耐久ケーブル束", "手漉き和紙ノート", "小型精密ドライバー",
];
const ESCAPED_TITLES = [
  'Deluxe \\"Pro\\" Kit\\n2nd Ed',
  'Path C:\\\\shop\\\\item\\t#1',
  'Special \\u3044\\u308D\\u306F \\uD83D\\uDE80',
];
const STATUSES = ["pending", "paid", "shipped", "cancelled"];
const ASCII_NOTES = [
  "leave at front desk", "ring bell once", "standard shipping", "gift receipt only",
  "call upon arrival", "no plastic wrap", "weekday delivery", "signature required",
];
const JP_NOTES = [
  "午前中指定で配送希望", "宅配ボックスへ投函可", "領収書を同梱してください", "割れ物注意で梱包希望",
];
const ESCAPED_NOTES = [
  'Line1\\nLine2\\t\\"quoted\\"',
  'Note: A\\\\B \\uD83D\\uDE00 ok',
];
const ASCII_TAGS = ["express", "vip", "fragile", "bulk", "gift", "repeat", "promo", "web"];
const JP_TAGS = ["急ぎ", "冷蔵", "贈答", "定期"];
const COUPONS = ["SPRING10", "WELCOME5", "VIP20", "東京割", 'CODE\\"X\\"'];
const REGIONS = ["ap-northeast-1", "us-west-2", "eu-central-1", "東京-1"];
const FLOAT_PRICES = [
  "9.5", "19.99", "128.75", "0.25", "1499.95", "3.141592653589793",
  "42.125", "8765.4321", "0.0625", "250.5", "12345.67890123456", "7.875",
];

function pickRawJsonString(rng, asciiList, jpList, escList) {
  const r = rng.nextU32() % 100;
  if (r < 10) return escList[rng.nextU32() % escList.length];
  if (r < 40) return jpList[rng.nextU32() % jpList.length];
  return asciiList[rng.nextU32() % asciiList.length];
}

function buildOrderJson(idx, rng, floatPrices) {
  const pretty = (rng.nextU32() % 10) === 0;
  const sp = pretty ? " " : "";
  const nl = pretty ? "\n  " : "";
  const nlIn = pretty ? "\n    " : "";

  const orderId = 100_000 + idx;
  const custId = 10_000 + (rng.nextU32() % 50_000);
  const custName = pickRawJsonString(rng, ASCII_NAMES, JP_NAMES, ESCAPED_NAMES);
  const custEmail = `user${custId}@example.jp`;

  const itemCount = 1 + (rng.nextU32() % 5);
  const items = [];
  for (let j = 0; j < itemCount; j++) {
    const skuNum = 1000 + (rng.nextU32() % 9000);
    const sku = `SKU-${skuNum}`;
    const title = pickRawJsonString(rng, ASCII_TITLES, JP_TITLES, ESCAPED_TITLES);
    const qty = 1 + (rng.nextU32() % 9);
    const price = floatPrices
      ? FLOAT_PRICES[rng.nextU32() % FLOAT_PRICES.length]
      : String(100 + (rng.nextU32() % 50_000));
    items.push(
      `{${nlIn}"sku":${sp}"${sku}",${nlIn}"title":${sp}"${title}",${nlIn}"qty":${sp}${qty},${nlIn}"unit_price":${sp}${price}}`,
    );
  }

  const status = STATUSES[rng.nextU32() % STATUSES.length];
  const note = pickRawJsonString(rng, ASCII_NOTES, JP_NOTES, ESCAPED_NOTES);
  const createdAt = 1_700_000_000 + (rng.nextU32() % 60_000_000);
  const paid = (rng.nextU32() & 1) === 1;
  const hasCoupon = (rng.nextU32() % 3) === 0;
  const couponRaw = hasCoupon ? `"${COUPONS[rng.nextU32() % COUPONS.length]}"` : "null";

  const tagCount = rng.nextU32() % 4;
  const tags = [];
  for (let j = 0; j < tagCount; j++) {
    const t = (rng.nextU32() % 10) < 3
      ? JP_TAGS[rng.nextU32() % JP_TAGS.length]
      : ASCII_TAGS[rng.nextU32() % ASCII_TAGS.length];
    tags.push(`"${t}"`);
  }

  const region = REGIONS[rng.nextU32() % REGIONS.length];
  const retry = rng.nextU32() % 5;
  const trace = 1_000_000_000_000n + BigInt(rng.nextU32());
  const meta = `{"region":"${region}","retry":${retry},"trace":${trace},"flags":[${paid ? "true" : "false"},null,${jMod(idx, 17)}]}`;

  return (
    `{${nl}"id":${sp}${orderId},`
    + `${nl}"customer":${sp}{"id":${sp}${custId},"name":${sp}"${custName}","email":${sp}"${custEmail}"},`
    + `${nl}"items":${sp}[${items.join(`,${sp}`)}],`
    + `${nl}"status":${sp}"${status}",`
    + `${nl}"note":${sp}"${note}",`
    + `${nl}"created_at":${sp}${createdAt},`
    + `${nl}"paid":${sp}${paid ? "true" : "false"},`
    + `${nl}"coupon":${sp}${couponRaw},`
    + `${nl}"tags":${sp}[${tags.join(`,${sp}`)}],`
    + `${nl}"meta":${sp}${meta}}`
  );
}

function jMod(a, m) {
  return ((a % m) + m) % m;
}

export function generateJsonCorpus(
  size = DEFAULT_JSON_CORPUS_BYTES,
  { floatPrices = false, seed = 0x545a_4a53_4f4e_3236n } = {},
) {
  const rng = new SplitMix64(seed);
  const chunks = [Buffer.from("[", "ascii")];
  let byteLen = 1;
  let idx = 0;

  for (;;) {
    const recStr = buildOrderJson(idx, rng, floatPrices);
    const recBuf = Buffer.from(idx === 0 ? recStr : `,${recStr}`, "utf8");
    if (byteLen + recBuf.length + 1 > size) break;
    chunks.push(recBuf);
    byteLen += recBuf.length;
    idx++;
  }

  chunks.push(Buffer.from("]", "ascii"));
  byteLen += 1;
  if (byteLen < size) {
    chunks.push(Buffer.alloc(size - byteLen, 0x20));
  }
  return Buffer.concat(chunks);
}

// ---------------------------------------------------------------------------
// Standard-library float-price oracle (for `benchmarks/libraries/json`)
// ---------------------------------------------------------------------------

export function computeExpectedLibraryJsonMetrics(buf) {
  const parsed = JSON.parse(buf.toString("utf8"));
  let nodeCount = 0;
  let numSum = 0;
  let strBytes = 0;
  const walk = (v) => {
    nodeCount++;
    if (v === null || typeof v === "boolean") return;
    if (typeof v === "number") {
      numSum += v;
      return;
    }
    if (typeof v === "string") {
      strBytes += Buffer.byteLength(v, "utf8");
      return;
    }
    if (Array.isArray(v)) {
      for (let i = 0; i < v.length; i++) walk(v[i]);
      return;
    }
    const keys = Object.keys(v);
    for (let i = 0; i < keys.length; i++) {
      strBytes += Buffer.byteLength(keys[i], "utf8");
      walk(v[keys[i]]);
    }
  };
  walk(parsed);

  const orders = parsed.map((o) => ({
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

  const dv = new DataView(new ArrayBuffer(8));
  const f64Bits = (x) => {
    dv.setFloat64(0, x, true);
    return dv.getBigUint64(0, true);
  };
  let h = 0x811c9dc5;
  h = fnv1aStep(h, orders.length >>> 0);
  for (const o of orders) {
    h = fnv1aI64(h, o.id);
    h = fnv1aI64(h, o.customer.id);
    h = fnv1aUtf8(h, o.customer.name);
    h = fnv1aUtf8(h, o.customer.email);
    h = fnv1aStep(h, o.items.length >>> 0);
    for (const it of o.items) {
      h = fnv1aUtf8(h, it.sku);
      h = fnv1aUtf8(h, it.title);
      h = fnv1aI64(h, it.qty);
      h = fnv1aI64(h, f64Bits(it.unit_price));
    }
    h = fnv1aUtf8(h, o.status);
    h = fnv1aUtf8(h, o.note);
    h = fnv1aI64(h, o.created_at);
    h = fnv1aStep(h, o.paid ? 1 : 0);
    if (o.coupon === null) {
      h = fnv1aStep(h, 0);
    } else {
      h = fnv1aStep(h, 1);
      h = fnv1aUtf8(h, o.coupon);
    }
    h = fnv1aStep(h, o.tags.length >>> 0);
    for (const tag of o.tags) h = fnv1aUtf8(h, tag);
  }

  return {
    raw_bytes: buf.length,
    node_count: nodeCount,
    num_sum: numSum,
    str_bytes: strBytes,
    order_count: orders.length,
    typed_checksum: h >>> 0,
  };
}

// ---------------------------------------------------------------------------
// 35 boundary test cases (`parse` and `decode`)
// ---------------------------------------------------------------------------

function makeNestedObj(depth) {
  let s = "";
  for (let i = 0; i < depth - 1; i++) s += '{"a":';
  s += '{"a":1}';
  for (let i = 0; i < depth - 1; i++) s += "}";
  return s;
}

export function jsonBoundaryCases() {
  const validOrderCore =
    '"id":1,"customer":{"id":10,"name":"佐藤","email":"a@b.jp"},'
    + '"items":[{"sku":"S1","title":"茶","qty":2,"unit_price":300}],'
    + '"status":"paid","note":"ok","created_at":1700000000,"paid":true,"coupon":null,"tags":["x"]';

  const rawCases = [
    ["empty_input", "parse", Buffer.from("", "ascii")],
    ["whitespace_only", "parse", Buffer.from(" \t\r\n ", "ascii")],
    ["empty_array", "parse", Buffer.from("[]", "ascii")],
    ["empty_object", "parse", Buffer.from("{}", "ascii")],
    ["all_whitespace_kinds", "parse", Buffer.from(" \t\r\n [ \t 1 , \r\n true , null , false ] \r\n ", "ascii")],
    ["depth_256_array_ok", "parse", Buffer.from("[".repeat(256) + "]".repeat(256), "ascii")],
    ["depth_257_array_err", "parse", Buffer.from("[".repeat(257) + "]".repeat(257), "ascii")],
    ["depth_256_object_ok", "parse", Buffer.from(makeNestedObj(256), "ascii")],
    ["depth_257_object_err", "parse", Buffer.from(makeNestedObj(257), "ascii")],
    ["standard_escapes", "parse", Buffer.from('"\\"\\\\\\/\\b\\f\\n\\r\\t"', "ascii")],
    ["unicode_and_control_escapes", "parse", Buffer.from('"\\u0000\\u001F\\u3042"', "ascii")],
    ["valid_surrogate_pair", "parse", Buffer.from('"\\uD83D\\uDE00"', "ascii")],
    ["lone_high_surrogate_err", "parse", Buffer.from('"\\uD83D"', "ascii")],
    ["lone_low_surrogate_err", "parse", Buffer.from('"\\uDE00"', "ascii")],
    ["reversed_surrogate_pair_err", "parse", Buffer.from('"\\uDE00\\uD83D"', "ascii")],
    ["invalid_utf8_bytes_err", "parse", Buffer.from([0x22, 0xff, 0xfe, 0x22])],
    ["overlong_utf8_err", "parse", Buffer.from([0x22, 0xc0, 0xaf, 0x22])],
    ["unescaped_control_char_err", "parse", Buffer.from([0x22, 0x0a, 0x22])],
    ["i64_neg_zero_min_max", "parse", Buffer.from("[-0,-9223372036854775808,9223372036854775807]", "ascii")],
    ["i64_overflow_err", "parse", Buffer.from("9223372036854775808", "ascii")],
    ["i64_underflow_err", "parse", Buffer.from("-9223372036854775809", "ascii")],
    ["leading_zero_err", "parse", Buffer.from("01", "ascii")],
    ["float_number_err", "parse", Buffer.from("1.0", "ascii")],
    ["exponent_number_err", "parse", Buffer.from("1e3", "ascii")],
    ["trailing_comma_err", "parse", Buffer.from("[1,]", "ascii")],
    ["trailing_token_err", "parse", Buffer.from("1 2", "ascii")],
    ["truncated_input_err", "parse", Buffer.from('{"a":[1,2', "ascii")],
    ["truncated_object_after_value_err", "parse", Buffer.from('{"a":1', "ascii")],
    ["duplicate_keys_preserve_order", "parse", Buffer.from('{"a":1,"b":2,"a":3}', "ascii")],
    [
      "decode_unknown_meta_and_dup_last_wins",
      "decode",
      Buffer.from(`[{${validOrderCore},"meta":{"ignored":[1,true,null]},"status":"shipped","id":99}]`, "utf8"),
    ],
    [
      "decode_coupon_string_and_escapes",
      "decode",
      Buffer.from(
        '[{"id":-42,"customer":{"id":7,"name":"A\\"B","email":"e@x"},"items":[{"sku":"K","title":"\\uD83D\\uDE00","qty":1,"unit_price":0}],'
        + '"status":"pending","note":"a\\nb","created_at":0,"paid":false,"coupon":"SAVE10","tags":[]}]',
        "utf8",
      ),
    ],
    [
      "decode_missing_required_field_err",
      "decode",
      Buffer.from(
        '[{"id":1,"customer":{"id":10,"name":"A","email":"a@b"},"items":[],"note":"n","created_at":1,"paid":true,"coupon":null,"tags":[]}]',
        "utf8",
      ),
    ],
    [
      "decode_wrong_field_type_err",
      "decode",
      Buffer.from(
        '[{"id":1,"customer":{"id":10,"name":"A","email":"a@b"},"items":[],"status":"paid","note":"n","created_at":1,"paid":"yes","coupon":null,"tags":[]}]',
        "utf8",
      ),
    ],
    [
      "decode_invalid_unknown_field_err",
      "decode",
      Buffer.from(`[{${validOrderCore},"meta":[1,]}]`, "utf8"),
    ],
    [
      "decode_missing_nested_customer_field_err",
      "decode",
      Buffer.from(
        '[{"id":1,"customer":{"id":10,"name":"A"},"items":[],"status":"paid","note":"n","created_at":1,"paid":true,"coupon":null,"tags":[]}]',
        "utf8",
      ),
    ],
  ];

  return rawCases.map(([name, mode, inputBuf]) => {
    let expectedLine = "ERR";
    try {
      if (mode === "parse") {
        const val = oracleParseJson(inputBuf);
        expectedLine = `OK ${encodeJsonValue(val)}`;
      } else {
        const orders = oracleDecodeOrders(inputBuf);
        expectedLine = `OK ${encodeOrders(orders)}`;
      }
    } catch {
      expectedLine = "ERR";
    }
    return { name, mode, inputBuf, expectedLine };
  });
}

export function serializeJsonBundle(cases) {
  const chunks = [Buffer.from(`${cases.length}\n`, "ascii")];
  for (const c of cases) {
    chunks.push(Buffer.from(`${c.mode} ${c.inputBuf.length}\n`, "ascii"));
    chunks.push(c.inputBuf);
    chunks.push(Buffer.from("\n", "ascii"));
  }
  return Buffer.concat(chunks);
}

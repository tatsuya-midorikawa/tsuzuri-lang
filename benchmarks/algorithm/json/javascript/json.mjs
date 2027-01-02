// Custom RFC 8259 i64-only UTF-8 JSON parser, typed order decoder, and canonical encoder.

const MAX_DEPTH = 256;
const FNV_OFFSET = 2166136261;
const FNV_PRIME = 16777619;
const I64_MIN = -(1n << 63n);
const I64_MAX = (1n << 63n) - 1n;

function fnv1aStep(h, v) {
  return Math.imul((h ^ (v >>> 0)) >>> 0, FNV_PRIME) >>> 0;
}

function fnv1aI64(h, v) {
  if (typeof v === "bigint") {
    const u = BigInt.asUintN(64, v);
    h = fnv1aStep(h, Number(u & 0xffffffffn) >>> 0);
    return fnv1aStep(h, Number((u >> 32n) & 0xffffffffn) >>> 0);
  }
  const lo = v >>> 0;
  const hi = Math.floor(v / 4294967296) >>> 0;
  h = fnv1aStep(h, lo);
  return fnv1aStep(h, hi);
}

function fnv1aBytes(h, buf) {
  h = fnv1aStep(h, buf.length >>> 0);
  for (let i = 0; i < buf.length; i++) {
    h = fnv1aStep(h, buf[i]);
  }
  return h;
}

function fnv1aStr(h, s) {
  return fnv1aBytes(h, Buffer.from(s, "utf8"));
}

function isWs(b) {
  return b === 0x20 || b === 0x09 || b === 0x0a || b === 0x0d;
}

function hexVal(b) {
  if (b >= 0x30 && b <= 0x39) return b - 0x30;
  if (b >= 0x61 && b <= 0x66) return b - 0x61 + 10;
  if (b >= 0x41 && b <= 0x46) return b - 0x41 + 10;
  return -1;
}

function parseHex4(d, pos) {
  if (pos + 4 > d.length) return -1;
  const h0 = hexVal(d[pos]);
  const h1 = hexVal(d[pos + 1]);
  const h2 = hexVal(d[pos + 2]);
  const h3 = hexVal(d[pos + 3]);
  if (h0 < 0 || h1 < 0 || h2 < 0 || h3 < 0) return -1;
  return (h0 << 12) | (h1 << 8) | (h2 << 4) | h3;
}

function validUtf8Len(d, pos) {
  const n = d.length;
  const b = d[pos];
  if (b < 0x80) return 1;
  if (b >= 0xc2 && b <= 0xdf) return pos + 1 < n && (d[pos + 1] & 0xc0) === 0x80 ? 2 : 0;
  if (b >= 0xe0 && b <= 0xef) {
    if (pos + 2 >= n) return 0;
    const b1 = d[pos + 1];
    const b2 = d[pos + 2];
    if ((b1 & 0xc0) !== 0x80 || (b2 & 0xc0) !== 0x80) return 0;
    if (b === 0xe0 && b1 < 0xa0) return 0;
    if (b === 0xed && b1 >= 0xa0) return 0;
    return 3;
  }
  if (b >= 0xf0 && b <= 0xf4) {
    if (pos + 3 >= n) return 0;
    const b1 = d[pos + 1];
    const b2 = d[pos + 2];
    const b3 = d[pos + 3];
    if ((b1 & 0xc0) !== 0x80 || (b2 & 0xc0) !== 0x80 || (b3 & 0xc0) !== 0x80) return 0;
    if (b === 0xf0 && b1 < 0x90) return 0;
    if (b === 0xf4 && b1 > 0x8f) return 0;
    return 4;
  }
  return 0;
}

function pushCpUtf8(out, cp) {
  if (cp <= 0x7f) {
    out.push(cp);
  } else if (cp <= 0x7ff) {
    out.push(0xc0 | (cp >> 6), 0x80 | (cp & 0x3f));
  } else if (cp <= 0xffff) {
    out.push(0xe0 | (cp >> 12), 0x80 | ((cp >> 6) & 0x3f), 0x80 | (cp & 0x3f));
  } else {
    out.push(
      0xf0 | (cp >> 18),
      0x80 | ((cp >> 12) & 0x3f),
      0x80 | ((cp >> 6) & 0x3f),
      0x80 | (cp & 0x3f),
    );
  }
}

class Parser {
  constructor(buf) {
    this.d = buf;
    this.n = buf.length;
    this.pos = 0;
  }

  skipWs() {
    const d = this.d;
    const n = this.n;
    let p = this.pos;
    while (p < n && isWs(d[p])) p++;
    this.pos = p;
  }

  expectLit(lit) {
    if (this.pos + lit.length > this.n) throw new Error("eof");
    for (let i = 0; i < lit.length; i++) {
      if (this.d[this.pos + i] !== lit.charCodeAt(i)) throw new Error("lit");
    }
    this.pos += lit.length;
  }

  parseString() {
    const d = this.d;
    const n = this.n;
    if (this.pos >= n || d[this.pos] !== 0x22) throw new Error("str");
    const start = this.pos + 1;
    let p = start;
    while (p < n) {
      const b = d[p];
      if (b === 0x22) {
        this.pos = p + 1;
        return d.toString("utf8", start, p);
      }
      if (b === 0x5c) break;
      if (b < 0x20) throw new Error("ctrl");
      if (b < 0x80) {
        p++;
      } else {
        const step = validUtf8Len(d, p);
        if (step === 0) throw new Error("utf8");
        p += step;
      }
    }
    if (p >= n) throw new Error("eof");
    const out = [];
    for (let i = start; i < p; i++) out.push(d[i]);
    while (p < n) {
      const b = d[p];
      if (b === 0x22) {
        this.pos = p + 1;
        return Buffer.from(out).toString("utf8");
      }
      if (b < 0x20) throw new Error("ctrl");
      if (b === 0x5c) {
        if (p + 1 >= n) throw new Error("esc");
        const e = d[p + 1];
        if (e === 0x22) { out.push(0x22); p += 2; }
        else if (e === 0x5c) { out.push(0x5c); p += 2; }
        else if (e === 0x2f) { out.push(0x2f); p += 2; }
        else if (e === 0x62) { out.push(0x08); p += 2; }
        else if (e === 0x66) { out.push(0x0c); p += 2; }
        else if (e === 0x6e) { out.push(0x0a); p += 2; }
        else if (e === 0x72) { out.push(0x0d); p += 2; }
        else if (e === 0x74) { out.push(0x09); p += 2; }
        else if (e === 0x75) {
          const u1 = parseHex4(d, p + 2);
          if (u1 < 0) throw new Error("hex");
          p += 6;
          if (u1 >= 0xd800 && u1 <= 0xdbff) {
            if (p + 6 > n || d[p] !== 0x5c || d[p + 1] !== 0x75) throw new Error("sur");
            const u2 = parseHex4(d, p + 2);
            if (u2 < 0xdc00 || u2 > 0xdfff) throw new Error("sur");
            p += 6;
            pushCpUtf8(out, 0x10000 + ((u1 - 0xd800) << 10) + (u2 - 0xdc00));
          } else if (u1 >= 0xdc00 && u1 <= 0xdfff) {
            throw new Error("sur");
          } else {
            pushCpUtf8(out, u1);
          }
        } else {
          throw new Error("esc");
        }
      } else if (b < 0x80) {
        out.push(b);
        p++;
      } else {
        const step = validUtf8Len(d, p);
        if (step === 0) throw new Error("utf8");
        for (let k = 0; k < step; k++) out.push(d[p + k]);
        p += step;
      }
    }
    throw new Error("eof");
  }

  skipString() {
    const d = this.d;
    const n = this.n;
    if (this.pos >= n || d[this.pos] !== 0x22) throw new Error("str");
    let p = this.pos + 1;
    while (p < n) {
      const b = d[p];
      if (b === 0x22) { this.pos = p + 1; return; }
      if (b < 0x20) throw new Error("ctrl");
      if (b === 0x5c) {
        if (p + 1 >= n) throw new Error("esc");
        const e = d[p + 1];
        if (e === 0x22 || e === 0x5c || e === 0x2f || e === 0x62 || e === 0x66 || e === 0x6e || e === 0x72 || e === 0x74) {
          p += 2;
        } else if (e === 0x75) {
          const u1 = parseHex4(d, p + 2);
          if (u1 < 0) throw new Error("hex");
          p += 6;
          if (u1 >= 0xd800 && u1 <= 0xdbff) {
            if (p + 6 > n || d[p] !== 0x5c || d[p + 1] !== 0x75) throw new Error("sur");
            const u2 = parseHex4(d, p + 2);
            if (u2 < 0xdc00 || u2 > 0xdfff) throw new Error("sur");
            p += 6;
          } else if (u1 >= 0xdc00 && u1 <= 0xdfff) {
            throw new Error("sur");
          }
        } else {
          throw new Error("esc");
        }
      } else if (b < 0x80) {
        p++;
      } else {
        const step = validUtf8Len(d, p);
        if (step === 0) throw new Error("utf8");
        p += step;
      }
    }
    throw new Error("eof");
  }

  parseI64() {
    const d = this.d;
    const n = this.n;
    const start = this.pos;
    let p = start;
    let neg = false;
    if (p < n && d[p] === 0x2d) {
      neg = true;
      p++;
    }
    if (p >= n) throw new Error("num");
    const digitStart = p;
    let fastVal = 0;
    if (d[p] === 0x30) {
      p++;
      if (p < n && d[p] >= 0x30 && d[p] <= 0x39) throw new Error("lead0");
    } else if (d[p] >= 0x31 && d[p] <= 0x39) {
      while (p < n && d[p] >= 0x30 && d[p] <= 0x39) {
        fastVal = fastVal * 10 + (d[p] - 0x30);
        p++;
      }
    } else {
      throw new Error("num");
    }
    if (p < n && (d[p] === 0x2e || d[p] === 0x65 || d[p] === 0x45)) throw new Error("float");
    const digits = p - digitStart;
    this.pos = p;
    if (digits <= 15) {
      if (fastVal === 0) return 0;
      return neg ? -fastVal : fastVal;
    }
    const big = BigInt(d.toString("ascii", start, p));
    if (big < I64_MIN || big > I64_MAX) throw new Error("range");
    return big;
  }

  parseBool() {
    this.skipWs();
    if (this.pos >= this.n) throw new Error("bool");
    if (this.d[this.pos] === 0x74) { this.expectLit("true"); return true; }
    if (this.d[this.pos] === 0x66) { this.expectLit("false"); return false; }
    throw new Error("bool");
  }

  parseValue(depth) {
    this.skipWs();
    if (this.pos >= this.n) throw new Error("eof");
    const b = this.d[this.pos];
    if (b === 0x6e) { this.expectLit("null"); return { k: 0 }; }
    if (b === 0x74) { this.expectLit("true"); return { k: 1, v: true }; }
    if (b === 0x66) { this.expectLit("false"); return { k: 1, v: false }; }
    if (b === 0x22) return { k: 3, v: this.parseString() };
    if (b === 0x2d || (b >= 0x30 && b <= 0x39)) return { k: 2, v: this.parseI64() };
    if (b === 0x5b) {
      if (depth + 1 > MAX_DEPTH) throw new Error("depth");
      this.pos++;
      this.skipWs();
      const arr = [];
      if (this.pos < this.n && this.d[this.pos] === 0x5d) { this.pos++; return { k: 4, v: arr }; }
      for (;;) {
        arr.push(this.parseValue(depth + 1));
        this.skipWs();
        if (this.pos >= this.n) throw new Error("arr");
        if (this.d[this.pos] === 0x5d) { this.pos++; return { k: 4, v: arr }; }
        if (this.d[this.pos] !== 0x2c) throw new Error("arr");
        this.pos++;
      }
    }
    if (b === 0x7b) {
      if (depth + 1 > MAX_DEPTH) throw new Error("depth");
      this.pos++;
      this.skipWs();
      const obj = [];
      if (this.pos < this.n && this.d[this.pos] === 0x7d) { this.pos++; return { k: 5, v: obj }; }
      for (;;) {
        this.skipWs();
        const key = this.parseString();
        this.skipWs();
        if (this.pos >= this.n || this.d[this.pos] !== 0x3a) throw new Error("obj");
        this.pos++;
        const val = this.parseValue(depth + 1);
        obj.push([key, val]);
        this.skipWs();
        if (this.pos >= this.n) throw new Error("obj");
        if (this.d[this.pos] === 0x7d) { this.pos++; return { k: 5, v: obj }; }
        if (this.d[this.pos] !== 0x2c) throw new Error("obj");
        this.pos++;
      }
    }
    throw new Error("tok");
  }

  skipValue(depth) {
    this.skipWs();
    if (this.pos >= this.n) throw new Error("eof");
    const b = this.d[this.pos];
    if (b === 0x6e) { this.expectLit("null"); return; }
    if (b === 0x74) { this.expectLit("true"); return; }
    if (b === 0x66) { this.expectLit("false"); return; }
    if (b === 0x22) { this.skipString(); return; }
    if (b === 0x2d || (b >= 0x30 && b <= 0x39)) { this.parseI64(); return; }
    if (b === 0x5b) {
      if (depth + 1 > MAX_DEPTH) throw new Error("depth");
      this.pos++;
      this.skipWs();
      if (this.pos < this.n && this.d[this.pos] === 0x5d) { this.pos++; return; }
      for (;;) {
        this.skipValue(depth + 1);
        this.skipWs();
        if (this.pos >= this.n) throw new Error("arr");
        if (this.d[this.pos] === 0x5d) { this.pos++; return; }
        if (this.d[this.pos] !== 0x2c) throw new Error("arr");
        this.pos++;
      }
    }
    if (b === 0x7b) {
      if (depth + 1 > MAX_DEPTH) throw new Error("depth");
      this.pos++;
      this.skipWs();
      if (this.pos < this.n && this.d[this.pos] === 0x7d) { this.pos++; return; }
      for (;;) {
        this.skipWs();
        this.skipString();
        this.skipWs();
        if (this.pos >= this.n || this.d[this.pos] !== 0x3a) throw new Error("obj");
        this.pos++;
        this.skipValue(depth + 1);
        this.skipWs();
        if (this.pos >= this.n) throw new Error("obj");
        if (this.d[this.pos] === 0x7d) { this.pos++; return; }
        if (this.d[this.pos] !== 0x2c) throw new Error("obj");
        this.pos++;
      }
    }
    throw new Error("tok");
  }

  decodeCustomer(depth) {
    this.skipWs();
    if (this.pos >= this.n || this.d[this.pos] !== 0x7b || depth + 1 > MAX_DEPTH) throw new Error("cust");
    this.pos++;
    this.skipWs();
    if (this.pos < this.n && this.d[this.pos] === 0x7d) throw new Error("cust");
    let id = 0;
    let name = "";
    let email = "";
    let mask = 0;
    for (;;) {
      this.skipWs();
      const k = this.parseString();
      this.skipWs();
      if (this.pos >= this.n || this.d[this.pos] !== 0x3a) throw new Error("cust");
      this.pos++;
      this.skipWs();
      if (k === "id") { id = this.parseI64(); mask |= 1; }
      else if (k === "name") { name = this.parseString(); mask |= 2; }
      else if (k === "email") { email = this.parseString(); mask |= 4; }
      else this.skipValue(depth + 1);
      this.skipWs();
      if (this.pos >= this.n) throw new Error("cust");
      if (this.d[this.pos] === 0x7d) {
        this.pos++;
        if (mask !== 7) throw new Error("cust");
        return { id, name, email };
      }
      if (this.d[this.pos] !== 0x2c) throw new Error("cust");
      this.pos++;
    }
  }

  decodeItem(depth) {
    this.skipWs();
    if (this.pos >= this.n || this.d[this.pos] !== 0x7b || depth + 1 > MAX_DEPTH) throw new Error("item");
    this.pos++;
    this.skipWs();
    if (this.pos < this.n && this.d[this.pos] === 0x7d) throw new Error("item");
    let sku = "";
    let title = "";
    let qty = 0;
    let unit_price = 0;
    let mask = 0;
    for (;;) {
      this.skipWs();
      const k = this.parseString();
      this.skipWs();
      if (this.pos >= this.n || this.d[this.pos] !== 0x3a) throw new Error("item");
      this.pos++;
      this.skipWs();
      if (k === "sku") { sku = this.parseString(); mask |= 1; }
      else if (k === "title") { title = this.parseString(); mask |= 2; }
      else if (k === "qty") { qty = this.parseI64(); mask |= 4; }
      else if (k === "unit_price") { unit_price = this.parseI64(); mask |= 8; }
      else this.skipValue(depth + 1);
      this.skipWs();
      if (this.pos >= this.n) throw new Error("item");
      if (this.d[this.pos] === 0x7d) {
        this.pos++;
        if (mask !== 15) throw new Error("item");
        return { sku, title, qty, unit_price };
      }
      if (this.d[this.pos] !== 0x2c) throw new Error("item");
      this.pos++;
    }
  }

  decodeItems(depth) {
    this.skipWs();
    if (this.pos >= this.n || this.d[this.pos] !== 0x5b || depth + 1 > MAX_DEPTH) throw new Error("items");
    this.pos++;
    this.skipWs();
    const items = [];
    if (this.pos < this.n && this.d[this.pos] === 0x5d) { this.pos++; return items; }
    for (;;) {
      items.push(this.decodeItem(depth + 1));
      this.skipWs();
      if (this.pos >= this.n) throw new Error("items");
      if (this.d[this.pos] === 0x5d) { this.pos++; return items; }
      if (this.d[this.pos] !== 0x2c) throw new Error("items");
      this.pos++;
    }
  }

  decodeTags(depth) {
    this.skipWs();
    if (this.pos >= this.n || this.d[this.pos] !== 0x5b || depth + 1 > MAX_DEPTH) throw new Error("tags");
    this.pos++;
    this.skipWs();
    const tags = [];
    if (this.pos < this.n && this.d[this.pos] === 0x5d) { this.pos++; return tags; }
    for (;;) {
      this.skipWs();
      tags.push(this.parseString());
      this.skipWs();
      if (this.pos >= this.n) throw new Error("tags");
      if (this.d[this.pos] === 0x5d) { this.pos++; return tags; }
      if (this.d[this.pos] !== 0x2c) throw new Error("tags");
      this.pos++;
    }
  }

  decodeOrder(depth) {
    this.skipWs();
    if (this.pos >= this.n || this.d[this.pos] !== 0x7b || depth + 1 > MAX_DEPTH) throw new Error("order");
    this.pos++;
    this.skipWs();
    if (this.pos < this.n && this.d[this.pos] === 0x7d) throw new Error("order");
    let id = 0;
    let customer = null;
    let items = null;
    let status = "";
    let note = "";
    let created_at = 0;
    let paid = false;
    let coupon = null;
    let tags = null;
    let mask = 0;
    for (;;) {
      this.skipWs();
      const k = this.parseString();
      this.skipWs();
      if (this.pos >= this.n || this.d[this.pos] !== 0x3a) throw new Error("order");
      this.pos++;
      this.skipWs();
      if (k === "id") { id = this.parseI64(); mask |= 1; }
      else if (k === "customer") { customer = this.decodeCustomer(depth + 1); mask |= 2; }
      else if (k === "items") { items = this.decodeItems(depth + 1); mask |= 4; }
      else if (k === "status") { status = this.parseString(); mask |= 8; }
      else if (k === "note") { note = this.parseString(); mask |= 16; }
      else if (k === "created_at") { created_at = this.parseI64(); mask |= 32; }
      else if (k === "paid") { paid = this.parseBool(); mask |= 64; }
      else if (k === "coupon") {
        if (this.pos < this.n && this.d[this.pos] === 0x6e) { this.expectLit("null"); coupon = null; }
        else coupon = this.parseString();
        mask |= 128;
      } else if (k === "tags") { tags = this.decodeTags(depth + 1); mask |= 256; }
      else this.skipValue(depth + 1);
      this.skipWs();
      if (this.pos >= this.n) throw new Error("order");
      if (this.d[this.pos] === 0x7d) {
        this.pos++;
        if (mask !== 511) throw new Error("order");
        return { id, customer, items, status, note, created_at, paid, coupon, tags };
      }
      if (this.d[this.pos] !== 0x2c) throw new Error("order");
      this.pos++;
    }
  }
}

export function parseJson(buf) {
  const p = new Parser(buf);
  const v = p.parseValue(0);
  p.skipWs();
  if (p.pos !== buf.length) throw new Error("trailing");
  return v;
}

export function decodeOrders(buf) {
  const p = new Parser(buf);
  p.skipWs();
  if (p.pos >= buf.length || buf[p.pos] !== 0x5b) throw new Error("root");
  p.pos++;
  p.skipWs();
  const orders = [];
  if (p.pos < buf.length && buf[p.pos] === 0x5d) {
    p.pos++;
    p.skipWs();
    if (p.pos !== buf.length) throw new Error("trailing");
    return orders;
  }
  for (;;) {
    orders.push(p.decodeOrder(1));
    p.skipWs();
    if (p.pos >= buf.length) throw new Error("root");
    if (buf[p.pos] === 0x5d) {
      p.pos++;
      p.skipWs();
      if (p.pos !== buf.length) throw new Error("trailing");
      return orders;
    }
    if (buf[p.pos] !== 0x2c) throw new Error("root");
    p.pos++;
  }
}

function encodeStr(s) {
  let out = '"';
  let run = 0;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (c === 0x22 || c === 0x5c || c < 0x20) {
      if (i > run) out += s.slice(run, i);
      if (c === 0x22) out += '\\"';
      else if (c === 0x5c) out += "\\\\";
      else if (c === 0x08) out += "\\b";
      else if (c === 0x0c) out += "\\f";
      else if (c === 0x0a) out += "\\n";
      else if (c === 0x0d) out += "\\r";
      else if (c === 0x09) out += "\\t";
      else out += `\\u00${c.toString(16).padStart(2, "0")}`;
      run = i + 1;
    }
  }
  if (s.length > run) out += s.slice(run);
  return `${out}"`;
}

export function encodeValue(v) {
  switch (v.k) {
    case 0: return "null";
    case 1: return v.v ? "true" : "false";
    case 2: return v.v.toString();
    case 3: return encodeStr(v.v);
    case 4: {
      let out = "[";
      for (let i = 0; i < v.v.length; i++) {
        if (i > 0) out += ",";
        out += encodeValue(v.v[i]);
      }
      return `${out}]`;
    }
    case 5: {
      let out = "{";
      for (let i = 0; i < v.v.length; i++) {
        if (i > 0) out += ",";
        out += `${encodeStr(v.v[i][0])}:${encodeValue(v.v[i][1])}`;
      }
      return `${out}}`;
    }
    default: throw new Error("kind");
  }
}

export function encodeOrders(orders) {
  const parts = new Array(orders.length);
  for (let i = 0; i < orders.length; i++) {
    const o = orders[i];
    const items = new Array(o.items.length);
    for (let j = 0; j < o.items.length; j++) {
      const it = o.items[j];
      items[j] = `{"sku":${encodeStr(it.sku)},"title":${encodeStr(it.title)},"qty":${it.qty.toString()},"unit_price":${it.unit_price.toString()}}`;
    }
    const tags = new Array(o.tags.length);
    for (let j = 0; j < o.tags.length; j++) tags[j] = encodeStr(o.tags[j]);
    const coupon = o.coupon === null ? "null" : encodeStr(o.coupon);
    parts[i] =
      `{"id":${o.id.toString()}`
      + `,"customer":{"id":${o.customer.id.toString()},"name":${encodeStr(o.customer.name)},"email":${encodeStr(o.customer.email)}}`
      + `,"items":[${items.join(",")}]`
      + `,"status":${encodeStr(o.status)}`
      + `,"note":${encodeStr(o.note)}`
      + `,"created_at":${o.created_at.toString()}`
      + `,"paid":${o.paid ? "true" : "false"}`
      + `,"coupon":${coupon}`
      + `,"tags":[${tags.join(",")}]}`;
  }
  return Buffer.from(`[${parts.join(",")}]`, "utf8");
}

export function hashValue(v) {
  let nodes = 0;
  let h = FNV_OFFSET;
  const walk = (x) => {
    nodes++;
    switch (x.k) {
      case 0: h = fnv1aStep(h, 1); break;
      case 1: h = fnv1aStep(h, x.v ? 3 : 2); break;
      case 2: h = fnv1aI64(fnv1aStep(h, 4), x.v); break;
      case 3: h = fnv1aStr(fnv1aStep(h, 5), x.v); break;
      case 4:
        h = fnv1aStep(fnv1aStep(h, 6), x.v.length >>> 0);
        for (let i = 0; i < x.v.length; i++) walk(x.v[i]);
        break;
      case 5:
        h = fnv1aStep(fnv1aStep(h, 7), x.v.length >>> 0);
        for (let i = 0; i < x.v.length; i++) {
          h = fnv1aStr(h, x.v[i][0]);
          walk(x.v[i][1]);
        }
        break;
      default: throw new Error("kind");
    }
  };
  walk(v);
  return { nodes, checksum: h >>> 0 };
}

export function hashOrders(orders) {
  let h = fnv1aStep(FNV_OFFSET, orders.length >>> 0);
  for (let i = 0; i < orders.length; i++) {
    const o = orders[i];
    h = fnv1aI64(h, o.id);
    h = fnv1aI64(h, o.customer.id);
    h = fnv1aStr(h, o.customer.name);
    h = fnv1aStr(h, o.customer.email);
    h = fnv1aStep(h, o.items.length >>> 0);
    for (let j = 0; j < o.items.length; j++) {
      const it = o.items[j];
      h = fnv1aStr(h, it.sku);
      h = fnv1aStr(h, it.title);
      h = fnv1aI64(h, it.qty);
      h = fnv1aI64(h, it.unit_price);
    }
    h = fnv1aStr(h, o.status);
    h = fnv1aStr(h, o.note);
    h = fnv1aI64(h, o.created_at);
    h = fnv1aStep(h, o.paid ? 1 : 0);
    if (o.coupon === null) h = fnv1aStep(h, 0);
    else h = fnv1aStr(fnv1aStep(h, 1), o.coupon);
    h = fnv1aStep(h, o.tags.length >>> 0);
    for (let j = 0; j < o.tags.length; j++) h = fnv1aStr(h, o.tags[j]);
  }
  return h >>> 0;
}

export function hashBytes(buf) {
  return fnv1aBytes(FNV_OFFSET, buf) >>> 0;
}

"""Custom RFC 8259 i64-only UTF-8 JSON parser, typed order decoder, and canonical encoder."""

from dataclasses import dataclass
from typing import List, Optional, Tuple, Union

MAX_DEPTH = 256
FNV_OFFSET = 2166136261
FNV_PRIME = 16777619
I64_MIN = -(1 << 63)
I64_MAX = (1 << 63) - 1

WS_BYTES = frozenset((0x20, 0x09, 0x0A, 0x0D))
HEX_TABLE = [-1] * 256
for _c in range(ord("0"), ord("9") + 1):
    HEX_TABLE[_c] = _c - ord("0")
for _c in range(ord("a"), ord("f") + 1):
    HEX_TABLE[_c] = _c - ord("a") + 10
for _c in range(ord("A"), ord("F") + 1):
    HEX_TABLE[_c] = _c - ord("A") + 10


class JsonError(Exception):
    pass


@dataclass
class JNull:
    pass


@dataclass
class JBool:
    v: bool


@dataclass
class JInt:
    v: int


@dataclass
class JStr:
    v: str


@dataclass
class JArr:
    v: List["JsonVal"]


@dataclass
class JObj:
    v: List[Tuple[str, "JsonVal"]]


JsonVal = Union[JNull, JBool, JInt, JStr, JArr, JObj]
NULL_VAL = JNull()
TRUE_VAL = JBool(True)
FALSE_VAL = JBool(False)


@dataclass
class Customer:
    id: int
    name: str
    email: str


@dataclass
class Item:
    sku: str
    title: str
    qty: int
    unit_price: int


@dataclass
class Order:
    id: int
    customer: Customer
    items: List[Item]
    status: str
    note: str
    created_at: int
    paid: bool
    coupon: Optional[str]
    tags: List[str]


def fnv1a_step(h: int, v: int) -> int:
    return ((h ^ (v & 0xFFFFFFFF)) * FNV_PRIME) & 0xFFFFFFFF


def fnv1a_i64(h: int, v: int) -> int:
    u = v & 0xFFFFFFFFFFFFFFFF
    h = fnv1a_step(h, u & 0xFFFFFFFF)
    return fnv1a_step(h, (u >> 32) & 0xFFFFFFFF)


def fnv1a_bytes(h: int, bs: bytes) -> int:
    h = fnv1a_step(h, len(bs))
    for b in bs:
        h = fnv1a_step(h, b)
    return h


def fnv1a_str(h: int, s: str) -> int:
    return fnv1a_bytes(h, s.encode("utf-8"))


def _parse_hex4(d: bytes, pos: int) -> int:
    if pos + 4 > len(d):
        raise JsonError("hex")
    h0 = HEX_TABLE[d[pos]]
    h1 = HEX_TABLE[d[pos + 1]]
    h2 = HEX_TABLE[d[pos + 2]]
    h3 = HEX_TABLE[d[pos + 3]]
    if h0 < 0 or h1 < 0 or h2 < 0 or h3 < 0:
        raise JsonError("hex")
    return (h0 << 12) | (h1 << 8) | (h2 << 4) | h3


def _valid_utf8_len(d: bytes, n: int, pos: int) -> int:
    b = d[pos]
    if b < 0x80:
        return 1
    if 0xC2 <= b <= 0xDF:
        if pos + 1 < n and (d[pos + 1] & 0xC0) == 0x80:
            return 2
        return 0
    if 0xE0 <= b <= 0xEF:
        if pos + 2 >= n:
            return 0
        b1, b2 = d[pos + 1], d[pos + 2]
        if (b1 & 0xC0) != 0x80 or (b2 & 0xC0) != 0x80:
            return 0
        if b == 0xE0 and b1 < 0xA0:
            return 0
        if b == 0xED and b1 >= 0xA0:
            return 0
        return 3
    if 0xF0 <= b <= 0xF4:
        if pos + 3 >= n:
            return 0
        b1, b2, b3 = d[pos + 1], d[pos + 2], d[pos + 3]
        if (b1 & 0xC0) != 0x80 or (b2 & 0xC0) != 0x80 or (b3 & 0xC0) != 0x80:
            return 0
        if b == 0xF0 and b1 < 0x90:
            return 0
        if b == 0xF4 and b1 > 0x8F:
            return 0
        return 4
    return 0


class _Parser:
    __slots__ = ("d", "n", "pos")

    def __init__(self, data: bytes) -> None:
        self.d = data
        self.n = len(data)
        self.pos = 0

    def skip_ws(self) -> None:
        d = self.d
        n = self.n
        p = self.pos
        while p < n and d[p] in WS_BYTES:
            p += 1
        self.pos = p

    def expect_lit(self, lit: bytes) -> None:
        end = self.pos + len(lit)
        if end > self.n or self.d[self.pos:end] != lit:
            raise JsonError("lit")
        self.pos = end

    def parse_string(self) -> str:
        d = self.d
        n = self.n
        if self.pos >= n or d[self.pos] != 0x22:
            raise JsonError("str")
        start = self.pos + 1
        p = start
        while p < n:
            b = d[p]
            if b == 0x22:
                self.pos = p + 1
                try:
                    return d[start:p].decode("utf-8")
                except UnicodeDecodeError as exc:
                    raise JsonError("utf8") from exc
            if b == 0x5C:
                break
            if b < 0x20:
                raise JsonError("ctrl")
            if b < 0x80:
                p += 1
            else:
                step = _valid_utf8_len(d, n, p)
                if step == 0:
                    raise JsonError("utf8")
                p += step
        if p >= n:
            raise JsonError("eof")

        out = bytearray(d[start:p])
        while p < n:
            b = d[p]
            if b == 0x22:
                self.pos = p + 1
                try:
                    return out.decode("utf-8")
                except UnicodeDecodeError as exc:
                    raise JsonError("utf8") from exc
            if b < 0x20:
                raise JsonError("ctrl")
            if b == 0x5C:
                if p + 1 >= n:
                    raise JsonError("esc")
                e = d[p + 1]
                if e == 0x22:
                    out.append(0x22)
                    p += 2
                elif e == 0x5C:
                    out.append(0x5C)
                    p += 2
                elif e == 0x2F:
                    out.append(0x2F)
                    p += 2
                elif e == 0x62:
                    out.append(0x08)
                    p += 2
                elif e == 0x66:
                    out.append(0x0C)
                    p += 2
                elif e == 0x6E:
                    out.append(0x0A)
                    p += 2
                elif e == 0x72:
                    out.append(0x0D)
                    p += 2
                elif e == 0x74:
                    out.append(0x09)
                    p += 2
                elif e == 0x75:
                    u1 = _parse_hex4(d, p + 2)
                    p += 6
                    if 0xD800 <= u1 <= 0xDBFF:
                        if p + 6 > n or d[p] != 0x5C or d[p + 1] != 0x75:
                            raise JsonError("sur")
                        u2 = _parse_hex4(d, p + 2)
                        if not (0xDC00 <= u2 <= 0xDFFF):
                            raise JsonError("sur")
                        p += 6
                        cp = 0x10000 + ((u1 - 0xD800) << 10) + (u2 - 0xDC00)
                        out.extend(chr(cp).encode("utf-8"))
                    elif 0xDC00 <= u1 <= 0xDFFF:
                        raise JsonError("sur")
                    else:
                        out.extend(chr(u1).encode("utf-8"))
                else:
                    raise JsonError("esc")
            elif b < 0x80:
                rstart = p
                p += 1
                while p < n and 0x20 <= d[p] < 0x80 and d[p] != 0x22 and d[p] != 0x5C:
                    p += 1
                out.extend(d[rstart:p])
            else:
                step = _valid_utf8_len(d, n, p)
                if step == 0:
                    raise JsonError("utf8")
                out.extend(d[p:p + step])
                p += step
        raise JsonError("eof")

    def skip_string(self) -> None:
        d = self.d
        n = self.n
        if self.pos >= n or d[self.pos] != 0x22:
            raise JsonError("str")
        p = self.pos + 1
        while p < n:
            b = d[p]
            if b == 0x22:
                self.pos = p + 1
                return
            if b < 0x20:
                raise JsonError("ctrl")
            if b == 0x5C:
                if p + 1 >= n:
                    raise JsonError("esc")
                e = d[p + 1]
                if e in (0x22, 0x5C, 0x2F, 0x62, 0x66, 0x6E, 0x72, 0x74):
                    p += 2
                elif e == 0x75:
                    u1 = _parse_hex4(d, p + 2)
                    p += 6
                    if 0xD800 <= u1 <= 0xDBFF:
                        if p + 6 > n or d[p] != 0x5C or d[p + 1] != 0x75:
                            raise JsonError("sur")
                        u2 = _parse_hex4(d, p + 2)
                        if not (0xDC00 <= u2 <= 0xDFFF):
                            raise JsonError("sur")
                        p += 6
                    elif 0xDC00 <= u1 <= 0xDFFF:
                        raise JsonError("sur")
                else:
                    raise JsonError("esc")
            elif b < 0x80:
                p += 1
            else:
                step = _valid_utf8_len(d, n, p)
                if step == 0:
                    raise JsonError("utf8")
                p += step
        raise JsonError("eof")

    def parse_i64(self) -> int:
        d = self.d
        n = self.n
        start = self.pos
        p = start
        if p < n and d[p] == 0x2D:
            p += 1
        if p >= n:
            raise JsonError("num")
        b = d[p]
        if b == 0x30:
            p += 1
            if p < n and 0x30 <= d[p] <= 0x39:
                raise JsonError("lead0")
        elif 0x31 <= b <= 0x39:
            p += 1
            while p < n and 0x30 <= d[p] <= 0x39:
                p += 1
        else:
            raise JsonError("num")
        if p < n and d[p] in (0x2E, 0x65, 0x45):
            raise JsonError("float")
        val = int(d[start:p])
        if val < I64_MIN or val > I64_MAX:
            raise JsonError("range")
        self.pos = p
        return val

    def parse_bool(self) -> bool:
        self.skip_ws()
        if self.pos >= self.n:
            raise JsonError("bool")
        b = self.d[self.pos]
        if b == 0x74:
            self.expect_lit(b"true")
            return True
        if b == 0x66:
            self.expect_lit(b"false")
            return False
        raise JsonError("bool")

    def parse_value(self, depth: int) -> JsonVal:
        self.skip_ws()
        if self.pos >= self.n:
            raise JsonError("eof")
        b = self.d[self.pos]
        if b == 0x6E:
            self.expect_lit(b"null")
            return NULL_VAL
        if b == 0x74:
            self.expect_lit(b"true")
            return TRUE_VAL
        if b == 0x66:
            self.expect_lit(b"false")
            return FALSE_VAL
        if b == 0x22:
            return JStr(self.parse_string())
        if b == 0x2D or (0x30 <= b <= 0x39):
            return JInt(self.parse_i64())
        if b == 0x5B:
            if depth + 1 > MAX_DEPTH:
                raise JsonError("depth")
            self.pos += 1
            self.skip_ws()
            arr: List[JsonVal] = []
            if self.pos < self.n and self.d[self.pos] == 0x5D:
                self.pos += 1
                return JArr(arr)
            while True:
                arr.append(self.parse_value(depth + 1))
                self.skip_ws()
                if self.pos >= self.n:
                    raise JsonError("arr")
                nb = self.d[self.pos]
                if nb == 0x5D:
                    self.pos += 1
                    return JArr(arr)
                if nb != 0x2C:
                    raise JsonError("arr")
                self.pos += 1
        if b == 0x7B:
            if depth + 1 > MAX_DEPTH:
                raise JsonError("depth")
            self.pos += 1
            self.skip_ws()
            obj: List[Tuple[str, JsonVal]] = []
            if self.pos < self.n and self.d[self.pos] == 0x7D:
                self.pos += 1
                return JObj(obj)
            while True:
                self.skip_ws()
                k = self.parse_string()
                self.skip_ws()
                if self.pos >= self.n or self.d[self.pos] != 0x3A:
                    raise JsonError("obj")
                self.pos += 1
                v = self.parse_value(depth + 1)
                obj.append((k, v))
                self.skip_ws()
                if self.pos >= self.n:
                    raise JsonError("obj")
                nb = self.d[self.pos]
                if nb == 0x7D:
                    self.pos += 1
                    return JObj(obj)
                if nb != 0x2C:
                    raise JsonError("obj")
                self.pos += 1
        raise JsonError("tok")

    def skip_value(self, depth: int) -> None:
        self.skip_ws()
        if self.pos >= self.n:
            raise JsonError("eof")
        b = self.d[self.pos]
        if b == 0x6E:
            self.expect_lit(b"null")
            return
        if b == 0x74:
            self.expect_lit(b"true")
            return
        if b == 0x66:
            self.expect_lit(b"false")
            return
        if b == 0x22:
            self.skip_string()
            return
        if b == 0x2D or (0x30 <= b <= 0x39):
            self.parse_i64()
            return
        if b == 0x5B:
            if depth + 1 > MAX_DEPTH:
                raise JsonError("depth")
            self.pos += 1
            self.skip_ws()
            if self.pos < self.n and self.d[self.pos] == 0x5D:
                self.pos += 1
                return
            while True:
                self.skip_value(depth + 1)
                self.skip_ws()
                if self.pos >= self.n:
                    raise JsonError("arr")
                nb = self.d[self.pos]
                if nb == 0x5D:
                    self.pos += 1
                    return
                if nb != 0x2C:
                    raise JsonError("arr")
                self.pos += 1
        if b == 0x7B:
            if depth + 1 > MAX_DEPTH:
                raise JsonError("depth")
            self.pos += 1
            self.skip_ws()
            if self.pos < self.n and self.d[self.pos] == 0x7D:
                self.pos += 1
                return
            while True:
                self.skip_ws()
                self.skip_string()
                self.skip_ws()
                if self.pos >= self.n or self.d[self.pos] != 0x3A:
                    raise JsonError("obj")
                self.pos += 1
                self.skip_value(depth + 1)
                self.skip_ws()
                if self.pos >= self.n:
                    raise JsonError("obj")
                nb = self.d[self.pos]
                if nb == 0x7D:
                    self.pos += 1
                    return
                if nb != 0x2C:
                    raise JsonError("obj")
                self.pos += 1
        raise JsonError("tok")

    def decode_customer(self, depth: int) -> Customer:
        self.skip_ws()
        if self.pos >= self.n or self.d[self.pos] != 0x7B or depth + 1 > MAX_DEPTH:
            raise JsonError("cust")
        self.pos += 1
        self.skip_ws()
        if self.pos < self.n and self.d[self.pos] == 0x7D:
            raise JsonError("cust")
        cid = 0
        name = ""
        email = ""
        mask = 0
        while True:
            self.skip_ws()
            k = self.parse_string()
            self.skip_ws()
            if self.pos >= self.n or self.d[self.pos] != 0x3A:
                raise JsonError("cust")
            self.pos += 1
            self.skip_ws()
            if k == "id":
                cid = self.parse_i64()
                mask |= 1
            elif k == "name":
                name = self.parse_string()
                mask |= 2
            elif k == "email":
                email = self.parse_string()
                mask |= 4
            else:
                self.skip_value(depth + 1)
            self.skip_ws()
            if self.pos >= self.n:
                raise JsonError("cust")
            nb = self.d[self.pos]
            if nb == 0x7D:
                self.pos += 1
                if mask != 7:
                    raise JsonError("cust")
                return Customer(cid, name, email)
            if nb != 0x2C:
                raise JsonError("cust")
            self.pos += 1

    def decode_item(self, depth: int) -> Item:
        self.skip_ws()
        if self.pos >= self.n or self.d[self.pos] != 0x7B or depth + 1 > MAX_DEPTH:
            raise JsonError("item")
        self.pos += 1
        self.skip_ws()
        if self.pos < self.n and self.d[self.pos] == 0x7D:
            raise JsonError("item")
        sku = ""
        title = ""
        qty = 0
        unit_price = 0
        mask = 0
        while True:
            self.skip_ws()
            k = self.parse_string()
            self.skip_ws()
            if self.pos >= self.n or self.d[self.pos] != 0x3A:
                raise JsonError("item")
            self.pos += 1
            self.skip_ws()
            if k == "sku":
                sku = self.parse_string()
                mask |= 1
            elif k == "title":
                title = self.parse_string()
                mask |= 2
            elif k == "qty":
                qty = self.parse_i64()
                mask |= 4
            elif k == "unit_price":
                unit_price = self.parse_i64()
                mask |= 8
            else:
                self.skip_value(depth + 1)
            self.skip_ws()
            if self.pos >= self.n:
                raise JsonError("item")
            nb = self.d[self.pos]
            if nb == 0x7D:
                self.pos += 1
                if mask != 15:
                    raise JsonError("item")
                return Item(sku, title, qty, unit_price)
            if nb != 0x2C:
                raise JsonError("item")
            self.pos += 1

    def decode_items(self, depth: int) -> List[Item]:
        self.skip_ws()
        if self.pos >= self.n or self.d[self.pos] != 0x5B or depth + 1 > MAX_DEPTH:
            raise JsonError("items")
        self.pos += 1
        self.skip_ws()
        items: List[Item] = []
        if self.pos < self.n and self.d[self.pos] == 0x5D:
            self.pos += 1
            return items
        while True:
            items.append(self.decode_item(depth + 1))
            self.skip_ws()
            if self.pos >= self.n:
                raise JsonError("items")
            nb = self.d[self.pos]
            if nb == 0x5D:
                self.pos += 1
                return items
            if nb != 0x2C:
                raise JsonError("items")
            self.pos += 1

    def decode_tags(self, depth: int) -> List[str]:
        self.skip_ws()
        if self.pos >= self.n or self.d[self.pos] != 0x5B or depth + 1 > MAX_DEPTH:
            raise JsonError("tags")
        self.pos += 1
        self.skip_ws()
        tags: List[str] = []
        if self.pos < self.n and self.d[self.pos] == 0x5D:
            self.pos += 1
            return tags
        while True:
            self.skip_ws()
            tags.append(self.parse_string())
            self.skip_ws()
            if self.pos >= self.n:
                raise JsonError("tags")
            nb = self.d[self.pos]
            if nb == 0x5D:
                self.pos += 1
                return tags
            if nb != 0x2C:
                raise JsonError("tags")
            self.pos += 1

    def decode_order(self, depth: int) -> Order:
        self.skip_ws()
        if self.pos >= self.n or self.d[self.pos] != 0x7B or depth + 1 > MAX_DEPTH:
            raise JsonError("order")
        self.pos += 1
        self.skip_ws()
        if self.pos < self.n and self.d[self.pos] == 0x7D:
            raise JsonError("order")
        oid = 0
        customer: Optional[Customer] = None
        items: Optional[List[Item]] = None
        status = ""
        note = ""
        created_at = 0
        paid = False
        coupon: Optional[str] = None
        tags: Optional[List[str]] = None
        mask = 0
        while True:
            self.skip_ws()
            k = self.parse_string()
            self.skip_ws()
            if self.pos >= self.n or self.d[self.pos] != 0x3A:
                raise JsonError("order")
            self.pos += 1
            self.skip_ws()
            if k == "id":
                oid = self.parse_i64()
                mask |= 1
            elif k == "customer":
                customer = self.decode_customer(depth + 1)
                mask |= 2
            elif k == "items":
                items = self.decode_items(depth + 1)
                mask |= 4
            elif k == "status":
                status = self.parse_string()
                mask |= 8
            elif k == "note":
                note = self.parse_string()
                mask |= 16
            elif k == "created_at":
                created_at = self.parse_i64()
                mask |= 32
            elif k == "paid":
                paid = self.parse_bool()
                mask |= 64
            elif k == "coupon":
                if self.pos < self.n and self.d[self.pos] == 0x6E:
                    self.expect_lit(b"null")
                    coupon = None
                else:
                    coupon = self.parse_string()
                mask |= 128
            elif k == "tags":
                tags = self.decode_tags(depth + 1)
                mask |= 256
            else:
                self.skip_value(depth + 1)
            self.skip_ws()
            if self.pos >= self.n:
                raise JsonError("order")
            nb = self.d[self.pos]
            if nb == 0x7D:
                self.pos += 1
                if mask != 511 or customer is None or items is None or tags is None:
                    raise JsonError("order")
                return Order(oid, customer, items, status, note, created_at, paid, coupon, tags)
            if nb != 0x2C:
                raise JsonError("order")
            self.pos += 1


def parse_json(data: bytes) -> JsonVal:
    p = _Parser(data)
    v = p.parse_value(0)
    p.skip_ws()
    if p.pos != p.n:
        raise JsonError("trailing")
    return v


def decode_orders(data: bytes) -> List[Order]:
    p = _Parser(data)
    p.skip_ws()
    if p.pos >= p.n or p.d[p.pos] != 0x5B:
        raise JsonError("root")
    p.pos += 1
    p.skip_ws()
    orders: List[Order] = []
    if p.pos < p.n and p.d[p.pos] == 0x5D:
        p.pos += 1
        p.skip_ws()
        if p.pos != p.n:
            raise JsonError("trailing")
        return orders
    while True:
        orders.append(p.decode_order(1))
        p.skip_ws()
        if p.pos >= p.n:
            raise JsonError("root")
        nb = p.d[p.pos]
        if nb == 0x5D:
            p.pos += 1
            p.skip_ws()
            if p.pos != p.n:
                raise JsonError("trailing")
            return orders
        if nb != 0x2C:
            raise JsonError("root")
        p.pos += 1


_ESC_MAP = {
    '"': '\\"',
    "\\": "\\\\",
    "\b": "\\b",
    "\f": "\\f",
    "\n": "\\n",
    "\r": "\\r",
    "\t": "\\t",
}
for _cp in range(0x20):
    _ch = chr(_cp)
    if _ch not in _ESC_MAP:
        _ESC_MAP[_ch] = f"\\u00{_cp:02x}"


def _encode_str(s: str) -> str:
    parts = ['"']
    run = 0
    for i, ch in enumerate(s):
        esc = _ESC_MAP.get(ch)
        if esc is not None:
            if i > run:
                parts.append(s[run:i])
            parts.append(esc)
            run = i + 1
    if len(s) > run:
        parts.append(s[run:])
    parts.append('"')
    return "".join(parts)


def encode_value(v: JsonVal) -> str:
    if isinstance(v, JNull):
        return "null"
    if isinstance(v, JBool):
        return "true" if v.v else "false"
    if isinstance(v, JInt):
        return str(v.v)
    if isinstance(v, JStr):
        return _encode_str(v.v)
    if isinstance(v, JArr):
        return "[" + ",".join(encode_value(x) for x in v.v) + "]"
    return "{" + ",".join(f"{_encode_str(k)}:{encode_value(val)}" for k, val in v.v) + "}"


def encode_orders(orders: List[Order]) -> bytes:
    parts = ["["]
    for i, o in enumerate(orders):
        if i > 0:
            parts.append(",")
        parts.append(
            f'{{"id":{o.id},"customer":{{"id":{o.customer.id},'
            f'"name":{_encode_str(o.customer.name)},"email":{_encode_str(o.customer.email)}}},"items":['
        )
        for j, it in enumerate(o.items):
            if j > 0:
                parts.append(",")
            parts.append(
                f'{{"sku":{_encode_str(it.sku)},"title":{_encode_str(it.title)},'
                f'"qty":{it.qty},"unit_price":{it.unit_price}}}'
            )
        coupon = "null" if o.coupon is None else _encode_str(o.coupon)
        tags = ",".join(_encode_str(t) for t in o.tags)
        parts.append(
            f'],"status":{_encode_str(o.status)},"note":{_encode_str(o.note)},'
            f'"created_at":{o.created_at},"paid":{"true" if o.paid else "false"},'
            f'"coupon":{coupon},"tags":[{tags}]}}'
        )
    parts.append("]")
    return "".join(parts).encode("utf-8")


def hash_value(v: JsonVal) -> Tuple[int, int]:
    nodes = 0
    h = FNV_OFFSET
    stack: List[Tuple[int, object]] = [(0, v)]
    while stack:
        kind, obj = stack.pop()
        if kind == 1:
            h = fnv1a_str(h, obj)  # type: ignore[arg-type]
            continue
        nodes += 1
        if isinstance(obj, JNull):
            h = fnv1a_step(h, 1)
        elif isinstance(obj, JBool):
            h = fnv1a_step(h, 3 if obj.v else 2)
        elif isinstance(obj, JInt):
            h = fnv1a_i64(fnv1a_step(h, 4), obj.v)
        elif isinstance(obj, JStr):
            h = fnv1a_str(fnv1a_step(h, 5), obj.v)
        elif isinstance(obj, JArr):
            h = fnv1a_step(fnv1a_step(h, 6), len(obj.v))
            for item in reversed(obj.v):
                stack.append((0, item))
        elif isinstance(obj, JObj):
            h = fnv1a_step(fnv1a_step(h, 7), len(obj.v))
            for k, val in reversed(obj.v):
                stack.append((0, val))
                stack.append((1, k))
    return nodes, h


def hash_orders(orders: List[Order]) -> int:
    h = fnv1a_step(FNV_OFFSET, len(orders))
    for o in orders:
        h = fnv1a_i64(h, o.id)
        h = fnv1a_i64(h, o.customer.id)
        h = fnv1a_str(h, o.customer.name)
        h = fnv1a_str(h, o.customer.email)
        h = fnv1a_step(h, len(o.items))
        for it in o.items:
            h = fnv1a_str(h, it.sku)
            h = fnv1a_str(h, it.title)
            h = fnv1a_i64(h, it.qty)
            h = fnv1a_i64(h, it.unit_price)
        h = fnv1a_str(h, o.status)
        h = fnv1a_str(h, o.note)
        h = fnv1a_i64(h, o.created_at)
        h = fnv1a_step(h, 1 if o.paid else 0)
        if o.coupon is None:
            h = fnv1a_step(h, 0)
        else:
            h = fnv1a_str(fnv1a_step(h, 1), o.coupon)
        h = fnv1a_step(h, len(o.tags))
        for t in o.tags:
            h = fnv1a_str(h, t)
    return h


def hash_bytes(bs: bytes) -> int:
    return fnv1a_bytes(FNV_OFFSET, bs)

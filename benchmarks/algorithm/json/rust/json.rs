const MAX_DEPTH: usize = 256;
const FNV_OFFSET: u32 = 2166136261;
const FNV_PRIME: u32 = 16777619;

pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Arr(Vec<Value>),
    Obj(Vec<(String, Value)>),
}

pub struct Customer {
    pub id: i64,
    pub name: String,
    pub email: String,
}

pub struct Item {
    pub sku: String,
    pub title: String,
    pub qty: i64,
    pub unit_price: i64,
}

pub struct Order {
    pub id: i64,
    pub customer: Customer,
    pub items: Vec<Item>,
    pub status: String,
    pub note: String,
    pub created_at: i64,
    pub paid: bool,
    pub coupon: Option<String>,
    pub tags: Vec<String>,
}

#[inline]
fn fnv1a_step(h: u32, v: u32) -> u32 {
    (h ^ v).wrapping_mul(FNV_PRIME)
}

#[inline]
fn fnv1a_i64(mut h: u32, v: i64) -> u32 {
    let u = v as u64;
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

#[inline]
fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

#[inline]
fn hex_val(b: u8) -> i32 {
    match b {
        b'0'..=b'9' => (b - b'0') as i32,
        b'a'..=b'f' => (b - b'a' + 10) as i32,
        b'A'..=b'F' => (b - b'A' + 10) as i32,
        _ => -1,
    }
}

fn parse_hex4(d: &[u8], pos: usize) -> Option<u32> {
    if pos + 4 > d.len() {
        return None;
    }
    let h0 = hex_val(d[pos]);
    let h1 = hex_val(d[pos + 1]);
    let h2 = hex_val(d[pos + 2]);
    let h3 = hex_val(d[pos + 3]);
    if h0 < 0 || h1 < 0 || h2 < 0 || h3 < 0 {
        return None;
    }
    Some(((h0 << 12) | (h1 << 8) | (h2 << 4) | h3) as u32)
}

fn push_cp_utf8(out: &mut Vec<u8>, cp: u32) {
    if cp <= 0x7f {
        out.push(cp as u8);
    } else if cp <= 0x7ff {
        out.push((0xc0 | (cp >> 6)) as u8);
        out.push((0x80 | (cp & 0x3f)) as u8);
    } else if cp <= 0xffff {
        out.push((0xe0 | (cp >> 12)) as u8);
        out.push((0x80 | ((cp >> 6) & 0x3f)) as u8);
        out.push((0x80 | (cp & 0x3f)) as u8);
    } else {
        out.push((0xf0 | (cp >> 18)) as u8);
        out.push((0x80 | ((cp >> 12) & 0x3f)) as u8);
        out.push((0x80 | ((cp >> 6) & 0x3f)) as u8);
        out.push((0x80 | (cp & 0x3f)) as u8);
    }
}

fn valid_utf8_len(d: &[u8], pos: usize) -> usize {
    let n = d.len();
    let b = d[pos];
    if b < 0x80 {
        1
    } else if (0xc2..=0xdf).contains(&b) {
        if pos + 1 < n && (d[pos + 1] & 0xc0) == 0x80 { 2 } else { 0 }
    } else if (0xe0..=0xef).contains(&b) {
        if pos + 2 >= n {
            return 0;
        }
        let (b1, b2) = (d[pos + 1], d[pos + 2]);
        if (b1 & 0xc0) != 0x80 || (b2 & 0xc0) != 0x80 {
            return 0;
        }
        if b == 0xe0 && b1 < 0xa0 {
            return 0;
        }
        if b == 0xed && b1 >= 0xa0 {
            return 0;
        }
        3
    } else if (0xf0..=0xf4).contains(&b) {
        if pos + 3 >= n {
            return 0;
        }
        let (b1, b2, b3) = (d[pos + 1], d[pos + 2], d[pos + 3]);
        if (b1 & 0xc0) != 0x80 || (b2 & 0xc0) != 0x80 || (b3 & 0xc0) != 0x80 {
            return 0;
        }
        if b == 0xf0 && b1 < 0x90 {
            return 0;
        }
        if b == 0xf4 && b1 > 0x8f {
            return 0;
        }
        4
    } else {
        0
    }
}

struct Parser<'a> {
    d: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(d: &'a [u8]) -> Self {
        Self { d, pos: 0 }
    }

    #[inline]
    fn skip_ws(&mut self) {
        while self.pos < self.d.len() && is_ws(self.d[self.pos]) {
            self.pos += 1;
        }
    }

    fn expect_lit(&mut self, lit: &[u8]) -> Result<(), ()> {
        if self.pos + lit.len() > self.d.len() || &self.d[self.pos..self.pos + lit.len()] != lit {
            return Err(());
        }
        self.pos += lit.len();
        Ok(())
    }

    fn parse_string(&mut self) -> Result<String, ()> {
        let d = self.d;
        let n = d.len();
        if self.pos >= n || d[self.pos] != b'"' {
            return Err(());
        }
        let start = self.pos + 1;
        let mut p = start;
        while p < n {
            let b = d[p];
            if b == b'"' {
                let s = std::str::from_utf8(&d[start..p]).map_err(|_| ())?.to_owned();
                self.pos = p + 1;
                return Ok(s);
            }
            if b == b'\\' {
                break;
            }
            if b < 0x20 {
                return Err(());
            }
            if b < 0x80 {
                p += 1;
            } else {
                let step = valid_utf8_len(d, p);
                if step == 0 {
                    return Err(());
                }
                p += step;
            }
        }
        if p >= n {
            return Err(());
        }
        let mut out = Vec::with_capacity((p - start) + 32);
        out.extend_from_slice(&d[start..p]);
        while p < n {
            let b = d[p];
            if b == b'"' {
                self.pos = p + 1;
                return String::from_utf8(out).map_err(|_| ());
            }
            if b < 0x20 {
                return Err(());
            }
            if b == b'\\' {
                if p + 1 >= n {
                    return Err(());
                }
                match d[p + 1] {
                    b'"' => { out.push(b'"'); p += 2; }
                    b'\\' => { out.push(b'\\'); p += 2; }
                    b'/' => { out.push(b'/'); p += 2; }
                    b'b' => { out.push(0x08); p += 2; }
                    b'f' => { out.push(0x0c); p += 2; }
                    b'n' => { out.push(b'\n'); p += 2; }
                    b'r' => { out.push(b'\r'); p += 2; }
                    b't' => { out.push(b'\t'); p += 2; }
                    b'u' => {
                        let u1 = parse_hex4(d, p + 2).ok_or(())?;
                        p += 6;
                        if (0xd800..=0xdbff).contains(&u1) {
                            if p + 6 > n || d[p] != b'\\' || d[p + 1] != b'u' {
                                return Err(());
                            }
                            let u2 = parse_hex4(d, p + 2).ok_or(())?;
                            if !(0xdc00..=0xdfff).contains(&u2) {
                                return Err(());
                            }
                            p += 6;
                            let cp = 0x10000 + ((u1 - 0xd800) << 10) + (u2 - 0xdc00);
                            push_cp_utf8(&mut out, cp);
                        } else if (0xdc00..=0xdfff).contains(&u1) {
                            return Err(());
                        } else {
                            push_cp_utf8(&mut out, u1);
                        }
                    }
                    _ => return Err(()),
                }
            } else if b < 0x80 {
                let rstart = p;
                p += 1;
                while p < n && d[p] >= 0x20 && d[p] < 0x80 && d[p] != b'"' && d[p] != b'\\' {
                    p += 1;
                }
                out.extend_from_slice(&d[rstart..p]);
            } else {
                let step = valid_utf8_len(d, p);
                if step == 0 {
                    return Err(());
                }
                out.extend_from_slice(&d[p..p + step]);
                p += step;
            }
        }
        Err(())
    }

    fn skip_string(&mut self) -> Result<(), ()> {
        let d = self.d;
        let n = d.len();
        if self.pos >= n || d[self.pos] != b'"' {
            return Err(());
        }
        let mut p = self.pos + 1;
        while p < n {
            let b = d[p];
            if b == b'"' {
                self.pos = p + 1;
                return Ok(());
            }
            if b < 0x20 {
                return Err(());
            }
            if b == b'\\' {
                if p + 1 >= n {
                    return Err(());
                }
                match d[p + 1] {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => p += 2,
                    b'u' => {
                        let u1 = parse_hex4(d, p + 2).ok_or(())?;
                        p += 6;
                        if (0xd800..=0xdbff).contains(&u1) {
                            if p + 6 > n || d[p] != b'\\' || d[p + 1] != b'u' {
                                return Err(());
                            }
                            let u2 = parse_hex4(d, p + 2).ok_or(())?;
                            if !(0xdc00..=0xdfff).contains(&u2) {
                                return Err(());
                            }
                            p += 6;
                        } else if (0xdc00..=0xdfff).contains(&u1) {
                            return Err(());
                        }
                    }
                    _ => return Err(()),
                }
            } else if b < 0x80 {
                p += 1;
            } else {
                let step = valid_utf8_len(d, p);
                if step == 0 {
                    return Err(());
                }
                p += step;
            }
        }
        Err(())
    }

    fn parse_i64(&mut self) -> Result<i64, ()> {
        let d = self.d;
        let n = d.len();
        let mut p = self.pos;
        let mut neg = false;
        if p < n && d[p] == b'-' {
            neg = true;
            p += 1;
        }
        if p >= n {
            return Err(());
        }
        let mut acc: u64 = 0;
        if d[p] == b'0' {
            p += 1;
            if p < n && d[p].is_ascii_digit() {
                return Err(());
            }
        } else if (b'1'..=b'9').contains(&d[p]) {
            let max_last = if neg { 8u64 } else { 7u64 };
            while p < n && d[p].is_ascii_digit() {
                let digit = (d[p] - b'0') as u64;
                if acc > 922337203685477580 || (acc == 922337203685477580 && digit > max_last) {
                    return Err(());
                }
                acc = acc * 10 + digit;
                p += 1;
            }
        } else {
            return Err(());
        }
        if p < n && matches!(d[p], b'.' | b'e' | b'E') {
            return Err(());
        }
        self.pos = p;
        Ok(if neg { (0u64.wrapping_sub(acc)) as i64 } else { acc as i64 })
    }

    fn parse_bool(&mut self) -> Result<bool, ()> {
        self.skip_ws();
        if self.pos >= self.d.len() {
            return Err(());
        }
        match self.d[self.pos] {
            b't' => { self.expect_lit(b"true")?; Ok(true) }
            b'f' => { self.expect_lit(b"false")?; Ok(false) }
            _ => Err(()),
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<Value, ()> {
        self.skip_ws();
        if self.pos >= self.d.len() {
            return Err(());
        }
        match self.d[self.pos] {
            b'n' => { self.expect_lit(b"null")?; Ok(Value::Null) }
            b't' => { self.expect_lit(b"true")?; Ok(Value::Bool(true)) }
            b'f' => { self.expect_lit(b"false")?; Ok(Value::Bool(false)) }
            b'"' => Ok(Value::Str(self.parse_string()?)),
            b'-' | b'0'..=b'9' => Ok(Value::Int(self.parse_i64()?)),
            b'[' => {
                if depth + 1 > MAX_DEPTH {
                    return Err(());
                }
                self.pos += 1;
                self.skip_ws();
                let mut arr = Vec::new();
                if self.pos < self.d.len() && self.d[self.pos] == b']' {
                    self.pos += 1;
                    return Ok(Value::Arr(arr));
                }
                loop {
                    arr.push(self.parse_value(depth + 1)?);
                    self.skip_ws();
                    if self.pos >= self.d.len() {
                        return Err(());
                    }
                    match self.d[self.pos] {
                        b']' => { self.pos += 1; return Ok(Value::Arr(arr)); }
                        b',' => { self.pos += 1; }
                        _ => return Err(()),
                    }
                }
            }
            b'{' => {
                if depth + 1 > MAX_DEPTH {
                    return Err(());
                }
                self.pos += 1;
                self.skip_ws();
                let mut obj = Vec::new();
                if self.pos < self.d.len() && self.d[self.pos] == b'}' {
                    self.pos += 1;
                    return Ok(Value::Obj(obj));
                }
                loop {
                    self.skip_ws();
                    let k = self.parse_string()?;
                    self.skip_ws();
                    if self.pos >= self.d.len() || self.d[self.pos] != b':' {
                        return Err(());
                    }
                    self.pos += 1;
                    let v = self.parse_value(depth + 1)?;
                    obj.push((k, v));
                    self.skip_ws();
                    if self.pos >= self.d.len() {
                        return Err(());
                    }
                    match self.d[self.pos] {
                        b'}' => { self.pos += 1; return Ok(Value::Obj(obj)); }
                        b',' => { self.pos += 1; }
                        _ => return Err(()),
                    }
                }
            }
            _ => Err(()),
        }
    }

    fn skip_value(&mut self, depth: usize) -> Result<(), ()> {
        self.skip_ws();
        if self.pos >= self.d.len() {
            return Err(());
        }
        match self.d[self.pos] {
            b'n' => self.expect_lit(b"null"),
            b't' => self.expect_lit(b"true"),
            b'f' => self.expect_lit(b"false"),
            b'"' => self.skip_string(),
            b'-' | b'0'..=b'9' => { self.parse_i64()?; Ok(()) }
            b'[' => {
                if depth + 1 > MAX_DEPTH {
                    return Err(());
                }
                self.pos += 1;
                self.skip_ws();
                if self.pos < self.d.len() && self.d[self.pos] == b']' {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    if self.pos >= self.d.len() {
                        return Err(());
                    }
                    match self.d[self.pos] {
                        b']' => { self.pos += 1; return Ok(()); }
                        b',' => { self.pos += 1; }
                        _ => return Err(()),
                    }
                }
            }
            b'{' => {
                if depth + 1 > MAX_DEPTH {
                    return Err(());
                }
                self.pos += 1;
                self.skip_ws();
                if self.pos < self.d.len() && self.d[self.pos] == b'}' {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_ws();
                    self.skip_string()?;
                    self.skip_ws();
                    if self.pos >= self.d.len() || self.d[self.pos] != b':' {
                        return Err(());
                    }
                    self.pos += 1;
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    if self.pos >= self.d.len() {
                        return Err(());
                    }
                    match self.d[self.pos] {
                        b'}' => { self.pos += 1; return Ok(()); }
                        b',' => { self.pos += 1; }
                        _ => return Err(()),
                    }
                }
            }
            _ => Err(()),
        }
    }

    fn decode_customer(&mut self, depth: usize) -> Result<Customer, ()> {
        self.skip_ws();
        if self.pos >= self.d.len() || self.d[self.pos] != b'{' {
            return Err(());
        }
        if depth + 1 > MAX_DEPTH {
            return Err(());
        }
        self.pos += 1;
        self.skip_ws();
        if self.pos < self.d.len() && self.d[self.pos] == b'}' {
            return Err(());
        }
        let mut id = 0i64;
        let mut name = String::new();
        let mut email = String::new();
        let mut mask = 0u32;
        loop {
            self.skip_ws();
            let k = self.parse_string()?;
            self.skip_ws();
            if self.pos >= self.d.len() || self.d[self.pos] != b':' {
                return Err(());
            }
            self.pos += 1;
            self.skip_ws();
            match k.as_str() {
                "id" => { id = self.parse_i64()?; mask |= 1; }
                "name" => { name = self.parse_string()?; mask |= 2; }
                "email" => { email = self.parse_string()?; mask |= 4; }
                _ => self.skip_value(depth + 1)?,
            }
            self.skip_ws();
            if self.pos >= self.d.len() {
                return Err(());
            }
            match self.d[self.pos] {
                b'}' => {
                    self.pos += 1;
                    if mask != 7 {
                        return Err(());
                    }
                    return Ok(Customer { id, name, email });
                }
                b',' => { self.pos += 1; }
                _ => return Err(()),
            }
        }
    }

    fn decode_item(&mut self, depth: usize) -> Result<Item, ()> {
        self.skip_ws();
        if self.pos >= self.d.len() || self.d[self.pos] != b'{' {
            return Err(());
        }
        if depth + 1 > MAX_DEPTH {
            return Err(());
        }
        self.pos += 1;
        self.skip_ws();
        if self.pos < self.d.len() && self.d[self.pos] == b'}' {
            return Err(());
        }
        let mut sku = String::new();
        let mut title = String::new();
        let mut qty = 0i64;
        let mut unit_price = 0i64;
        let mut mask = 0u32;
        loop {
            self.skip_ws();
            let k = self.parse_string()?;
            self.skip_ws();
            if self.pos >= self.d.len() || self.d[self.pos] != b':' {
                return Err(());
            }
            self.pos += 1;
            self.skip_ws();
            match k.as_str() {
                "sku" => { sku = self.parse_string()?; mask |= 1; }
                "title" => { title = self.parse_string()?; mask |= 2; }
                "qty" => { qty = self.parse_i64()?; mask |= 4; }
                "unit_price" => { unit_price = self.parse_i64()?; mask |= 8; }
                _ => self.skip_value(depth + 1)?,
            }
            self.skip_ws();
            if self.pos >= self.d.len() {
                return Err(());
            }
            match self.d[self.pos] {
                b'}' => {
                    self.pos += 1;
                    if mask != 15 {
                        return Err(());
                    }
                    return Ok(Item { sku, title, qty, unit_price });
                }
                b',' => { self.pos += 1; }
                _ => return Err(()),
            }
        }
    }

    fn decode_items(&mut self, depth: usize) -> Result<Vec<Item>, ()> {
        self.skip_ws();
        if self.pos >= self.d.len() || self.d[self.pos] != b'[' {
            return Err(());
        }
        if depth + 1 > MAX_DEPTH {
            return Err(());
        }
        self.pos += 1;
        self.skip_ws();
        let mut items = Vec::with_capacity(4);
        if self.pos < self.d.len() && self.d[self.pos] == b']' {
            self.pos += 1;
            return Ok(items);
        }
        loop {
            items.push(self.decode_item(depth + 1)?);
            self.skip_ws();
            if self.pos >= self.d.len() {
                return Err(());
            }
            match self.d[self.pos] {
                b']' => { self.pos += 1; return Ok(items); }
                b',' => { self.pos += 1; }
                _ => return Err(()),
            }
        }
    }

    fn decode_tags(&mut self, depth: usize) -> Result<Vec<String>, ()> {
        self.skip_ws();
        if self.pos >= self.d.len() || self.d[self.pos] != b'[' {
            return Err(());
        }
        if depth + 1 > MAX_DEPTH {
            return Err(());
        }
        self.pos += 1;
        self.skip_ws();
        let mut tags = Vec::with_capacity(4);
        if self.pos < self.d.len() && self.d[self.pos] == b']' {
            self.pos += 1;
            return Ok(tags);
        }
        loop {
            self.skip_ws();
            tags.push(self.parse_string()?);
            self.skip_ws();
            if self.pos >= self.d.len() {
                return Err(());
            }
            match self.d[self.pos] {
                b']' => { self.pos += 1; return Ok(tags); }
                b',' => { self.pos += 1; }
                _ => return Err(()),
            }
        }
    }

    fn decode_order(&mut self, depth: usize) -> Result<Order, ()> {
        self.skip_ws();
        if self.pos >= self.d.len() || self.d[self.pos] != b'{' {
            return Err(());
        }
        if depth + 1 > MAX_DEPTH {
            return Err(());
        }
        self.pos += 1;
        self.skip_ws();
        if self.pos < self.d.len() && self.d[self.pos] == b'}' {
            return Err(());
        }
        let mut id = 0i64;
        let mut customer = None;
        let mut items = Vec::new();
        let mut status = String::new();
        let mut note = String::new();
        let mut created_at = 0i64;
        let mut paid = false;
        let mut coupon = None;
        let mut tags = Vec::new();
        let mut mask = 0u32;
        loop {
            self.skip_ws();
            let k = self.parse_string()?;
            self.skip_ws();
            if self.pos >= self.d.len() || self.d[self.pos] != b':' {
                return Err(());
            }
            self.pos += 1;
            self.skip_ws();
            match k.as_str() {
                "id" => { id = self.parse_i64()?; mask |= 1; }
                "customer" => { customer = Some(self.decode_customer(depth + 1)?); mask |= 2; }
                "items" => { items = self.decode_items(depth + 1)?; mask |= 4; }
                "status" => { status = self.parse_string()?; mask |= 8; }
                "note" => { note = self.parse_string()?; mask |= 16; }
                "created_at" => { created_at = self.parse_i64()?; mask |= 32; }
                "paid" => { paid = self.parse_bool()?; mask |= 64; }
                "coupon" => {
                    if self.pos < self.d.len() && self.d[self.pos] == b'n' {
                        self.expect_lit(b"null")?;
                        coupon = None;
                    } else {
                        coupon = Some(self.parse_string()?);
                    }
                    mask |= 128;
                }
                "tags" => { tags = self.decode_tags(depth + 1)?; mask |= 256; }
                _ => self.skip_value(depth + 1)?,
            }
            self.skip_ws();
            if self.pos >= self.d.len() {
                return Err(());
            }
            match self.d[self.pos] {
                b'}' => {
                    self.pos += 1;
                    if mask != 511 {
                        return Err(());
                    }
                    return Ok(Order {
                        id,
                        customer: customer.ok_or(())?,
                        items,
                        status,
                        note,
                        created_at,
                        paid,
                        coupon,
                        tags,
                    });
                }
                b',' => { self.pos += 1; }
                _ => return Err(()),
            }
        }
    }
}

pub fn parse(data: &[u8]) -> Result<Value, ()> {
    let mut p = Parser::new(data);
    let v = p.parse_value(0)?;
    p.skip_ws();
    if p.pos != data.len() {
        return Err(());
    }
    Ok(v)
}

pub fn decode_orders(data: &[u8]) -> Result<Vec<Order>, ()> {
    let mut p = Parser::new(data);
    p.skip_ws();
    if p.pos >= data.len() || data[p.pos] != b'[' {
        return Err(());
    }
    p.pos += 1;
    p.skip_ws();
    let mut orders = Vec::with_capacity(64);
    if p.pos < data.len() && data[p.pos] == b']' {
        p.pos += 1;
        p.skip_ws();
        if p.pos != data.len() {
            return Err(());
        }
        return Ok(orders);
    }
    loop {
        orders.push(p.decode_order(1)?);
        p.skip_ws();
        if p.pos >= data.len() {
            return Err(());
        }
        match data[p.pos] {
            b']' => {
                p.pos += 1;
                p.skip_ws();
                if p.pos != data.len() {
                    return Err(());
                }
                return Ok(orders);
            }
            b',' => { p.pos += 1; }
            _ => return Err(()),
        }
    }
}

fn encode_i64(out: &mut Vec<u8>, v: i64) {
    if v == 0 {
        out.push(b'0');
        return;
    }
    let mut mag = if v < 0 {
        out.push(b'-');
        0u64.wrapping_sub(v as u64)
    } else {
        v as u64
    };
    let mut tmp = [0u8; 20];
    let mut n = 0usize;
    while mag > 0 {
        tmp[n] = b'0' + (mag % 10) as u8;
        mag /= 10;
        n += 1;
    }
    while n > 0 {
        n -= 1;
        out.push(tmp[n]);
    }
}

fn encode_str(out: &mut Vec<u8>, s: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push(b'"');
    let bs = s.as_bytes();
    let mut run = 0usize;
    for (i, &b) in bs.iter().enumerate() {
        if b == b'"' || b == b'\\' || b < 0x20 {
            if i > run {
                out.extend_from_slice(&bs[run..i]);
            }
            match b {
                b'"' => out.extend_from_slice(b"\\\""),
                b'\\' => out.extend_from_slice(b"\\\\"),
                0x08 => out.extend_from_slice(b"\\b"),
                0x0c => out.extend_from_slice(b"\\f"),
                b'\n' => out.extend_from_slice(b"\\n"),
                b'\r' => out.extend_from_slice(b"\\r"),
                b'\t' => out.extend_from_slice(b"\\t"),
                _ => {
                    out.extend_from_slice(&[b'\\', b'u', b'0', b'0', HEX[(b >> 4) as usize], HEX[(b & 0xf) as usize]]);
                }
            }
            run = i + 1;
        }
    }
    if bs.len() > run {
        out.extend_from_slice(&bs[run..]);
    }
    out.push(b'"');
}

fn encode_value_into(out: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Int(n) => encode_i64(out, *n),
        Value::Str(s) => encode_str(out, s),
        Value::Arr(items) => {
            out.push(b'[');
            for (i, it) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                encode_value_into(out, it);
            }
            out.push(b']');
        }
        Value::Obj(entries) => {
            out.push(b'{');
            for (i, (k, val)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                encode_str(out, k);
                out.push(b':');
                encode_value_into(out, val);
            }
            out.push(b'}');
        }
    }
}

pub fn encode_value(v: &Value) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    encode_value_into(&mut out, v);
    out
}

pub fn encode_orders(orders: &[Order]) -> Vec<u8> {
    let mut out = Vec::with_capacity(orders.len() * 460 + 16);
    out.push(b'[');
    for (i, o) in orders.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        out.extend_from_slice(b"{\"id\":");
        encode_i64(&mut out, o.id);
        out.extend_from_slice(b",\"customer\":{\"id\":");
        encode_i64(&mut out, o.customer.id);
        out.extend_from_slice(b",\"name\":");
        encode_str(&mut out, &o.customer.name);
        out.extend_from_slice(b",\"email\":");
        encode_str(&mut out, &o.customer.email);
        out.extend_from_slice(b"},\"items\":[");
        for (j, it) in o.items.iter().enumerate() {
            if j > 0 {
                out.push(b',');
            }
            out.extend_from_slice(b"{\"sku\":");
            encode_str(&mut out, &it.sku);
            out.extend_from_slice(b",\"title\":");
            encode_str(&mut out, &it.title);
            out.extend_from_slice(b",\"qty\":");
            encode_i64(&mut out, it.qty);
            out.extend_from_slice(b",\"unit_price\":");
            encode_i64(&mut out, it.unit_price);
            out.push(b'}');
        }
        out.extend_from_slice(b"],\"status\":");
        encode_str(&mut out, &o.status);
        out.extend_from_slice(b",\"note\":");
        encode_str(&mut out, &o.note);
        out.extend_from_slice(b",\"created_at\":");
        encode_i64(&mut out, o.created_at);
        out.extend_from_slice(b",\"paid\":");
        out.extend_from_slice(if o.paid { b"true" } else { b"false" });
        out.extend_from_slice(b",\"coupon\":");
        match &o.coupon {
            Some(c) => encode_str(&mut out, c),
            None => out.extend_from_slice(b"null"),
        }
        out.extend_from_slice(b",\"tags\":[");
        for (j, t) in o.tags.iter().enumerate() {
            if j > 0 {
                out.push(b',');
            }
            encode_str(&mut out, t);
        }
        out.extend_from_slice(b"]}");
    }
    out.push(b']');
    out
}

fn hash_value_walk(v: &Value, nodes: &mut usize, h: &mut u32) {
    *nodes += 1;
    match v {
        Value::Null => *h = fnv1a_step(*h, 1),
        Value::Bool(b) => *h = fnv1a_step(*h, if *b { 3 } else { 2 }),
        Value::Int(n) => {
            *h = fnv1a_step(*h, 4);
            *h = fnv1a_i64(*h, *n);
        }
        Value::Str(s) => {
            *h = fnv1a_step(*h, 5);
            *h = fnv1a_bytes(*h, s.as_bytes());
        }
        Value::Arr(items) => {
            *h = fnv1a_step(*h, 6);
            *h = fnv1a_step(*h, items.len() as u32);
            for it in items {
                hash_value_walk(it, nodes, h);
            }
        }
        Value::Obj(entries) => {
            *h = fnv1a_step(*h, 7);
            *h = fnv1a_step(*h, entries.len() as u32);
            for (k, val) in entries {
                *h = fnv1a_bytes(*h, k.as_bytes());
                hash_value_walk(val, nodes, h);
            }
        }
    }
}

pub fn hash_value(v: &Value) -> (usize, u32) {
    let mut nodes = 0usize;
    let mut h = FNV_OFFSET;
    hash_value_walk(v, &mut nodes, &mut h);
    (nodes, h)
}

pub fn hash_orders(orders: &[Order]) -> u32 {
    let mut h = fnv1a_step(FNV_OFFSET, orders.len() as u32);
    for o in orders {
        h = fnv1a_i64(h, o.id);
        h = fnv1a_i64(h, o.customer.id);
        h = fnv1a_bytes(h, o.customer.name.as_bytes());
        h = fnv1a_bytes(h, o.customer.email.as_bytes());
        h = fnv1a_step(h, o.items.len() as u32);
        for it in &o.items {
            h = fnv1a_bytes(h, it.sku.as_bytes());
            h = fnv1a_bytes(h, it.title.as_bytes());
            h = fnv1a_i64(h, it.qty);
            h = fnv1a_i64(h, it.unit_price);
        }
        h = fnv1a_bytes(h, o.status.as_bytes());
        h = fnv1a_bytes(h, o.note.as_bytes());
        h = fnv1a_i64(h, o.created_at);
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

pub fn hash_bytes(bs: &[u8]) -> u32 {
    fnv1a_bytes(FNV_OFFSET, bs)
}

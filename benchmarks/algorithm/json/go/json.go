package main

import (
	"errors"
	"strconv"
)

const (
	maxDepth  = 256
	fnvOffset = uint32(2166136261)
	fnvPrime  = uint32(16777619)
)

var errInvalidJSON = errors.New("invalid json")

type ValueKind uint8

const (
	KindNull ValueKind = iota
	KindBool
	KindInt
	KindStr
	KindArr
	KindObj
)

type Entry struct {
	Key string
	Val Value
}

type Value struct {
	Kind ValueKind
	Bool bool
	Int  int64
	Str  string
	Arr  []Value
	Obj  []Entry
}

type Customer struct {
	ID    int64
	Name  string
	Email string
}

type Item struct {
	SKU       string
	Title     string
	Qty       int64
	UnitPrice int64
}

type Order struct {
	ID        int64
	Customer  Customer
	Items     []Item
	Status    string
	Note      string
	CreatedAt int64
	Paid      bool
	HasCoupon bool
	Coupon    string
	Tags      []string
}

func fnv1aStep(h, v uint32) uint32 {
	return (h ^ v) * fnvPrime
}

func fnv1aI64(h uint32, v int64) uint32 {
	u := uint64(v)
	h = fnv1aStep(h, uint32(u&0xffffffff))
	return fnv1aStep(h, uint32((u>>32)&0xffffffff))
}

func fnv1aBytes(h uint32, bs []byte) uint32 {
	h = fnv1aStep(h, uint32(len(bs)))
	for _, b := range bs {
		h = fnv1aStep(h, uint32(b))
	}
	return h
}

func fnv1aStr(h uint32, s string) uint32 {
	h = fnv1aStep(h, uint32(len(s)))
	for i := 0; i < len(s); i++ {
		h = fnv1aStep(h, uint32(s[i]))
	}
	return h
}

func isWs(b byte) bool {
	return b == ' ' || b == '\t' || b == '\n' || b == '\r'
}

func hexVal(b byte) int {
	if b >= '0' && b <= '9' {
		return int(b - '0')
	}
	if b >= 'a' && b <= 'f' {
		return int(b - 'a' + 10)
	}
	if b >= 'A' && b <= 'F' {
		return int(b - 'A' + 10)
	}
	return -1
}

func parseHex4(d []byte, pos int) int {
	if pos+4 > len(d) {
		return -1
	}
	h0 := hexVal(d[pos])
	h1 := hexVal(d[pos+1])
	h2 := hexVal(d[pos+2])
	h3 := hexVal(d[pos+3])
	if h0 < 0 || h1 < 0 || h2 < 0 || h3 < 0 {
		return -1
	}
	return (h0 << 12) | (h1 << 8) | (h2 << 4) | h3
}

func appendCpUTF8(out []byte, cp uint32) []byte {
	if cp <= 0x7f {
		return append(out, byte(cp))
	}
	if cp <= 0x7ff {
		return append(out, byte(0xc0|(cp>>6)), byte(0x80|(cp&0x3f)))
	}
	if cp <= 0xffff {
		return append(out, byte(0xe0|(cp>>12)), byte(0x80|((cp>>6)&0x3f)), byte(0x80|(cp&0x3f)))
	}
	return append(out,
		byte(0xf0|(cp>>18)),
		byte(0x80|((cp>>12)&0x3f)),
		byte(0x80|((cp>>6)&0x3f)),
		byte(0x80|(cp&0x3f)),
	)
}

func validUTF8Len(d []byte, pos int) int {
	n := len(d)
	b := d[pos]
	if b < 0x80 {
		return 1
	}
	if b >= 0xc2 && b <= 0xdf {
		if pos+1 < n && (d[pos+1]&0xc0) == 0x80 {
			return 2
		}
		return 0
	}
	if b >= 0xe0 && b <= 0xef {
		if pos+2 >= n {
			return 0
		}
		b1, b2 := d[pos+1], d[pos+2]
		if (b1&0xc0) != 0x80 || (b2&0xc0) != 0x80 {
			return 0
		}
		if b == 0xe0 && b1 < 0xa0 {
			return 0
		}
		if b == 0xed && b1 >= 0xa0 {
			return 0
		}
		return 3
	}
	if b >= 0xf0 && b <= 0xf4 {
		if pos+3 >= n {
			return 0
		}
		b1, b2, b3 := d[pos+1], d[pos+2], d[pos+3]
		if (b1&0xc0) != 0x80 || (b2&0xc0) != 0x80 || (b3&0xc0) != 0x80 {
			return 0
		}
		if b == 0xf0 && b1 < 0x90 {
			return 0
		}
		if b == 0xf4 && b1 > 0x8f {
			return 0
		}
		return 4
	}
	return 0
}

type parser struct {
	d   []byte
	pos int
}

func (p *parser) skipWs() {
	for p.pos < len(p.d) && isWs(p.d[p.pos]) {
		p.pos++
	}
}

func (p *parser) expectLit(lit string) error {
	if p.pos+len(lit) > len(p.d) {
		return errInvalidJSON
	}
	for i := 0; i < len(lit); i++ {
		if p.d[p.pos+i] != lit[i] {
			return errInvalidJSON
		}
	}
	p.pos += len(lit)
	return nil
}

func (p *parser) parseString() (string, error) {
	d := p.d
	n := len(d)
	if p.pos >= n || d[p.pos] != '"' {
		return "", errInvalidJSON
	}
	start := p.pos + 1
	pos := start
	for pos < n {
		b := d[pos]
		if b == '"' {
			p.pos = pos + 1
			return string(d[start:pos]), nil
		}
		if b == '\\' {
			break
		}
		if b < 0x20 {
			return "", errInvalidJSON
		}
		if b < 0x80 {
			pos++
		} else {
			step := validUTF8Len(d, pos)
			if step == 0 {
				return "", errInvalidJSON
			}
			pos += step
		}
	}
	if pos >= n {
		return "", errInvalidJSON
	}
	out := make([]byte, 0, (pos-start)+32)
	out = append(out, d[start:pos]...)
	for pos < n {
		b := d[pos]
		if b == '"' {
			p.pos = pos + 1
			return string(out), nil
		}
		if b < 0x20 {
			return "", errInvalidJSON
		}
		if b == '\\' {
			if pos+1 >= n {
				return "", errInvalidJSON
			}
			switch d[pos+1] {
			case '"':
				out = append(out, '"')
				pos += 2
			case '\\':
				out = append(out, '\\')
				pos += 2
			case '/':
				out = append(out, '/')
				pos += 2
			case 'b':
				out = append(out, '\b')
				pos += 2
			case 'f':
				out = append(out, '\f')
				pos += 2
			case 'n':
				out = append(out, '\n')
				pos += 2
			case 'r':
				out = append(out, '\r')
				pos += 2
			case 't':
				out = append(out, '\t')
				pos += 2
			case 'u':
				u1 := parseHex4(d, pos+2)
				if u1 < 0 {
					return "", errInvalidJSON
				}
				pos += 6
				if u1 >= 0xd800 && u1 <= 0xdbff {
					if pos+6 > n || d[pos] != '\\' || d[pos+1] != 'u' {
						return "", errInvalidJSON
					}
					u2 := parseHex4(d, pos+2)
					if u2 < 0xdc00 || u2 > 0xdfff {
						return "", errInvalidJSON
					}
					pos += 6
					cp := uint32(0x10000 + ((u1 - 0xd800) << 10) + (u2 - 0xdc00))
					out = appendCpUTF8(out, cp)
				} else if u1 >= 0xdc00 && u1 <= 0xdfff {
					return "", errInvalidJSON
				} else {
					out = appendCpUTF8(out, uint32(u1))
				}
			default:
				return "", errInvalidJSON
			}
		} else if b < 0x80 {
			rstart := pos
			pos++
			for pos < n && d[pos] >= 0x20 && d[pos] < 0x80 && d[pos] != '"' && d[pos] != '\\' {
				pos++
			}
			out = append(out, d[rstart:pos]...)
		} else {
			step := validUTF8Len(d, pos)
			if step == 0 {
				return "", errInvalidJSON
			}
			out = append(out, d[pos:pos+step]...)
			pos += step
		}
	}
	return "", errInvalidJSON
}

func (p *parser) skipString() error {
	d := p.d
	n := len(d)
	if p.pos >= n || d[p.pos] != '"' {
		return errInvalidJSON
	}
	pos := p.pos + 1
	for pos < n {
		b := d[pos]
		if b == '"' {
			p.pos = pos + 1
			return nil
		}
		if b < 0x20 {
			return errInvalidJSON
		}
		if b == '\\' {
			if pos+1 >= n {
				return errInvalidJSON
			}
			switch d[pos+1] {
			case '"', '\\', '/', 'b', 'f', 'n', 'r', 't':
				pos += 2
			case 'u':
				u1 := parseHex4(d, pos+2)
				if u1 < 0 {
					return errInvalidJSON
				}
				pos += 6
				if u1 >= 0xd800 && u1 <= 0xdbff {
					if pos+6 > n || d[pos] != '\\' || d[pos+1] != 'u' {
						return errInvalidJSON
					}
					u2 := parseHex4(d, pos+2)
					if u2 < 0xdc00 || u2 > 0xdfff {
						return errInvalidJSON
					}
					pos += 6
				} else if u1 >= 0xdc00 && u1 <= 0xdfff {
					return errInvalidJSON
				}
			default:
				return errInvalidJSON
			}
		} else if b < 0x80 {
			pos++
		} else {
			step := validUTF8Len(d, pos)
			if step == 0 {
				return errInvalidJSON
			}
			pos += step
		}
	}
	return errInvalidJSON
}

func (p *parser) parseI64() (int64, error) {
	d := p.d
	n := len(d)
	pos := p.pos
	neg := false
	if pos < n && d[pos] == '-' {
		neg = true
		pos++
	}
	if pos >= n {
		return 0, errInvalidJSON
	}
	var acc uint64
	if d[pos] == '0' {
		pos++
		if pos < n && d[pos] >= '0' && d[pos] <= '9' {
			return 0, errInvalidJSON
		}
	} else if d[pos] >= '1' && d[pos] <= '9' {
		maxLast := uint64(7)
		if neg {
			maxLast = 8
		}
		for pos < n && d[pos] >= '0' && d[pos] <= '9' {
			digit := uint64(d[pos] - '0')
			if acc > 922337203685477580 || (acc == 922337203685477580 && digit > maxLast) {
				return 0, errInvalidJSON
			}
			acc = acc*10 + digit
			pos++
		}
	} else {
		return 0, errInvalidJSON
	}
	if pos < n && (d[pos] == '.' || d[pos] == 'e' || d[pos] == 'E') {
		return 0, errInvalidJSON
	}
	p.pos = pos
	if neg {
		return int64(0 - acc), nil
	}
	return int64(acc), nil
}

func (p *parser) parseBool() (bool, error) {
	p.skipWs()
	if p.pos >= len(p.d) {
		return false, errInvalidJSON
	}
	if p.d[p.pos] == 't' {
		if err := p.expectLit("true"); err != nil {
			return false, err
		}
		return true, nil
	}
	if p.d[p.pos] == 'f' {
		if err := p.expectLit("false"); err != nil {
			return false, err
		}
		return false, nil
	}
	return false, errInvalidJSON
}

func (p *parser) parseValue(depth int) (Value, error) {
	p.skipWs()
	if p.pos >= len(p.d) {
		return Value{}, errInvalidJSON
	}
	switch p.d[p.pos] {
	case 'n':
		if err := p.expectLit("null"); err != nil {
			return Value{}, err
		}
		return Value{Kind: KindNull}, nil
	case 't':
		if err := p.expectLit("true"); err != nil {
			return Value{}, err
		}
		return Value{Kind: KindBool, Bool: true}, nil
	case 'f':
		if err := p.expectLit("false"); err != nil {
			return Value{}, err
		}
		return Value{Kind: KindBool, Bool: false}, nil
	case '"':
		s, err := p.parseString()
		if err != nil {
			return Value{}, err
		}
		return Value{Kind: KindStr, Str: s}, nil
	case '-', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9':
		v, err := p.parseI64()
		if err != nil {
			return Value{}, err
		}
		return Value{Kind: KindInt, Int: v}, nil
	case '[':
		if depth+1 > maxDepth {
			return Value{}, errInvalidJSON
		}
		p.pos++
		p.skipWs()
		if p.pos < len(p.d) && p.d[p.pos] == ']' {
			p.pos++
			return Value{Kind: KindArr}, nil
		}
		var arr []Value
		for {
			item, err := p.parseValue(depth + 1)
			if err != nil {
				return Value{}, err
			}
			arr = append(arr, item)
			p.skipWs()
			if p.pos >= len(p.d) {
				return Value{}, errInvalidJSON
			}
			if p.d[p.pos] == ']' {
				p.pos++
				return Value{Kind: KindArr, Arr: arr}, nil
			}
			if p.d[p.pos] != ',' {
				return Value{}, errInvalidJSON
			}
			p.pos++
		}
	case '{':
		if depth+1 > maxDepth {
			return Value{}, errInvalidJSON
		}
		p.pos++
		p.skipWs()
		if p.pos < len(p.d) && p.d[p.pos] == '}' {
			p.pos++
			return Value{Kind: KindObj}, nil
		}
		var obj []Entry
		for {
			p.skipWs()
			k, err := p.parseString()
			if err != nil {
				return Value{}, err
			}
			p.skipWs()
			if p.pos >= len(p.d) || p.d[p.pos] != ':' {
				return Value{}, errInvalidJSON
			}
			p.pos++
			v, err := p.parseValue(depth + 1)
			if err != nil {
				return Value{}, err
			}
			obj = append(obj, Entry{Key: k, Val: v})
			p.skipWs()
			if p.pos >= len(p.d) {
				return Value{}, errInvalidJSON
			}
			if p.d[p.pos] == '}' {
				p.pos++
				return Value{Kind: KindObj, Obj: obj}, nil
			}
			if p.d[p.pos] != ',' {
				return Value{}, errInvalidJSON
			}
			p.pos++
		}
	default:
		return Value{}, errInvalidJSON
	}
}

func (p *parser) skipValue(depth int) error {
	p.skipWs()
	if p.pos >= len(p.d) {
		return errInvalidJSON
	}
	switch p.d[p.pos] {
	case 'n':
		return p.expectLit("null")
	case 't':
		return p.expectLit("true")
	case 'f':
		return p.expectLit("false")
	case '"':
		return p.skipString()
	case '-', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9':
		_, err := p.parseI64()
		return err
	case '[':
		if depth+1 > maxDepth {
			return errInvalidJSON
		}
		p.pos++
		p.skipWs()
		if p.pos < len(p.d) && p.d[p.pos] == ']' {
			p.pos++
			return nil
		}
		for {
			if err := p.skipValue(depth + 1); err != nil {
				return err
			}
			p.skipWs()
			if p.pos >= len(p.d) {
				return errInvalidJSON
			}
			if p.d[p.pos] == ']' {
				p.pos++
				return nil
			}
			if p.d[p.pos] != ',' {
				return errInvalidJSON
			}
			p.pos++
		}
	case '{':
		if depth+1 > maxDepth {
			return errInvalidJSON
		}
		p.pos++
		p.skipWs()
		if p.pos < len(p.d) && p.d[p.pos] == '}' {
			p.pos++
			return nil
		}
		for {
			p.skipWs()
			if err := p.skipString(); err != nil {
				return err
			}
			p.skipWs()
			if p.pos >= len(p.d) || p.d[p.pos] != ':' {
				return errInvalidJSON
			}
			p.pos++
			if err := p.skipValue(depth + 1); err != nil {
				return err
			}
			p.skipWs()
			if p.pos >= len(p.d) {
				return errInvalidJSON
			}
			if p.d[p.pos] == '}' {
				p.pos++
				return nil
			}
			if p.d[p.pos] != ',' {
				return errInvalidJSON
			}
			p.pos++
		}
	default:
		return errInvalidJSON
	}
}

func (p *parser) decodeCustomer(depth int) (Customer, error) {
	p.skipWs()
	if p.pos >= len(p.d) || p.d[p.pos] != '{' || depth+1 > maxDepth {
		return Customer{}, errInvalidJSON
	}
	p.pos++
	p.skipWs()
	if p.pos < len(p.d) && p.d[p.pos] == '}' {
		return Customer{}, errInvalidJSON
	}
	var c Customer
	var mask uint32
	for {
		p.skipWs()
		k, err := p.parseString()
		if err != nil {
			return Customer{}, err
		}
		p.skipWs()
		if p.pos >= len(p.d) || p.d[p.pos] != ':' {
			return Customer{}, errInvalidJSON
		}
		p.pos++
		p.skipWs()
		switch k {
		case "id":
			c.ID, err = p.parseI64()
			mask |= 1
		case "name":
			c.Name, err = p.parseString()
			mask |= 2
		case "email":
			c.Email, err = p.parseString()
			mask |= 4
		default:
			err = p.skipValue(depth + 1)
		}
		if err != nil {
			return Customer{}, err
		}
		p.skipWs()
		if p.pos >= len(p.d) {
			return Customer{}, errInvalidJSON
		}
		if p.d[p.pos] == '}' {
			p.pos++
			if mask != 7 {
				return Customer{}, errInvalidJSON
			}
			return c, nil
		}
		if p.d[p.pos] != ',' {
			return Customer{}, errInvalidJSON
		}
		p.pos++
	}
}

func (p *parser) decodeItem(depth int) (Item, error) {
	p.skipWs()
	if p.pos >= len(p.d) || p.d[p.pos] != '{' || depth+1 > maxDepth {
		return Item{}, errInvalidJSON
	}
	p.pos++
	p.skipWs()
	if p.pos < len(p.d) && p.d[p.pos] == '}' {
		return Item{}, errInvalidJSON
	}
	var it Item
	var mask uint32
	for {
		p.skipWs()
		k, err := p.parseString()
		if err != nil {
			return Item{}, err
		}
		p.skipWs()
		if p.pos >= len(p.d) || p.d[p.pos] != ':' {
			return Item{}, errInvalidJSON
		}
		p.pos++
		p.skipWs()
		switch k {
		case "sku":
			it.SKU, err = p.parseString()
			mask |= 1
		case "title":
			it.Title, err = p.parseString()
			mask |= 2
		case "qty":
			it.Qty, err = p.parseI64()
			mask |= 4
		case "unit_price":
			it.UnitPrice, err = p.parseI64()
			mask |= 8
		default:
			err = p.skipValue(depth + 1)
		}
		if err != nil {
			return Item{}, err
		}
		p.skipWs()
		if p.pos >= len(p.d) {
			return Item{}, errInvalidJSON
		}
		if p.d[p.pos] == '}' {
			p.pos++
			if mask != 15 {
				return Item{}, errInvalidJSON
			}
			return it, nil
		}
		if p.d[p.pos] != ',' {
			return Item{}, errInvalidJSON
		}
		p.pos++
	}
}

func (p *parser) decodeItems(depth int) ([]Item, error) {
	p.skipWs()
	if p.pos >= len(p.d) || p.d[p.pos] != '[' || depth+1 > maxDepth {
		return nil, errInvalidJSON
	}
	p.pos++
	p.skipWs()
	if p.pos < len(p.d) && p.d[p.pos] == ']' {
		p.pos++
		return nil, nil
	}
	items := make([]Item, 0, 4)
	for {
		it, err := p.decodeItem(depth + 1)
		if err != nil {
			return nil, err
		}
		items = append(items, it)
		p.skipWs()
		if p.pos >= len(p.d) {
			return nil, errInvalidJSON
		}
		if p.d[p.pos] == ']' {
			p.pos++
			return items, nil
		}
		if p.d[p.pos] != ',' {
			return nil, errInvalidJSON
		}
		p.pos++
	}
}

func (p *parser) decodeTags(depth int) ([]string, error) {
	p.skipWs()
	if p.pos >= len(p.d) || p.d[p.pos] != '[' || depth+1 > maxDepth {
		return nil, errInvalidJSON
	}
	p.pos++
	p.skipWs()
	if p.pos < len(p.d) && p.d[p.pos] == ']' {
		p.pos++
		return nil, nil
	}
	tags := make([]string, 0, 4)
	for {
		p.skipWs()
		s, err := p.parseString()
		if err != nil {
			return nil, err
		}
		tags = append(tags, s)
		p.skipWs()
		if p.pos >= len(p.d) {
			return nil, errInvalidJSON
		}
		if p.d[p.pos] == ']' {
			p.pos++
			return tags, nil
		}
		if p.d[p.pos] != ',' {
			return nil, errInvalidJSON
		}
		p.pos++
	}
}

func (p *parser) decodeOrder(depth int) (Order, error) {
	p.skipWs()
	if p.pos >= len(p.d) || p.d[p.pos] != '{' || depth+1 > maxDepth {
		return Order{}, errInvalidJSON
	}
	p.pos++
	p.skipWs()
	if p.pos < len(p.d) && p.d[p.pos] == '}' {
		return Order{}, errInvalidJSON
	}
	var o Order
	var mask uint32
	for {
		p.skipWs()
		k, err := p.parseString()
		if err != nil {
			return Order{}, err
		}
		p.skipWs()
		if p.pos >= len(p.d) || p.d[p.pos] != ':' {
			return Order{}, errInvalidJSON
		}
		p.pos++
		p.skipWs()
		switch k {
		case "id":
			o.ID, err = p.parseI64()
			mask |= 1
		case "customer":
			o.Customer, err = p.decodeCustomer(depth + 1)
			mask |= 2
		case "items":
			o.Items, err = p.decodeItems(depth + 1)
			mask |= 4
		case "status":
			o.Status, err = p.parseString()
			mask |= 8
		case "note":
			o.Note, err = p.parseString()
			mask |= 16
		case "created_at":
			o.CreatedAt, err = p.parseI64()
			mask |= 32
		case "paid":
			o.Paid, err = p.parseBool()
			mask |= 64
		case "coupon":
			if p.pos < len(p.d) && p.d[p.pos] == 'n' {
				err = p.expectLit("null")
				o.HasCoupon = false
				o.Coupon = ""
			} else {
				o.Coupon, err = p.parseString()
				o.HasCoupon = true
			}
			mask |= 128
		case "tags":
			o.Tags, err = p.decodeTags(depth + 1)
			mask |= 256
		default:
			err = p.skipValue(depth + 1)
		}
		if err != nil {
			return Order{}, err
		}
		p.skipWs()
		if p.pos >= len(p.d) {
			return Order{}, errInvalidJSON
		}
		if p.d[p.pos] == '}' {
			p.pos++
			if mask != 511 {
				return Order{}, errInvalidJSON
			}
			return o, nil
		}
		if p.d[p.pos] != ',' {
			return Order{}, errInvalidJSON
		}
		p.pos++
	}
}

func ParseJSON(data []byte) (Value, error) {
	p := parser{d: data}
	v, err := p.parseValue(0)
	if err != nil {
		return Value{}, err
	}
	p.skipWs()
	if p.pos != len(data) {
		return Value{}, errInvalidJSON
	}
	return v, nil
}

func DecodeOrders(data []byte) ([]Order, error) {
	p := parser{d: data}
	p.skipWs()
	if p.pos >= len(data) || data[p.pos] != '[' {
		return nil, errInvalidJSON
	}
	p.pos++
	p.skipWs()
	if p.pos < len(data) && data[p.pos] == ']' {
		p.pos++
		p.skipWs()
		if p.pos != len(data) {
			return nil, errInvalidJSON
		}
		return []Order{}, nil
	}
	orders := make([]Order, 0, 64)
	for {
		o, err := p.decodeOrder(1)
		if err != nil {
			return nil, err
		}
		orders = append(orders, o)
		p.skipWs()
		if p.pos >= len(data) {
			return nil, errInvalidJSON
		}
		if data[p.pos] == ']' {
			p.pos++
			p.skipWs()
			if p.pos != len(data) {
				return nil, errInvalidJSON
			}
			return orders, nil
		}
		if data[p.pos] != ',' {
			return nil, errInvalidJSON
		}
		p.pos++
	}
}

func appendStr(out []byte, s string) []byte {
	const hex = "0123456789abcdef"
	out = append(out, '"')
	run := 0
	for i := 0; i < len(s); i++ {
		b := s[i]
		if b == '"' || b == '\\' || b < 0x20 {
			if i > run {
				out = append(out, s[run:i]...)
			}
			switch b {
			case '"':
				out = append(out, '\\', '"')
			case '\\':
				out = append(out, '\\', '\\')
			case '\b':
				out = append(out, '\\', 'b')
			case '\f':
				out = append(out, '\\', 'f')
			case '\n':
				out = append(out, '\\', 'n')
			case '\r':
				out = append(out, '\\', 'r')
			case '\t':
				out = append(out, '\\', 't')
			default:
				out = append(out, '\\', 'u', '0', '0', hex[b>>4], hex[b&0xf])
			}
			run = i + 1
		}
	}
	if len(s) > run {
		out = append(out, s[run:]...)
	}
	return append(out, '"')
}

func appendValue(out []byte, v Value) []byte {
	switch v.Kind {
	case KindNull:
		return append(out, "null"...)
	case KindBool:
		if v.Bool {
			return append(out, "true"...)
		}
		return append(out, "false"...)
	case KindInt:
		return strconv.AppendInt(out, v.Int, 10)
	case KindStr:
		return appendStr(out, v.Str)
	case KindArr:
		out = append(out, '[')
		for i, it := range v.Arr {
			if i > 0 {
				out = append(out, ',')
			}
			out = appendValue(out, it)
		}
		return append(out, ']')
	case KindObj:
		out = append(out, '{')
		for i, e := range v.Obj {
			if i > 0 {
				out = append(out, ',')
			}
			out = appendStr(out, e.Key)
			out = append(out, ':')
			out = appendValue(out, e.Val)
		}
		return append(out, '}')
	}
	return out
}

func EncodeValue(v Value) []byte {
	return appendValue(make([]byte, 0, 64), v)
}

func EncodeOrders(orders []Order) []byte {
	out := make([]byte, 0, len(orders)*460+16)
	out = append(out, '[')
	for i := range orders {
		if i > 0 {
			out = append(out, ',')
		}
		o := &orders[i]
		out = append(out, `{"id":`...)
		out = strconv.AppendInt(out, o.ID, 10)
		out = append(out, `,"customer":{"id":`...)
		out = strconv.AppendInt(out, o.Customer.ID, 10)
		out = append(out, `,"name":`...)
		out = appendStr(out, o.Customer.Name)
		out = append(out, `,"email":`...)
		out = appendStr(out, o.Customer.Email)
		out = append(out, `},"items":[`...)
		for j := range o.Items {
			if j > 0 {
				out = append(out, ',')
			}
			it := &o.Items[j]
			out = append(out, `{"sku":`...)
			out = appendStr(out, it.SKU)
			out = append(out, `,"title":`...)
			out = appendStr(out, it.Title)
			out = append(out, `,"qty":`...)
			out = strconv.AppendInt(out, it.Qty, 10)
			out = append(out, `,"unit_price":`...)
			out = strconv.AppendInt(out, it.UnitPrice, 10)
			out = append(out, '}')
		}
		out = append(out, `],"status":`...)
		out = appendStr(out, o.Status)
		out = append(out, `,"note":`...)
		out = appendStr(out, o.Note)
		out = append(out, `,"created_at":`...)
		out = strconv.AppendInt(out, o.CreatedAt, 10)
		out = append(out, `,"paid":`...)
		if o.Paid {
			out = append(out, "true"...)
		} else {
			out = append(out, "false"...)
		}
		out = append(out, `,"coupon":`...)
		if o.HasCoupon {
			out = appendStr(out, o.Coupon)
		} else {
			out = append(out, "null"...)
		}
		out = append(out, `,"tags":[`...)
		for j, t := range o.Tags {
			if j > 0 {
				out = append(out, ',')
			}
			out = appendStr(out, t)
		}
		out = append(out, "]}"...)
	}
	return append(out, ']')
}

func hashValueWalk(v Value, nodes *int, h *uint32) {
	*nodes++
	switch v.Kind {
	case KindNull:
		*h = fnv1aStep(*h, 1)
	case KindBool:
		if v.Bool {
			*h = fnv1aStep(*h, 3)
		} else {
			*h = fnv1aStep(*h, 2)
		}
	case KindInt:
		*h = fnv1aStep(*h, 4)
		*h = fnv1aI64(*h, v.Int)
	case KindStr:
		*h = fnv1aStep(*h, 5)
		*h = fnv1aStr(*h, v.Str)
	case KindArr:
		*h = fnv1aStep(*h, 6)
		*h = fnv1aStep(*h, uint32(len(v.Arr)))
		for _, it := range v.Arr {
			hashValueWalk(it, nodes, h)
		}
	case KindObj:
		*h = fnv1aStep(*h, 7)
		*h = fnv1aStep(*h, uint32(len(v.Obj)))
		for _, e := range v.Obj {
			*h = fnv1aStr(*h, e.Key)
			hashValueWalk(e.Val, nodes, h)
		}
	}
}

func HashValue(v Value) (int, uint32) {
	nodes := 0
	h := fnvOffset
	hashValueWalk(v, &nodes, &h)
	return nodes, h
}

func HashOrders(orders []Order) uint32 {
	h := fnv1aStep(fnvOffset, uint32(len(orders)))
	for i := range orders {
		o := &orders[i]
		h = fnv1aI64(h, o.ID)
		h = fnv1aI64(h, o.Customer.ID)
		h = fnv1aStr(h, o.Customer.Name)
		h = fnv1aStr(h, o.Customer.Email)
		h = fnv1aStep(h, uint32(len(o.Items)))
		for j := range o.Items {
			it := &o.Items[j]
			h = fnv1aStr(h, it.SKU)
			h = fnv1aStr(h, it.Title)
			h = fnv1aI64(h, it.Qty)
			h = fnv1aI64(h, it.UnitPrice)
		}
		h = fnv1aStr(h, o.Status)
		h = fnv1aStr(h, o.Note)
		h = fnv1aI64(h, o.CreatedAt)
		if o.Paid {
			h = fnv1aStep(h, 1)
		} else {
			h = fnv1aStep(h, 0)
		}
		if o.HasCoupon {
			h = fnv1aStep(h, 1)
			h = fnv1aStr(h, o.Coupon)
		} else {
			h = fnv1aStep(h, 0)
		}
		h = fnv1aStep(h, uint32(len(o.Tags)))
		for _, t := range o.Tags {
			h = fnv1aStr(h, t)
		}
	}
	return h
}

func HashBytes(bs []byte) uint32 {
	return fnv1aBytes(fnvOffset, bs)
}

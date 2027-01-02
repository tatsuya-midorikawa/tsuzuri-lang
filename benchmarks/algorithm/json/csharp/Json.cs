using System.Text;

namespace JsonBench;

public enum JsonKind : byte
{
    Null,
    Bool,
    Int,
    Str,
    Arr,
    Obj,
}

public sealed class JsonValue
{
    public JsonKind Kind;
    public bool BoolVal;
    public long IntVal;
    public string? StrVal;
    public List<JsonValue>? ArrVal;
    public List<(string Key, JsonValue Val)>? ObjVal;

    public static readonly JsonValue NullInstance = new() { Kind = JsonKind.Null };
    public static readonly JsonValue TrueInstance = new() { Kind = JsonKind.Bool, BoolVal = true };
    public static readonly JsonValue FalseInstance = new() { Kind = JsonKind.Bool, BoolVal = false };
}

public sealed class Customer
{
    public long Id;
    public string Name = "";
    public string Email = "";
}

public sealed class Item
{
    public string Sku = "";
    public string Title = "";
    public long Qty;
    public long UnitPrice;
}

public sealed class Order
{
    public long Id;
    public Customer Customer = new();
    public List<Item> Items = new();
    public string Status = "";
    public string Note = "";
    public long CreatedAt;
    public bool Paid;
    public string? Coupon;
    public List<string> Tags = new();
}

public static class JsonEngine
{
    private const int MaxDepth = 256;
    private const uint FnvOffset = 2166136261u;
    private const uint FnvPrime = 16777619u;
    private static readonly UTF8Encoding StrictUtf8 = new(false, true);

    private static uint Fnv1aStep(uint h, uint v) => unchecked((h ^ v) * FnvPrime);

    private static uint Fnv1aI64(uint h, long v)
    {
        ulong u = unchecked((ulong)v);
        h = Fnv1aStep(h, (uint)(u & 0xfffffffful));
        return Fnv1aStep(h, (uint)((u >> 32) & 0xfffffffful));
    }

    private static uint Fnv1aBytes(uint h, ReadOnlySpan<byte> bs)
    {
        h = Fnv1aStep(h, (uint)bs.Length);
        for (int i = 0; i < bs.Length; i++)
        {
            h = Fnv1aStep(h, bs[i]);
        }
        return h;
    }

    private static uint Fnv1aStr(uint h, string s)
    {
        byte[] bs = StrictUtf8.GetBytes(s);
        return Fnv1aBytes(h, bs);
    }

    private static bool IsWs(byte b) => b == 0x20 || b == 0x09 || b == 0x0a || b == 0x0d;

    private static int HexVal(byte b)
    {
        if (b >= (byte)'0' && b <= (byte)'9') return b - (byte)'0';
        if (b >= (byte)'a' && b <= (byte)'f') return b - (byte)'a' + 10;
        if (b >= (byte)'A' && b <= (byte)'F') return b - (byte)'A' + 10;
        return -1;
    }

    private static int ParseHex4(byte[] d, int pos)
    {
        if (pos + 4 > d.Length) return -1;
        int h0 = HexVal(d[pos]);
        int h1 = HexVal(d[pos + 1]);
        int h2 = HexVal(d[pos + 2]);
        int h3 = HexVal(d[pos + 3]);
        if (h0 < 0 || h1 < 0 || h2 < 0 || h3 < 0) return -1;
        return (h0 << 12) | (h1 << 8) | (h2 << 4) | h3;
    }

    private static int ValidUtf8Len(byte[] d, int pos)
    {
        int n = d.Length;
        byte b = d[pos];
        if (b < 0x80) return 1;
        if (b >= 0xc2 && b <= 0xdf) return (pos + 1 < n && (d[pos + 1] & 0xc0) == 0x80) ? 2 : 0;
        if (b >= 0xe0 && b <= 0xef)
        {
            if (pos + 2 >= n) return 0;
            byte b1 = d[pos + 1], b2 = d[pos + 2];
            if ((b1 & 0xc0) != 0x80 || (b2 & 0xc0) != 0x80) return 0;
            if (b == 0xe0 && b1 < 0xa0) return 0;
            if (b == 0xed && b1 >= 0xa0) return 0;
            return 3;
        }
        if (b >= 0xf0 && b <= 0xf4)
        {
            if (pos + 3 >= n) return 0;
            byte b1 = d[pos + 1], b2 = d[pos + 2], b3 = d[pos + 3];
            if ((b1 & 0xc0) != 0x80 || (b2 & 0xc0) != 0x80 || (b3 & 0xc0) != 0x80) return 0;
            if (b == 0xf0 && b1 < 0x90) return 0;
            if (b == 0xf4 && b1 > 0x8f) return 0;
            return 4;
        }
        return 0;
    }

    private static void PushCpUtf8(List<byte> buf, int cp)
    {
        if (cp <= 0x7f) buf.Add((byte)cp);
        else if (cp <= 0x7ff)
        {
            buf.Add((byte)(0xc0 | (cp >> 6)));
            buf.Add((byte)(0x80 | (cp & 0x3f)));
        }
        else if (cp <= 0xffff)
        {
            buf.Add((byte)(0xe0 | (cp >> 12)));
            buf.Add((byte)(0x80 | ((cp >> 6) & 0x3f)));
            buf.Add((byte)(0x80 | (cp & 0x3f)));
        }
        else
        {
            buf.Add((byte)(0xf0 | (cp >> 18)));
            buf.Add((byte)(0x80 | ((cp >> 12) & 0x3f)));
            buf.Add((byte)(0x80 | ((cp >> 6) & 0x3f)));
            buf.Add((byte)(0x80 | (cp & 0x3f)));
        }
    }

    private ref struct Parser
    {
        private readonly byte[] _d;
        private int _pos;

        public Parser(byte[] data)
        {
            _d = data;
            _pos = 0;
        }

        public bool Eof => _pos == _d.Length;

        public void SkipWs()
        {
            while (_pos < _d.Length && IsWs(_d[_pos])) _pos++;
        }

        private bool ExpectLit(ReadOnlySpan<byte> lit)
        {
            if (_pos + lit.Length > _d.Length) return false;
            for (int i = 0; i < lit.Length; i++)
            {
                if (_d[_pos + i] != lit[i]) return false;
            }
            _pos += lit.Length;
            return true;
        }

        private bool ParseString(out string result)
        {
            result = "";
            byte[] d = _d;
            int n = d.Length;
            if (_pos >= n || d[_pos] != (byte)'"') return false;
            int start = _pos + 1;
            int p = start;
            while (p < n)
            {
                byte b = d[p];
                if (b == (byte)'"')
                {
                    result = StrictUtf8.GetString(d, start, p - start);
                    _pos = p + 1;
                    return true;
                }
                if (b == (byte)'\\') break;
                if (b < 0x20) return false;
                if (b < 0x80) p++;
                else
                {
                    int step = ValidUtf8Len(d, p);
                    if (step == 0) return false;
                    p += step;
                }
            }
            if (p >= n) return false;
            var buf = new List<byte>((p - start) + 32);
            for (int i = start; i < p; i++) buf.Add(d[i]);
            while (p < n)
            {
                byte b = d[p];
                if (b == (byte)'"')
                {
                    result = StrictUtf8.GetString(buf.ToArray());
                    _pos = p + 1;
                    return true;
                }
                if (b < 0x20) return false;
                if (b == (byte)'\\')
                {
                    if (p + 1 >= n) return false;
                    byte e = d[p + 1];
                    if (e == (byte)'"') { buf.Add((byte)'"'); p += 2; }
                    else if (e == (byte)'\\') { buf.Add((byte)'\\'); p += 2; }
                    else if (e == (byte)'/') { buf.Add((byte)'/'); p += 2; }
                    else if (e == (byte)'b') { buf.Add(0x08); p += 2; }
                    else if (e == (byte)'f') { buf.Add(0x0c); p += 2; }
                    else if (e == (byte)'n') { buf.Add(0x0a); p += 2; }
                    else if (e == (byte)'r') { buf.Add(0x0d); p += 2; }
                    else if (e == (byte)'t') { buf.Add(0x09); p += 2; }
                    else if (e == (byte)'u')
                    {
                        int u1 = ParseHex4(d, p + 2);
                        if (u1 < 0) return false;
                        p += 6;
                        if (u1 >= 0xd800 && u1 <= 0xdbff)
                        {
                            if (p + 6 > n || d[p] != (byte)'\\' || d[p + 1] != (byte)'u') return false;
                            int u2 = ParseHex4(d, p + 2);
                            if (u2 < 0xdc00 || u2 > 0xdfff) return false;
                            p += 6;
                            PushCpUtf8(buf, 0x10000 + ((u1 - 0xd800) << 10) + (u2 - 0xdc00));
                        }
                        else if (u1 >= 0xdc00 && u1 <= 0xdfff) return false;
                        else PushCpUtf8(buf, u1);
                    }
                    else return false;
                }
                else if (b < 0x80)
                {
                    buf.Add(b);
                    p++;
                }
                else
                {
                    int step = ValidUtf8Len(d, p);
                    if (step == 0) return false;
                    for (int k = 0; k < step; k++) buf.Add(d[p + k]);
                    p += step;
                }
            }
            return false;
        }

        private bool SkipString()
        {
            byte[] d = _d;
            int n = d.Length;
            if (_pos >= n || d[_pos] != (byte)'"') return false;
            int p = _pos + 1;
            while (p < n)
            {
                byte b = d[p];
                if (b == (byte)'"') { _pos = p + 1; return true; }
                if (b < 0x20) return false;
                if (b == (byte)'\\')
                {
                    if (p + 1 >= n) return false;
                    byte e = d[p + 1];
                    if (e == (byte)'"' || e == (byte)'\\' || e == (byte)'/' || e == (byte)'b' || e == (byte)'f' || e == (byte)'n' || e == (byte)'r' || e == (byte)'t')
                    {
                        p += 2;
                    }
                    else if (e == (byte)'u')
                    {
                        int u1 = ParseHex4(d, p + 2);
                        if (u1 < 0) return false;
                        p += 6;
                        if (u1 >= 0xd800 && u1 <= 0xdbff)
                        {
                            if (p + 6 > n || d[p] != (byte)'\\' || d[p + 1] != (byte)'u') return false;
                            int u2 = ParseHex4(d, p + 2);
                            if (u2 < 0xdc00 || u2 > 0xdfff) return false;
                            p += 6;
                        }
                        else if (u1 >= 0xdc00 && u1 <= 0xdfff) return false;
                    }
                    else return false;
                }
                else if (b < 0x80) p++;
                else
                {
                    int step = ValidUtf8Len(d, p);
                    if (step == 0) return false;
                    p += step;
                }
            }
            return false;
        }

        private bool ParseI64(out long result)
        {
            result = 0;
            byte[] d = _d;
            int n = d.Length;
            int p = _pos;
            bool neg = false;
            if (p < n && d[p] == (byte)'-') { neg = true; p++; }
            if (p >= n) return false;
            ulong acc = 0;
            if (d[p] == (byte)'0')
            {
                p++;
                if (p < n && d[p] >= (byte)'0' && d[p] <= (byte)'9') return false;
            }
            else if (d[p] >= (byte)'1' && d[p] <= (byte)'9')
            {
                ulong maxLast = neg ? 8ul : 7ul;
                while (p < n && d[p] >= (byte)'0' && d[p] <= (byte)'9')
                {
                    ulong digit = (ulong)(d[p] - (byte)'0');
                    if (acc > 922337203685477580ul || (acc == 922337203685477580ul && digit > maxLast)) return false;
                    acc = acc * 10ul + digit;
                    p++;
                }
            }
            else return false;
            if (p < n && (d[p] == (byte)'.' || d[p] == (byte)'e' || d[p] == (byte)'E')) return false;
            _pos = p;
            result = neg ? unchecked((long)(0ul - acc)) : unchecked((long)acc);
            return true;
        }

        private bool ParseBool(out bool result)
        {
            result = false;
            SkipWs();
            if (_pos >= _d.Length) return false;
            if (_d[_pos] == (byte)'t')
            {
                if (!ExpectLit("true"u8)) return false;
                result = true;
                return true;
            }
            if (_d[_pos] == (byte)'f')
            {
                if (!ExpectLit("false"u8)) return false;
                result = false;
                return true;
            }
            return false;
        }

        public JsonValue? ParseValue(int depth)
        {
            SkipWs();
            if (_pos >= _d.Length) return null;
            byte b = _d[_pos];
            if (b == (byte)'n') return ExpectLit("null"u8) ? JsonValue.NullInstance : null;
            if (b == (byte)'t') return ExpectLit("true"u8) ? JsonValue.TrueInstance : null;
            if (b == (byte)'f') return ExpectLit("false"u8) ? JsonValue.FalseInstance : null;
            if (b == (byte)'"')
            {
                return ParseString(out string s) ? new JsonValue { Kind = JsonKind.Str, StrVal = s } : null;
            }
            if (b == (byte)'-' || (b >= (byte)'0' && b <= (byte)'9'))
            {
                return ParseI64(out long v) ? new JsonValue { Kind = JsonKind.Int, IntVal = v } : null;
            }
            if (b == (byte)'[')
            {
                if (depth + 1 > MaxDepth) return null;
                _pos++;
                SkipWs();
                var arr = new List<JsonValue>();
                if (_pos < _d.Length && _d[_pos] == (byte)']') { _pos++; return new JsonValue { Kind = JsonKind.Arr, ArrVal = arr }; }
                while (true)
                {
                    var item = ParseValue(depth + 1);
                    if (item is null) return null;
                    arr.Add(item);
                    SkipWs();
                    if (_pos >= _d.Length) return null;
                    if (_d[_pos] == (byte)']') { _pos++; return new JsonValue { Kind = JsonKind.Arr, ArrVal = arr }; }
                    if (_d[_pos] != (byte)',') return null;
                    _pos++;
                }
            }
            if (b == (byte)'{')
            {
                if (depth + 1 > MaxDepth) return null;
                _pos++;
                SkipWs();
                var obj = new List<(string, JsonValue)>();
                if (_pos < _d.Length && _d[_pos] == (byte)'}') { _pos++; return new JsonValue { Kind = JsonKind.Obj, ObjVal = obj }; }
                while (true)
                {
                    SkipWs();
                    if (!ParseString(out string k)) return null;
                    SkipWs();
                    if (_pos >= _d.Length || _d[_pos] != (byte)':') return null;
                    _pos++;
                    var v = ParseValue(depth + 1);
                    if (v is null) return null;
                    obj.Add((k, v));
                    SkipWs();
                    if (_pos >= _d.Length) return null;
                    if (_d[_pos] == (byte)'}') { _pos++; return new JsonValue { Kind = JsonKind.Obj, ObjVal = obj }; }
                    if (_d[_pos] != (byte)',') return null;
                    _pos++;
                }
            }
            return null;
        }

        private bool SkipValue(int depth)
        {
            SkipWs();
            if (_pos >= _d.Length) return false;
            byte b = _d[_pos];
            if (b == (byte)'n') return ExpectLit("null"u8);
            if (b == (byte)'t') return ExpectLit("true"u8);
            if (b == (byte)'f') return ExpectLit("false"u8);
            if (b == (byte)'"') return SkipString();
            if (b == (byte)'-' || (b >= (byte)'0' && b <= (byte)'9')) return ParseI64(out _);
            if (b == (byte)'[')
            {
                if (depth + 1 > MaxDepth) return false;
                _pos++;
                SkipWs();
                if (_pos < _d.Length && _d[_pos] == (byte)']') { _pos++; return true; }
                while (true)
                {
                    if (!SkipValue(depth + 1)) return false;
                    SkipWs();
                    if (_pos >= _d.Length) return false;
                    if (_d[_pos] == (byte)']') { _pos++; return true; }
                    if (_d[_pos] != (byte)',') return false;
                    _pos++;
                }
            }
            if (b == (byte)'{')
            {
                if (depth + 1 > MaxDepth) return false;
                _pos++;
                SkipWs();
                if (_pos < _d.Length && _d[_pos] == (byte)'}') { _pos++; return true; }
                while (true)
                {
                    SkipWs();
                    if (!SkipString()) return false;
                    SkipWs();
                    if (_pos >= _d.Length || _d[_pos] != (byte)':') return false;
                    _pos++;
                    if (!SkipValue(depth + 1)) return false;
                    SkipWs();
                    if (_pos >= _d.Length) return false;
                    if (_d[_pos] == (byte)'}') { _pos++; return true; }
                    if (_d[_pos] != (byte)',') return false;
                    _pos++;
                }
            }
            return false;
        }

        private Customer? DecodeCustomer(int depth)
        {
            SkipWs();
            if (_pos >= _d.Length || _d[_pos] != (byte)'{' || depth + 1 > MaxDepth) return null;
            _pos++;
            SkipWs();
            if (_pos < _d.Length && _d[_pos] == (byte)'}') return null;
            var c = new Customer();
            uint mask = 0;
            while (true)
            {
                SkipWs();
                if (!ParseString(out string k)) return null;
                SkipWs();
                if (_pos >= _d.Length || _d[_pos] != (byte)':') return null;
                _pos++;
                SkipWs();
                if (k == "id") { if (!ParseI64(out c.Id)) return null; mask |= 1; }
                else if (k == "name") { if (!ParseString(out c.Name)) return null; mask |= 2; }
                else if (k == "email") { if (!ParseString(out c.Email)) return null; mask |= 4; }
                else { if (!SkipValue(depth + 1)) return null; }
                SkipWs();
                if (_pos >= _d.Length) return null;
                if (_d[_pos] == (byte)'}') { _pos++; return mask == 7 ? c : null; }
                if (_d[_pos] != (byte)',') return null;
                _pos++;
            }
        }

        private Item? DecodeItem(int depth)
        {
            SkipWs();
            if (_pos >= _d.Length || _d[_pos] != (byte)'{' || depth + 1 > MaxDepth) return null;
            _pos++;
            SkipWs();
            if (_pos < _d.Length && _d[_pos] == (byte)'}') return null;
            var it = new Item();
            uint mask = 0;
            while (true)
            {
                SkipWs();
                if (!ParseString(out string k)) return null;
                SkipWs();
                if (_pos >= _d.Length || _d[_pos] != (byte)':') return null;
                _pos++;
                SkipWs();
                if (k == "sku") { if (!ParseString(out it.Sku)) return null; mask |= 1; }
                else if (k == "title") { if (!ParseString(out it.Title)) return null; mask |= 2; }
                else if (k == "qty") { if (!ParseI64(out it.Qty)) return null; mask |= 4; }
                else if (k == "unit_price") { if (!ParseI64(out it.UnitPrice)) return null; mask |= 8; }
                else { if (!SkipValue(depth + 1)) return null; }
                SkipWs();
                if (_pos >= _d.Length) return null;
                if (_d[_pos] == (byte)'}') { _pos++; return mask == 15 ? it : null; }
                if (_d[_pos] != (byte)',') return null;
                _pos++;
            }
        }

        private List<Item>? DecodeItems(int depth)
        {
            SkipWs();
            if (_pos >= _d.Length || _d[_pos] != (byte)'[' || depth + 1 > MaxDepth) return null;
            _pos++;
            SkipWs();
            var items = new List<Item>(4);
            if (_pos < _d.Length && _d[_pos] == (byte)']') { _pos++; return items; }
            while (true)
            {
                var it = DecodeItem(depth + 1);
                if (it is null) return null;
                items.Add(it);
                SkipWs();
                if (_pos >= _d.Length) return null;
                if (_d[_pos] == (byte)']') { _pos++; return items; }
                if (_d[_pos] != (byte)',') return null;
                _pos++;
            }
        }

        private List<string>? DecodeTags(int depth)
        {
            SkipWs();
            if (_pos >= _d.Length || _d[_pos] != (byte)'[' || depth + 1 > MaxDepth) return null;
            _pos++;
            SkipWs();
            var tags = new List<string>(4);
            if (_pos < _d.Length && _d[_pos] == (byte)']') { _pos++; return tags; }
            while (true)
            {
                SkipWs();
                if (!ParseString(out string s)) return null;
                tags.Add(s);
                SkipWs();
                if (_pos >= _d.Length) return null;
                if (_d[_pos] == (byte)']') { _pos++; return tags; }
                if (_d[_pos] != (byte)',') return null;
                _pos++;
            }
        }

        private Order? DecodeOrder(int depth)
        {
            SkipWs();
            if (_pos >= _d.Length || _d[_pos] != (byte)'{' || depth + 1 > MaxDepth) return null;
            _pos++;
            SkipWs();
            if (_pos < _d.Length && _d[_pos] == (byte)'}') return null;
            var o = new Order();
            uint mask = 0;
            while (true)
            {
                SkipWs();
                if (!ParseString(out string k)) return null;
                SkipWs();
                if (_pos >= _d.Length || _d[_pos] != (byte)':') return null;
                _pos++;
                SkipWs();
                if (k == "id") { if (!ParseI64(out o.Id)) return null; mask |= 1; }
                else if (k == "customer") { var c = DecodeCustomer(depth + 1); if (c is null) return null; o.Customer = c; mask |= 2; }
                else if (k == "items") { var its = DecodeItems(depth + 1); if (its is null) return null; o.Items = its; mask |= 4; }
                else if (k == "status") { if (!ParseString(out o.Status)) return null; mask |= 8; }
                else if (k == "note") { if (!ParseString(out o.Note)) return null; mask |= 16; }
                else if (k == "created_at") { if (!ParseI64(out o.CreatedAt)) return null; mask |= 32; }
                else if (k == "paid") { if (!ParseBool(out o.Paid)) return null; mask |= 64; }
                else if (k == "coupon")
                {
                    if (_pos < _d.Length && _d[_pos] == (byte)'n')
                    {
                        if (!ExpectLit("null"u8)) return null;
                        o.Coupon = null;
                    }
                    else
                    {
                        if (!ParseString(out string s)) return null;
                        o.Coupon = s;
                    }
                    mask |= 128;
                }
                else if (k == "tags") { var ts = DecodeTags(depth + 1); if (ts is null) return null; o.Tags = ts; mask |= 256; }
                else { if (!SkipValue(depth + 1)) return null; }
                SkipWs();
                if (_pos >= _d.Length) return null;
                if (_d[_pos] == (byte)'}') { _pos++; return mask == 511 ? o : null; }
                if (_d[_pos] != (byte)',') return null;
                _pos++;
            }
        }

        public List<Order>? DecodeOrders()
        {
            SkipWs();
            if (_pos >= _d.Length || _d[_pos] != (byte)'[') return null;
            _pos++;
            SkipWs();
            var orders = new List<Order>(64);
            if (_pos < _d.Length && _d[_pos] == (byte)']')
            {
                _pos++;
                SkipWs();
                return Eof ? orders : null;
            }
            while (true)
            {
                var o = DecodeOrder(1);
                if (o is null) return null;
                orders.Add(o);
                SkipWs();
                if (_pos >= _d.Length) return null;
                if (_d[_pos] == (byte)']')
                {
                    _pos++;
                    SkipWs();
                    return Eof ? orders : null;
                }
                if (_d[_pos] != (byte)',') return null;
                _pos++;
            }
        }
    }

    public static JsonValue? Parse(byte[] data)
    {
        var p = new Parser(data);
        var v = p.ParseValue(0);
        if (v is null) return null;
        p.SkipWs();
        return p.Eof ? v : null;
    }

    public static List<Order>? DecodeOrders(byte[] data)
    {
        var p = new Parser(data);
        return p.DecodeOrders();
    }

    private static void AppendStr(StringBuilder sb, string s)
    {
        const string Hex = "0123456789abcdef";
        sb.Append('"');
        int run = 0;
        for (int i = 0; i < s.Length; i++)
        {
            char c = s[i];
            if (c == '"' || c == '\\' || c < 0x20)
            {
                if (i > run) sb.Append(s, run, i - run);
                if (c == '"') sb.Append("\\\"");
                else if (c == '\\') sb.Append("\\\\");
                else if (c == '\b') sb.Append("\\b");
                else if (c == '\f') sb.Append("\\f");
                else if (c == '\n') sb.Append("\\n");
                else if (c == '\r') sb.Append("\\r");
                else if (c == '\t') sb.Append("\\t");
                else
                {
                    sb.Append("\\u00");
                    sb.Append(Hex[(c >> 4) & 0xf]);
                    sb.Append(Hex[c & 0xf]);
                }
                run = i + 1;
            }
        }
        if (s.Length > run) sb.Append(s, run, s.Length - run);
        sb.Append('"');
    }

    private static void EncodeValueInto(StringBuilder sb, JsonValue v)
    {
        switch (v.Kind)
        {
            case JsonKind.Null: sb.Append("null"); break;
            case JsonKind.Bool: sb.Append(v.BoolVal ? "true" : "false"); break;
            case JsonKind.Int: sb.Append(v.IntVal); break;
            case JsonKind.Str: AppendStr(sb, v.StrVal!); break;
            case JsonKind.Arr:
                sb.Append('[');
                for (int i = 0; i < v.ArrVal!.Count; i++)
                {
                    if (i > 0) sb.Append(',');
                    EncodeValueInto(sb, v.ArrVal[i]);
                }
                sb.Append(']');
                break;
            case JsonKind.Obj:
                sb.Append('{');
                for (int i = 0; i < v.ObjVal!.Count; i++)
                {
                    if (i > 0) sb.Append(',');
                    AppendStr(sb, v.ObjVal[i].Key);
                    sb.Append(':');
                    EncodeValueInto(sb, v.ObjVal[i].Val);
                }
                sb.Append('}');
                break;
        }
    }

    public static byte[] EncodeValue(JsonValue v)
    {
        var sb = new StringBuilder(64);
        EncodeValueInto(sb, v);
        return StrictUtf8.GetBytes(sb.ToString());
    }

    public static byte[] EncodeOrders(List<Order> orders)
    {
        var sb = new StringBuilder(orders.Count * 460 + 16);
        sb.Append('[');
        for (int i = 0; i < orders.Count; i++)
        {
            if (i > 0) sb.Append(',');
            Order o = orders[i];
            sb.Append("{\"id\":");
            sb.Append(o.Id);
            sb.Append(",\"customer\":{\"id\":");
            sb.Append(o.Customer.Id);
            sb.Append(",\"name\":");
            AppendStr(sb, o.Customer.Name);
            sb.Append(",\"email\":");
            AppendStr(sb, o.Customer.Email);
            sb.Append("},\"items\":[");
            for (int j = 0; j < o.Items.Count; j++)
            {
                if (j > 0) sb.Append(',');
                Item it = o.Items[j];
                sb.Append("{\"sku\":");
                AppendStr(sb, it.Sku);
                sb.Append(",\"title\":");
                AppendStr(sb, it.Title);
                sb.Append(",\"qty\":");
                sb.Append(it.Qty);
                sb.Append(",\"unit_price\":");
                sb.Append(it.UnitPrice);
                sb.Append('}');
            }
            sb.Append("],\"status\":");
            AppendStr(sb, o.Status);
            sb.Append(",\"note\":");
            AppendStr(sb, o.Note);
            sb.Append(",\"created_at\":");
            sb.Append(o.CreatedAt);
            sb.Append(",\"paid\":");
            sb.Append(o.Paid ? "true" : "false");
            sb.Append(",\"coupon\":");
            if (o.Coupon is not null) AppendStr(sb, o.Coupon);
            else sb.Append("null");
            sb.Append(",\"tags\":[");
            for (int j = 0; j < o.Tags.Count; j++)
            {
                if (j > 0) sb.Append(',');
                AppendStr(sb, o.Tags[j]);
            }
            sb.Append("]}");
        }
        sb.Append(']');
        return StrictUtf8.GetBytes(sb.ToString());
    }

    private static void HashValueWalk(JsonValue v, ref int nodes, ref uint h)
    {
        nodes++;
        switch (v.Kind)
        {
            case JsonKind.Null: h = Fnv1aStep(h, 1u); break;
            case JsonKind.Bool: h = Fnv1aStep(h, v.BoolVal ? 3u : 2u); break;
            case JsonKind.Int: h = Fnv1aI64(Fnv1aStep(h, 4u), v.IntVal); break;
            case JsonKind.Str: h = Fnv1aStr(Fnv1aStep(h, 5u), v.StrVal!); break;
            case JsonKind.Arr:
                h = Fnv1aStep(Fnv1aStep(h, 6u), (uint)v.ArrVal!.Count);
                for (int i = 0; i < v.ArrVal.Count; i++) HashValueWalk(v.ArrVal[i], ref nodes, ref h);
                break;
            case JsonKind.Obj:
                h = Fnv1aStep(Fnv1aStep(h, 7u), (uint)v.ObjVal!.Count);
                for (int i = 0; i < v.ObjVal.Count; i++)
                {
                    h = Fnv1aStr(h, v.ObjVal[i].Key);
                    HashValueWalk(v.ObjVal[i].Val, ref nodes, ref h);
                }
                break;
        }
    }

    public static (int Nodes, uint Checksum) HashValue(JsonValue v)
    {
        int nodes = 0;
        uint h = FnvOffset;
        HashValueWalk(v, ref nodes, ref h);
        return (nodes, h);
    }

    public static uint HashOrders(List<Order> orders)
    {
        uint h = Fnv1aStep(FnvOffset, (uint)orders.Count);
        for (int i = 0; i < orders.Count; i++)
        {
            Order o = orders[i];
            h = Fnv1aI64(h, o.Id);
            h = Fnv1aI64(h, o.Customer.Id);
            h = Fnv1aStr(h, o.Customer.Name);
            h = Fnv1aStr(h, o.Customer.Email);
            h = Fnv1aStep(h, (uint)o.Items.Count);
            for (int j = 0; j < o.Items.Count; j++)
            {
                Item it = o.Items[j];
                h = Fnv1aStr(h, it.Sku);
                h = Fnv1aStr(h, it.Title);
                h = Fnv1aI64(h, it.Qty);
                h = Fnv1aI64(h, it.UnitPrice);
            }
            h = Fnv1aStr(h, o.Status);
            h = Fnv1aStr(h, o.Note);
            h = Fnv1aI64(h, o.CreatedAt);
            h = Fnv1aStep(h, o.Paid ? 1u : 0u);
            if (o.Coupon is not null)
            {
                h = Fnv1aStep(h, 1u);
                h = Fnv1aStr(h, o.Coupon);
            }
            else h = Fnv1aStep(h, 0u);
            h = Fnv1aStep(h, (uint)o.Tags.Count);
            for (int j = 0; j < o.Tags.Count; j++) h = Fnv1aStr(h, o.Tags[j]);
        }
        return h;
    }

    public static uint HashBytes(byte[] bs) => Fnv1aBytes(FnvOffset, bs);
}

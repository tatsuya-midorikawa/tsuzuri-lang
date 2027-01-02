using System.Diagnostics;
using System.Globalization;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace JsonLibBench;

public sealed class Customer
{
    [JsonPropertyName("id")] public long Id { get; set; }
    [JsonPropertyName("name")] public string Name { get; set; } = "";
    [JsonPropertyName("email")] public string Email { get; set; } = "";
}

public sealed class Item
{
    [JsonPropertyName("sku")] public string Sku { get; set; } = "";
    [JsonPropertyName("title")] public string Title { get; set; } = "";
    [JsonPropertyName("qty")] public long Qty { get; set; }
    [JsonPropertyName("unit_price")] public double UnitPrice { get; set; }
}

public sealed class Order
{
    [JsonPropertyName("id")] public long Id { get; set; }
    [JsonPropertyName("customer")] public Customer Customer { get; set; } = new();
    [JsonPropertyName("items")] public List<Item> Items { get; set; } = new();
    [JsonPropertyName("status")] public string Status { get; set; } = "";
    [JsonPropertyName("note")] public string Note { get; set; } = "";
    [JsonPropertyName("created_at")] public long CreatedAt { get; set; }
    [JsonPropertyName("paid")] public bool Paid { get; set; }
    [JsonPropertyName("coupon")] public string? Coupon { get; set; }
    [JsonPropertyName("tags")] public List<string> Tags { get; set; } = new();
}

public sealed class DupProbe
{
    [JsonPropertyName("a")] public long A { get; set; }
}

[JsonSerializable(typeof(List<Order>))]
[JsonSerializable(typeof(DupProbe))]
[JsonSerializable(typeof(long))]
internal partial class OrderJsonContext : JsonSerializerContext
{
}

public static class Program
{
    private const uint FnvOffset = 2166136261u;
    private const uint FnvPrime = 16777619u;
    private static readonly UTF8Encoding Utf8 = new(false, false);
    private static volatile int _sink;

    private static uint Fnv1aStep(uint h, uint v) => unchecked((h ^ v) * FnvPrime);

    private static uint Fnv1aU64(uint h, ulong u)
    {
        h = Fnv1aStep(h, (uint)(u & 0xfffffffful));
        return Fnv1aStep(h, (uint)((u >> 32) & 0xfffffffful));
    }

    private static uint Fnv1aStr(uint h, string s)
    {
        byte[] bs = Utf8.GetBytes(s);
        h = Fnv1aStep(h, (uint)bs.Length);
        for (int i = 0; i < bs.Length; i++) h = Fnv1aStep(h, bs[i]);
        return h;
    }

    private static void VisitElement(JsonElement el, ref int nodes, ref double numSum, ref long strBytes)
    {
        nodes++;
        switch (el.ValueKind)
        {
            case JsonValueKind.Number:
                numSum += el.GetDouble();
                break;
            case JsonValueKind.String:
                strBytes += Utf8.GetByteCount(el.GetString()!);
                break;
            case JsonValueKind.Array:
                foreach (JsonElement item in el.EnumerateArray())
                {
                    VisitElement(item, ref nodes, ref numSum, ref strBytes);
                }
                break;
            case JsonValueKind.Object:
                foreach (JsonProperty prop in el.EnumerateObject())
                {
                    strBytes += Utf8.GetByteCount(prop.Name);
                    VisitElement(prop.Value, ref nodes, ref numSum, ref strBytes);
                }
                break;
        }
    }

    private static uint HashOrders(List<Order> orders)
    {
        uint h = Fnv1aStep(FnvOffset, (uint)orders.Count);
        for (int i = 0; i < orders.Count; i++)
        {
            Order o = orders[i];
            h = Fnv1aU64(h, unchecked((ulong)o.Id));
            h = Fnv1aU64(h, unchecked((ulong)o.Customer.Id));
            h = Fnv1aStr(h, o.Customer.Name);
            h = Fnv1aStr(h, o.Customer.Email);
            h = Fnv1aStep(h, (uint)o.Items.Count);
            for (int j = 0; j < o.Items.Count; j++)
            {
                Item it = o.Items[j];
                h = Fnv1aStr(h, it.Sku);
                h = Fnv1aStr(h, it.Title);
                h = Fnv1aU64(h, unchecked((ulong)it.Qty));
                h = Fnv1aU64(h, BitConverter.DoubleToUInt64Bits(it.UnitPrice));
            }
            h = Fnv1aStr(h, o.Status);
            h = Fnv1aStr(h, o.Note);
            h = Fnv1aU64(h, unchecked((ulong)o.CreatedAt));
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

    private static int RunProbe()
    {
        string pUtf8 = "error";
        try
        {
            using var doc = JsonDocument.Parse(new byte[] { (byte)'"', 0xff, 0xfe, (byte)'"' });
            string? s = doc.RootElement.GetString();
            pUtf8 = s is not null && s.Contains('\ufffd') ? "replaced_fffd" : "accepted";
        }
        catch { pUtf8 = "error"; }

        string pSur = "error";
        try
        {
            using var doc = JsonDocument.Parse("\"\\ud800\""u8.ToArray());
            string? s = doc.RootElement.GetString();
            pSur = s is not null && s.Contains('\ufffd') ? "replaced_fffd" : "accepted";
        }
        catch { pSur = "error"; }

        string pMax = "error";
        try
        {
            long v = JsonSerializer.Deserialize("9223372036854775807"u8, OrderJsonContext.Default.Int64);
            pMax = $"ok:{v}";
        }
        catch { pMax = "error"; }

        string ovfTree = "error";
        try
        {
            using var doc = JsonDocument.Parse("9223372036854775808"u8.ToArray());
            _ = doc.RootElement.GetDouble();
            ovfTree = "ok(f64)";
        }
        catch { ovfTree = "error"; }

        string ovfTyped = "error";
        try
        {
            _ = JsonSerializer.Deserialize("9223372036854775808"u8, OrderJsonContext.Default.Int64);
            ovfTyped = "ok";
        }
        catch { ovfTyped = "error"; }

        string pD257 = "error";
        try
        {
            byte[] d257 = Encoding.ASCII.GetBytes(new string('[', 257) + new string(']', 257));
            using var doc = JsonDocument.Parse(d257);
            pD257 = "ok";
        }
        catch { pD257 = "error"; }

        string dupTree = "error";
        try
        {
            using var doc = JsonDocument.Parse("{\"a\":1,\"a\":2}"u8.ToArray());
            int cnt = 0;
            long last = 0;
            foreach (var p in doc.RootElement.EnumerateObject()) { cnt++; last = p.Value.GetInt64(); }
            dupTree = cnt == 2 ? $"keep({cnt},last:{last})" : $"last:{last}";
        }
        catch { dupTree = "error"; }

        string dupTyped = "error";
        try
        {
            var dp = JsonSerializer.Deserialize("{\"a\":1,\"a\":2}"u8, OrderJsonContext.Default.DupProbe);
            dupTyped = $"last:{dp!.A}";
        }
        catch { dupTyped = "error"; }

        Console.WriteLine(
            $"{{\"invalid_utf8\":\"{pUtf8}\",\"lone_surrogate\":\"{pSur}\",\"i64_max\":\"{pMax}\",\"i64_overflow\":\"tree:{ovfTree} typed_i64:{ovfTyped}\",\"depth_257\":\"{pD257}\",\"duplicate_keys\":\"tree:{dupTree} typed:{dupTyped}\"}}"
        );
        return 0;
    }

    private static string FormatMs(double[] vals)
    {
        var sb = new StringBuilder();
        sb.Append('[');
        for (int i = 0; i < vals.Length; i++)
        {
            if (i > 0) sb.Append(',');
            sb.Append(vals[i].ToString("F6", CultureInfo.InvariantCulture));
        }
        sb.Append(']');
        return sb.ToString();
    }

    public static int Main(string[] args)
    {
        if (args.Length < 1) return 2;
        if (args[0] == "probe") return RunProbe();
        if (args[0] != "bench" || args.Length != 4) return 2;

        byte[] corpus = File.ReadAllBytes(args[1]);
        int warmups = int.Parse(args[2], CultureInfo.InvariantCulture);
        int samples = int.Parse(args[3], CultureInfo.InvariantCulture);
        double[] tVisit = new double[samples];
        double[] tDecode = new double[samples];
        double[] tEncode = new double[samples];
        double tickToMs = 1000.0 / Stopwatch.Frequency;

        int nodeCount = 0;
        double numSum = 0.0;
        long strBytes = 0;
        for (int i = -warmups; i < samples; i++)
        {
            long t0 = Stopwatch.GetTimestamp();
            int nc = 0;
            double ns = 0.0;
            long sb = 0;
            using (JsonDocument doc = JsonDocument.Parse(corpus))
            {
                VisitElement(doc.RootElement, ref nc, ref ns, ref sb);
            }
            long t1 = Stopwatch.GetTimestamp();
            _sink ^= nc ^ (int)sb;
            nodeCount = nc;
            numSum = ns;
            strBytes = sb;
            if (i >= 0) tVisit[i] = (t1 - t0) * tickToMs;
        }

        List<Order>? lastOrders = null;
        for (int i = -warmups; i < samples; i++)
        {
            long t0 = Stopwatch.GetTimestamp();
            var ords = JsonSerializer.Deserialize(corpus, OrderJsonContext.Default.ListOrder);
            long t1 = Stopwatch.GetTimestamp();
            if (ords is null) return 1;
            _sink ^= ords.Count;
            lastOrders = ords;
            if (i >= 0) tDecode[i] = (t1 - t0) * tickToMs;
        }
        int orderCount = lastOrders!.Count;
        uint typedCsum = HashOrders(lastOrders);

        byte[] lastEnc = Array.Empty<byte>();
        for (int i = -warmups; i < samples; i++)
        {
            long t0 = Stopwatch.GetTimestamp();
            var enc = JsonSerializer.SerializeToUtf8Bytes(lastOrders, OrderJsonContext.Default.ListOrder);
            long t1 = Stopwatch.GetTimestamp();
            _sink ^= enc.Length;
            lastEnc = enc;
            if (i >= 0) tEncode[i] = (t1 - t0) * tickToMs;
        }
        var rtOrders = JsonSerializer.Deserialize(lastEnc, OrderJsonContext.Default.ListOrder)!;
        uint rtCsum = HashOrders(rtOrders);

        Console.WriteLine(
            $"{{\"raw_bytes\":{corpus.Length},\"node_count\":{nodeCount},\"num_sum\":{numSum.ToString("G17", CultureInfo.InvariantCulture)},\"str_bytes\":{strBytes},\"order_count\":{orderCount},\"typed_checksum\":{typedCsum},\"roundtrip_checksum\":{rtCsum},\"encoded_bytes\":{lastEnc.Length},\"tree_visit_ms\":{FormatMs(tVisit)},\"typed_decode_ms\":{FormatMs(tDecode)},\"typed_encode_ms\":{FormatMs(tEncode)}}}"
        );
        return 0;
    }
}

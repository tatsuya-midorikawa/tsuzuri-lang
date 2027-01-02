using System.Diagnostics;
using System.Globalization;
using System.Text;

namespace JsonBench;

public static class Program
{
    private static volatile int _sink;

    private static int ReadUintUntil(byte[] buf, ref int pos, byte delim)
    {
        int v = 0;
        while (pos < buf.Length && buf[pos] != delim)
        {
            v = v * 10 + (buf[pos] - (byte)'0');
            pos++;
        }
        if (pos < buf.Length) pos++;
        return v;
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

        if (args[0] == "check")
        {
            if (args.Length != 3) return 2;
            byte[] bundle = File.ReadAllBytes(args[1]);
            int pos = 0;
            int count = ReadUintUntil(bundle, ref pos, (byte)'\n');
            using var ms = new MemoryStream(bundle.Length + 256);
            byte[] okPfx = "OK "u8.ToArray();
            byte[] errLine = "ERR\n"u8.ToArray();
            for (int i = 0; i < count; i++)
            {
                bool isParse = bundle[pos] == (byte)'p';
                while (pos < bundle.Length && bundle[pos] != (byte)' ') pos++;
                pos++;
                int clen = ReadUintUntil(bundle, ref pos, (byte)'\n');
                byte[] slice = new byte[clen];
                if (clen > 0) Buffer.BlockCopy(bundle, pos, slice, 0, clen);
                pos += clen + 1;
                if (isParse)
                {
                    var v = JsonEngine.Parse(slice);
                    if (v is not null)
                    {
                        ms.Write(okPfx);
                        ms.Write(JsonEngine.EncodeValue(v));
                        ms.WriteByte((byte)'\n');
                    }
                    else ms.Write(errLine);
                }
                else
                {
                    var ords = JsonEngine.DecodeOrders(slice);
                    if (ords is not null)
                    {
                        ms.Write(okPfx);
                        ms.Write(JsonEngine.EncodeOrders(ords));
                        ms.WriteByte((byte)'\n');
                    }
                    else ms.Write(errLine);
                }
            }
            File.WriteAllBytes(args[2], ms.ToArray());
            return 0;
        }

        if (args[0] == "rss")
        {
            if (args.Length != 4) return 2;
            byte[] corpus = File.ReadAllBytes(args[2]);
            int expected = int.Parse(args[3], CultureInfo.InvariantCulture);
            if (args[1] == "parse")
            {
                var tree = JsonEngine.Parse(corpus);
                if (tree is null) return 1;
                var (nc, h) = JsonEngine.HashValue(tree);
                _sink = unchecked((int)h);
                return nc == expected ? 0 : 1;
            }
            else
            {
                var ords = JsonEngine.DecodeOrders(corpus);
                if (ords is null) return 1;
                _sink = unchecked((int)JsonEngine.HashOrders(ords));
                return ords.Count == expected ? 0 : 1;
            }
        }

        if (args[0] == "bench")
        {
            if (args.Length != 4) return 2;
            byte[] corpus = File.ReadAllBytes(args[1]);
            int warmups = int.Parse(args[2], CultureInfo.InvariantCulture);
            int samples = int.Parse(args[3], CultureInfo.InvariantCulture);
            double[] tParse = new double[samples];
            double[] tDecode = new double[samples];
            double[] tEncode = new double[samples];
            double tickToMs = 1000.0 / Stopwatch.Frequency;

            JsonValue? lastTree = null;
            for (int i = -warmups; i < samples; i++)
            {
                long t0 = Stopwatch.GetTimestamp();
                var tree = JsonEngine.Parse(corpus);
                long t1 = Stopwatch.GetTimestamp();
                if (tree is null) return 1;
                _sink ^= tree.ArrVal?.Count ?? 1;
                lastTree = tree;
                if (i >= 0) tParse[i] = (t1 - t0) * tickToMs;
            }
            var (nodeCount, parseCsum) = JsonEngine.HashValue(lastTree!);
            lastTree = null;

            List<Order>? lastOrders = null;
            for (int i = -warmups; i < samples; i++)
            {
                long t0 = Stopwatch.GetTimestamp();
                var ords = JsonEngine.DecodeOrders(corpus);
                long t1 = Stopwatch.GetTimestamp();
                if (ords is null) return 1;
                _sink ^= ords.Count;
                lastOrders = ords;
                if (i >= 0) tDecode[i] = (t1 - t0) * tickToMs;
            }
            int orderCount = lastOrders!.Count;
            uint decodeCsum = JsonEngine.HashOrders(lastOrders);

            byte[] lastEnc = Array.Empty<byte>();
            for (int i = -warmups; i < samples; i++)
            {
                long t0 = Stopwatch.GetTimestamp();
                var enc = JsonEngine.EncodeOrders(lastOrders);
                long t1 = Stopwatch.GetTimestamp();
                _sink ^= enc.Length;
                lastEnc = enc;
                if (i >= 0) tEncode[i] = (t1 - t0) * tickToMs;
            }
            uint encodeCsum = JsonEngine.HashBytes(lastEnc);

            Console.WriteLine(
                $"{{\"raw_bytes\":{corpus.Length},\"node_count\":{nodeCount},\"parse_checksum\":{parseCsum},\"order_count\":{orderCount},\"decode_checksum\":{decodeCsum},\"encoded_bytes\":{lastEnc.Length},\"encode_checksum\":{encodeCsum},\"parse_ms\":{FormatMs(tParse)},\"decode_ms\":{FormatMs(tDecode)},\"encode_ms\":{FormatMs(tEncode)}}}"
            );
            return 0;
        }

        return 2;
    }
}

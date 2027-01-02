using System.Buffers.Binary;
using System.Diagnostics;
using System.Globalization;
using System.Text;

namespace BpTreeBench;

public static class Program
{
    private static volatile int _sink;

    private static (long[] Keys, long[] Vals) DecodeRecords(byte[] buf)
    {
        int n = buf.Length / 16;
        long[] keys = new long[n];
        long[] vals = new long[n];
        for (int i = 0; i < n; i++)
        {
            int o = i * 16;
            keys[i] = BinaryPrimitives.ReadInt64LittleEndian(buf.AsSpan(o, 8));
            vals[i] = BinaryPrimitives.ReadInt64LittleEndian(buf.AsSpan(o + 8, 8));
        }
        return (keys, vals);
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
            string[] lines = File.ReadAllLines(args[1]);
            int count = int.Parse(lines[0].Trim(), CultureInfo.InvariantCulture);
            var sb = new StringBuilder();
            for (int c = 0; c < count; c++)
            {
                var tree = new BpTree(64);
                uint opH = BpTree.FnvOffset;
                string[] toks = lines[c + 1].Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
                for (int i = 0; i < toks.Length;)
                {
                    string op = toks[i++];
                    if (op == "I")
                    {
                        long k = long.Parse(toks[i++], CultureInfo.InvariantCulture);
                        long v = long.Parse(toks[i++], CultureInfo.InvariantCulture);
                        tree.Insert(k, v);
                    }
                    else if (op == "R")
                    {
                        long a = long.Parse(toks[i++], CultureInfo.InvariantCulture);
                        long b = long.Parse(toks[i++], CultureInfo.InvariantCulture);
                        long step = long.Parse(toks[i++], CultureInfo.InvariantCulture);
                        if (step > 0) for (long k = a; k <= b; k += step) tree.Insert(k, k * 3 + 7);
                        else for (long k = a; k >= b; k += step) tree.Insert(k, k * 3 + 7);
                    }
                    else if (op == "D")
                    {
                        tree.Remove(long.Parse(toks[i++], CultureInfo.InvariantCulture));
                    }
                    else if (op == "DR")
                    {
                        long a = long.Parse(toks[i++], CultureInfo.InvariantCulture);
                        long b = long.Parse(toks[i++], CultureInfo.InvariantCulture);
                        long step = long.Parse(toks[i++], CultureInfo.InvariantCulture);
                        if (step > 0) for (long k = a; k <= b; k += step) tree.Remove(k);
                        else for (long k = a; k >= b; k += step) tree.Remove(k);
                    }
                    else if (op == "G")
                    {
                        long k = long.Parse(toks[i++], CultureInfo.InvariantCulture);
                        if (tree.TryLookup(k, out long v)) opH = BpTree.Fnv1aI64(BpTree.Fnv1aStep(opH, 1u), v);
                        else opH = BpTree.Fnv1aStep(opH, 0u);
                    }
                    else if (op == "S")
                    {
                        long k = long.Parse(toks[i++], CultureInfo.InvariantCulture);
                        int lim = int.Parse(toks[i++], CultureInfo.InvariantCulture);
                        uint sh = BpTree.FnvOffset;
                        int cnt = tree.ScanInto(k, lim, ref sh);
                        opH = BpTree.Fnv1aStep(BpTree.Fnv1aStep(opH, (uint)cnt), sh);
                    }
                }
                TreeStats st = tree.Stats();
                sb.Append($"{st.Count} {st.Leaves} {st.Height} {st.Checksum} {opH}\n");
            }
            File.WriteAllText(args[2], sb.ToString(), new UTF8Encoding(false));
            return 0;
        }

        if (args[0] == "rss")
        {
            if (args.Length != 4) return 2;
            byte[] corpus = File.ReadAllBytes(args[2]);
            int expected = int.Parse(args[3], CultureInfo.InvariantCulture);
            var (keys, vals) = DecodeRecords(corpus);
            var tree = new BpTree(keys.Length);
            for (int i = 0; i < keys.Length; i++) tree.Insert(keys[i], vals[i]);
            for (int i = 0; i < keys.Length; i += 2) tree.Remove(keys[i]);
            if (args[1] == "update")
            {
                TreeStats st = tree.Stats();
                _sink = unchecked((int)st.Checksum);
                return st.Leaves == expected ? 0 : 1;
            }
            else
            {
                var (sc, sh) = tree.RunScanBatch(keys);
                _sink = unchecked((int)sh);
                return sc == expected ? 0 : 1;
            }
        }

        if (args[0] == "bench")
        {
            if (args.Length != 4) return 2;
            byte[] corpus = File.ReadAllBytes(args[1]);
            int warmups = int.Parse(args[2], CultureInfo.InvariantCulture);
            int samples = int.Parse(args[3], CultureInfo.InvariantCulture);
            var (keys, vals) = DecodeRecords(corpus);

            var verify = new BpTree(keys.Length);
            for (int i = 0; i < keys.Length; i++) verify.Insert(keys[i], vals[i]);
            TreeStats insSt = verify.Stats();
            for (int i = 0; i < keys.Length; i += 2) verify.Remove(keys[i]);
            TreeStats delSt = verify.Stats();

            double[] tUpd = new double[samples];
            double[] tLkp = new double[samples];
            double[] tScn = new double[samples];
            double tickToMs = 1000.0 / Stopwatch.Frequency;

            for (int i = -warmups; i < samples; i++)
            {
                long t0 = Stopwatch.GetTimestamp();
                var tr = new BpTree(keys.Length);
                for (int k = 0; k < keys.Length; k++) tr.Insert(keys[k], vals[k]);
                for (int k = 0; k < keys.Length; k += 2) tr.Remove(keys[k]);
                long t1 = Stopwatch.GetTimestamp();
                _sink ^= tr.Size;
                if (i >= 0) tUpd[i] = (t1 - t0) * tickToMs;
            }

            int lkpMisses = 0;
            uint lkpCsum = 0;
            for (int i = -warmups; i < samples; i++)
            {
                long t0 = Stopwatch.GetTimestamp();
                var (m, h) = verify.RunLookupBatch(keys);
                long t1 = Stopwatch.GetTimestamp();
                lkpMisses = m;
                lkpCsum = h;
                _sink ^= m ^ unchecked((int)h);
                if (i >= 0) tLkp[i] = (t1 - t0) * tickToMs;
            }

            int scnCount = 0;
            uint scnCsum = 0;
            for (int i = -warmups; i < samples; i++)
            {
                long t0 = Stopwatch.GetTimestamp();
                var (c, h) = verify.RunScanBatch(keys);
                long t1 = Stopwatch.GetTimestamp();
                scnCount = c;
                scnCsum = h;
                _sink ^= c ^ unchecked((int)h);
                if (i >= 0) tScn[i] = (t1 - t0) * tickToMs;
            }

            Console.WriteLine(
                $"{{\"raw_bytes\":{corpus.Length},\"record_count\":{keys.Length},\"insert_count\":{insSt.Count},\"insert_leaves\":{insSt.Leaves},\"insert_height\":{insSt.Height},\"insert_checksum\":{insSt.Checksum},\"delete_count\":{delSt.Count},\"delete_leaves\":{delSt.Leaves},\"delete_height\":{delSt.Height},\"delete_checksum\":{delSt.Checksum},\"lookup_misses\":{lkpMisses},\"lookup_checksum\":{lkpCsum},\"scan_count\":{scnCount},\"scan_checksum\":{scnCsum},\"update_ms\":{FormatMs(tUpd)},\"lookup_ms\":{FormatMs(tLkp)},\"scan_ms\":{FormatMs(tScn)}}}"
            );
            return 0;
        }

        return 2;
    }
}

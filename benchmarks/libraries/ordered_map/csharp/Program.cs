using System.Diagnostics;
using System.Globalization;
using System.Text;

namespace OrderedMapBench;

public static class Program
{
    private const uint FnvOffset = 2166136261u;
    private const uint FnvPrime = 16777619u;
    private static volatile int _sink;

    private static ulong NextState(ulong state) =>
        unchecked(state * 6364136223846793005ul + 1442695040888963407ul);

    private static ulong FoldVal(ulong total, ulong value) =>
        unchecked(total * 31ul + value);

    private static uint Fnv1aStep(uint h, uint v) => unchecked((h ^ v) * FnvPrime);

    private static uint Fnv1aU64(uint h, ulong u)
    {
        h = Fnv1aStep(h, (uint)(u & 0xfffffffful));
        return Fnv1aStep(h, (uint)((u >> 32) & 0xfffffffful));
    }

    private static long[] RandomKeys(int size)
    {
        long[] keys = new long[size];
        ulong state = 88172645463325252ul;
        for (int i = 0; i < size; i++)
        {
            state = NextState(state);
            keys[i] = (long)(state >> 20);
        }
        return keys;
    }

    private static SortedDictionary<long, long> Filled(long[] keys)
    {
        var map = new SortedDictionary<long, long>();
        for (int i = 0; i < keys.Length; i++)
        {
            long k = keys[i];
            map[k] = k & 1023L;
        }
        return map;
    }

    private static uint AscHash(SortedDictionary<long, long> map)
    {
        uint h = FnvOffset;
        foreach (var kv in map)
        {
            h = Fnv1aU64(Fnv1aU64(h, unchecked((ulong)kv.Key)), unchecked((ulong)kv.Value));
        }
        return h;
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
        if (args.Length < 2) return 2;
        string cmd = args[0];
        int size = int.Parse(args[1], CultureInfo.InvariantCulture);

        if (cmd == "verify")
        {
            long[] keys = RandomKeys(size);
            var map = Filled(keys);
            int insLen = map.Count;
            uint insHash = AscHash(map);
            ulong lkpTotal = 0;
            for (int i = 0; i < keys.Length; i++)
            {
                lkpTotal = FoldVal(lkpTotal, map.TryGetValue(keys[i], out long v) ? (ulong)v : 0ul);
            }
            for (int i = 0; i < keys.Length; i += 2) map.Remove(keys[i]);
            int halfLen = map.Count;
            uint halfHash = AscHash(map);
            var asc = new SortedDictionary<long, long>();
            for (int i = 0; i < size; i++) asc[i] = 1;
            Console.WriteLine(
                $"{{\"size\":{size},\"insert_len\":{insLen},\"insert_hash\":{insHash},\"half_delete_len\":{halfLen},\"half_delete_hash\":{halfHash},\"lookup_checksum\":\"{lkpTotal}\",\"asc_len\":{asc.Count}}}"
            );
            return 0;
        }

        if (cmd == "insert_random")
        {
            long[] keys = RandomKeys(size);
            var map = Filled(keys);
            _sink = map.Count;
            return 0;
        }

        if (cmd == "lib-bench")
        {
            if (args.Length != 4) return 2;
            int warmups = int.Parse(args[2], CultureInfo.InvariantCulture);
            int samples = int.Parse(args[3], CultureInfo.InvariantCulture);
            long[] keys = RandomKeys(size);
            double[] tIns = new double[samples];
            double[] tLkp = new double[samples];
            double[] tRem = new double[samples];
            double[] tAsc = new double[samples];
            double tickToMs = 1000.0 / Stopwatch.Frequency;

            int insLen = 0;
            for (int i = -warmups; i < samples; i++)
            {
                long t0 = Stopwatch.GetTimestamp();
                var map = Filled(keys);
                long t1 = Stopwatch.GetTimestamp();
                insLen = map.Count;
                _sink ^= insLen;
                if (i >= 0) tIns[i] = (t1 - t0) * tickToMs;
            }

            var baseMap = Filled(keys);
            ulong lkpTotal = 0;
            for (int i = -warmups; i < samples; i++)
            {
                long t0 = Stopwatch.GetTimestamp();
                ulong total = 0;
                for (int k = 0; k < keys.Length; k++)
                {
                    total = FoldVal(total, baseMap.TryGetValue(keys[k], out long v) ? (ulong)v : 0ul);
                }
                long t1 = Stopwatch.GetTimestamp();
                lkpTotal = total;
                _sink ^= unchecked((int)total);
                if (i >= 0) tLkp[i] = (t1 - t0) * tickToMs;
            }

            int remLen = 0;
            for (int i = -warmups; i < samples; i++)
            {
                var map = Filled(keys);
                long t0 = Stopwatch.GetTimestamp();
                for (int k = 0; k < keys.Length; k++) map.Remove(keys[k]);
                long t1 = Stopwatch.GetTimestamp();
                remLen = map.Count;
                _sink ^= remLen;
                if (i >= 0) tRem[i] = (t1 - t0) * tickToMs;
            }

            int ascLen = 0;
            for (int i = -warmups; i < samples; i++)
            {
                long t0 = Stopwatch.GetTimestamp();
                var map = new SortedDictionary<long, long>();
                for (int k = 0; k < size; k++) map[k] = 1;
                long t1 = Stopwatch.GetTimestamp();
                ascLen = map.Count;
                _sink ^= ascLen;
                if (i >= 0) tAsc[i] = (t1 - t0) * tickToMs;
            }

            Console.WriteLine(
                $"{{\"size\":{size},\"insert_len\":{insLen},\"lookup_checksum\":\"{lkpTotal}\",\"remove_len\":{remLen},\"asc_len\":{ascLen},\"insert_random_ms\":{FormatMs(tIns)},\"lookup_random_ms\":{FormatMs(tLkp)},\"remove_random_ms\":{FormatMs(tRem)},\"insert_ascending_ms\":{FormatMs(tAsc)}}}"
            );
            return 0;
        }

        return 2;
    }
}

using System.Diagnostics;
using System.Globalization;
using System.Runtime.InteropServices;
using System.Threading.Channels;

namespace PipelineBench;

public static class Program
{
    private const int TransferCap = 1024;
    private const int ChunkCap = 64;
    private const int ChunkBytes = 65536;
    private const int ShardCount = 64;

    private readonly record struct Chunk(int Start, int End);

    private static long MixValue(long x) =>
        (x * 1664525L + 1013904223L) & 0x7fffffffL;

    private static long RunChannelTransfer(int workers, long count)
    {
        var jobs = Channel.CreateBounded<long>(TransferCap);
        var results = Channel.CreateBounded<long>(workers);
        var reader = jobs.Reader;
        var resWriter = results.Writer;
        var tasks = new Task[workers];

        for (int w = 0; w < workers; w++)
        {
            tasks[w] = Task.Run(async () =>
            {
                long acc = 0;
                while (await reader.WaitToReadAsync().ConfigureAwait(false))
                {
                    while (reader.TryRead(out long x))
                    {
                        acc += MixValue(x);
                    }
                }
                await resWriter.WriteAsync(acc).ConfigureAwait(false);
            });
        }

        var writer = jobs.Writer;
        for (long i = 0; i < count; i++)
        {
            if (!writer.TryWrite(i))
            {
                writer.WriteAsync(i).AsTask().GetAwaiter().GetResult();
            }
        }
        writer.Complete();

        var resReader = results.Reader;
        long total = 0;
        for (int w = 0; w < workers; w++)
        {
            total += resReader.ReadAsync().AsTask().GetAwaiter().GetResult();
        }
        Task.WaitAll(tasks);
        return total;
    }

    private static void SendChunks(byte[] data, ChannelWriter<Chunk> writer)
    {
        int len = data.Length;
        for (int pos = 0; pos < len;)
        {
            int end = pos + ChunkBytes;
            if (end >= len)
            {
                end = len;
            }
            else
            {
                while (end < len && data[end] != (byte)'\n')
                {
                    end++;
                }
                if (end < len)
                {
                    end++;
                }
            }
            var c = new Chunk(pos, end);
            if (!writer.TryWrite(c))
            {
                writer.WriteAsync(c).AsTask().GetAwaiter().GetResult();
            }
            pos = end;
        }
        writer.Complete();
    }

    private static (long Uid, long Amount, int Next) ParseLine(byte[] data, int pos, int end)
    {
        int i = pos;
        long uid = 0;
        while (i < end && data[i] != (byte)',')
        {
            uid = uid * 10 + (data[i] - (byte)'0');
            i++;
        }
        if (i < end) i++;
        while (i < end && data[i] != (byte)',')
        {
            i++;
        }
        if (i < end) i++;
        long amount = 0;
        while (i < end && data[i] != (byte)'\n')
        {
            amount = amount * 10 + (data[i] - (byte)'0');
            i++;
        }
        if (i < end) i++;
        return (uid, amount, i);
    }

    private static void ParseChunkLocal(byte[] data, int start, int end, Dictionary<long, long> table)
    {
        int i = start;
        while (i < end)
        {
            var (uid, amount, next) = ParseLine(data, i, end);
            ref long slot = ref CollectionsMarshal.GetValueRefOrAddDefault(table, uid, out _);
            slot += amount;
            i = next;
        }
    }

    private static long MapChecksum(Dictionary<long, long> table)
    {
        long total = 0;
        foreach (var kv in table)
        {
            total += (kv.Key + 1) * kv.Value;
        }
        return total;
    }

    private static long RunLogAggregate(int workers, byte[] data)
    {
        var jobs = Channel.CreateBounded<Chunk>(ChunkCap);
        var results = Channel.CreateBounded<Dictionary<long, long>>(workers);
        var reader = jobs.Reader;
        var resWriter = results.Writer;
        var tasks = new Task[workers];

        for (int w = 0; w < workers; w++)
        {
            tasks[w] = Task.Run(async () =>
            {
                var local = new Dictionary<long, long>();
                while (await reader.WaitToReadAsync().ConfigureAwait(false))
                {
                    while (reader.TryRead(out var c))
                    {
                        ParseChunkLocal(data, c.Start, c.End, local);
                    }
                }
                await resWriter.WriteAsync(local).ConfigureAwait(false);
            });
        }

        SendChunks(data, jobs.Writer);
        var resReader = results.Reader;
        var merged = resReader.ReadAsync().AsTask().GetAwaiter().GetResult();
        for (int w = 1; w < workers; w++)
        {
            var part = resReader.ReadAsync().AsTask().GetAwaiter().GetResult();
            foreach (var kv in part)
            {
                ref long slot = ref CollectionsMarshal.GetValueRefOrAddDefault(merged, kv.Key, out _);
                slot += kv.Value;
            }
        }
        Task.WaitAll(tasks);
        return MapChecksum(merged);
    }

    private static void ParseChunkShared(byte[] data, int start, int end, object[] locks, Dictionary<long, long>[] shards)
    {
        int i = start;
        while (i < end)
        {
            var (uid, amount, next) = ParseLine(data, i, end);
            int shardIdx = (int)(uid & 63);
            lock (locks[shardIdx])
            {
                ref long slot = ref CollectionsMarshal.GetValueRefOrAddDefault(shards[shardIdx], uid, out _);
                slot += amount;
            }
            i = next;
        }
    }

    private static long RunSharedTable(int workers, byte[] data)
    {
        var locks = new object[ShardCount];
        var shards = new Dictionary<long, long>[ShardCount];
        for (int i = 0; i < ShardCount; i++)
        {
            locks[i] = new object();
            shards[i] = new Dictionary<long, long>();
        }

        var jobs = Channel.CreateBounded<Chunk>(ChunkCap);
        var reader = jobs.Reader;
        var tasks = new Task[workers];

        for (int w = 0; w < workers; w++)
        {
            tasks[w] = Task.Run(async () =>
            {
                while (await reader.WaitToReadAsync().ConfigureAwait(false))
                {
                    while (reader.TryRead(out var c))
                    {
                        ParseChunkShared(data, c.Start, c.End, locks, shards);
                    }
                }
            });
        }

        SendChunks(data, jobs.Writer);
        Task.WaitAll(tasks);

        long total = 0;
        for (int i = 0; i < ShardCount; i++)
        {
            lock (locks[i])
            {
                total += MapChecksum(shards[i]);
            }
        }
        return total;
    }

    private static bool TryRunWorkload(string workload, int workers, long count, byte[] data, out long result)
    {
        switch (workload)
        {
            case "channel_transfer":
                result = RunChannelTransfer(workers, count);
                return true;
            case "log_aggregate":
                result = RunLogAggregate(workers, data);
                return true;
            case "shared_table":
                result = RunSharedTable(workers, data);
                return true;
            default:
                result = 0;
                return false;
        }
    }

    private static string FmtMs(double[] vals) =>
        "[" + string.Join(",", vals.Select(v => v.ToString("F6", CultureInfo.InvariantCulture))) + "]";

    public static int Main(string[] args)
    {
        if (args.Length < 1) return 2;
        switch (args[0])
        {
            case "once":
            {
                if (args.Length != 5) return 2;
                string workload = args[1];
                if (!int.TryParse(args[2], NumberStyles.Integer, CultureInfo.InvariantCulture, out int workers) || workers <= 0) return 2;
                if (!long.TryParse(args[4], NumberStyles.Integer, CultureInfo.InvariantCulture, out long expected)) return 2;
                long count = 0;
                byte[] data = Array.Empty<byte>();
                if (workload == "channel_transfer")
                {
                    if (!long.TryParse(args[3], NumberStyles.Integer, CultureInfo.InvariantCulture, out count)) return 2;
                }
                else
                {
                    data = File.ReadAllBytes(args[3]);
                }
                if (!TryRunWorkload(workload, workers, count, data, out long actual)) return 2;
                return actual == expected ? 0 : 1;
            }
            case "bench":
            {
                if (args.Length != 6) return 2;
                string workload = args[1];
                if (!int.TryParse(args[2], NumberStyles.Integer, CultureInfo.InvariantCulture, out int workers) || workers <= 0) return 2;
                if (!int.TryParse(args[4], NumberStyles.Integer, CultureInfo.InvariantCulture, out int warmups) || warmups < 0) return 2;
                if (!int.TryParse(args[5], NumberStyles.Integer, CultureInfo.InvariantCulture, out int samples) || samples <= 0) return 2;
                long count = 0;
                byte[] data = Array.Empty<byte>();
                if (workload == "channel_transfer")
                {
                    if (!long.TryParse(args[3], NumberStyles.Integer, CultureInfo.InvariantCulture, out count)) return 2;
                }
                else
                {
                    data = File.ReadAllBytes(args[3]);
                }
                double[] times = new double[samples];
                long checksum = 0;
                bool hasChecksum = false;
                for (int i = -warmups; i < samples; i++)
                {
                    long t0 = Stopwatch.GetTimestamp();
                    if (!TryRunWorkload(workload, workers, count, data, out long got)) return 2;
                    double dt = Stopwatch.GetElapsedTime(t0).TotalMilliseconds;
                    if (hasChecksum)
                    {
                        if (got != checksum) return 1;
                    }
                    else
                    {
                        checksum = got;
                        hasChecksum = true;
                    }
                    if (i >= 0) times[i] = dt;
                }
                Console.WriteLine($"{{\"checksum\":{checksum},\"samples_ms\":{FmtMs(times)}}}");
                return 0;
            }
            default:
                return 2;
        }
    }
}

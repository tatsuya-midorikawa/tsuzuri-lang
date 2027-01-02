namespace BpTreeBench;

public readonly record struct TreeStats(int Count, int Leaves, int Height, uint Checksum);

public sealed class BpTree
{
    public const int MaxLeaf = 64;
    public const int MinLeaf = 32;
    public const int MaxChildren = 64;
    public const int MinChildren = 32;
    public const int ScanQueries = 4096;
    public const int ScanLimit = 100;
    public const uint FnvOffset = 2166136261u;
    private const uint FnvPrime = 16777619u;

    private sealed class Leaf
    {
        public readonly long[] Keys = new long[65];
        public readonly long[] Vals = new long[65];
        public int Len;
        public int Next = -1;
    }

    private sealed class InternalNode
    {
        public readonly long[] Keys = new long[64];
        public readonly int[] Children = new int[65];
        public int Nch;
    }

    private readonly List<Leaf> _leaves;
    private readonly Stack<int> _freeLeaves = new();
    private readonly List<InternalNode> _ints;
    private readonly Stack<int> _freeInts = new();
    private int _root;
    private bool _rootIsLeaf = true;
    private int _height = 1;
    private int _size;

    public int Size => _size;

    public static uint Fnv1aStep(uint h, uint v) => unchecked((h ^ v) * FnvPrime);

    public static uint Fnv1aI64(uint h, long v)
    {
        ulong u = unchecked((ulong)v);
        h = Fnv1aStep(h, (uint)(u & 0xfffffffful));
        return Fnv1aStep(h, (uint)((u >> 32) & 0xfffffffful));
    }

    public BpTree(int capHint = 64)
    {
        int estL = capHint > 64 ? capHint / 40 + 16 : 8;
        _leaves = new List<Leaf>(estL);
        _ints = new List<InternalNode>(estL / 32 + 8);
        _root = AllocLeaf();
    }

    private int AllocLeaf()
    {
        if (_freeLeaves.Count > 0)
        {
            int id = _freeLeaves.Pop();
            _leaves[id].Len = 0;
            _leaves[id].Next = -1;
            return id;
        }
        int nid = _leaves.Count;
        _leaves.Add(new Leaf());
        return nid;
    }

    private void FreeLeaf(int id)
    {
        _leaves[id].Len = 0;
        _leaves[id].Next = -1;
        _freeLeaves.Push(id);
    }

    private int AllocInt()
    {
        if (_freeInts.Count > 0)
        {
            int id = _freeInts.Pop();
            _ints[id].Nch = 0;
            return id;
        }
        int nid = _ints.Count;
        _ints.Add(new InternalNode());
        return nid;
    }

    private void FreeInt(int id)
    {
        _ints[id].Nch = 0;
        _freeInts.Push(id);
    }

    private static int LowerBound(long[] arr, int len, long key)
    {
        int lo = 0, hi = len;
        while (lo < hi)
        {
            int mid = (lo + hi) >> 1;
            if (arr[mid] < key) lo = mid + 1;
            else hi = mid;
        }
        return lo;
    }

    private static int UpperBound(long[] arr, int len, long key)
    {
        int lo = 0, hi = len;
        while (lo < hi)
        {
            int mid = (lo + hi) >> 1;
            if (arr[mid] <= key) lo = mid + 1;
            else hi = mid;
        }
        return lo;
    }

    private (bool Split, long Sep, int Right) InsertAt(int node, int depth, long key, long val)
    {
        if (depth == 1)
        {
            Leaf lf = _leaves[node];
            int idx = LowerBound(lf.Keys, lf.Len, key);
            if (idx < lf.Len && lf.Keys[idx] == key)
            {
                lf.Vals[idx] = val;
                return (false, 0, -1);
            }
            if (idx < lf.Len)
            {
                Array.Copy(lf.Keys, idx, lf.Keys, idx + 1, lf.Len - idx);
                Array.Copy(lf.Vals, idx, lf.Vals, idx + 1, lf.Len - idx);
            }
            lf.Keys[idx] = key;
            lf.Vals[idx] = val;
            lf.Len++;
            _size++;
            if (lf.Len <= MaxLeaf) return (false, 0, -1);

            int rLeaf = AllocLeaf();
            Leaf rf = _leaves[rLeaf];
            Array.Copy(lf.Keys, 33, rf.Keys, 0, 32);
            Array.Copy(lf.Vals, 33, rf.Vals, 0, 32);
            lf.Len = 33;
            rf.Len = 32;
            rf.Next = lf.Next;
            lf.Next = rLeaf;
            return (true, rf.Keys[0], rLeaf);
        }

        InternalNode inn = _ints[node];
        int cidx = UpperBound(inn.Keys, inn.Nch - 1, key);
        int child = inn.Children[cidx];
        var (didSplit, sep, rchild) = InsertAt(child, depth - 1, key, val);
        if (!didSplit) return (false, 0, -1);

        int nch = inn.Nch;
        int nkeys = nch - 1;
        if (cidx < nkeys) Array.Copy(inn.Keys, cidx, inn.Keys, cidx + 1, nkeys - cidx);
        inn.Keys[cidx] = sep;
        if (cidx + 1 < nch) Array.Copy(inn.Children, cidx + 1, inn.Children, cidx + 2, nch - (cidx + 1));
        inn.Children[cidx + 1] = rchild;
        inn.Nch = nch + 1;
        if (inn.Nch <= MaxChildren) return (false, 0, -1);

        long promoted = inn.Keys[32];
        int rInt = AllocInt();
        InternalNode rn = _ints[rInt];
        Array.Copy(inn.Keys, 33, rn.Keys, 0, 31);
        Array.Copy(inn.Children, 33, rn.Children, 0, 32);
        inn.Nch = 33;
        rn.Nch = 32;
        return (true, promoted, rInt);
    }

    public void Insert(long key, long val)
    {
        var (didSplit, sep, right) = InsertAt(_root, _height, key, val);
        if (didSplit)
        {
            int nr = AllocInt();
            InternalNode rn = _ints[nr];
            rn.Keys[0] = sep;
            rn.Children[0] = _root;
            rn.Children[1] = right;
            rn.Nch = 2;
            _root = nr;
            _rootIsLeaf = false;
            _height++;
        }
    }

    private static void RemoveIntEntry(InternalNode pn, int kidx, int cidx)
    {
        int nch = pn.Nch;
        int nkeys = nch - 1;
        if (kidx + 1 < nkeys) Array.Copy(pn.Keys, kidx + 1, pn.Keys, kidx, nkeys - 1 - kidx);
        if (cidx + 1 < nch) Array.Copy(pn.Children, cidx + 1, pn.Children, cidx, nch - 1 - cidx);
        pn.Nch = nch - 1;
    }

    private void RebalanceLeaf(int parent, int cidx)
    {
        InternalNode pn = _ints[parent];
        int childId = pn.Children[cidx];
        Leaf ch = _leaves[childId];
        if (ch.Len >= MinLeaf) return;

        if (cidx > 0 && _leaves[pn.Children[cidx - 1]].Len >= MinLeaf + 1)
        {
            Leaf lf = _leaves[pn.Children[cidx - 1]];
            Array.Copy(ch.Keys, 0, ch.Keys, 1, ch.Len);
            Array.Copy(ch.Vals, 0, ch.Vals, 1, ch.Len);
            lf.Len--;
            ch.Keys[0] = lf.Keys[lf.Len];
            ch.Vals[0] = lf.Vals[lf.Len];
            ch.Len++;
            pn.Keys[cidx - 1] = ch.Keys[0];
            return;
        }
        if (cidx + 1 < pn.Nch && _leaves[pn.Children[cidx + 1]].Len >= MinLeaf + 1)
        {
            Leaf rf = _leaves[pn.Children[cidx + 1]];
            ch.Keys[ch.Len] = rf.Keys[0];
            ch.Vals[ch.Len] = rf.Vals[0];
            ch.Len++;
            rf.Len--;
            Array.Copy(rf.Keys, 1, rf.Keys, 0, rf.Len);
            Array.Copy(rf.Vals, 1, rf.Vals, 0, rf.Len);
            pn.Keys[cidx] = rf.Keys[0];
            return;
        }
        if (cidx > 0)
        {
            Leaf lf = _leaves[pn.Children[cidx - 1]];
            Array.Copy(ch.Keys, 0, lf.Keys, lf.Len, ch.Len);
            Array.Copy(ch.Vals, 0, lf.Vals, lf.Len, ch.Len);
            lf.Len += ch.Len;
            lf.Next = ch.Next;
            FreeLeaf(childId);
            RemoveIntEntry(pn, cidx - 1, cidx);
        }
        else
        {
            int rightId = pn.Children[cidx + 1];
            Leaf rf = _leaves[rightId];
            Array.Copy(rf.Keys, 0, ch.Keys, ch.Len, rf.Len);
            Array.Copy(rf.Vals, 0, ch.Vals, ch.Len, rf.Len);
            ch.Len += rf.Len;
            ch.Next = rf.Next;
            FreeLeaf(rightId);
            RemoveIntEntry(pn, cidx, cidx + 1);
        }
    }

    private void RebalanceInt(int parent, int cidx)
    {
        InternalNode pn = _ints[parent];
        int childId = pn.Children[cidx];
        InternalNode ch = _ints[childId];
        if (ch.Nch >= MinChildren) return;

        if (cidx > 0 && _ints[pn.Children[cidx - 1]].Nch >= MinChildren + 1)
        {
            InternalNode ln = _ints[pn.Children[cidx - 1]];
            Array.Copy(ch.Keys, 0, ch.Keys, 1, ch.Nch - 1);
            Array.Copy(ch.Children, 0, ch.Children, 1, ch.Nch);
            ch.Keys[0] = pn.Keys[cidx - 1];
            ch.Children[0] = ln.Children[ln.Nch - 1];
            pn.Keys[cidx - 1] = ln.Keys[ln.Nch - 2];
            ln.Nch--;
            ch.Nch++;
            return;
        }
        if (cidx + 1 < pn.Nch && _ints[pn.Children[cidx + 1]].Nch >= MinChildren + 1)
        {
            InternalNode rn = _ints[pn.Children[cidx + 1]];
            ch.Keys[ch.Nch - 1] = pn.Keys[cidx];
            ch.Children[ch.Nch] = rn.Children[0];
            ch.Nch++;
            pn.Keys[cidx] = rn.Keys[0];
            rn.Nch--;
            Array.Copy(rn.Keys, 1, rn.Keys, 0, rn.Nch - 1);
            Array.Copy(rn.Children, 1, rn.Children, 0, rn.Nch);
            return;
        }
        if (cidx > 0)
        {
            InternalNode ln = _ints[pn.Children[cidx - 1]];
            ln.Keys[ln.Nch - 1] = pn.Keys[cidx - 1];
            Array.Copy(ch.Keys, 0, ln.Keys, ln.Nch, ch.Nch - 1);
            Array.Copy(ch.Children, 0, ln.Children, ln.Nch, ch.Nch);
            ln.Nch += ch.Nch;
            FreeInt(childId);
            RemoveIntEntry(pn, cidx - 1, cidx);
        }
        else
        {
            int rightId = pn.Children[cidx + 1];
            InternalNode rn = _ints[rightId];
            ch.Keys[ch.Nch - 1] = pn.Keys[cidx];
            Array.Copy(rn.Keys, 0, ch.Keys, ch.Nch, rn.Nch - 1);
            Array.Copy(rn.Children, 0, ch.Children, ch.Nch, rn.Nch);
            ch.Nch += rn.Nch;
            FreeInt(rightId);
            RemoveIntEntry(pn, cidx, cidx + 1);
        }
    }

    private bool DeleteAt(int node, int depth, long key)
    {
        if (depth == 1)
        {
            Leaf lf = _leaves[node];
            int idx = LowerBound(lf.Keys, lf.Len, key);
            if (idx >= lf.Len || lf.Keys[idx] != key) return false;
            if (idx + 1 < lf.Len)
            {
                Array.Copy(lf.Keys, idx + 1, lf.Keys, idx, lf.Len - 1 - idx);
                Array.Copy(lf.Vals, idx + 1, lf.Vals, idx, lf.Len - 1 - idx);
            }
            lf.Len--;
            _size--;
            return true;
        }
        InternalNode inn = _ints[node];
        int cidx = UpperBound(inn.Keys, inn.Nch - 1, key);
        int child = inn.Children[cidx];
        if (!DeleteAt(child, depth - 1, key)) return false;
        if (depth == 2) RebalanceLeaf(node, cidx);
        else RebalanceInt(node, cidx);
        return true;
    }

    public void Remove(long key)
    {
        DeleteAt(_root, _height, key);
        if (!_rootIsLeaf && _ints[_root].Nch == 1)
        {
            int old = _root;
            int only = _ints[old].Children[0];
            FreeInt(old);
            _root = only;
            _height--;
            if (_height == 1) _rootIsLeaf = true;
        }
    }

    public bool TryLookup(long key, out long val)
    {
        int cur = _root;
        for (int d = _height; d > 1; d--)
        {
            InternalNode inn = _ints[cur];
            cur = inn.Children[UpperBound(inn.Keys, inn.Nch - 1, key)];
        }
        Leaf lf = _leaves[cur];
        int idx = LowerBound(lf.Keys, lf.Len, key);
        if (idx < lf.Len && lf.Keys[idx] == key)
        {
            val = lf.Vals[idx];
            return true;
        }
        val = 0;
        return false;
    }

    public int ScanInto(long startKey, int limit, ref uint h)
    {
        if (limit <= 0) return 0;
        int cur = _root;
        for (int d = _height; d > 1; d--)
        {
            InternalNode inn = _ints[cur];
            cur = inn.Children[UpperBound(inn.Keys, inn.Nch - 1, startKey)];
        }
        int idx = LowerBound(_leaves[cur].Keys, _leaves[cur].Len, startKey);
        uint hash = h;
        int taken = 0;
        while (cur >= 0 && taken < limit)
        {
            Leaf lf = _leaves[cur];
            while (idx < lf.Len && taken < limit)
            {
                hash = Fnv1aI64(hash, lf.Keys[idx]);
                hash = Fnv1aI64(hash, lf.Vals[idx]);
                idx++;
                taken++;
            }
            cur = lf.Next;
            idx = 0;
        }
        h = hash;
        return taken;
    }

    public TreeStats Stats()
    {
        int cur = _root;
        for (int d = _height; d > 1; d--) cur = _ints[cur].Children[0];
        int leaves = 0, count = 0;
        uint h = FnvOffset;
        while (cur >= 0)
        {
            leaves++;
            Leaf lf = _leaves[cur];
            for (int i = 0; i < lf.Len; i++)
            {
                h = Fnv1aI64(h, lf.Keys[i]);
                h = Fnv1aI64(h, lf.Vals[i]);
                count++;
            }
            cur = lf.Next;
        }
        return new TreeStats(count, leaves, _height, h);
    }

    public (int Misses, uint Checksum) RunLookupBatch(long[] keys)
    {
        int n = keys.Length;
        int misses = 0;
        uint h = FnvOffset;
        for (int i = 0; i < n; i++)
        {
            int idx = (int)(((long)i * 40503L) % n);
            if (TryLookup(keys[idx], out long v)) h = Fnv1aI64(h, v);
            else misses++;
        }
        return (misses, h);
    }

    public (int Count, uint Checksum) RunScanBatch(long[] keys)
    {
        int n = keys.Length;
        int total = 0;
        uint h = FnvOffset;
        for (int j = 0; j < ScanQueries; j++)
        {
            int idx = (int)(((long)j * 40503L + 1L) % n);
            total += ScanInto(keys[idx], ScanLimit, ref h);
        }
        return (total, h);
    }
}

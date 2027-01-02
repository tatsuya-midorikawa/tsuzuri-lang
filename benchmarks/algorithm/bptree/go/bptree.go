package main

const (
	maxLeaf     = 64
	minLeaf     = 32
	maxChildren = 64
	minChildren = 32
	scanQueries = 4096
	scanLimit   = 100
	fnvOffset   = uint32(2166136261)
	fnvPrime    = uint32(16777619)
)

func fnv1aStep(h, v uint32) uint32 {
	return (h ^ v) * fnvPrime
}

func fnv1aI64(h uint32, v int64) uint32 {
	u := uint64(v)
	h = fnv1aStep(h, uint32(u&0xffffffff))
	return fnv1aStep(h, uint32((u>>32)&0xffffffff))
}

func lowerBound(arr []int64, n int, key int64) int {
	lo, hi := 0, n
	for lo < hi {
		mid := (lo + hi) >> 1
		if arr[mid] < key {
			lo = mid + 1
		} else {
			hi = mid
		}
	}
	return lo
}

func upperBound(arr []int64, n int, key int64) int {
	lo, hi := 0, n
	for lo < hi {
		mid := (lo + hi) >> 1
		if arr[mid] <= key {
			lo = mid + 1
		} else {
			hi = mid
		}
	}
	return lo
}

type bptLeaf struct {
	keys [65]int64
	vals [65]int64
	len  int
	next int32
}

type bptInternal struct {
	keys     [64]int64
	children [65]int32
	nch      int
}

type TreeStats struct {
	Count    int
	Leaves   int
	Height   int
	Checksum uint32
}

type BpTree struct {
	leaves     []bptLeaf
	freeLeaves []int32
	ints       []bptInternal
	freeInts   []int32
	root       int32
	rootIsLeaf bool
	height     int
	size       int
}

func NewBpTree(capHint int) *BpTree {
	estL := 8
	if capHint > 64 {
		estL = capHint/40 + 16
	}
	t := &BpTree{
		leaves:     make([]bptLeaf, 0, estL),
		freeLeaves: make([]int32, 0, 64),
		ints:       make([]bptInternal, 0, estL/32+8),
		freeInts:   make([]int32, 0, 16),
		rootIsLeaf: true,
		height:     1,
	}
	t.root = t.allocLeaf()
	return t
}

func (t *BpTree) allocLeaf() int32 {
	if n := len(t.freeLeaves); n > 0 {
		id := t.freeLeaves[n-1]
		t.freeLeaves = t.freeLeaves[:n-1]
		t.leaves[id].len = 0
		t.leaves[id].next = -1
		return id
	}
	id := int32(len(t.leaves))
	t.leaves = append(t.leaves, bptLeaf{next: -1})
	return id
}

func (t *BpTree) freeLeaf(id int32) {
	t.leaves[id].len = 0
	t.leaves[id].next = -1
	t.freeLeaves = append(t.freeLeaves, id)
}

func (t *BpTree) allocInt() int32 {
	if n := len(t.freeInts); n > 0 {
		id := t.freeInts[n-1]
		t.freeInts = t.freeInts[:n-1]
		t.ints[id].nch = 0
		return id
	}
	id := int32(len(t.ints))
	t.ints = append(t.ints, bptInternal{})
	return id
}

func (t *BpTree) freeInt(id int32) {
	t.ints[id].nch = 0
	t.freeInts = append(t.freeInts, id)
}

func (t *BpTree) insertAt(node int32, depth int, key, val int64) (bool, int64, int32) {
	if depth == 1 {
		lf := &t.leaves[node]
		idx := lowerBound(lf.keys[:], lf.len, key)
		if idx < lf.len && lf.keys[idx] == key {
			lf.vals[idx] = val
			return false, 0, -1
		}
		copy(lf.keys[idx+1:lf.len+1], lf.keys[idx:lf.len])
		copy(lf.vals[idx+1:lf.len+1], lf.vals[idx:lf.len])
		lf.keys[idx] = key
		lf.vals[idx] = val
		lf.len++
		t.size++
		if lf.len <= maxLeaf {
			return false, 0, -1
		}
		r := t.allocLeaf()
		lf = &t.leaves[node]
		rf := &t.leaves[r]
		copy(rf.keys[:32], lf.keys[33:65])
		copy(rf.vals[:32], lf.vals[33:65])
		lf.len = 33
		rf.len = 32
		rf.next = lf.next
		lf.next = r
		return true, rf.keys[0], r
	}

	cidx := upperBound(t.ints[node].keys[:], t.ints[node].nch-1, key)
	child := t.ints[node].children[cidx]
	didSplit, sep, rchild := t.insertAt(child, depth-1, key, val)
	if !didSplit {
		return false, 0, -1
	}

	in := &t.ints[node]
	nch := in.nch
	nkeys := nch - 1
	copy(in.keys[cidx+1:nkeys+1], in.keys[cidx:nkeys])
	in.keys[cidx] = sep
	copy(in.children[cidx+2:nch+1], in.children[cidx+1:nch])
	in.children[cidx+1] = rchild
	in.nch = nch + 1
	if in.nch <= maxChildren {
		return false, 0, -1
	}
	promoted := in.keys[32]
	r := t.allocInt()
	in = &t.ints[node]
	rn := &t.ints[r]
	copy(rn.keys[:31], in.keys[33:64])
	copy(rn.children[:32], in.children[33:65])
	in.nch = 33
	rn.nch = 32
	return true, promoted, r
}

func (t *BpTree) Insert(key, val int64) {
	didSplit, sep, right := t.insertAt(t.root, t.height, key, val)
	if didSplit {
		nr := t.allocInt()
		rn := &t.ints[nr]
		rn.keys[0] = sep
		rn.children[0] = t.root
		rn.children[1] = right
		rn.nch = 2
		t.root = nr
		t.rootIsLeaf = false
		t.height++
	}
}

func removeIntEntry(pn *bptInternal, kidx, cidx int) {
	nch := pn.nch
	nkeys := nch - 1
	copy(pn.keys[kidx:nkeys-1], pn.keys[kidx+1:nkeys])
	copy(pn.children[cidx:nch-1], pn.children[cidx+1:nch])
	pn.nch = nch - 1
}

func (t *BpTree) rebalanceLeaf(parent int32, cidx int) {
	pn := &t.ints[parent]
	childID := pn.children[cidx]
	ch := &t.leaves[childID]
	if ch.len >= minLeaf {
		return
	}
	if cidx > 0 && t.leaves[pn.children[cidx-1]].len >= minLeaf+1 {
		lf := &t.leaves[pn.children[cidx-1]]
		copy(ch.keys[1:ch.len+1], ch.keys[:ch.len])
		copy(ch.vals[1:ch.len+1], ch.vals[:ch.len])
		lf.len--
		ch.keys[0] = lf.keys[lf.len]
		ch.vals[0] = lf.vals[lf.len]
		ch.len++
		pn.keys[cidx-1] = ch.keys[0]
		return
	}
	if cidx+1 < pn.nch && t.leaves[pn.children[cidx+1]].len >= minLeaf+1 {
		rf := &t.leaves[pn.children[cidx+1]]
		ch.keys[ch.len] = rf.keys[0]
		ch.vals[ch.len] = rf.vals[0]
		ch.len++
		rf.len--
		copy(rf.keys[:rf.len], rf.keys[1:rf.len+1])
		copy(rf.vals[:rf.len], rf.vals[1:rf.len+1])
		pn.keys[cidx] = rf.keys[0]
		return
	}
	if cidx > 0 {
		lf := &t.leaves[pn.children[cidx-1]]
		copy(lf.keys[lf.len:lf.len+ch.len], ch.keys[:ch.len])
		copy(lf.vals[lf.len:lf.len+ch.len], ch.vals[:ch.len])
		lf.len += ch.len
		lf.next = ch.next
		t.freeLeaf(childID)
		removeIntEntry(pn, cidx-1, cidx)
	} else {
		rightID := pn.children[cidx+1]
		rf := &t.leaves[rightID]
		copy(ch.keys[ch.len:ch.len+rf.len], rf.keys[:rf.len])
		copy(ch.vals[ch.len:ch.len+rf.len], rf.vals[:rf.len])
		ch.len += rf.len
		ch.next = rf.next
		t.freeLeaf(rightID)
		removeIntEntry(pn, cidx, cidx+1)
	}
}

func (t *BpTree) rebalanceInt(parent int32, cidx int) {
	pn := &t.ints[parent]
	childID := pn.children[cidx]
	ch := &t.ints[childID]
	if ch.nch >= minChildren {
		return
	}
	if cidx > 0 && t.ints[pn.children[cidx-1]].nch >= minChildren+1 {
		ln := &t.ints[pn.children[cidx-1]]
		copy(ch.keys[1:ch.nch], ch.keys[:ch.nch-1])
		copy(ch.children[1:ch.nch+1], ch.children[:ch.nch])
		ch.keys[0] = pn.keys[cidx-1]
		ch.children[0] = ln.children[ln.nch-1]
		pn.keys[cidx-1] = ln.keys[ln.nch-2]
		ln.nch--
		ch.nch++
		return
	}
	if cidx+1 < pn.nch && t.ints[pn.children[cidx+1]].nch >= minChildren+1 {
		rn := &t.ints[pn.children[cidx+1]]
		ch.keys[ch.nch-1] = pn.keys[cidx]
		ch.children[ch.nch] = rn.children[0]
		ch.nch++
		pn.keys[cidx] = rn.keys[0]
		rn.nch--
		copy(rn.keys[:rn.nch-1], rn.keys[1:rn.nch])
		copy(rn.children[:rn.nch], rn.children[1:rn.nch+1])
		return
	}
	if cidx > 0 {
		ln := &t.ints[pn.children[cidx-1]]
		ln.keys[ln.nch-1] = pn.keys[cidx-1]
		copy(ln.keys[ln.nch:ln.nch+ch.nch-1], ch.keys[:ch.nch-1])
		copy(ln.children[ln.nch:ln.nch+ch.nch], ch.children[:ch.nch])
		ln.nch += ch.nch
		t.freeInt(childID)
		removeIntEntry(pn, cidx-1, cidx)
	} else {
		rightID := pn.children[cidx+1]
		rn := &t.ints[rightID]
		ch.keys[ch.nch-1] = pn.keys[cidx]
		copy(ch.keys[ch.nch:ch.nch+rn.nch-1], rn.keys[:rn.nch-1])
		copy(ch.children[ch.nch:ch.nch+rn.nch], rn.children[:rn.nch])
		ch.nch += rn.nch
		t.freeInt(rightID)
		removeIntEntry(pn, cidx, cidx+1)
	}
}

func (t *BpTree) deleteAt(node int32, depth int, key int64) bool {
	if depth == 1 {
		lf := &t.leaves[node]
		idx := lowerBound(lf.keys[:], lf.len, key)
		if idx >= lf.len || lf.keys[idx] != key {
			return false
		}
		copy(lf.keys[idx:lf.len-1], lf.keys[idx+1:lf.len])
		copy(lf.vals[idx:lf.len-1], lf.vals[idx+1:lf.len])
		lf.len--
		t.size--
		return true
	}
	in := &t.ints[node]
	cidx := upperBound(in.keys[:], in.nch-1, key)
	child := in.children[cidx]
	if !t.deleteAt(child, depth-1, key) {
		return false
	}
	if depth == 2 {
		t.rebalanceLeaf(node, cidx)
	} else {
		t.rebalanceInt(node, cidx)
	}
	return true
}

func (t *BpTree) Remove(key int64) {
	t.deleteAt(t.root, t.height, key)
	if !t.rootIsLeaf && t.ints[t.root].nch == 1 {
		old := t.root
		only := t.ints[old].children[0]
		t.freeInt(old)
		t.root = only
		t.height--
		if t.height == 1 {
			t.rootIsLeaf = true
		}
	}
}

func (t *BpTree) Lookup(key int64) (int64, bool) {
	cur := t.root
	for d := t.height; d > 1; d-- {
		in := &t.ints[cur]
		cur = in.children[upperBound(in.keys[:], in.nch-1, key)]
	}
	lf := &t.leaves[cur]
	idx := lowerBound(lf.keys[:], lf.len, key)
	if idx < lf.len && lf.keys[idx] == key {
		return lf.vals[idx], true
	}
	return 0, false
}

func (t *BpTree) ScanInto(startKey int64, limit int, h *uint32) int {
	if limit <= 0 {
		return 0
	}
	cur := t.root
	for d := t.height; d > 1; d-- {
		in := &t.ints[cur]
		cur = in.children[upperBound(in.keys[:], in.nch-1, startKey)]
	}
	idx := lowerBound(t.leaves[cur].keys[:], t.leaves[cur].len, startKey)
	hash := *h
	taken := 0
	for cur >= 0 && taken < limit {
		lf := &t.leaves[cur]
		for idx < lf.len && taken < limit {
			hash = fnv1aI64(hash, lf.keys[idx])
			hash = fnv1aI64(hash, lf.vals[idx])
			idx++
			taken++
		}
		cur = lf.next
		idx = 0
	}
	*h = hash
	return taken
}

func (t *BpTree) Stats() TreeStats {
	cur := t.root
	for d := t.height; d > 1; d-- {
		cur = t.ints[cur].children[0]
	}
	leaves, count := 0, 0
	h := fnvOffset
	for cur >= 0 {
		leaves++
		lf := &t.leaves[cur]
		for i := 0; i < lf.len; i++ {
			h = fnv1aI64(h, lf.keys[i])
			h = fnv1aI64(h, lf.vals[i])
			count++
		}
		cur = lf.next
	}
	return TreeStats{Count: count, Leaves: leaves, Height: t.height, Checksum: h}
}

func (t *BpTree) RunLookupBatch(keys []int64) (int, uint32) {
	n := len(keys)
	misses := 0
	h := fnvOffset
	for i := 0; i < n; i++ {
		idx := (i * 40503) % n
		if v, ok := t.Lookup(keys[idx]); ok {
			h = fnv1aI64(h, v)
		} else {
			misses++
		}
	}
	return misses, h
}

func (t *BpTree) RunScanBatch(keys []int64) (int, uint32) {
	n := len(keys)
	total := 0
	h := fnvOffset
	for j := 0; j < scanQueries; j++ {
		idx := (j*40503 + 1) % n
		total += t.ScanInto(keys[idx], scanLimit, &h)
	}
	return total, h
}

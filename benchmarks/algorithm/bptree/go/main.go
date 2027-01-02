package main

import (
	"encoding/binary"
	"fmt"
	"os"
	"strconv"
	"strings"
	"sync/atomic"
	"time"
)

var sink int64

func decodeRecords(buf []byte) ([]int64, []int64) {
	n := len(buf) / 16
	keys := make([]int64, n)
	vals := make([]int64, n)
	for i := 0; i < n; i++ {
		o := i * 16
		keys[i] = int64(binary.LittleEndian.Uint64(buf[o : o+8]))
		vals[i] = int64(binary.LittleEndian.Uint64(buf[o+8 : o+16]))
	}
	return keys, vals
}

func formatFloatSlice(vals []float64) string {
	var b strings.Builder
	b.WriteByte('[')
	for i, v := range vals {
		if i > 0 {
			b.WriteByte(',')
		}
		fmt.Fprintf(&b, "%.6f", v)
	}
	b.WriteByte(']')
	return b.String()
}

func main() {
	if len(os.Args) < 2 {
		os.Exit(2)
	}
	switch os.Args[1] {
	case "check":
		if len(os.Args) != 4 {
			os.Exit(2)
		}
		raw, err := os.ReadFile(os.Args[2])
		if err != nil {
			os.Exit(1)
		}
		lines := strings.Split(strings.TrimRight(string(raw), "\r\n"), "\n")
		count, _ := strconv.Atoi(strings.TrimSpace(lines[0]))
		var out strings.Builder
		for c := 0; c < count; c++ {
			tree := NewBpTree(64)
			opH := fnvOffset
			toks := strings.Fields(lines[c+1])
			for i := 0; i < len(toks); {
				op := toks[i]
				i++
				switch op {
				case "I":
					k, _ := strconv.ParseInt(toks[i], 10, 64)
					v, _ := strconv.ParseInt(toks[i+1], 10, 64)
					i += 2
					tree.Insert(k, v)
				case "R":
					a, _ := strconv.ParseInt(toks[i], 10, 64)
					b, _ := strconv.ParseInt(toks[i+1], 10, 64)
					step, _ := strconv.ParseInt(toks[i+2], 10, 64)
					i += 3
					if step > 0 {
						for k := a; k <= b; k += step {
							tree.Insert(k, k*3+7)
						}
					} else {
						for k := a; k >= b; k += step {
							tree.Insert(k, k*3+7)
						}
					}
				case "D":
					k, _ := strconv.ParseInt(toks[i], 10, 64)
					i++
					tree.Remove(k)
				case "DR":
					a, _ := strconv.ParseInt(toks[i], 10, 64)
					b, _ := strconv.ParseInt(toks[i+1], 10, 64)
					step, _ := strconv.ParseInt(toks[i+2], 10, 64)
					i += 3
					if step > 0 {
						for k := a; k <= b; k += step {
							tree.Remove(k)
						}
					} else {
						for k := a; k >= b; k += step {
							tree.Remove(k)
						}
					}
				case "G":
					k, _ := strconv.ParseInt(toks[i], 10, 64)
					i++
					if v, ok := tree.Lookup(k); ok {
						opH = fnv1aI64(fnv1aStep(opH, 1), v)
					} else {
						opH = fnv1aStep(opH, 0)
					}
				case "S":
					k, _ := strconv.ParseInt(toks[i], 10, 64)
					lim, _ := strconv.Atoi(toks[i+1])
					i += 2
					sh := fnvOffset
					cnt := tree.ScanInto(k, lim, &sh)
					opH = fnv1aStep(fnv1aStep(opH, uint32(cnt)), sh)
				}
			}
			st := tree.Stats()
			fmt.Fprintf(&out, "%d %d %d %d %d\n", st.Count, st.Leaves, st.Height, st.Checksum, opH)
		}
		if err := os.WriteFile(os.Args[3], []byte(out.String()), 0o644); err != nil {
			os.Exit(1)
		}
	case "rss":
		if len(os.Args) != 5 {
			os.Exit(2)
		}
		corpus, err := os.ReadFile(os.Args[3])
		if err != nil {
			os.Exit(1)
		}
		expected, _ := strconv.Atoi(os.Args[4])
		keys, vals := decodeRecords(corpus)
		tree := NewBpTree(len(keys))
		for i := range keys {
			tree.Insert(keys[i], vals[i])
		}
		for i := 0; i < len(keys); i += 2 {
			tree.Remove(keys[i])
		}
		if os.Args[2] == "update" {
			st := tree.Stats()
			atomic.StoreInt64(&sink, int64(st.Checksum))
			if st.Leaves != expected {
				os.Exit(1)
			}
		} else {
			sc, sh := tree.RunScanBatch(keys)
			atomic.StoreInt64(&sink, int64(sh))
			if sc != expected {
				os.Exit(1)
			}
		}
	case "bench":
		if len(os.Args) != 5 {
			os.Exit(2)
		}
		corpus, err := os.ReadFile(os.Args[2])
		if err != nil {
			os.Exit(1)
		}
		warmups, _ := strconv.Atoi(os.Args[3])
		samples, _ := strconv.Atoi(os.Args[4])
		keys, vals := decodeRecords(corpus)

		verify := NewBpTree(len(keys))
		for i := range keys {
			verify.Insert(keys[i], vals[i])
		}
		insSt := verify.Stats()
		for i := 0; i < len(keys); i += 2 {
			verify.Remove(keys[i])
		}
		delSt := verify.Stats()

		tUpd := make([]float64, samples)
		tLkp := make([]float64, samples)
		tScn := make([]float64, samples)

		for i := -warmups; i < samples; i++ {
			t0 := time.Now()
			tr := NewBpTree(len(keys))
			for k := range keys {
				tr.Insert(keys[k], vals[k])
			}
			for k := 0; k < len(keys); k += 2 {
				tr.Remove(keys[k])
			}
			dt := float64(time.Since(t0).Nanoseconds()) / 1e6
			atomic.AddInt64(&sink, int64(tr.size))
			if i >= 0 {
				tUpd[i] = dt
			}
		}

		var lkpMisses int
		var lkpCsum uint32
		for i := -warmups; i < samples; i++ {
			t0 := time.Now()
			m, h := verify.RunLookupBatch(keys)
			dt := float64(time.Since(t0).Nanoseconds()) / 1e6
			lkpMisses, lkpCsum = m, h
			atomic.AddInt64(&sink, int64(m)^int64(h))
			if i >= 0 {
				tLkp[i] = dt
			}
		}

		var scnCount int
		var scnCsum uint32
		for i := -warmups; i < samples; i++ {
			t0 := time.Now()
			c, h := verify.RunScanBatch(keys)
			dt := float64(time.Since(t0).Nanoseconds()) / 1e6
			scnCount, scnCsum = c, h
			atomic.AddInt64(&sink, int64(c)^int64(h))
			if i >= 0 {
				tScn[i] = dt
			}
		}

		fmt.Printf(
			"{\"raw_bytes\":%d,\"record_count\":%d,\"insert_count\":%d,\"insert_leaves\":%d,\"insert_height\":%d,\"insert_checksum\":%d,\"delete_count\":%d,\"delete_leaves\":%d,\"delete_height\":%d,\"delete_checksum\":%d,\"lookup_misses\":%d,\"lookup_checksum\":%d,\"scan_count\":%d,\"scan_checksum\":%d,\"update_ms\":%s,\"lookup_ms\":%s,\"scan_ms\":%s}\n",
			len(corpus), len(keys),
			insSt.Count, insSt.Leaves, insSt.Height, insSt.Checksum,
			delSt.Count, delSt.Leaves, delSt.Height, delSt.Checksum,
			lkpMisses, lkpCsum, scnCount, scnCsum,
			formatFloatSlice(tUpd), formatFloatSlice(tLkp), formatFloatSlice(tScn),
		)
	default:
		os.Exit(2)
	}
}

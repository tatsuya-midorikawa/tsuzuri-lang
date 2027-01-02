package main

import (
	"fmt"
	"os"
	"strconv"
	"strings"
	"sync/atomic"
	"time"
)

var sink int64

func readUintUntil(buf []byte, pos *int, delim byte) int {
	v := 0
	for *pos < len(buf) && buf[*pos] != delim {
		v = v*10 + int(buf[*pos]-'0')
		*pos++
	}
	if *pos < len(buf) {
		*pos++
	}
	return v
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
		bundle, err := os.ReadFile(os.Args[2])
		if err != nil {
			os.Exit(1)
		}
		pos := 0
		count := readUintUntil(bundle, &pos, '\n')
		out := make([]byte, 0, len(bundle)+256)
		for i := 0; i < count; i++ {
			isParse := bundle[pos] == 'p'
			for pos < len(bundle) && bundle[pos] != ' ' {
				pos++
			}
			pos++
			clen := readUintUntil(bundle, &pos, '\n')
			slice := bundle[pos : pos+clen]
			pos += clen + 1
			if isParse {
				v, perr := ParseJSON(slice)
				if perr == nil {
					out = append(out, "OK "...)
					out = append(out, EncodeValue(v)...)
					out = append(out, '\n')
				} else {
					out = append(out, "ERR\n"...)
				}
			} else {
				ords, derr := DecodeOrders(slice)
				if derr == nil {
					out = append(out, "OK "...)
					out = append(out, EncodeOrders(ords)...)
					out = append(out, '\n')
				} else {
					out = append(out, "ERR\n"...)
				}
			}
		}
		if err := os.WriteFile(os.Args[3], out, 0o644); err != nil {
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
		expected, err := strconv.Atoi(os.Args[4])
		if err != nil {
			os.Exit(2)
		}
		if os.Args[2] == "parse" {
			tree, perr := ParseJSON(corpus)
			if perr != nil {
				os.Exit(1)
			}
			nc, h := HashValue(tree)
			atomic.StoreInt64(&sink, int64(h))
			if nc != expected {
				os.Exit(1)
			}
		} else {
			ords, derr := DecodeOrders(corpus)
			if derr != nil {
				os.Exit(1)
			}
			h := HashOrders(ords)
			atomic.StoreInt64(&sink, int64(h))
			if len(ords) != expected {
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
		tParse := make([]float64, samples)
		tDecode := make([]float64, samples)
		tEncode := make([]float64, samples)

		var lastTree Value
		for i := -warmups; i < samples; i++ {
			t0 := time.Now()
			v, perr := ParseJSON(corpus)
			dt := float64(time.Since(t0).Nanoseconds()) / 1e6
			if perr != nil {
				os.Exit(1)
			}
			atomic.AddInt64(&sink, int64(len(v.Arr)))
			lastTree = v
			if i >= 0 {
				tParse[i] = dt
			}
		}
		nodeCount, parseCsum := HashValue(lastTree)
		lastTree = Value{}

		var lastOrders []Order
		for i := -warmups; i < samples; i++ {
			t0 := time.Now()
			ords, derr := DecodeOrders(corpus)
			dt := float64(time.Since(t0).Nanoseconds()) / 1e6
			if derr != nil {
				os.Exit(1)
			}
			atomic.AddInt64(&sink, int64(len(ords)))
			lastOrders = ords
			if i >= 0 {
				tDecode[i] = dt
			}
		}
		orderCount := len(lastOrders)
		decodeCsum := HashOrders(lastOrders)

		var lastEnc []byte
		for i := -warmups; i < samples; i++ {
			t0 := time.Now()
			enc := EncodeOrders(lastOrders)
			dt := float64(time.Since(t0).Nanoseconds()) / 1e6
			atomic.AddInt64(&sink, int64(len(enc)))
			lastEnc = enc
			if i >= 0 {
				tEncode[i] = dt
			}
		}
		encodeCsum := HashBytes(lastEnc)

		fmt.Printf(
			"{\"raw_bytes\":%d,\"node_count\":%d,\"parse_checksum\":%d,\"order_count\":%d,\"decode_checksum\":%d,\"encoded_bytes\":%d,\"encode_checksum\":%d,\"parse_ms\":%s,\"decode_ms\":%s,\"encode_ms\":%s}\n",
			len(corpus), nodeCount, parseCsum, orderCount, decodeCsum, len(lastEnc), encodeCsum,
			formatFloatSlice(tParse), formatFloatSlice(tDecode), formatFloatSlice(tEncode),
		)
	default:
		os.Exit(2)
	}
}

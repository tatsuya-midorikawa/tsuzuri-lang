package main

import (
	jsonv1 "encoding/json"
	jsonv2 "encoding/json/v2"
	"fmt"
	"math"
	"os"
	"strconv"
	"strings"
	"sync/atomic"
	"time"
)

const (
	fnvOffset = uint32(2166136261)
	fnvPrime  = uint32(16777619)
)

var sink int64

type Customer struct {
	ID    int64  `json:"id"`
	Name  string `json:"name"`
	Email string `json:"email"`
}

type Item struct {
	SKU       string  `json:"sku"`
	Title     string  `json:"title"`
	Qty       int64   `json:"qty"`
	UnitPrice float64 `json:"unit_price"`
}

type Order struct {
	ID        int64    `json:"id"`
	Customer  Customer `json:"customer"`
	Items     []Item   `json:"items"`
	Status    string   `json:"status"`
	Note      string   `json:"note"`
	CreatedAt int64    `json:"created_at"`
	Paid      bool     `json:"paid"`
	Coupon    *string  `json:"coupon"`
	Tags      []string `json:"tags"`
}

type DupProbe struct {
	A int64 `json:"a"`
}

func fnv1aStep(h, v uint32) uint32 {
	return (h ^ v) * fnvPrime
}

func fnv1aU64(h uint32, u uint64) uint32 {
	h = fnv1aStep(h, uint32(u&0xffffffff))
	return fnv1aStep(h, uint32((u>>32)&0xffffffff))
}

func fnv1aStr(h uint32, s string) uint32 {
	h = fnv1aStep(h, uint32(len(s)))
	for i := 0; i < len(s); i++ {
		h = fnv1aStep(h, uint32(s[i]))
	}
	return h
}

func visitValue(v any, nodes *int, numSum *float64, strBytes *int) {
	*nodes++
	switch x := v.(type) {
	case nil, bool:
	case float64:
		*numSum += x
	case string:
		*strBytes += len(x)
	case []any:
		for _, it := range x {
			visitValue(it, nodes, numSum, strBytes)
		}
	case map[string]any:
		for k, val := range x {
			*strBytes += len(k)
			visitValue(val, nodes, numSum, strBytes)
		}
	}
}

func hashOrders(orders []Order) uint32 {
	h := fnv1aStep(fnvOffset, uint32(len(orders)))
	for i := range orders {
		o := &orders[i]
		h = fnv1aU64(h, uint64(o.ID))
		h = fnv1aU64(h, uint64(o.Customer.ID))
		h = fnv1aStr(h, o.Customer.Name)
		h = fnv1aStr(h, o.Customer.Email)
		h = fnv1aStep(h, uint32(len(o.Items)))
		for j := range o.Items {
			it := &o.Items[j]
			h = fnv1aStr(h, it.SKU)
			h = fnv1aStr(h, it.Title)
			h = fnv1aU64(h, uint64(it.Qty))
			h = fnv1aU64(h, math.Float64bits(it.UnitPrice))
		}
		h = fnv1aStr(h, o.Status)
		h = fnv1aStr(h, o.Note)
		h = fnv1aU64(h, uint64(o.CreatedAt))
		if o.Paid {
			h = fnv1aStep(h, 1)
		} else {
			h = fnv1aStep(h, 0)
		}
		if o.Coupon != nil {
			h = fnv1aStep(h, 1)
			h = fnv1aStr(h, *o.Coupon)
		} else {
			h = fnv1aStep(h, 0)
		}
		h = fnv1aStep(h, uint32(len(o.Tags)))
		for _, t := range o.Tags {
			h = fnv1aStr(h, t)
		}
	}
	return h
}

func unmarshal(v2 bool, data []byte, dst any) error {
	if v2 {
		return jsonv2.Unmarshal(data, dst)
	}
	return jsonv1.Unmarshal(data, dst)
}

func marshal(v2 bool, src any) ([]byte, error) {
	if v2 {
		return jsonv2.Marshal(src)
	}
	return jsonv1.Marshal(src)
}

func runProbe(v2 bool) {
	var utf8Val any
	pUtf8 := "error"
	if err := unmarshal(v2, []byte{'"', 0xff, 0xfe, '"'}, &utf8Val); err == nil {
		if s, ok := utf8Val.(string); ok && strings.ContainsRune(s, '\ufffd') {
			pUtf8 = "replaced_fffd"
		} else {
			pUtf8 = "accepted"
		}
	}

	var surVal any
	pSur := "error"
	if err := unmarshal(v2, []byte(`"\ud800"`), &surVal); err == nil {
		if s, ok := surVal.(string); ok && strings.ContainsRune(s, '\ufffd') {
			pSur = "replaced_fffd"
		} else {
			pSur = "accepted"
		}
	}

	var maxV int64
	pMax := "error"
	if err := unmarshal(v2, []byte("9223372036854775807"), &maxV); err == nil {
		pMax = fmt.Sprintf("ok:%d", maxV)
	}

	var ovfTree any
	ovfT := "error"
	if err := unmarshal(v2, []byte("9223372036854775808"), &ovfTree); err == nil {
		ovfT = "ok(f64)"
	}
	var ovfI64 int64
	ovfI := "error"
	if err := unmarshal(v2, []byte("9223372036854775808"), &ovfI64); err == nil {
		ovfI = "ok"
	}

	var d257Val any
	d257 := strings.Repeat("[", 257) + strings.Repeat("]", 257)
	pD257 := "error"
	if err := unmarshal(v2, []byte(d257), &d257Val); err == nil {
		pD257 = "ok"
	}

	var dupTree map[string]any
	dupT := "error"
	if err := unmarshal(v2, []byte(`{"a":1,"a":2}`), &dupTree); err == nil {
		dupT = fmt.Sprintf("last:%v", dupTree["a"])
	}
	var dupStruct DupProbe
	dupS := "error"
	if err := unmarshal(v2, []byte(`{"a":1,"a":2}`), &dupStruct); err == nil {
		dupS = fmt.Sprintf("last:%d", dupStruct.A)
	}

	fmt.Printf(
		"{\"invalid_utf8\":\"%s\",\"lone_surrogate\":\"%s\",\"i64_max\":\"%s\",\"i64_overflow\":\"tree:%s typed_i64:%s\",\"depth_257\":\"%s\",\"duplicate_keys\":\"tree:%s typed:%s\"}\n",
		pUtf8, pSur, pMax, ovfT, ovfI, pD257, dupT, dupS,
	)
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
	if len(os.Args) < 3 {
		os.Exit(2)
	}
	v2 := os.Args[1] == "v2"
	cmd := os.Args[2]
	if cmd == "probe" {
		runProbe(v2)
		return
	}
	if cmd != "bench" || len(os.Args) != 6 {
		os.Exit(2)
	}
	corpus, err := os.ReadFile(os.Args[3])
	if err != nil {
		os.Exit(1)
	}
	warmups, _ := strconv.Atoi(os.Args[4])
	samples, _ := strconv.Atoi(os.Args[5])
	tVisit := make([]float64, samples)
	tDecode := make([]float64, samples)
	tEncode := make([]float64, samples)

	var nodeCount, strBytes int
	var numSum float64
	for i := -warmups; i < samples; i++ {
		t0 := time.Now()
		var val any
		if err := unmarshal(v2, corpus, &val); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		nc, sb := 0, 0
		ns := 0.0
		visitValue(val, &nc, &ns, &sb)
		dt := float64(time.Since(t0).Nanoseconds()) / 1e6
		atomic.AddInt64(&sink, int64(nc+sb))
		nodeCount, numSum, strBytes = nc, ns, sb
		if i >= 0 {
			tVisit[i] = dt
		}
	}

	var lastOrders []Order
	for i := -warmups; i < samples; i++ {
		t0 := time.Now()
		var ords []Order
		if err := unmarshal(v2, corpus, &ords); err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		dt := float64(time.Since(t0).Nanoseconds()) / 1e6
		atomic.AddInt64(&sink, int64(len(ords)))
		lastOrders = ords
		if i >= 0 {
			tDecode[i] = dt
		}
	}
	orderCount := len(lastOrders)
	typedCsum := hashOrders(lastOrders)

	var lastEnc []byte
	for i := -warmups; i < samples; i++ {
		t0 := time.Now()
		enc, err := marshal(v2, lastOrders)
		dt := float64(time.Since(t0).Nanoseconds()) / 1e6
		if err != nil {
			fmt.Fprintln(os.Stderr, err)
			os.Exit(1)
		}
		atomic.AddInt64(&sink, int64(len(enc)))
		lastEnc = enc
		if i >= 0 {
			tEncode[i] = dt
		}
	}
	var rtOrders []Order
	if err := unmarshal(v2, lastEnc, &rtOrders); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
	rtCsum := hashOrders(rtOrders)

	fmt.Printf(
		"{\"raw_bytes\":%d,\"node_count\":%d,\"num_sum\":%.17g,\"str_bytes\":%d,\"order_count\":%d,\"typed_checksum\":%d,\"roundtrip_checksum\":%d,\"encoded_bytes\":%d,\"tree_visit_ms\":%s,\"typed_decode_ms\":%s,\"typed_encode_ms\":%s}\n",
		len(corpus), nodeCount, numSum, strBytes, orderCount, typedCsum, rtCsum, len(lastEnc),
		formatFloatSlice(tVisit), formatFloatSlice(tDecode), formatFloatSlice(tEncode),
	)
}

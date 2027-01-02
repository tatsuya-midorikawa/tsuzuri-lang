package main

import (
	"fmt"
	"os"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	transferCap = 1024
	chunkCap    = 64
	chunkBytes  = 65536
	shardCount  = 64
)

type chunk struct {
	start int
	end   int
}

type shard struct {
	mu sync.Mutex
	m  map[int64]int64
}

func mixValue(x int64) int64 {
	return (x*1664525 + 1013904223) & 0x7fffffff
}

func runChannelTransfer(workers int, count int64) int64 {
	jobs := make(chan int64, transferCap)
	results := make(chan int64, workers)
	for w := 0; w < workers; w++ {
		go func() {
			var acc int64
			for x := range jobs {
				acc += mixValue(x)
			}
			results <- acc
		}()
	}
	for i := int64(0); i < count; i++ {
		jobs <- i
	}
	close(jobs)
	var total int64
	for w := 0; w < workers; w++ {
		total += <-results
	}
	return total
}

func sendChunks(data []byte, jobs chan<- chunk) {
	n := len(data)
	for pos := 0; pos < n; {
		end := pos + chunkBytes
		if end >= n {
			end = n
		} else {
			for end < n && data[end] != '\n' {
				end++
			}
			if end < n {
				end++
			}
		}
		jobs <- chunk{start: pos, end: end}
		pos = end
	}
	close(jobs)
}

func parseLine(data []byte, pos int, end int) (int64, int64, int) {
	i := pos
	var uid int64
	for i < end && data[i] != ',' {
		uid = uid*10 + int64(data[i]-'0')
		i++
	}
	if i < end {
		i++
	}
	for i < end && data[i] != ',' {
		i++
	}
	if i < end {
		i++
	}
	var amount int64
	for i < end && data[i] != '\n' {
		amount = amount*10 + int64(data[i]-'0')
		i++
	}
	if i < end {
		i++
	}
	return uid, amount, i
}

func parseChunkLocal(data []byte, start int, end int, table map[int64]int64) {
	for i := start; i < end; {
		uid, amount, next := parseLine(data, i, end)
		table[uid] += amount
		i = next
	}
}

func mapChecksum(table map[int64]int64) int64 {
	var total int64
	for k, v := range table {
		total += (k + 1) * v
	}
	return total
}

func runLogAggregate(workers int, data []byte) int64 {
	jobs := make(chan chunk, chunkCap)
	results := make(chan map[int64]int64, workers)
	for w := 0; w < workers; w++ {
		go func() {
			local := make(map[int64]int64)
			for c := range jobs {
				parseChunkLocal(data, c.start, c.end, local)
			}
			results <- local
		}()
	}
	sendChunks(data, jobs)
	merged := <-results
	for w := 1; w < workers; w++ {
		part := <-results
		for k, v := range part {
			merged[k] += v
		}
	}
	return mapChecksum(merged)
}

func parseChunkShared(data []byte, start int, end int, shards []shard) {
	for i := start; i < end; {
		uid, amount, next := parseLine(data, i, end)
		s := &shards[uid&63]
		s.mu.Lock()
		s.m[uid] += amount
		s.mu.Unlock()
		i = next
	}
}

func runSharedTable(workers int, data []byte) int64 {
	shards := make([]shard, shardCount)
	for i := range shards {
		shards[i].m = make(map[int64]int64)
	}
	jobs := make(chan chunk, chunkCap)
	var wg sync.WaitGroup
	wg.Add(workers)
	for w := 0; w < workers; w++ {
		go func() {
			defer wg.Done()
			for c := range jobs {
				parseChunkShared(data, c.start, c.end, shards)
			}
		}()
	}
	sendChunks(data, jobs)
	wg.Wait()
	var total int64
	for i := range shards {
		shards[i].mu.Lock()
		total += mapChecksum(shards[i].m)
		shards[i].mu.Unlock()
	}
	return total
}

func runWorkload(workload string, workers int, count int64, data []byte) (int64, bool) {
	switch workload {
	case "channel_transfer":
		return runChannelTransfer(workers, count), true
	case "log_aggregate":
		return runLogAggregate(workers, data), true
	case "shared_table":
		return runSharedTable(workers, data), true
	default:
		return 0, false
	}
}

func fmtMs(vals []float64) string {
	parts := make([]string, len(vals))
	for i, v := range vals {
		parts[i] = fmt.Sprintf("%.6f", v)
	}
	return "[" + strings.Join(parts, ",") + "]"
}

func loadInput(workload string, arg string) (int64, []byte, error) {
	if workload == "channel_transfer" {
		count, err := strconv.ParseInt(arg, 10, 64)
		return count, nil, err
	}
	data, err := os.ReadFile(arg)
	return 0, data, err
}

func main() {
	if len(os.Args) < 2 {
		os.Exit(2)
	}
	switch os.Args[1] {
	case "once":
		if len(os.Args) != 6 {
			os.Exit(2)
		}
		workload := os.Args[2]
		workers, err := strconv.Atoi(os.Args[3])
		if err != nil || workers <= 0 {
			os.Exit(2)
		}
		expected, err := strconv.ParseInt(os.Args[5], 10, 64)
		if err != nil {
			os.Exit(2)
		}
		count, data, err := loadInput(workload, os.Args[4])
		if err != nil {
			os.Exit(1)
		}
		actual, ok := runWorkload(workload, workers, count, data)
		if !ok {
			os.Exit(2)
		}
		if actual != expected {
			os.Exit(1)
		}
	case "bench":
		if len(os.Args) != 7 {
			os.Exit(2)
		}
		workload := os.Args[2]
		workers, err := strconv.Atoi(os.Args[3])
		if err != nil || workers <= 0 {
			os.Exit(2)
		}
		warmups, err := strconv.Atoi(os.Args[5])
		if err != nil || warmups < 0 {
			os.Exit(2)
		}
		samples, err := strconv.Atoi(os.Args[6])
		if err != nil || samples <= 0 {
			os.Exit(2)
		}
		count, data, err := loadInput(workload, os.Args[4])
		if err != nil {
			os.Exit(1)
		}
		times := make([]float64, samples)
		var checksum int64
		hasChecksum := false
		for i := -warmups; i < samples; i++ {
			t0 := time.Now()
			got, ok := runWorkload(workload, workers, count, data)
			elapsed := float64(time.Since(t0).Nanoseconds()) / 1e6
			if !ok {
				os.Exit(2)
			}
			if hasChecksum {
				if got != checksum {
					os.Exit(1)
				}
			} else {
				checksum = got
				hasChecksum = true
			}
			if i >= 0 {
				times[i] = elapsed
			}
		}
		fmt.Printf("{\"checksum\":%d,\"samples_ms\":%s}\n", checksum, fmtMs(times))
	default:
		os.Exit(2)
	}
}

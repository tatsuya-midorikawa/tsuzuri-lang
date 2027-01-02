# PS37: `tzroutine` チャネルの高速リング折り返し・スカラ送受信特殊化と非競合 `Mutex.with_lock` の軽量化

| 項目 | 内容 |
| --- | --- |
| ID | PS37 |
| 分類 | 実行速度（並行ランタイム `src/runtime/tzroutine.c` および同期コード生成 `src/llvm_sync.rs`） |
| 優先度 | P2（`PX13` 計測で `channel_transfer` 1 ワーカーが Rust 比 3.29 倍・Go 比 2.79 倍遅く、`shared_table` 1 ワーカーでもロック・ハッシュ経路に差がある） |
| 規模 | M |
| 依存 | [PX13](_completed/PX13-concurrent-channel-pipeline-multi-language-benchmark.md) |
| 関連 | [PW47](_completed/PW47-wave47-json-pipeline-and-bplus-tree-cross-language-benchmarks.md)・[PS33](PS33-hashmap-cold-sip13-outline-reflexive-eq-elision-and-scalar-probe.md) |
| 状態 | todo |
| 起票 | 2027-01-03（`PW47` / `PX13` の Apple M1 Max 独立 3 試行計測から起票。`tsuzuri 2027.1.1+stable.4`、コミット `1f91a6ae8742`） |
| 承認 | 不要（`Channel` / `Mutex` の FIFO 順序・クローズ意味論・デッドロック検出を保持するランタイムおよびコード生成最適化） |
| 主な影響ファイル | `src/runtime/tzroutine.c`, `src/llvm_sync.rs`, `tests/benchmark_pipeline.mjs` |

## 実装者向け早見

- `benchmarks/run-pipeline.mjs`（Apple M1 Max、独立 3 試行中央値、生データ `target/perf/PX13-after`）の計測結果は以下のとおりである。
  - `channel_transfer`（1,000,000 件の `i64` 転送、容量 1,024）: ワーカー 1 で Tsuzuri `87.050 ms`（CPU `160 ms`、87.1 ns/件）に対し Rust `26.461 ms`・Go `31.218 ms`・C# `69.252 ms`・Zig `78.794 ms`。ワーカー 4 では Tsuzuri `71.300 ms` で Rust（`71.311 ms`）と同等・Zig / C# より高速だが Go（`47.094 ms`）より遅い。ワーカー 8 では Tsuzuri `79.188 ms` で Zig / C# より高速だが Go（`58.610 ms`）・Rust（`71.056 ms`）より遅い。
  - `log_aggregate`（8 MiB ログ並列集計）: ワーカー 8 で Tsuzuri `3.518 ms` が Go（`3.532 ms`）・Zig（`3.746 ms`）・C#（`7.506 ms`）を上回る一方、Rust（`2.854 ms`）に 1.23 倍の差がある（ワーカー 1: `13.180 ms` 対 Rust `10.093 ms` / Go `10.470 ms`、ワーカー 4: `4.211 ms` 対 Rust `3.391 ms` / Go `3.570 ms`）。
  - `shared_table`（64 シャード `Mutex<HashMap<i64, i64>>`）: ワーカー 8 で Tsuzuri `24.688 ms` が Go（`29.140 ms`）・Rust（`33.584 ms`）を上回る一方、ワーカー 1（`17.486 ms` 対 C# `10.624 ms`・Go `12.016 ms`・Rust `13.467 ms`）およびワーカー 4（`22.590 ms` 対 Rust `17.552 ms`・C# `18.126 ms`・Zig `20.480 ms`）で単一ロックあたりのコストが表れている。

## 原因

1. `src/runtime/tzroutine.c` の `tzr_chan_send` / `tsuzuri_tz_chan_recv`（5131〜5195 行）は、1 メッセージごとに 64 ビット符号なし剰余 `(c->sendx + 1) % c->capacity`（`udiv` 命令）を実行し、可変サイズ `memcpy(..., c->elem_size)` を呼び出し、毎回 `tzr_current()` のスレッドローカル参照とロック取得・解放を行っている。
2. `channel_transfer` でバッファが満杯／空境界に達した際の `tzr_park` / `tzr_ready_unlock` によるスケジューラ受け渡し頻度が高く、1 ワーカーの SPSC 的な往復でも CPU 時間が `160 ms`（Go / Rust の 4 倍）に膨らんでいる。
3. `shared_table` のワーカー 1 では `Mutex.with_lock` の非競合ロック取得・解放とクロージャ呼び出し、および 567,681 回の `HashMap.change_mut`（`i64` キーに対する SipHash-1-3、`PS33` 関連）のオーバーヘッドが支配的である。

## 改善方針

1. `tzr_chan_send`・`tsuzuri_tz_chan_recv` のリング添字更新を `uint64_t next = idx + 1; idx = (next == cap) ? 0 : next;`（または 2 のべき乗マスク）へ置換し、`udiv` 命令を排除する。
2. `elem_size == 8`（および 1/2/4 バイト）のスカラ要素に対して `memcpy` の代わりに直接ロード／ストアを行う高速経路を設ける。また同一チャネルの連続送受信で不要な待機キュー確認と `tzr_current()` 呼び出しを最小化する。
3. `Mutex.with_lock` の非競合パスをインライン化し、クロージャ本体を間接呼び出しなしで展開できる形にする。

## 受け入れ条件

- [ ] `benchmarks/run-pipeline.mjs` の `channel_transfer`（ワーカー 1・4・8）および `shared_table`（ワーカー 1・4）が、`target/perf/PX13-after` を基準に同条件の独立 3 試行で改善する。
- [ ] `tests/benchmark_pipeline.mjs` および `tzroutine` / `Channel` / `Mutex` / `select` の既存テスト（デッドロック検出・WASM 含む）がすべて通過する。

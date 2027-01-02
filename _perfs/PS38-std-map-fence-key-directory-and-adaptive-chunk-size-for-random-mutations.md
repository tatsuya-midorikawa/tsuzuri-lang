# PS38: `std/Map` のフェンスキー索引配列化とランダム更新向けチャンク容量調整

| 項目 | 内容 |
| --- | --- |
| ID | PS38 |
| 分類 | 実行速度（`std/Map.tz`） |
| 優先度 | P2（`PX14` 計測で `std/Map` は `lookup_random`・`insert_ascending`・1M ピーク RSS で全 5 言語中 1 位だが、`insert_random` / `remove_random` で Rust `BTreeMap` 比 1.81〜1.97 倍の差がある） |
| 規模 | M |
| 依存 | [PX14](_completed/PX14-bplus-tree-suite-and-standard-ordered-map-comparison.md) |
| 関連 | [PW47](_completed/PW47-wave47-json-pipeline-and-bplus-tree-cross-language-benchmarks.md) |
| 状態 | todo |
| 起票 | 2027-01-03（`PW47` / `PX14` の Apple M1 Max 独立 3 試行計測から起票。`tsuzuri 2027.1.1+stable.4`、コミット `1f91a6ae8742`） |
| 承認 | 不要（`std/Map` の公開 API・昇順反復順序・`Map.chunk_count` の実装詳細注記を保つ内部表現改善） |
| 主な影響ファイル | `std/Map.tz`, `tests/benchmark_libraries.mjs` |

## 実装者向け早見

- `benchmarks/run-libraries.mjs --tables ordered_map`（Apple M1 Max、独立 3 試行中央値、生データ `target/perf/PX14-after`）において、Tsuzuri `std/Map` は `lookup_random`（`10k`: `0.316 ms`、`100k`: `5.319 ms`、`1M`: `167.732 ms`）、`insert_ascending`（`1M`: `4.997 ms`、Rust `BTreeMap` `58.779 ms` の 11.8 倍高速）、および 100k / 1M のピーク RSS（`4.50 MiB` / `31.06 MiB`）で全 5 言語中 1 位を記録した。
- 一方、ランダム更新では Rust `BTreeMap` に対して以下の差が出ている（`1M` 件では C++ `std::map`・Zig `std.Treap`・C# `SortedDictionary` を上回る）:
  - `insert_random`: `10k` `1.028 ms` 対 `0.667 ms`（1.54 倍）、`100k` `16.923 ms` 対 `9.033 ms`（1.87 倍）、`1M` `327.577 ms` 対 `166.352 ms`（1.97 倍）。
  - `remove_random`: `10k` `0.949 ms` 対 `0.775 ms`（1.22 倍）、`100k` `15.810 ms` 対 `10.424 ms`（1.52 倍）、`1M` `367.373 ms` 対 `202.637 ms`（1.81 倍）。
- 自作 `benchmarks/algorithm/bptree` では命令型 Tsuzuri が 3 種目幾何平均 `4.370 ms` で全 10 実装中 1 位となったが、純粋関数型 `Tsuzuri (FP)`（`4.656 ms`、288 SLOC）の `bptree_update`（`11.779 ms` 対 `10.274 ms`）では `run-handoff.mjs --profile` により `_platform_memmove` が 28.4%・`tz.rt.tsuzuri_small_free_med` が 6.0% を占めることが確認されている。

## 原因

1. `std/Map.tz`（6〜140 行）は `MAX_CHUNK = 512` のフラットなチャンク配列 `rest: Vec<Vec<Entry<'key, 'value>>>` を採用している。`(i64, i64)` エントリは 16 バイトであり、1 チャンク最大 8 KiB に達するため、ランダム挿入・削除のたびにチャンク内平均 192〜256 要素（3〜4 KiB）の `memmove` が発生する（Rust `BTreeMap` は `B = 6` で最大 11 キー）。
2. `N = 1,000,000` ではチャンク数が約 2,600〜3,900 個になり、チャンク分割・結合のたびに `rest` 内の `Vec` 記述子（24 バイト）を平均半分移動する $O(N / B)$ のコストが生じる。また `locate_slices` は二分探索の各ステップで `rest[middle - 1]` のポインタを辿って `chunk[chunk.length - 1].key` を読むため、キャッシュミスが増加する。

## 改善方針

1. `Map` 構造体に各チャンクの最大キーを連続配置したフェンスキー配列 `max_keys: Vec<'key>`（または一定チャンク数以上で 2 段 B+ 木ディレクトリ）を導入し、`locate_slices` のポインタ追跡とチャンク分割・結合時の $O(N / B)$ 記述子移動を解消する。
2. ランダム挿入・削除時のチャンク内移動量を減らすため、単層上限 `SINGLE_LIMIT` と昇順追記の右端高速経路を維持しつつ、多層チャンクの `MAX_CHUNK`（例: 128 または 256）を実測で比較検証する。

## 受け入れ条件

- [ ] `benchmarks/run-libraries.mjs --tables ordered_map` の `insert_random`・`remove_random`（`10k`・`100k`・`1M`）が `target/perf/PX14-after` 基準で大幅に改善し、`lookup_random`・`insert_ascending`・ピーク RSS の優位性を大きく損なわない。
- [ ] `std/Map`・`std/Set` の全テスト、`benchmarks/ordered/Main.tz`、および `tests/benchmark_libraries.mjs` がすべて通過する。

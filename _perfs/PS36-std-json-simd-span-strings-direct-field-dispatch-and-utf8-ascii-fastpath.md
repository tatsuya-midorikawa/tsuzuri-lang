# PS36: `std/Json` の SIMD ASCII スパン文字列デコード・直接フィールドディスパッチおよび UTF-8 検証高速経路

| 項目 | 内容 |
| --- | --- |
| ID | PS36 |
| 分類 | 実行速度（`std/Json.tz` および文字列 UTF-8 検証ランタイム `tz.string.validate_utf8`） |
| 優先度 | P2（`PX12` 計測で `std/Json` は 7 言語 8 実装中 2 位だが Rust `serde_json` 比 1.09〜1.21 倍、自作 `json_decode` は C++ 比 +9.7% の差が残る） |
| 規模 | M |
| 依存 | [PX12](_completed/PX12-json-algorithm-suite-and-standard-json-library-comparison.md) |
| 関連 | [PW47](_completed/PW47-wave47-json-pipeline-and-bplus-tree-cross-language-benchmarks.md) |
| 状態 | todo |
| 起票 | 2027-01-03（`PW47` / `PX12` の Apple M1 Max 独立 3 試行計測と `run-handoff.mjs --profile` から起票。`tsuzuri 2027.1.1+stable.4`、コミット `1f91a6ae8742`） |
| 承認 | 不要（RFC 8259 のエラー種別・重複キー検出・深さ上限・文字検証の意味論を保持する内部高速化） |
| 主な影響ファイル | `std/Json.tz`, `src/llvm_strings.rs`, `tests/benchmark_libraries.mjs` |

## 実装者向け早見

- `benchmarks/run-libraries.mjs --tables json`（1 MiB 注文 JSON コーパス、Apple M1 Max、独立 3 試行中央値、生データ `target/perf/PX12-after`）で、Tsuzuri `std/Json` は Go（`encoding/json`・`encoding/json/v2`）・Zig `std.json`・C# `System.Text.Json`・Node.js `JSON`・Python `json` をすべて上回る一方、Rust `serde_json` に対して `tree_visit` が `6.125 ms` 対 `5.062 ms`（1.21 倍）、`typed_decode` が `2.753 ms` 対 `2.454 ms`（1.12 倍）、`typed_encode` が `1.101 ms` 対 `1.010 ms`（1.09 倍）となっている。
- 自作 `benchmarks/algorithm/json` では Tsuzuri が 3 種目幾何平均 `1.425 ms` で全 10 実装中 1 位、`Tsuzuri (FP)` が `1.592 ms` で 2 位となったが、`json_decode` 単体では C++ `1.976 ms` に対し Tsuzuri が `2.168 ms`（+9.7%）、`Tsuzuri (FP)` が `2.599 ms` である。
- `run-handoff.mjs --suite algorithm --profile`（`json` `tsuzuri_fp`）では、`tz.string.validate_utf8.portable` がスタックサンプルの 7.2% を占め、`tz.vec.grow_one`（21,151 回・3.12 MiB/サンプル）と `tz.drop.rec.JsonEngine.Value`（7.6%）・`tz.rt.tsuzuri_small_free_med`（7.6%）が主要コストとして確認されている。

## 原因

1. `std/Json.tz` の `parse_string`（78〜141 行）は、エスケープのない通常の ASCII 文字列であっても 1 バイトずつ `Vec.push_owned (byte as i16u)` を繰り返し、最後に `String.of_u16 (Vec.to_array units)` で再コピーしている。1 文字列あたり 2 回以上のヒープ確保と UTF-16 変換ループが発生する。
2. `std/Json.tz` のオブジェクトデコード（`first_duplicate`、208〜224 行）は 16 要素以下のオブジェクトでキー文字列を毎回 `string` として実体化したうえで $O(k^2)$ の比較を行っており、既知フィールドへのディスパッチでもキー文字列の一時確保が発生する。また `Value.Number (Numeral { text: utf8string })` は数値ごとにヒープ上のバイト列コピーを伴う。
3. 文字列生成時の UTF-8 検証（`tz.string.validate_utf8.portable`）がスカラー 1 バイト走査になっており、ASCII スパンを 16 バイト SIMD / 8 バイト SWAR で一括通過する高速経路がない。

## 改善方針

1. `std/Json.tz` の `parse_string` にエスケープなしスパンの高速走査を追加し、ASCII のみの文字列は `Vec<i16u>` を経由せずコンパクト ASCII 文字列へ直接構築する。
2. `std/Json.tz` の型付きオブジェクトデコード経路で、入力バイト列スライス上のキー長・先頭バイトによる直接ディスパッチと、重複キー検査のハッシュ／ビットセット高速化を行う。
3. `src/llvm_strings.rs` の UTF-8 検証経路へ 16 バイト SIMD / SWAR の全 ASCII 高速経路を追加し、`json_decode` および `std/Json` の文字列構築コストを同時に削減する。

## 受け入れ条件

- [ ] `std/Json` の `tree_visit`・`typed_decode`・`typed_encode` および自作 `json_decode` が、`target/perf/PX12-after` を基準に同条件の独立 3 試行で改善し、既存の `std/Json` テストと `tests/benchmark_libraries.mjs` の 6 項目プローブ結果が変わらない。
- [ ] `tz.string.validate_utf8` の不正 UTF-8・境界長（0〜32 バイト）・非 ASCII 混在の境界テスト（Native / WASM、`-O0` / `-O3`）がすべて通過する。

# PS34: 純粋関数型制約を維持した `deflate`／`dijkstra`（`tsuzuri_fp`）のデータ表現・線形再利用・単一パススキャナ改善

| 項目 | 内容 |
| --- | --- |
| ID | PS34 |
| 分類 | 実行速度（純粋関数型ベンチマーク `benchmarks/algorithm/{deflate,dijkstra}/tsuzuri_fp` のデータ構造幅・インライン境界・線形所有バッファ設計の改善） |
| 優先度 | P1（`tests/benchmark_algorithm.mjs` の純粋関数型静的制約を 100% 維持したまま、手続き型とのアルゴリズム粒度・データ幅の非対称性［`walk_chain` 13 引数呼び出し、毎反復 26,100 回のハフマン木ヒープ確保、24〜32 B 要素幅、CSV 多重走査、SSSP 64-bit エポックマスク］を解消する） |
| 規模 | L |
| 依存 | ([PS31](PS31-bytes-repeat-copy-short-match-registers-and-short-span-find-swar.md)), ([PS32](PS32-priority-queue-loop-bounds-proofs-and-flat-copy-single-pass-sift.md)), ([PS33](PS33-hashmap-cold-sip13-outline-reflexive-eq-elision-and-scalar-probe.md)), ([PM44](PM44-unpack-helper-slot-forwarding-and-multi-scalar-union-tag-packing.md)), ([D35](../_features/D35-bytes-32bit-ascii-integer-scanners-and-fast-digit-loops.md)) |
| 後続 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 関連 | [PR59](_completed/PR59-linear-owned-scratch-reuse-api-and-epoch-state-pattern.md)・[PR60](_completed/PR60-functional-bulk-bytes-and-scanner-stdlib-combinators.md)・[PS28](PS28-accumulator-promotion-for-self-tail-recursion-moved-buffers-and-size-levels.md)・[PM45](PM45-single-threaded-large-buffer-delayed-free-cache-evaluation.md) |
| 親 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 状態 | todo |
| 起票 | 2027-01-02（`benchmarks/algorithm/{deflate,dijkstra}/tsuzuri_fp` 対 `tsuzuri` の全 9 種目プロファイル・逆アセンブリ・確保プローブ分析から起票。`tsuzuri 2027.1.1+stable.4`） |
| 承認 | 不要（公開言語仕様・標準ライブラリ API を変えず、`tests/benchmark_algorithm.mjs` の純粋関数型ルールおよび全境界・1 MiB 出力一致契約を厳守する改善） |
| 主な影響ファイル | `benchmarks/algorithm/deflate/tsuzuri_fp/Deflate.tz`, `benchmarks/algorithm/deflate/tsuzuri_fp/Main.tz`, `benchmarks/algorithm/dijkstra/tsuzuri_fp/Dijkstra.tz`, `benchmarks/algorithm/dijkstra/tsuzuri_fp/Main.tz`, `tests/benchmark_algorithm.mjs` |

## 実装者向け早見

- `コンパイラ・標準ライブラリ側の改善（PS28・PS31〜PS33・PM44・D35 Phase 1）` とは独立に、手続き型 `tsuzuri` と純粋関数型 `tsuzuri_fp` の間に残っている**データ型定義の幅・インライン境界・ヒープ木対インデックス配列・1 行多重スキャン**の非対称性を、純粋関数型制約（`let mut`・`ref mut`・`while`・`for`・`break`・`continue`・命令型 `return` すべて **0 件**）を維持したまま解消します。
- Wave 41（`PW41`）では、まず `tsuzuri_fp` 無変更の状態でコンパイラ・標準ライブラリ施策の単体改善量を計測できるよう、本チケットをその後段（Stage B）または独立コミットとして適用します。

### A. `deflate/tsuzuri_fp/Deflate.tz`・`Main.tz` の改善 3 項目

1. **`walk_chain` の `@inline(always)` 化と `prev` スライス長の事前証明（`deflate_default` の `+30.5 M` 命令を解消）**:
   - `walk_chain`（`Deflate.tz:635-668`）は純粋末尾再帰で単一ループへ変換されているが、13 引数の独立関数（182 命令）のまま 1 バイトあたり最大 2 回（遅延一致探索を含む）呼び出され、毎回 `x19〜x30` の退避・復元（`stp`/`ldp` 12 対）を実行して `deflate_default` CPU 時間の **67.7%** を占めている。
   - `walk_chain` に `@inline(always)` を付与して `find_chain_match` / `compress_default_with` へ展開し、`find_chain_match` 冒頭に `assert (prev.length >= WINDOW_SIZE)` を置いて `prev[cur &&& WINDOW_MASK]` のループ内境界検査も同時に消去する。
2. **ハフマン木構築のボックス再帰共用体（`26,100` 回確保/反復）から線形所有 `Vec` 上の添字 2 キュー方式への置換**:
   - 現在 `HuffTree` / `HuffList`（`Deflate.tz:50-58`）が `Branch` / `HCons` ごとにヒープセルを確保・解放しており、`fast` / `default` で 1 反復あたり約 `26,100` 回（`pop_min_tree` `15,478` 回＋`build_huffman_codes` `10,608` 回、約 `1.51 MB`）の小確保が発生している。
   - `CompressScratch` 内の線形所有 `Vec` をノード配列として再利用（`Vec.clear`）し、葉配列と内部ノード配列の 2 カーソル（整数インデックス）を純粋末尾再帰でマージする 2 キュー方式へ置き換え、ブロックごとのハフマン木ヒープ確保を **0 回**にする。
3. **`Token`・`DecodeEntry` の狭幅化、Fixed ハフマン表の `const def` 化、および出力 `Vec<ubyte>` の線形再利用**:
   - `union Token = Lit of ubyte | Match of i64 * i64`（現在 24 B/要素、64 Ki 要素で 1.5 MiB）を `Match of i16u * i16u` へ狭幅化する（`PM44` Phase 2 と組み合わせて最大 8 B/要素、メモリ帯域 1/3）。
   - `DecodeEntry`（`Deflate.tz:60-66`、現在 `i64` 3 個＋タグで 32 B/要素）のフィールドを `i16u` / `ubyte` へ狭幅化する（8 B/要素、帯域 1/4）。
   - 実行時に毎回構築している `make_fixed_tables`（`Deflate.tz:830-838`）を `LEN_SLOT` と同じ `const def`（コンパイル時 `.rodata` 定数）へ変更する。
   - `CompressScratch` および新設する `InflateScratch`（`decompress_with :: ref [ubyte] -> own InflateScratch -> (Result<..., ...> * InflateScratch)`、単発 `decompress` は薄いラッパとして維持）で出力 `Vec<ubyte>` と動的デコード表 `Vec<DecodeEntry>` を `Vec.clear` 再利用し、手続き型と同条件で毎反復 1 MiB の OS `malloc` / `madvise` を除去する（入力データの事前計算キャッシュは一切持たない）。

### B. `dijkstra/tsuzuri_fp/Dijkstra.tz`・`Main.tz` の改善 3 項目

1. **CSV 1 行パースの単一パス純粋末尾再帰スキャナ化（`dijkstra_build` の CPU 50.3% を短縮）**:
   - `parse_csv_line`＋`parse_dist100`（`Dijkstra.tz:66-92`）で 1 行（約 18〜45 B）ごとに `Bytes.find_from ','B` × 3 回と `Bytes.read_i64` × 3 回を個別呼び出しする代わりに、左から 1 パスでカンマ区切り符号なし整数フィールドと小数点第 2 位固定小数を読む純粋末尾再帰ヘルパ（`D35` Phase 2 統合時は `Bytes.read_u32` も活用可能）へ置き換える。
2. **SSSP 用 32-bit 距離配列と双方向探索用 64-bit エポック配列の分離**:
   - 全頂点（9,131 頂点）を訪問する `sssp`（`Dijkstra.tz:235-264`）では、`SearchScratch` に 36 KiB の `Vec<i32>` 距離バッファを持たせてクエリ先頭で `Vec.fill DIST_INF` し、72 KiB の `Vec<i64>` に対する約 36 万回の辺緩和ごとの 64-bit エポックマスク展開（`unpack_dist` / `pack_dist`）をなくす。疎探索の `bidir` は既存の O(1) エポック方式を維持する。
3. **経路復元の `List` から線形所有 `Vec<i32>`（`Vec.push_owned`＋`Vec.reverse`）への置換**:
   - `trace_backward` / `stitch_bidir_route`（`Dijkstra.tz:225-233, 324-337`）の逆順経路構築アキュムレータを `List` から線形所有 `Vec<i32>`（必要なら `SearchScratch` 内で容量温存、出口でスライスまたは exact-size 配列化）へ変更し、`sssp` 86 回・`bidir` 644 回のチャンク確保を 0 回にする。

## 目的

1. 純粋関数型スタイル（可変変数・可変参照・手続き型ループ・命令型早期リターンすべて 0 件）のまま、`deflate` と `dijkstra` の両方で `regex`（手続き型比 `1.10×`）と同水準の実行速度・ゼロ余剰確保を実現できることを実証する。

## 着手条件と停止条件

- **着手条件**: 単独でも着手可能だが、`PW41` の効果分離計測（Stage A → Stage B）のため、コンパイラ・標準ライブラリ側の `PS31`〜`PS33`・`PM44` の計測後に統合することを推奨する。
- **停止条件**:
  - **S1**: `Deflate.tz`・`Dijkstra.tz`・各 `Main.tz` に `let mut`・`ref mut`・`while`・`for`・`break`・`continue`・命令型 `return` が 1 箇所でも入った場合（`tests/benchmark_algorithm.mjs` の静的検査で機械的に拒否する）。
  - **S2**: 手続き型 `tsuzuri`（および C / C++ / Rust 実装）が保持していない種類の入力依存キャッシュを `Scratch` に持たせるなど、ベンチマーク比較の公平性を損なう変更が含まれる場合。
  - **S3**: 単発呼び出し API（`compress_fast`・`compress_default`・`decompress`・`sssp`・`bidir`）のシグネチャや境界テスト 25 / 28 件・1 MiB コーパスのチェックサム・圧縮サイズに 1 ビットでも不一致が出た場合（ハフマン符号長タイブレーク規則が変わると圧縮バイト列が変わるため、既存の葉・内部ノード順序と完全一致させること）。

## 現状と計測

ベースライン（`tsuzuri 2027.1.1+stable.4`、`-O3 --cpu generic`、1 MiB コーパス 1 反復あたり）：

| 種目 | 手続き型 `Tsuzuri` | 純粋関数型 `Tsuzuri (FP)` | 時間比 | 命令数（手続 vs FP） | FP 確保回数（prog / OS） |
| --- | ---: | ---: | ---: | ---: | ---: |
| `deflate/fast` | 1.512 ms | 1.925 ms | 1.27× | 19.484 M vs 22.882 M | 26,135 / 65 |
| `deflate/default` | 7.007 ms | 8.772 ms | 1.25× | 83.155 M vs 113.696 M | 26,001 / 65 |
| `deflate/inflate` | 0.588 ms | 0.799 ms | 1.36× | 8.882 M vs 10.481 M | 123 / 47 |
| `dijkstra/build` | 1.202 ms | 2.307 ms | 1.92× | 13.858 M vs 21.854 M | 12 / 12 |
| `dijkstra/sssp` | 3.687 ms | 4.820 ms | 1.31× | 28.069 M vs 39.744 M | 86 / 0 |
| `dijkstra/bidir` | 4.343 ms | 5.495 ms | 1.27× | 38.684 M vs 54.665 M | 644 / 0 |

## 変えてはいけない意味

1. **純粋関数型静的ガードの完全遵守**: `tests/benchmark_algorithm.mjs` の純粋関数型検査（全 `tsuzuri_fp/*.tz` ファイル対象）を 1 行も緩和しない。
2. **圧縮ストリームと最短経路出力のビット単位一致**: `deflate` 25 境界ケース＋1 MiB コーパスの圧縮サイズ・CRC32・展開結果、および `dijkstra` 28 境界ケース＋1 MiB コーパスの距離・経路チェックサムが手続型と完全一致すること。

## 進め方

### Phase 1: `deflate/tsuzuri_fp` の純粋関数型高速化
- `walk_chain` の `@inline(always)` 化＋`prev` 長証明、`Token` / `DecodeEntry` 狭幅化、`const def` Fixed ハフマン表、添字 2 キューハフマン構築、および `InflateScratch` 線形出力再利用を実装し、`tests/benchmark_algorithm.mjs` で全ケース一致と確保回数激減を確認する。

### Phase 2: `dijkstra/tsuzuri_fp` の純粋関数型高速化
- 単一パス末尾再帰 CSV 行パーサ、`SearchScratch` の SSSP 専用 `Vec<i32>` 距離配列分離、および `Vec<i32>` 線形経路復元を実装し、`tests/benchmark_algorithm.mjs` で全ケース一致と `sssp`/`bidir` 反復中の追加確保 0 回を確認する。

## テスト計画

- `target/debug/tsuzuri fmt --check benchmarks/algorithm/deflate/tsuzuri_fp benchmarks/algorithm/dijkstra/tsuzuri_fp`
- `node scripts/slot.mjs -- node tests/benchmark_algorithm.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `tests/benchmark_algorithm.mjs`（純粋関数型静的制約検査、`deflate` 25 境界ケース、`regex` 28 境界ケース、`dijkstra` 28 境界ケース、および 1 MiB コーパス完全一致）がすべて通過する。
- [ ] `deflate/tsuzuri_fp` の `fast` / `default` におけるハフマン木構築由来の小確保（旧 `~26,100` 回/反復）および `dijkstra/tsuzuri_fp` の `sssp` / `bidir` における経路復元小確保（旧 `86` 回 / `644` 回）が **0 回**になる。
- [ ] `deflate` 3 種目および `dijkstra` 3 種目の 1 反復あたり実行命令数と実行時間が大幅に短縮される（変更前後の実測値を本チケットに記録する）。

# PS34: 純粋関数型制約を維持した `deflate`／`dijkstra`／`regex`（`tsuzuri_fp`）のデータ表現・線形再利用・単一パススキャナ改善

| 項目 | 内容 |
| --- | --- |
| ID | PS34 |
| 分類 | 実行速度（純粋関数型ベンチマーク `benchmarks/algorithm/{deflate,dijkstra,regex}/tsuzuri_fp` のデータ構造幅・線形所有バッファ設計の改善。ベンチマークのソースだけを変更し、コンパイラと標準ライブラリは変更しない） |
| 優先度 | P2（`tests/benchmark_algorithm.mjs` の純粋関数型静的制約を 100% 維持したまま、手続き型とのアルゴリズム粒度・データ幅の非対称性［毎反復 26,100 回のハフマン木ヒープ確保、24〜32 B 要素幅、CSV 多重走査、SSSP 64-bit エポックマスク、8 B の DFA 遷移表要素］を解消する。試作で計測した項目の効果は種目ごとに 1〜10% で、他のプログラムは速くならないため、汎用の子チケットより後に実施する） |
| 規模 | L |
| 依存 | ([PS31](PS31-bytes-repeat-copy-short-match-registers-and-short-span-find-swar.md)), ([PS32](PS32-priority-queue-loop-bounds-proofs-and-flat-copy-single-pass-sift.md)), ([PS33](PS33-hashmap-cold-sip13-outline-reflexive-eq-elision-and-scalar-probe.md)), ([PS35](PS35-guarded-match-arms-pushed-into-scrutinee-tails.md)), ([PM44](PM44-unpack-helper-slot-forwarding-and-multi-scalar-union-tag-packing.md)), ([D35](../_features/D35-bytes-32bit-ascii-integer-scanners-and-fast-digit-loops.md)) |
| 後続 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 関連 | [PR59](_completed/PR59-linear-owned-scratch-reuse-api-and-epoch-state-pattern.md)・[PR60](_completed/PR60-functional-bulk-bytes-and-scanner-stdlib-combinators.md)・[PS28](PS28-accumulator-promotion-for-self-tail-recursion-moved-buffers-and-size-levels.md)・[PM45](PM45-single-threaded-large-buffer-delayed-free-cache-evaluation.md) |
| 親 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 状態 | todo |
| 起票 | 2027-01-02（`benchmarks/algorithm/{deflate,dijkstra}/tsuzuri_fp` 対 `tsuzuri` の全 9 種目プロファイル・逆アセンブリ・確保プローブ分析から起票。`tsuzuri 2027.1.1+stable.4`。同日、試作計測の結果を追記し、`walk_chain` の項目を `PS35` へ移し、`regex` の項目を追加） |
| 承認 | B.1（CSV の単一パススキャナ）と B.4（頂点 ID 専用の表）は **要承認**（D2。FP 版が標準ライブラリの `Bytes.find_from`・`Bytes.read_i64`・`HashMap` を使わなくなるため）。他の項目は不要（公開言語仕様・標準ライブラリ API を変えず、`tests/benchmark_algorithm.mjs` の純粋関数型ルールおよび全境界・1 MiB 出力一致契約を厳守する改善） |
| 主な影響ファイル | `benchmarks/algorithm/deflate/tsuzuri_fp/Deflate.tz`, `benchmarks/algorithm/deflate/tsuzuri_fp/Main.tz`, `benchmarks/algorithm/dijkstra/tsuzuri_fp/Dijkstra.tz`, `benchmarks/algorithm/dijkstra/tsuzuri_fp/Main.tz`, `benchmarks/algorithm/regex/tsuzuri_fp/RegexEngine.tz`, `tests/benchmark_algorithm.mjs` |

## 実装者向け早見

- `コンパイラ・標準ライブラリ側の改善（PS28・PS31〜PS33・PS35・PM44・D35 Phase 1）` とは独立に、手続き型 `tsuzuri` と純粋関数型 `tsuzuri_fp` の間に残っている**データ型定義の幅・ヒープ木対インデックス配列・1 行多重スキャン**の非対称性を、純粋関数型制約（`let mut`・`ref mut`・`while`・`for`・`break`・`continue`・命令型 `return` すべて **0 件**）を維持したまま解消します。
- Wave 41（`PW41`）では、まず `tsuzuri_fp` 無変更の状態でコンパイラ・標準ライブラリ施策の単体改善量を計測できるよう、本チケットをその後段（Stage B）または独立コミットとして適用します。
- 本チケットの項目は、すべて `benchmarks/algorithm/*/tsuzuri_fp` のソースの変更です。他のプログラムは速くなりません。試作で計測した項目と値は「試作計測」の節にあります。

### A. `deflate/tsuzuri_fp/Deflate.tz`・`Main.tz` の改善 3 項目

1. **`walk_chain` は本チケットでは変更しない（`PS35` で解消する）**:
   - `walk_chain`（`Deflate.tz:578-601`）は `deflate/default` の CPU 時間の 68.6% を占める。起票時の案（`walk_chain` への `@inline(always)` の付与と、`find_chain_match` 冒頭の `assert (prev.length >= WINDOW_SIZE)`）は、試作で効果がなかった。`def rec` の関数に付けた `@inline(always)` は、仕様どおり `inlinehint` へ降格される。LLVM IR 上で `alwaysinline` にして呼び出し元へ展開した場合も、サイクル数は変わらなかった。
   - 原因は、次の候補位置を求める `match resolve_cand ... with | Maybe.Some prev_cand when prev_cand != cand -> ...` のガードである。ガード付きアームがあると簡約パスの Rule H が適用されず、候補位置が条件選択命令の連鎖で計算される（[PS35](PS35-guarded-match-arms-pushed-into-scrutinee-tails.md)）。
   - このガードを削除すると、`deflate/default` は `35.4 M` から `31.0 M` サイクルになる。`resolve_cand cand low` は `c = (cand & ~0x7fff) | low`（`low` は `0x7fff` 以下）を計算し、`c < cand` なら `Some c`、そうでなければ `c >= 0x8000` のときだけ `Some (c - 0x8000)` を返す。`c` と `cand` はビット 15 以上が等しいため `c - 0x8000 < cand` であり、ガード `prev_cand != cand` は常に真になる。ただし、本チケットではこのガードを削除しない（D1）。
2. **ハフマン木構築のボックス再帰共用体（`26,100` 回確保/反復）から線形所有 `Vec` 上の添字 2 キュー方式への置換**:
   - 現在 `HuffTree` / `HuffList`（`Deflate.tz:52-58`）が `Branch` / `HCons` ごとにヒープセルを確保・解放しており、`fast` / `default` で 1 反復あたり約 `26,100` 回（`pop_min_tree` `15,478` 回＋`build_huffman_codes` `10,608` 回、約 `1.51 MB`）の小確保が発生している。
   - `CompressScratch` 内の線形所有 `Vec` をノード配列として再利用（`Vec.clear`）し、葉配列と内部ノード配列の 2 カーソル（整数インデックス）を純粋末尾再帰でマージする 2 キュー方式へ置き換え、ブロックごとのハフマン木ヒープ確保を **0 回**にする。
   - `fast` でハフマン符号の構築と木の解放に使う時間は、FP 版が `1.10 M` サイクル、手続き型版が `0.89 M` サイクルである。この項目で縮まる差は最大で `0.21 M` サイクル（`fast` の差 `1.59 M` の 13%）になる。
3. **`Token` の狭幅化、Fixed ハフマン表の `const def` 化、およびデコード表・出力 `Vec<ubyte>` の線形再利用**:
   - `union Token = Lit of ubyte | Match of i64 * i64`（現在 24 B/要素、64 Ki 要素で 1.5 MiB）を `Match of i16u * i16u` へ狭幅化する。現在のコンパイラで 6 B/要素（`{ i8, [2 x i16] }`）になり、`PM44` への依存はない。試作では `default` が 1.1%、`fast` が 1.6% 速くなった。
   - `DecodeEntry`（`Deflate.tz:60-66`、現在 `i64` 3 個＋タグで 32 B/要素）のフィールドを `i16u` / `ubyte` へ狭幅化すると 6 B/要素になるが、試作では `inflate` が 1〜2% 遅くなった。速度を目的とした狭幅化は実施しない（D3）。
   - 実行時に毎回構築している `make_fixed_tables`（`Deflate.tz:812-821`）を `LEN_SLOT` と同じ `const def`（コンパイル時 `.rodata` 定数）へ変更する。
   - `CompressScratch` および新設する `InflateScratch`（`decompress_with :: ref [ubyte] -> own InflateScratch -> (Result<..., ...> * InflateScratch)`、単発 `decompress` は薄いラッパとして維持）で出力 `Vec<ubyte>` と動的デコード表 `Vec<DecodeEntry>` を `Vec.clear` 再利用し、毎反復 1 MiB の OS `malloc` / `madvise` を除去する（入力データの事前計算キャッシュは一切持たない）。手続き型版の `decompress` は、呼び出し側が 1 回だけ確保したスライスへ書き込む（`ref mut [ubyte..]`）ため、計測反復中にヒープを確保しない。
   - デコード表は、現在 `Vec.of_array (Array.create primary_size Invalid)` で容量ちょうどに作られ、サブテーブルの追加のたびに再確保される。表を再利用すると容量も保たれる。容量だけを先に確保する変更（`Vec.with_cap (primary_size * 2) |> Vec.push_n primary_size Invalid`）で、`inflate` が 3.3% 速くなることを試作で確認した。

### B. `dijkstra/tsuzuri_fp/Dijkstra.tz`・`Main.tz` の改善 4 項目

1. **CSV 1 行パースの単一パス純粋末尾再帰スキャナ化（`dijkstra/build` の CPU 50.3% を短縮。要承認: D2）**:
   - `parse_csv_line`＋`parse_dist100`（`Dijkstra.tz:68-93`）で 1 行（約 18〜45 B）ごとに `Bytes.find_from ','B` × 3 回と `Bytes.read_i64` × 3 回を個別呼び出しする代わりに、左から 1 パスでカンマ区切り符号なし整数フィールドと小数点第 2 位固定小数を読む純粋末尾再帰ヘルパ（`D35` Phase 2 統合時は `Bytes.read_u32` も活用可能）へ置き換える。
   - 手続き型版のパーサを FP 版のパーサへ置き換えると、`build` は `1.34 M` サイクル遅くなる。この項目で縮まる差の上限は `1.34 M`（`build` の差 `2.76 M` の 48%）である。手続き型版のパーサは数字以外の文字とオーバーフローを検査しないため、検査を残す FP 版はこの上限には届かない。
2. **SSSP 用 32-bit 距離配列と双方向探索用 64-bit エポック配列の分離**:
   - 全頂点（9,131 頂点）を訪問する `sssp`（`relax_sssp_edge`・`sssp_loop`、`Dijkstra.tz:241-266`）では、`SearchScratch` に 36 KiB の `Vec<i32>` 距離バッファを持たせてクエリ先頭で `Vec.fill DIST_INF` し、72 KiB の `Vec<i64>` に対する約 36 万回の辺緩和ごとの 64-bit エポックマスク展開（`unpack_dist` / `pack_dist`）をなくす。疎探索の `bidir` は既存の O(1) エポック方式を維持する。
   - 手続き型版の距離配列をエポック方式へ置き換えたときの増加は、手書きのヒープのままなら `0.05 M` サイクル、ヒープを標準の `PriorityQueue` にした版では `0.89 M` サイクルだった。効果は `PS32` の適用後に計測し直す。
3. **経路復元の `List` から線形所有 `Vec<i32>`（`Vec.push_owned`＋`Vec.reverse`）への置換**:
   - `trace_backward` / `stitch_bidir_route`（`Dijkstra.tz:231-239, 352-365`）の逆順経路構築アキュムレータを `List` から線形所有 `Vec<i32>`（必要なら `SearchScratch` 内で容量温存、出口でスライスまたは exact-size 配列化）へ変更し、`sssp` 86 回・`bidir` 644 回のチャンク確保を 0 回にする。
4. **頂点 ID のインターニングを専用の表へ置き換える（要承認: D2）**:
   - `intern_node`（`Dijkstra.tz:95-109`）は標準の `HashMap.try_insert` を使う。手続き型版は手書きのオープンアドレス表を使う。手続き型版の表を `HashMap` へ置き換えると、`build` は `1.27 M` サイクル遅くなる。
   - FP 版にも同じ構造の表を純粋関数型の制約の中で書くと、縮まる差の上限は `1.27 M`（`build` の差の 46%）である。`PS33` の適用後に残る差を計測してから実施する。

### C. `regex/tsuzuri_fp/RegexEngine.tz` の改善 1 項目

1. **`DfaTarget` のペイロードの狭幅化（8 B → 4 B/要素）**:
   - `union DfaTarget = Uncompiled | Dead | StopMatch | Overflow | Next of i32 | MatchNext of i32`（`RegexEngine.tz:159-165`）は 8 B/要素（`{ i8, i32 }`）で、手続き型版の遷移表は `[i32]`（4 B/要素）である。1 入力バイトあたりの内側のループは、FP 版が 11 命令・読み込み 3 回、手続き型版が 9 命令・読み込み 2 回になっている。
   - `Next`・`MatchNext` のペイロードを `i16u` にすると 4 B/要素（`{ i8, i16 }`）になる。試作では `regex/dfa` が `13.15 M` から `11.90 M` サイクル（9.5%）になり、手続き型版との差 `4.12 M` の 30% が縮まった。
   - ペイロードは遷移表の行の先頭位置（状態番号 × 256）である。`DFA_CAP`（256 状態）と `DFA_TABLE_SIZE`（65,536 要素）により最大値は 65,280 で、`i16u` に収まる。`DFA_CAP` を増やしたときに値が切り詰められないよう、`DFA_TABLE_SIZE <= 65536` の `assert` を表の生成箇所に置く。

## 目的

1. 純粋関数型スタイル（可変変数・可変参照・手続き型ループ・命令型早期リターンすべて 0 件）のまま、`deflate` と `dijkstra` の両方で `regex`（手続き型比 `1.10×`）と同水準の実行速度・ゼロ余剰確保を実現できることを実証する（試作計測から見た到達見込みは `PW41` に記載）。

## 着手条件と停止条件

- **着手条件**: 単独でも着手可能だが、`PW41` の効果分離計測（Stage A → Stage B）のため、コンパイラ・標準ライブラリ側の `PS31`〜`PS33`・`PS35`・`PM44` の計測後に統合することを推奨する。B.1 と B.4 は D2 の承認後に着手する。
- **停止条件**:
  - **S1**: `Deflate.tz`・`Dijkstra.tz`・`RegexEngine.tz`・各 `Main.tz` に `let mut`・`ref mut`・`while`・`for`・`break`・`continue`・命令型 `return` が 1 箇所でも入った場合（`tests/benchmark_algorithm.mjs` の静的検査で機械的に拒否する）。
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

### 試作計測（2027-01-02）

計測条件は [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) の「試作計測」の節と同じです（Apple M1 Max、`-O3 --cpu generic --no-kg`、1 反復あたりの CPU サイクル数、単位は M、5 回の中央値）。

FP 版のソースを変更した試作は次のとおりです。

| 項目 | 変更内容 | 種目 | 現状 | 変更後 | 差 |
| --- | --- | --- | ---: | ---: | ---: |
| A.3 | `Token` を `Match of i16u * i16u` へ（24 B → 6 B） | `deflate/default` | 35.79 | 35.40 | −1.1% |
| A.3 | 同上 | `deflate/fast` | 7.98 | 7.85 | −1.6% |
| A.3 | デコード表を 2 倍の容量で作る | `deflate/inflate` | 4.00 | 3.87 | −3.3% |
| A.3 | `DecodeEntry` のフィールドを `i16u`／`ubyte` へ（32 B → 6 B） | `deflate/inflate` | 4.00〜4.04 | 4.05〜4.10 | +1.2〜1.6% |
| A.1 | `@inline(always)` 12 個と `prev` の長さの `assert` を追加 | `deflate/default` | 35.79 | 35.76 | 変化なし |
| A.1 | `walk_chain` を局所の `let rec` へ変更 | `deflate/default` | 35.79 | 35.71 | 変化なし |
| A.1 | ガード `when prev_cand != cand` を削除（本チケットでは実施しない） | `deflate/default` | 35.44 | 31.02 | −12.5% |
| C.1 | `DfaTarget` のペイロードを `i16u` へ（8 B → 4 B） | `regex/dfa` | 13.15 | 11.90 | −9.5% |

手続き型版の部品を 1 つずつ FP 版の部品へ置き換えた計測は次のとおりです。増加量が、その部品に由来する差の上限になります。

| 項目 | 置き換えた部品 | 種目 | 手続き型版 | 置き換え後 | 増加 |
| --- | --- | --- | ---: | ---: | ---: |
| B.1 | CSV パーサ（`Iter.lines_bytes`・`Bytes.find_from`・`Bytes.read_i64`） | `dijkstra/build` | 3.00 | 4.34 | +1.34 |
| B.4 | 頂点 ID の表（標準の `HashMap`） | `dijkstra/build` | 3.00 | 4.27 | +1.27 |
| B.1＋B.4 | 上の 2 つ | `dijkstra/build` | 3.00 | 5.45（FP 版は 5.76） | +2.45 |
| B.2 | 距離配列（エポック方式） | `dijkstra/sssp` | 13.30 | 13.35 | +0.05 |

- `dijkstra/build` の差 `2.76 M` サイクルの 89% は、CSV パーサと `HashMap` の 2 つの部品で説明できます。残りの 11%（`0.32 M` サイクル）が、FP 形式の書き方を含むそれ以外の要因による差です。
- `deflate/inflate` の FP 版では、`madvise` と `__bzero` がサンプルの 5.0% を占めます（手続き型版は 0%）。A.3 の出力バッファの再利用で縮まる差は、この 5.0% が目安です。

## 変えてはいけない意味

1. **純粋関数型静的ガードの完全遵守**: `tests/benchmark_algorithm.mjs` の純粋関数型検査（全 `tsuzuri_fp/*.tz` ファイル対象）を 1 行も緩和しない。
2. **圧縮ストリームと最短経路出力のビット単位一致**: `deflate` 25 境界ケース＋1 MiB コーパスの圧縮サイズ・CRC32・展開結果、`dijkstra` 28 境界ケース＋1 MiB コーパスの距離・経路チェックサム、および `regex` 28 境界ケース＋1 MiB コーパスの一致結果が手続き型版と完全一致すること。

## 進め方

### Phase 1: `deflate/tsuzuri_fp` の純粋関数型高速化
- `Token` 狭幅化、`const def` Fixed ハフマン表、添字 2 キューハフマン構築、および `InflateScratch` 線形出力・デコード表再利用を実装し、`tests/benchmark_algorithm.mjs` で全ケース一致と確保回数激減を確認する。

### Phase 2: `dijkstra/tsuzuri_fp` の純粋関数型高速化
- `SearchScratch` の SSSP 専用 `Vec<i32>` 距離配列分離、および `Vec<i32>` 線形経路復元を実装し、`tests/benchmark_algorithm.mjs` で全ケース一致と `sssp`/`bidir` 反復中の追加確保 0 回を確認する。
- D2 の承認後に、単一パス末尾再帰 CSV 行パーサ（B.1）と頂点 ID 専用の表（B.4）を実装する。

### Phase 3: `regex/tsuzuri_fp` の遷移表要素の狭幅化
- `DfaTarget` のペイロードを `i16u` にし、`DFA_TABLE_SIZE <= 65536` の `assert` を追加する。`tests/benchmark_algorithm.mjs` で `regex` の全ケース一致を確認する。

## テスト計画

- `target/debug/tsuzuri fmt --check benchmarks/algorithm/deflate/tsuzuri_fp benchmarks/algorithm/dijkstra/tsuzuri_fp benchmarks/algorithm/regex/tsuzuri_fp`
- `node scripts/slot.mjs -- node tests/benchmark_algorithm.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `tests/benchmark_algorithm.mjs`（純粋関数型静的制約検査、`deflate` 25 境界ケース、`regex` 28 境界ケース、`dijkstra` 28 境界ケース、および 1 MiB コーパス完全一致）がすべて通過する。
- [ ] `deflate/tsuzuri_fp` の `fast` / `default` におけるハフマン木構築由来の小確保（旧 `~26,100` 回/反復）および `dijkstra/tsuzuri_fp` の `sssp` / `bidir` における経路復元小確保（旧 `86` 回 / `644` 回）が **0 回**になる。
- [ ] `deflate` 3 種目、`dijkstra` 3 種目、`regex/dfa` の 1 反復あたり実行命令数と実行時間が短縮される（項目ごとの変更前後の実測値を本チケットに記録する）。

## 決定事項

- **D1（既定案。`walk_chain` のガードは削除しない）**: ガードの削除は 1 行の変更で `deflate/default` を 12.5% 速くしますが、同じ書き方をする他のプログラムは遅いままになります。`PS35` がコンパイラ側で同じ効果を得るため、FP 版のソースは変更せず、`PS35` の効果を FP ソース無変更で計測します。`PS35` を実施しないと決めた場合に限り、本チケットでガードを削除します。
- **D2（要承認。FP 版で標準ライブラリの部品を手書きのコードへ置き換えるかどうか）**: B.1 は `Bytes.find_from`・`Bytes.read_i64` を、B.4 は `HashMap` を、ベンチマーク専用の手書きのコードへ置き換えます。手続き型版は両方とも手書きのため、置き換えると比較の条件はそろいます。一方で、FP 版は標準ライブラリの部品の速度を計測しなくなり、`PS33`・`D35` の効果がこのベンチマークに現れなくなります。承認前は B.1 と B.4 に着手しません。
- **D3（既定案。`DecodeEntry` は狭幅化しない）**: 試作で `inflate` が 1〜2% 遅くなったため、実施しません。メモリ使用量を減らす目的で実施する場合は、速度が悪化しない構成を計測で確認してからにします。

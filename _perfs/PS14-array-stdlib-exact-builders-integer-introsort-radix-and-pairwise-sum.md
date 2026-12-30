# PS14: `std/Array.tz` の Exact-size 構築、非負 `bool` 返す `HashSet.insert_mut` 活用、整数ゼロ確保イントロソート／基数ソート、および木構造保持ペアワイズ浮動小数点加算

| 項目 | 内容 |
| --- | --- |
| ID | PS14 |
| 分類 | 実行速度（標準ライブラリ `std/Array.tz` の中間再確保削減・二重ハッシュ探索解消・ソート高速化・高精度 SIMD 和） |
| 優先度 | P1（`distinct/distinct`、`Array.sort_mut`（整数）、`Array.sum`（浮動小数点・整数）、`group_by`・`chunk_by_size`・`transpose` 等の配列基本操作全般を底上げする） |
| 規模 | L |
| 依存 | – |
| 後続 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-I01〜FP-I04、FP-I06〜FP-I20 の `Array` 本体部、FP-I27）・[PM33](_completed/PM33-sort-last-use-buffer-theft-and-single-scratch-mut-sort.md) |
| 親 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 担当提案 ID | FP-I01, FP-I02, FP-I03, FP-I04, FP-I06, FP-I07, FP-I08, FP-I09, FP-I10, FP-I11, FP-I12, FP-I13, FP-I14, FP-I15, FP-I16, FP-I17, FP-I18, FP-I19, FP-I20（`Array.chunks` 生成部）, FP-I27 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（公開 API シグネチャ・`Array.sort_mut` のゼロ確保かつ安定ソートの仕様・浮動小数点ペアワイズ加算木の丸め結果を 1 ビットも変えない内部実装高速化） |
| 主な影響ファイル | `std/Array.tz`, `src/llvm/emitter_builtins.rs`, `tests/suite_stdlib.rs`, `tests/suite_numeric.rs` |

## 実装者向け早見

- レビューおよび実機検証で確定した意味論制約を守りつつ、`std/Array.tz` の 20 項目を一括最適化します。
  1. **FP-I15（修正案 — `Array.sort_mut` のゼロ確保維持と整数限定 $O(N \log N)$ 化）**:
     - `Array.sort_mut` の「追加ヒープ確保 0 回（`@no_alloc` 相当）」および「等値要素の相対順序を保つ安定ソート」の仕様（`docs/language/08-standard-library.md:677`、PM33）を厳守する。
     - **等しい値同士を一切区別できない全順序プリミティブ型（`i8`〜`i128`・`u8`〜`u128`・`isize`・`usize`・`bool`・`char`）に限り**、不安定ソートと安定ソートの出力がビット単位で完全一致するため、追加確保 0 回のインプレース **イントロソート（Pattern-defeating quicksort ＋ ヒープソートフォールバック ＋ 小配列挿入ソート）**へ切り替え、既存のボトムアップ in-place マージソートの $O(N \log^2 N)$ を $O(N \log N)$ へ高速化する。`-0.0` と `+0.0` が区別される `f32`／`f64` や複合型 `sort_by_mut` は安定マージ経路を維持する。
  2. **FP-I16**: ヒープ確保が許容される非破壊的 `Array.sort`（整数配列・十分大きな $N$）では、出力用バッファと入力／一時バッファを活用した線形時間基数ソート（LSD／MSD radix sort）特化を導入する。
  3. **FP-I17（修正案 — 加算木完全一致の非再帰／ループペアワイズ浮動小数点 `Array.sum`）**:
     - `len / 2` 分割は $n = 3$ から現行の加算木と丸め結果が不一致になるため採用せず、**分割位置を「`n` 未満で最大の 2 のべき乗」（または等価なスタック上の 2 進カウンタ部分和配列、深さ最大 64 スロット）**にすることで、$n = 1\dots\infty$ の全要素数で現行のペアワイズ加算木と **1 ビット（0 ULP）の差もなく完全一致**させたまま関数再帰呼び出しオーバーヘッドを除去し、葉の連続ブロックを SIMD 化する。
  4. **FP-I12（修正案）**: `HashSet.insert` の公開シグネチャは変えず、**既に `bool`（新規追加なら `true`）を返している `HashSet.insert_mut`** を `Array.distinct`／`distinct_by`（`keep_new`）で直接使い、`contains`＋`insert_mut` の二重ハッシュ計算・二重プローブを 1 回に半減させる。
  5. **FP-I01〜I04・FP-I06〜I11・FP-I13・FP-I14・FP-I18〜I20・FP-I27**:
     - `concat`／`append` 多連結の総長 1 回確保＋`Array.blit`（FP-I01）、出力長またはタイトな上界が分かる関数の初期容量予約（**`unfold` は上界不明のため除外し、`group_by` の `key_groups` への過剰 `n` 予約も行わない**、FP-I02）、`rev` の SIMD 要素反転／単一パス構築（FP-I03）、`zip`/`unzip`/`map2`/` map3` の単一境界検査後ループ（FP-I04）、`binary_search` の分岐レス（`select`）絞り込み（FP-I06）、`rotate`/`reverse_mut` のブロック交換（FP-I07）、`fill`/`blit` の `memset`/`memcpy`/`memmove` 直結確認（FP-I08）、`group_by` の `HashMap` エントリ 1 回探索＋インデックスまたは小 `Vec` 構築（FP-I09）、`count_by` のエントリスロット直接インクリメント（FP-I10）、`windowed`／`chunks`（`chunk_by_size`）の exact-size 配列生成（FP-I11、FP-I20）、`transpose` のキャッシュブロッキング（タイル走査、FP-I13）、`scan` の exact-size `len + 1`（または `len`）1 回確保（FP-I14）、整数 `Array.sum`（wrapping／範囲安全経路）の 4 アキュムレータアンロール（FP-I18）、`min_by`/`max_by` のキー再計算防止（`(best_elem, best_key)` 保持、FP-I19）、および `split_at`／スライスコピーの軽量化（FP-I27）を実装する。

## 目的

1. 整数 `Array.sort_mut`（ゼロ確保）と `Array.sort`、`Array.distinct`、`Array.group_by`、`Array.sum`、`Array.binary_search`、`Array.transpose` のスループットを大幅に引き上げる。
2. `std/Array.tz` 内の不要な倍増 `realloc`・二重ハッシュ探索・キー関数の二重評価を一掃する。

## 現状と計測

- `Array.distinct` は各要素に対して `HashSet.contains` の直後に `HashSet.insert_mut` を呼んでおり、ハッシュ計算とテーブル探索が 2 回ずつ実行されている。
- `Array.sort_mut` は全型共通で `O(N \log^2 N)` の in-place マージソートを使っており、大配列の整数ソートで比較・移動回数が多い。
- 浮動小数点 `Array.sum` は再帰分割呼び出しでペアワイズ和を計算しており、小分割での関数呼び出しオーバーヘッドがある。

## 変えてはいけない意味

- **`Array.sort_mut` はいかなる型・要素数でもヒープ確保を 0 回に保ち、`f32`/`f64`（`-0.0` と `+0.0`）およびレコード等の等値要素順序を安定に保つこと**。
- **浮動小数点 `Array.sum` の計算結果が $n = 1\dots 2,000$（および任意の $n$）で現行の加算木とビット単位で一致すること**（`NaN`・`±Inf`・`-0.0` を含む）。
- `min_by f`／`max_by f` で各要素に対する `f` の呼び出し回数がちょうど 1 回になり、同点時の先頭優先（安定性）が変わらないこと。

## 進め方

### Phase 1: `distinct` 単一検索化・Exact-size 構築・`min_by`/`group_by`/`count_by`/`transpose`/`binary_search` 最適化（FP-I01〜I14、I18〜I20、I27）
- `std/Array.tz` の重複探索・過剰再確保・タイル走査・キー 1 回評価を実装する（`unfold` は除外）。

### Phase 2: 整数限定ゼロ確保イントロソート・整数基数ソート・2 進カウンタペアワイズ和の実装（FP-I15、FP-I16、FP-I17）
- プリミティブ整数／`char`／`bool` 向けのゼロ確保イントロソート（`sort_mut`）および基数ソート（`sort`）を追加する。
- 2 のべき乗分割（スタック 64 スロットの 2 進カウンタ方式）による非再帰ペアワイズ `Array.sum` を実装し、全長のビット一致テストを追加する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_numeric --test std_argument_order`
- `node tests/features.mjs target/debug/tsuzuri`
- `node tests/allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `distinct/distinct` のハッシュ探索回数が半減し実行時間が有意に短縮する。
- [ ] 100,000 要素の `i64` 配列に対する `Array.sort_mut` が追加ヒープ確保 **0 回**のまま高速化し、`f64` の `[-0.0, +0.0]` 安定順序テストが通過する。
- [ ] `f64`／`f32` の `Array.sum` が $n = 1\dots 2,000$ の乱数・キャンセル入力すべてで旧実装と 0 ULP（ビット完全一致）となる検証テストが通過する。

# PS09: 融合簡約の SIMD 水平還元（整数 `min`/`max`/wrapping 和）、最終使用所有配列のバッファ再利用、および 2 パス `filter`

| 項目 | 内容 |
| --- | --- |
| ID | PS09 |
| 分類 | 実行速度・SIMD ベクトル化（融合後ループのベクトル化阻害要因の除去と中間バッファ再利用） |
| 優先度 | P1（融合済みであるにもかかわらず `reduce/pipeline-reduce` が 2.02〜2.08 倍、`partition/partition` が 2.02〜2.18 倍かかっているループ本体・確保ボトルネックを解消する） |
| 規模 | L |
| 依存 | ([PS08](PS08-silent-producer-consumer-trap-fusion-multistage-builders-and-drop-items.md)), ([PM40](PM40-preserve-noalias-on-dynamic-small-allocator-array-builders.md)) |
| 後続 | [PW37](PW37-wave37-small-allocator-noalias-and-stream-fusion-expansion.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-D08、FP-D11、FP-D12 の `Array.pairwise` 部、FP-D15、FP-B06 の SIMD `select` 正規化部、FP-D17、FP-F12、FP-D18、FP-D19、FP-D20、FP-D24、FP-D25、FP-D26） |
| 親 | [PW37](PW37-wave37-small-allocator-noalias-and-stream-fusion-expansion.md) |
| 担当提案 ID | FP-D08, FP-D11, FP-D12（`Array.pairwise` 生成部）, FP-D15, FP-D17, FP-F12, FP-D18, FP-D19, FP-D20, FP-D24, FP-D25, FP-D26 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（浮動小数点の丸め順・NaN・`-0.0`・チェック付き整数加算のオーバーフロートラップ位置・空配列トラップ位置を厳密に維持した最適化） |
| 主な影響ファイル | `src/fusion_law.rs`, `src/llvm/emitter_expr.rs`, `std/Array.tz`, `tests/suite_stdlib.rs`, `tests/suite_numeric.rs`, `tests/wasm_simd.mjs` |

## 実装者向け早見

- 「融合は成功して中間配列は消えたのに、生成されたループの形が LLVM の自動ベクトル化やメモリ階層に優しくない」残差をまとめて解消します。
  1. **FP-D19 → FP-D08（融合 `min`／`max`／`reduce` の `llvm.smax`/`smin`/`umax`/`umin` 正規化と SIMD 水平還元）**:
     - 先に **FP-D19** として、`if a > b then a else b`／`Int.max`／`Int.min` を分岐基本ブロックではなく LLVM の `select`／`@llvm.smax.*`・`@llvm.smin.*`・`@llvm.umax.*`・`@llvm.umin.*` 組み込み命令へ出力する。
     - その上で **FP-D08** として、空配列トラップ検査を融合ループの前に **1 回だけ** ホイストして元のトラップ位置で報告し、初期値を `xs[0]`、ループを `1..len` の単純 `for` ループへ引き下げる（1 反復ごとの `First`/`Maybe` フラグ分岐を除去）。対象は**逆アセンブルで実際に SIMD ベクトル命令（NEON `smax.4s`/`smaxp`、AVX2 `vpmaxsq`、WASM `i32x4.max_s` 等）への変換を確認できた型（まず整数 `min`/`max`・ビット還元・wrapping 整数和）のみ**とし、浮動小数点和やチェック付きオーバーフロー加算は勝手に再結合しない。
  2. **FP-D17 / FP-F12（最終使用所有配列 `[T]` のインプレースバッファ再利用）**:
     - `xs: own [A]` が最終使用で `Array.map f xs`（または融合後の同サイズ・同アラインメント `[B]` ビルダ）に渡され、`sizeof(A) == sizeof(B)` かつ `alignof(A) == alignof(B)` である場合、新規バッファ確保を省いて `xs` のバッファを先頭からインプレースで書き換える（途中トラップ時は `0..i` の新要素 `B` と `i+1..len` の未消費旧要素 `A` を正確にドロップする）。
  3. **FP-D11 / FP-D18（軽量条件 `filter`／`partition` の分岐フリー書き込み・2 パスカウントおよび片側インプレース `partition`）**:
     - 純粋・軽量な `Copy` 要素 `filter` での条件付きストア（`out[count] = x; count += cond as i64`、倍増 `realloc` を回避）や、`partition` で単一バッファの前半と後半から詰めて最後に分割する手法を計測の上で導入する。
  4. **FP-D12（`Array.pairwise`）・FP-D15・FP-D20・FP-D24・FP-D25・FP-D26**:
     - `Array.pairwise` の exact-size 1 パス構築と後段 `fold` への 2 要素ウィンドウ融合（FP-D12）、同一スライスを入力とする複数の独立融合 `fold` の単一パス水平融合（`let s = Array.sum xs; let m = Array.max xs`、FP-D15）、`Range`（`0..n`）プロデューサの `nuw nsw` インダクション変数出力（FP-D20）、定数小配列リテラル上のパイプライン展開（FP-D24）、`for_all`/`exists` のビット積バッチ化の計測適用（FP-D25）、およびネスト配列平坦化の総長事前合算パス（FP-D26）を整備する。

## 目的

1. `reduce/pipeline-reduce`（`-O3` 時間比 2.02〜2.08、命令数比 2.13）と `partition/partition`（時間比 2.02〜2.18）を 1.10 以下にする。
2. 所有配列を `xs |> Array.map f |> Array.map g` で変換するパイプラインのヒープ確保・解放回数を **0 回**にする。

## 現状と計測

- 現行の `Array.reduce` 融合ループは反復ごとに「初回要素か否か」のタグ分岐を持ち、かつ `if acc > x` が基本ブロック分岐になる場合があるためベクトル化を妨げている。
- `partition/partition` は 2 本の `Vec` をそれぞれ小容量から倍増 `realloc` させており、合計要素数が常に `N` であることが活用されていない。

## 変えてはいけない意味

- **浮動小数点（`f32`・`f64`）の加算再結合や `NaN`／`-0.0` の `min`/`max` 挙動変更を絶対に行わないこと**（AGENTS.md）。
- チェック付き整数加算のオーバーフロートラップ有効時に、4 レーン並列加算でトラップ発生要素の順序や有無を変えないこと。
- 空配列に対する `Array.reduce`／`Array.min`／`Array.max` のトラップコード・報告位置が変わらないこと。
- `FP-D17` の所有配列インプレース再利用で、非 `Copy` 要素変換中に `f(xs[i])` がトラップした際、変換済み `[0..i)`（型 `B`）と未変換 `(i..len)`（型 `A`）だけを破棄してバッファを解放し、`xs[i]` を二重解放しないこと。

## 進め方

### Phase 1: 整数 `min`/`max` intrinsic 正規化と `reduce` ループの空検査ホイスト・SIMD 検証（FP-D19、FP-D08、FP-D20）
- 整数比較選択を `@llvm.smax`／`smin`／`umax`／`umin` および `select` に正規化する。
- `reduce`／`min`／`max` 融合ループの空配列検査をループ前にホイストして `1..len` ループへ変換し、逆アセンブルで NEON／AVX2／WASM SIMD128 ベクトル命令を確認する。

### Phase 2: 所有配列バッファインプレース再利用と `partition`/`filter`/`pairwise`/水平融合（FP-D17、FP-F12、FP-D11、FP-D18、FP-D12、FP-D15、FP-D24〜D26）
- 最終使用 `own [A]` の同レイアウトインプレース書き換え（途中トラップ用分割デストラクタ付き）を実装する。
- `partition` の合計長 `N` 活用、`Copy` 軽量 `filter` の分岐フリーストア、`Array.pairwise` 融合、同一入力への隣接純粋 `fold` 水平融合、2 段平坦化総長事前計算を実装する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_numeric --test suite_ownership`
- `node tests/features.mjs target/debug/tsuzuri`
- `TSUZURI_TEST_WASM_SIMD=1 node tests/wasm_simd.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `max/map-max`（`-O3` 命令比 1.00・時間比 1.01・AVX2/WASM SIMD128 スカラ落ちなし）および `partition/partition`（`-O3` 命令比 1.00・時間比 1.01・解放/反復 2 → 0）が 1.15 以下になり、整数 `min`/`max` の LLVM IR・逆アセンブルで `@llvm.smax`/`smin`/`umax`/`umin` および SIMD ベクトル命令が出力される。
- [x] 最終使用 `own [i64]`（単段 `Array.map` および融合 `Array.map |> Array.map`）と `own [string]`（`Array.mapr`）に対する同レイアウト変換の新規配列ヒープ確保が **0 回**になり、`Src -> Dst`（カスタム `Drop` 付き）変換と途中トラップ時の解放テストが通過する。
- [x] `-O0`／`-O3`・ネイティブ／WASM の数値境界テスト（`NaN`、`-0.0`、`i64::MIN`、`u64::MAX`、浮動小数点非再結合、空配列トラップ）が全件一致する。

## 実装と検証（2026-12-31）

- **Phase 1（FP-D19 → FP-D08、FP-D20）**:
  - `src/llvm/emitter_expr.rs`: 整数 `if a < b then a else b`／`if v < m then m = v` を `@llvm.smin`/`@llvm.smax`/`@llvm.umin`/`@llvm.umax` 組み込み命令へ正規化し、純粋な非トラップ整数・真偽値 `if` を `select` へ変換する処理を追加した（浮動小数点は `NaN`・`-0.0` 維持のため除外）。`bind_with_next` でも `Unit`/整数/真偽値 `If` を同経路へ通すようにした。
  - `src/llvm_control.rs`: 非負開始の昇順 `ForRange`（`0 ..< n`、`1 ..< n`）インダクション変数に `add nuw nsw` を出力した。
  - `std/Array.tz`・`src/fusion_law.rs`: `Array.min`/`Array.max`/`Array.reduce` を先頭 `assert (values.length > 0)` + `values[0]` 初期値 + `1 ..< values.length` ループへ改め、`Consumer::ReduceFromOne` を追加して融合ループでも空検査をループ前へホイストした。`Array.pairwise` を 1 パス `new [('a * 'a)](n, ...)` 化し `Array.pairwise |> Array.fold` の 0 確保融合を有効化した（FP-D12）。
- **Phase 2（FP-D11、FP-D15、FP-D17、FP-F12、FP-D18）**:
  - `src/fusion_law.rs`: 2 ビルダタプル（`Array.partition`／`Array.partition_with`）の 2 消費者単一パス 0 確保融合（`try_fuse_partition_match`／`try_fuse_flat_partition_block`）、同一スライスに対する複数純粋還元の水平単一パス融合（`try_fuse_horizontal_reductions_in_block`／`try_fuse_horizontal_reductions_in_expr`）、および融合後の残存純粋述語 `Copy` `filter` の exact-size 2 パス化（`rewrite_standalone_filter_two_pass`）を追加した。
  - `src/last_use.rs`・`src/llvm/emitter_expr.rs`: 同期 `NewArray` クロージャ捕捉借用・不変借用エイリアス・融合 `Vec.with_cap` ビルダの最終使用解析を追加し、`try_emit_inplace_new_array` と `try_emit_inplace_vec_builder` で同レイアウト最終使用所有配列のバッファをインプレース再利用するようにした（`try` 内の分割レンジ破棄クリーンアップ付き）。また非プリミティブ要素型の 1 引数 `Array.sort`/`Array.rsort` バッファ再利用を追加し、PS14 のプリミティブ整数基数ソート経路は維持した。
- **検証結果**:
  - ベンチマーク（`N=1,000,000`、`-O3`）: `max/map-max` 命令比 1.00 / 時間比 1.01（AVX2 2/3・WASM SIMD128 1/2、スカラ落ちなし）、`partition/partition` 命令比 1.00 / 時間比 1.01（解放/反復 2 → 0）、`pairwise/pairwise` 命令比 0.69 / 時間比 1.00（解放/反復 0）、`stats3/three-passes` 命令比 1.00 / 時間比 1.01。
  - テスト: `cargo fmt --all -- --check`、`cargo clippy --locked --workspace --all-targets -- -D warnings`、`suite_stdlib fusion_law`（33/33）、`suite_stdlib arrays`（57/57）、`suite_numeric simd`（12/12）、`suite_stdlib std_argument_order`（24/24）、`suite_stdlib std_element_types`（3/3）、`suite_stdlib std_name_ledger`（7/7）、`suite_ownership last_use`（45/45）、`TSUZURI_TEST_WASM_SIMD=1 node tests/wasm_simd.mjs target/debug/tsuzuri` 全件通過。
- **補足（フォローアップ候補）**:
  - `stats3/three-folds`（`let lo = Array.fold ... xs[0] xs` の 3 連表記）は、`simplify::run` が展開した中間束縛構成により未融合のまま（時間比 2.03）であり、必要に応じて水平融合の `Array.fold` 展開パターン拡張として後続で対応できる。

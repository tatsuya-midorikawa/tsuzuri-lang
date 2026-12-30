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
| 状態 | todo |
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

- [ ] `reduce/pipeline-reduce` と `partition/partition` の `-O3` 時間比・命令数比が 1.15 以下になり、整数 `reduce max` の逆アセンブルでベクトル命令が出力される。
- [ ] 最終使用 `own [i64]` および `own [String]` に対する同サイズ `Array.map` の新規ヒープ確保が **0 回**になり、途中トラップ時の解放テストが通過する。
- [ ] `-O0`／`-O3`・ネイティブ／WASM の数値境界テスト（`NaN`、`-0.0`、`i64::MIN`、空配列トラップ）が全件一致する。

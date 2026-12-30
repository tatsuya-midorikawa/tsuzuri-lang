# PS02: コンストラクタ法末尾再帰（TRMC）・結合的数値アキュムレータ変換・借用リスト残りビュー自己末尾ループ化

| 項目 | 内容 |
| --- | --- |
| ID | PS02 |
| 分類 | 実行速度・スタック安全性（`src/self_tail.rs` の非末尾単一再帰ループ化と `ref [|T|]` 分解末尾再帰のループ変換） |
| 優先度 | P0（素朴な `map`／`sum` 再帰の $O(N)$ スタック消費によるスタックオーバーフローを根本解消し、`lists/sum-rec` 1.38 倍・命令数 2.07 倍を手続き型ループと同等にする） |
| 規模 | L |
| 依存 | – |
| 後続 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md), ([PS21](PS21-divide-and-conquer-unrolling-owned-list-two-level-tail-and-mutual-ranges.md)) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-A04 の 1・2、FP-A05、FP-E01）・[PR69](_completed/PR69-self-tail-loop-normalization-before-analyses.md) |
| 親 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-A04（TRMC・結合的演算部）, FP-A05, FP-E01 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（関数境界 ABI・`Maybe<ref [|T|]>` の 8 B ニッチサイズ・浮動小数点の丸め順・整数オーバーフロートラップ条件を一切変更しない内部ループ変換） |
| 主な影響ファイル | `src/self_tail.rs`, `src/llvm_list.rs`, `tests/suite_codegen.rs`, `tests/suite_ownership.rs`, `tests/stack_overflow.mjs` |

## 実装者向け早見

- 関数型スタイルで頻出する 3 種類の再帰を `src/self_tail.rs` で定数スタックのループへ変換します。
  1. **FP-A05（修正案）**: `def loop (xs: ref [|T|]) = match xs with | [] -> ... | v :: rest -> loop (ref rest)` で、`ref [|T|]` の関数間 ABI（8 B ポインタ）や `Maybe<ref [|T|]>` の 8 B ニッチレイアウトは一切変えず、**PR69 規則 6（スライス再束縛ループ変換）を借用リストの残りビュー（`{ current_node, elem_offset }`）へ拡張**する。これにより関数内部でスタックスロットを積み上げ続ける自己再帰呼び出しが完全な単一ループに変換され、$N=10^7$ でもスタックオーバーフローせず命令数も半減する。
  2. **FP-A04 の 1（TRMC: Tail Recursion Modulo Cons）**: `v :: f rest` や `Node(l, f r)` のように再帰呼び出し結果が単一ヒープコンストラクタ（または単一チャンクビルダ）の最後の未確定フィールドに直接入る単一再帰を、書き込み先スロット（または `Vec` ビルダ）を引き回す定数スタックループへ変換する。
  3. **FP-A04 の 2・FP-E01（結合的整数演算アキュムレータ変換）**: `x + f rest`・`x * f rest`・ビット演算（`&&&`・`|||`・`^^^`）など、**浮動小数点を含まない結合的な整数演算**に限りアキュムレータループへ変換する（整数オーバーフロー有効時は全中間ステップで同じトラップ有無になる場合、または wrapping 演算に限定する）。

## 目的

1. 借用リスト `ref [|T|]` を `v :: rest` で辿る自己末尾再帰のスタック消費を $O(N)$ から $O(1)$ にし、`lists/sum-rec` の命令数比（2.07 → 1.0 前後）と時間比（1.38 → 1.0 前後）を解消する。
2. アキュムレータを手書きしない自然な `map` 風再帰（TRMC）および整数 `sum` 風再帰（`x + f rest`）が深さ $10^6$ 以上でもスタックオーバーフローせず高速に実行されるようにする。

## 現状と計測

- `src/self_tail.rs:285-351`（PR69 規則 6）は `ref [T]` スライスの部分ビュー再束縛をループ化しているが、`ref [|T|]` の `v :: rest` パターンで生成される一時残りビュー構造体（24 B スタックスロット）への `ref rest` 渡しには未対応のため、LLVM の `tailcallelim` も効かず 1 要素ごとにスタックフレームを積んでいる。
- 公平な基準 `lists-owned/imp-borrow` との比較でも `lists/sum-rec` は `-O3` で時間比 1.38・命令数比 2.07 であり、長大なリストではスタック上限に達してトラップする。

## 変えてはいけない意味

- **浮動小数点（`f32`・`f64`）の `x + f rest` は絶対に変換しないこと**（右結合 `(x1 + (x2 + ...))` から左結合 `(((0 + x1) + x2) + ...)` へ変わると丸め誤差・`-0.0` が変化し AGENTS.md の数値意味論保全に反するため）。
- 符号付き・符号なし整数のオーバーフロー検査有効時（`--overflow-report` やチェック付き加算）は、元の右結合評価で途中オーバーフローが起きるケースと左結合評価で途中オーバーフローが起きるケースが異なる入力（正負混在の和など）を誤変換しないこと（非負範囲証明済み、またはビット演算・wrapping 演算、あるいは順序保存可能な演算のみ対象とする）。
- `ref [|T|]` の型サイズ（8 B）および `Maybe<ref [|T|]>` のサイズ（8 B）を維持すること。
- TRMC 変換中に後続ステップでトラップが発生した場合、構築途中のリスト／木ノードがリークせず解放されること（`Vec` ビルダ経由で構築して出口で単一チャンク確定する方式を優先すれば、既存の `Vec` ドロップで途中トラップ時の全要素破棄が自動保証される）。

## 進め方

### Phase 1: `ref [|T|]` 残りビューの自己末尾再帰ループ化（FP-A05）
- `src/self_tail.rs` の規則 6 を拡張し、`ref [|T|]` パラメータに対する `[]`／`head :: tail` マッチと `self_fn (ref tail)` 末尾呼び出しを、関数内のローカル残りリストビュー変数（現在のチャンクポインタとオフセット）を更新する `while` ループへ変換する。

### Phase 2: リスト／単一コンストラクタ TRMC と結合的整数演算のループ化（FP-A04 の 1・2、FP-E01）
- リストコンストラクタ `head_expr :: self_fn(next_args)` を `Vec` ビルダ蓄積＋出口単一チャンクリスト確定ループへ、また単一再帰共用体コンストラクタの末尾穴埋めをポインタ先書きループ（途中トラップ時のルート破棄ガード付き）へ変換する。
- 浮動小数点を除外し、オーバーフロー観測順序が変わらない結合的整数演算（ビット演算・wrapping 演算・範囲内証明済み加算）のアキュムレータループ変換を実装する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership --test suite_numeric`
- `node tests/stack_overflow.mjs target/debug/tsuzuri`
- `node tests/overflow_report.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] 要素数 $1,000,000$ の `ref [|i64|]` に対する `v :: rest` 末尾再帰と TRMC リスト構築再帰がスタックオーバーフローせず完了し、`lists/sum-rec` の命令数比が 1.10 以下になる。
- [ ] 正負混在の整数加算で途中オーバーフローが起きるケースのトラップ有無・位置が `-O0` と `-O3` で一致し、浮動小数点再帰の丸め結果が 1 ULP も変化しない。

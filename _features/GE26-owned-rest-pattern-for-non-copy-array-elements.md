# GE26: 非 `Copy` 要素の所有配列を先頭から分解して消費する構文（所有の残りパターン）の設計

| 項目 | 内容 |
| --- | --- |
| ID | GE26 |
| 分類 | 言語機能（所有配列 `[T]` の `[head, ..rest]` 分解で、要素と残りの所有権を受け取る手段の追加） |
| 優先度 | P3（`[string]` などの所有配列を `[s, ..rest] -> f rest` で走査する再帰は `E1012` になり、現行の言語仕様では書けない。`Copy` 要素の配列の同じ走査は、PS03 で確保 0 回になった） |
| 規模 | L |
| 依存 | [PS03](../_perfs/_completed/PS03-owned-array-rest-pattern-zero-copy-offset-transfer.md), ([GE31](GE31-w1016-missed-part-copies-computed-slices-and-single-chunk-lists.md)) |
| 後続 | [PW43](../_perfs/PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md) |
| 親 | [PW43](../_perfs/PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md) |
| 関連 | [A44](_completed/A44-byte-string-and-slice-rest-patterns.md)・[C29](_completed/C29-vec-consuming-iter-fold-array-fold-map-and-list-count.md)（FP-I25: 所有 `Vec` を先頭から消費するイテレータ）・[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-A07） |
| 状態 | todo |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PS03 の実装報告の起票候補 4、PS03 の「残る課題」と、対象外にした受け入れ条件 2 件） |
| 承認 | 要承認（言語仕様の追加。構文、所有権の規則、解放の順序を決めてから実装する） |
| 主な影響ファイル | `src/control.rs`, `src/syntax.rs`, `src/ownership.rs`, `src/self_tail.rs`, `src/llvm_drop_plan.rs`, `tests/tail_recursion.rs`, `tests/ownership.rs`, `tests/pattern_matching.rs`, `_docs/language/05-control-and-expressions.md`, `_docs/language/06-numerics-recursion-abi.md` |

## 実装者向け早見

- 配列パターンの残り `..rest` は、A44 から確保なしの共有スライス `ref [T]` です。`rest` を `own [T]` の仮引数へ渡すには複写が必要で、言語が複写を許すのは `Copy` 要素だけです。
- このため、非 `Copy` 要素の所有配列を `[s, ..rest] -> walk rest …` で走査する再帰は `E1012`（参照から非 `Copy` の値をムーブできない）になります。PS03 は、この形を対象外にしました。
- 所有配列から先頭要素をムーブで取り出し、残りを所有したまま渡す構文は、言語仕様の追加です。最初の作業は、構文と所有権の規則の設計と承認です。

## 目的

1. 非 `Copy` 要素の所有配列を、要素を複製せずに先頭から順に消費する書き方を、言語または標準ライブラリで提供する。
2. 走査の途中で終了した場合に、未消費の要素と配列のバッファがそれぞれ 1 回だけ解放される規則を定める。

## 現状と計測

- 次の関数は `E1012` になる（`tests/tail_recursion.rs` の `ps03_parts_of_an_owned_array_pass_on_without_a_copy_and_other_uses_copy` が検査する）。

  ```text
  def rec walk :: own [string] -> own i64 -> i64
  fn rec walk xs acc =
      match xs with
      | [] -> acc
      | [s, ..rest] -> walk rest (acc + s.length)
  ```

- `src/control.rs` の `PatternKind::ArrayRest` は、`rest` を `TypedExprKind::Slice`（型は `ref [T]`）として束縛し、確保しない（A44）。
- PS03 の決定事項 D6: 複写を省く対象は、要素にデストラクタがない配列に限る。部分を渡すと、要素の所有が二重になるためである。
- PS03 の「残る課題」: 「`[s, ..rest]` で先頭要素をムーブし、残りを所有したまま渡す構文（所有の `..rest`、または所有スライス型）は言語仕様の追加になる。追加する場合は、ムーブ済みの範囲と未消費の範囲を区別して解放する必要がある。」
- PS03 が対象外にした受け入れ条件: 「`[String]` の所有配列での同じ走査」と「非 `Copy` 要素（`[String]`）の走査途中で意図的にトラップさせたテスト」。
- PS03 の実装（決定事項 D2）: `Copy` 要素の配列では、仮引数のスロットが反復の読む部分 `{ ptr + offset, len }` を保持し、配列全体の所有はフレームの別のスロットが持つ。解放は、既存の経路（`drop_all`・`drop_on_jump`・早期 `return`）がこのスロットを通じて実行する。
- 関連する標準ライブラリの計画: [C29](_completed/C29-vec-consuming-iter-fold-array-fold-map-and-list-count.md) は、所有 `Vec<'a>` を先頭から順にムーブで消費するイテレータ（または `Vec.fold`）を追加する（FP-I25）。配列 `[T]` の同じ API は、C29 の範囲に入っていない。
- 計測値（この形の利用頻度、代替の書き方の実行時間）は、実装報告にない。

## 変えてはいけない意味

- 既存の `..rest`（共有スライス `ref [T]`）の型・借用の規則・網羅性検査を変えない（A44）。既存のプログラムの意味を変えない。
- `Copy` 要素の配列に対する PS03 の変換（確保 0 回、配列全体を 1 回だけ解放）を変えない。
- 要素を二重に解放しない。未消費の要素を解放せずに残さない。
- `Rc`・`Arc`・`Drop` を実装した要素の解放の順序は、仕様書に記載した規則どおりにする。

## 進め方

### Phase 1: 設計と承認
- 次の候補を比べ、構文・型・解放の規則を文書にして承認を取る。
  1. **所有の残りパターン**: 所有配列を対象にした `match` で、先頭（または末尾）の要素をムーブし、残りを所有の値として束縛する構文を追加する。残りは元のバッファを共有し、範囲 `{ ptr + offset, len }` と、解放するバッファの先頭を保持する。
  2. **所有スライス型**: 範囲とバッファの所有権を持つ型を追加し、既存の `..rest` を所有配列に対して使ったときの型をこの型にする。
  3. **標準ライブラリで代替する**: 言語は変えず、所有配列を先頭から消費する関数（C29 の `Vec` の消費イテレータと同じ形）を追加し、`E1012` のヘルプから案内する。
- 候補 1・2 では、PS03 のフレームのスロット方式（決定事項 D2）を、自己末尾再帰の外（別の関数へ渡す、ローカル変数へ束縛する、構造体へ格納する）でも成り立つ表現へ広げられるかを調べる。

### Phase 2: 実装
- 承認された候補を実装する。ムーブ済みの範囲と未消費の範囲を区別して解放する処理を、解放計画（`src/llvm_drop_plan.rs`）に追加する。
- 自己末尾再帰で残りを同じ仮引数へ渡す形が、PS03 と同じくループになり、確保が 0 回になることを確認する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership --test suite_frontend --test suite_types`
- `node tests/allocator.mjs target/debug/tsuzuri`
- `node tests/wasm_heap.mjs`
- `node scripts/gen-docs.mjs --check`

## 受け入れ条件

- [ ] 採用した候補、構文、所有権と解放の規則、採用しなかった候補の理由を、このチケットの「決定事項」に記録し、承認を得る。
- [ ] 候補 1 または 2 を採用した場合: 要素数 50,000 の所有配列 `[string]` を先頭から消費する自己末尾再帰で、要素の複製が 0 回、追加のヒープ確保が 0 回になる。native と `wasm32` の `-O0`・`-O3` で、`Alloc` の確保数と解放数をテストが検査する。
- [ ] 候補 1 または 2 を採用した場合: 走査の途中の `return`・検索の成功・`try` が受け止める例外の各出口で、未消費の要素がそれぞれ 1 回だけ解放され、ムーブ済みの要素は解放されない。`Drop` を実装した要素の記録でテストが検査する。
- [ ] 候補 3 を採用した場合: `E1012` のヘルプが代替の関数を案内し、その関数で `[string]` を先頭から消費するテストが、要素の複製 0 回で通過する。
- [ ] 既存の `..rest` を使うテスト（`tests/pattern_matching.rs`、`tests/tail_recursion.rs` の `ps03_*`）が、変更なしで通過する。
- [ ] `_docs/language/05-control-and-expressions.md` に構文と規則を記載し、`node scripts/gen-docs.mjs --check` が通過する。`tsuzuri-docs` のパターンマッチのページを同期する。

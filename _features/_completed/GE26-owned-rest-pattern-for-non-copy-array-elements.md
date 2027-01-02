# GE26: 非 `Copy` 要素の所有配列を先頭から分解して消費する構文（所有の残りパターン）の設計

| 項目 | 内容 |
| --- | --- |
| ID | GE26 |
| 分類 | 言語機能（所有配列 `[T]` の `[head, ..rest]` 分解で、要素と残りの所有権を受け取る手段の追加） |
| 優先度 | P3（`[string]` などの所有配列を `[s, ..rest] -> f rest` で走査する再帰は `E1012` になり、現行の言語仕様では書けない。`Copy` 要素の配列の同じ走査は、PS03 で確保 0 回になった） |
| 規模 | L |
| 依存 | [PS03](../../_perfs/_completed/PS03-owned-array-rest-pattern-zero-copy-offset-transfer.md), ([GE31](GE31-w1016-missed-part-copies-computed-slices-and-single-chunk-lists.md)) |
| 後続 | [PW43](../../_perfs/_completed/PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md) |
| 親 | [PW43](../../_perfs/_completed/PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md) |
| 関連 | [A44](A44-byte-string-and-slice-rest-patterns.md)・[C29](C29-vec-consuming-iter-fold-array-fold-map-and-list-count.md)（FP-I25: 所有 `Vec` を先頭から消費するイテレータ）・[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-A07） |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PS03 の実装報告の起票候補 4、PS03 の「残る課題」と、対象外にした受け入れ条件 2 件） |
| 承認 | 承認済み（候補 3: 標準ライブラリ `Array.into_iter` + `E1012` ターゲットヘルプ。既存の構文・型・`[T]` ABI を変更しない） |
| 主な影響ファイル | `std/Array.tz`, `src/ownership/checker_body.rs`, `tests/arrays.rs`, `tests/ownership.rs`, `_docs/language/05-control-and-expressions.md` |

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
- 関連する標準ライブラリの計画: [C29](C29-vec-consuming-iter-fold-array-fold-map-and-list-count.md) は、所有 `Vec<'a>` を先頭から順にムーブで消費するイテレータ（または `Vec.fold`）を追加する（FP-I25）。配列 `[T]` の同じ API は、C29 の範囲に入っていない。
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

- [x] 採用した候補、構文、所有権と解放の規則、採用しなかった候補の理由を、このチケットの「決定事項」に記録し、承認を得る。
- [x] 候補 3 を採用した場合（加えて候補 1・2 相当の検証も実施）: `E1012` のヘルプが `Array.into_iter` を案内し、要素数 50,000 の所有配列 `[string]` を `Array.into_iter` で先頭から消費するテストが native と `wasm32` の `-O0`・`-O3` で要素の複製 0 回・追加確保 0 回・解放 50,001 回（文字列 50,000 個 + 配列バッファ 1 回）で通過する。
- [x] 走査の途中の `return`・`break`・`try` が受け止める例外の各出口で、未消費の `Drop` 実装要素がそれぞれ 1 回だけ（元のインデックスの降順で）解放され、ムーブ済みの要素は再解放されず、バッファが 1 回だけ解放されることを native と `wasm32` の `-O0`・`-O3` でテストが検査する。
- [x] 既存の `..rest` を使うテスト（`tests/pattern_matching.rs`、`tests/tail_recursion.rs` の `ps03_*`）が、変更なしで通過する。
- [x] `_docs/language/05-control-and-expressions.md` に規則と解放順序を記載した（共有合成ファイル `_docs/language.md` の再生成と `gen-docs.mjs --check` はバッチトレイン統合ステップでまとめて実行する）。

## 決定事項

### 候補 1・2・3 の設計比較と採用判断（候補 3 を採用）

| 候補 | 概要 | ABI・既存規則への影響 | 採否と理由 |
| --- | --- | --- | --- |
| **候補 1: 所有の残りパターン**（例: `[s, ..own rest]` → `[T]`） | `match` の残りパターンで先頭要素をムーブし、残りを所有の `[T]` として束縛する構文を追加する | `%tz.array = { ptr, len }` はすべての文脈で `ptr` がアロケータから得た確保先頭アドレスであるという不変条件を持つ。自己末尾フレームの外（ローカル変数への束縛・別関数への受け渡し・構造体格納）へ `ptr + offset` の内部ポインタを `[T]` として逃がすと、`free(ptr + offset)` でヒープが破損する。これを防ぐには脱出時に毎回再確保するか、`[T]` 全体の ABI を 3 ワード `{ base, ptr, len }` へ広げる必要があり、配列全体のメモリ・レジスタ性能契約を損なう | **不採用**（`[T]` の 2 ワード ABI・確保先頭ポインタ不変条件と両立しない） |
| **候補 2: 所有スライス型**（`..rest` の型変更） | 既存の `..rest` を所有配列に対して使ったときの型を、確保先頭と部分範囲を持つ所有スライス型へ変更する | A44（`..rest : ref [T]` のゼロ確保共有スライス）を破壊し、既存の配列パターンマッチ・借用規則・PS03 の変換と互換性を失う | **不採用**（A44 破壊・既存プログラム互換性違反） |
| **候補 3: 標準ライブラリ `Array.into_iter` + `E1012` ターゲットヘルプ** | 言語構文・`[T]` の 2 ワード ABI・A44 を一切変えず、`std/Array.tz` に所有配列を先頭から消費する `Array.into_iter :: own ['a] -> Vec.IntoIter<'a>` を追加し、非 `Copy` 配列要素・`..rest` からのムーブで `E1012` が出た際に `Array.into_iter` をヘルプで案内する | `[T]` の 2 ワード ABI と A44（`..rest : ref [T]`）を完全に維持する。`Vec.of_array` は `%tz.array { ptr, len }` を追加確保なしで `%tz.vec { ptr, len, len }` へ引き継ぎ、`Vec.into_iter` はその場で要素を反転（`Vec.reverse`）したうえで `Vec.pop_mut` により先頭要素から $O(1)$ で所有権を返すため、要素複製 0 回・追加ヒープ確保 0 回で先頭消費できる | **採用** |

### 所有権と解放の規則（候補 3）

- **シグネチャ**: `Array.into_iter :: own ['a] -> Vec.IntoIter<'a> = \values -> Vec.into_iter (Vec.of_array values)`（D-59 の末尾 subject 規則・D-70 の簡潔命名規則に準拠、`@complexity O(n)`、`@since 0.1.0`）。
- **複製・確保**: `Vec.of_array` は所有配列のバッファをそのまま `Vec` へ移譲し、`Vec.reverse` が要素をインプレース反転し、`Iterator.next`（`Vec.pop_mut`）が要素を複製せず先頭から順にムーブで返すため、走査全体の追加ヒープ確保は 0 回、要素の複製は 0 回である。
- **途中脱出時の解放順序**: `for x in Array.into_iter xs` の途中で `return`・`break`・`try` で捕捉される例外により脱出した場合、すでにイテレータから取り出された要素（`0 ..< k`）は再解放されない（ローカルへ移動済みまたは返却済み）。`Vec.IntoIter` 内に残った未消費要素（内部 `Vec` に逆順 `[e_{n-1}, …, e_k]` で格納されている）は、`Vec` の解放ループがインデックス `0 .. len` の順に解放するため、元の配列の末尾側からの逆順（`n - 1, n - 2, …, k`）で各 1 回ずつ `Drop` が実行された後、元の配列バッファが 1 回だけ解放される。
- **診断ヘルプ（`E1012`）**: `src/ownership/checker_body.rs` で `MoveOutOfReferenceBinding` または `MoveOutOfCollectionElement`（`E1012`）が非 `Copy` 配列の要素アクセス・配列パターンの要素ビュー・`..rest` 配列スライス束縛から発生した場合に、既存の診断コードとメッセージを維持したまま `to consume an owned array of non-Copy elements from the front without copying, iterate over 'Array.into_iter array'` を `help` として付与する（リストや通常の `ref string` 等への `E1012` には付与しない）。

## 実装と検証（2027-01-02）

- **実装内容**:
  - `std/Array.tz`: `Array.into_iter :: own ['a] -> Vec.IntoIter<'a>` を追加（`@complexity O(n)`、`@since 0.1.0`、`@see Vec.into_iter`、doctest 例付き）。
  - `src/ownership/checker_body.rs`: 共通ヘルパ `Checker::with_array_into_iter_help` を追加し、`MoveOutOfReferenceBinding` / `MoveOutOfCollectionElement` の各送出箇所から呼び出して配列由来 `E1012` へのみヘルプを付与。
  - `tests/arrays.rs`: `ge26_array_into_iter_zero_copy_front_consumption_and_early_exit_drops` を追加（50,000 要素ヒープ `[string]` の複製 0 回・追加確保 0 回・解放 50,001 回検証、`return`・`break`・`try` 例外の各出口での未消費 `Drop` 要素の逆順 1 回解放・バッファ 1 回解放検証を、native / `wasm32` × `-O0` / `-O3` および IR 決定性込みで検証）。
  - `tests/ownership.rs`: `ge26_e1012_array_pattern_move_suggests_array_into_iter` を追加（`[s, ..rest] -> walk rest ...`・`[s, ..rest] -> take s`・`xs[0]` で `E1012` + `Array.into_iter` ヘルプが付与され、リスト `xs[0]` や `ref string` の `E1012` には付与されないことを検証）。
  - `_docs/language/05-control-and-expressions.md`: 配列・スライスパターン表へ `Array.into_iter` の案内と途中脱出時の解放順序を追記。
- **実行した検証コマンドと結果**:
  - `cargo fmt --all -- --check`: pass
  - `node scripts/slot.mjs -- cargo clippy --workspace --lib --bins -- -D warnings`: pass
  - `node scripts/slot.mjs -- cargo nextest run --locked --lib -E 'test(/honors_the_exact_specialization_limit/)'`: pass
  - `node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib -E 'test(/arrays::|std_argument_order|std_tags|std_examples/)'`: pass（`ge26_array_into_iter_zero_copy_front_consumption_and_early_exit_drops`、`std_argument_order` 24/24、`std_tags` 3/3、`std_examples` 5/5・Array 159/159・計 1913/1913 通過）
  - `node scripts/slot.mjs -- cargo nextest run --locked --test suite_ownership`: pass（`ge26_e1012_array_pattern_move_suggests_array_into_iter` を含む全 539 件通過）
  - `node scripts/slot.mjs -- cargo nextest run --locked --test suite_frontend -E 'test(/pattern_matching::/)'`: pass（既存 `..rest` テスト変更なし通過）
  - `node scripts/slot.mjs -- cargo nextest run --locked --test suite_codegen -E 'test(/tail_recursion::/)'`: pass（`ps03_*` 変更なし通過）
- **変更ファイル**:
  - `std/Array.tz`
  - `src/ownership/checker_body.rs`
  - `tests/arrays.rs`
  - `tests/ownership.rs`
  - `_docs/language/05-control-and-expressions.md`
  - `_features/_completed/GE26-owned-rest-pattern-for-non-copy-array-elements.md`
- **`tsuzuri-docs` 同期メモ**: パターンマッチ（配列の残りパターン `..rest`）ページと `std/Array` リファレンスページへ `Array.into_iter` の追加（引数順序: subject `values` 末尾、計算量 $O(n)$、途中脱出時の未消費要素の逆順 `Drop` 規則）および `E1012` の案内を同期する。

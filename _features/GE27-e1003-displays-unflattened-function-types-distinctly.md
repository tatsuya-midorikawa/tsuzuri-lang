# GE27: 結果が関数である関数型（平坦化されない関数型）の表示を、平坦な関数型と区別できる表記にする

| 項目 | 内容 |
| --- | --- |
| ID | GE27 |
| 分類 | 不具合（診断メッセージの型の表示。`E1003` の `expected` と `found` が同じ表記になり、2 つの型の違いを読み取れない） |
| 優先度 | P3（型検査の判定は正しい。メッセージから原因を読み取れないため、利用者が修正方法を判断できない） |
| 規模 | S |
| 依存 | – |
| 後続 | [PW42](../_perfs/PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 親 | [PW42](../_perfs/PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 関連 | [PS05](../_perfs/_completed/PS05-multi-arity-closure-entry-borrow-capture-views-and-read-callback-spec.md)（決定事項 D4: 結果が純粋性の異なる関数になる型）・[GE21](GE21-no-alloc-verdict-for-function-value-calls-matches-runtime-allocations.md) |
| 状態 | todo |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PS05 の追加修正（`fixup`）の報告の起票候補。PS05 より前からある既存の不具合） |
| 承認 | 不要（診断メッセージとホバーの型の表記の修正。型検査の規則は変えない） |
| 主な影響ファイル | `src/check.rs`, `tests/anonymous_unions.rs` |

## 実装者向け早見

- 外側と結果で純粋性が異なる関数型（`pure (i64 -> (i64 -> i64))`、`i64 -> pure (i64 -> i64)`）は、1 つの関数型へ平坦化されません。最上位の仮引数は 1 個です。
- `Type::display_with`（`src/check.rs`）は、仮引数が関数型のときはかっこを付けますが、結果が関数型のときはかっこを付けません。このため、`pure (i64 -> (i64 -> i64))` は `pure (i64 -> i64 -> i64)` と表示され、仮引数が 2 個の平坦な型と同じ表記になります。
- 修正箇所は、`display_with` の `Self::Function(parameters, result)` の分岐で結果を文字列にする 1 か所です。

## 目的

1. 構造が異なる 2 つの関数型が、診断メッセージ・JSON の診断・ホバーで異なる表記になるようにする。
2. 表示した型の文字列をソースへ書き戻したときに、元と同じ型になるようにする。

## 現状と計測

- 再現: 次の束縛は `E1003` になる。メッセージの `expected` と `found` が同じ表記で、型の違いを読み取れない。

  ```text
  let two: pure (i64 -> (i64 -> i64)) = \a b -> a * 10 + b
  expected pure (i64 -> i64 -> i64), found pure (i64 -> i64 -> i64)
  ```

- 原因: `src/check.rs` の `Type::display_with` は、`Self::Function(parameters, result)` の分岐で、仮引数が `Self::Function(..)` のときだけ `({text})` とかっこを付け、結果は `result.display_with(names)` をそのまま連結する。
- 結果が純粋性の修飾子を持つ関数型のとき（`i64 -> pure (i64 -> i64)`）は、修飾子とかっこが表示されるので区別できる。区別できないのは、結果が修飾子なしの関数型で、外側と平坦化されない場合である。
- PS05 より前からある表示の問題で、PS05 の追加修正（`FunctionEmitter::takes_all` の追加）の調査中に見つかった。平坦化されない関数型に、仮引数の多いラムダ式を束縛すると `E1003` になること自体は、型検査の仕様どおりである。
- 関連するテスト: `tests/anonymous_unions.rs` の `function_results_keep_their_purity`（結果が純粋性の異なる関数になる型の匿名共用体）。

## 変えてはいけない意味

- 型検査の判定（どの束縛が `E1003` になるか）を変えない。
- 平坦な関数型（`i64 -> i64 -> i64`）、仮引数が関数型の型（`(i64 -> i64) -> i64`）、結果が修飾子付きの関数型（`i64 -> pure (i64 -> i64)`）の表記を変えない。
- 診断コード、`kind`、JSON の診断のフィールド名を変えない。変わるのは、`message`・`expected`・`found` に入る型の文字列のうち、平坦化されない関数型の部分だけである。

## 進め方

### Phase 1: 表示の修正
- `display_with` の関数型の分岐で、結果が修飾子なしの関数型（`Self::Function(..)` で、`purity.is_normal()` が真のもの）のときに、結果をかっこで囲む。
- 同じ表示を使う箇所（ホバー、知識グラフ、生成ドキュメントのシグネチャ）で、平坦化されない関数型の出力が変わることを確認する。期待値を持つテストとスナップショットを更新する。

## テスト計画

- `cargo nextest run --locked --test suite_types --test suite_frontend --test suite_tooling`
- `cargo nextest run --locked -p tsuzuri --lib`
- `node scripts/gen-docs.mjs --check`
- `node scripts/check-cli-docs.mjs`

## 受け入れ条件

- [ ] 再現の束縛に対する `E1003` のメッセージが `expected pure (i64 -> (i64 -> i64)), found pure (i64 -> i64 -> i64)` になり、`expected` と `found` の表記が異なる。JSON の診断の `expected`・`found` も同じ表記になる。
- [ ] 外側と結果の純粋性の組み合わせ（修飾子なし・`pure`）と、仮引数 1〜3 個の関数型について、表示した文字列を型としてパースすると元の型と等しくなることを、テストが検査する。
- [ ] 平坦な関数型、仮引数が関数型の型、結果が修飾子付きの関数型の表示が、変更の前後で一致する。
- [ ] `node scripts/gen-docs.mjs --check` と `node scripts/check-cli-docs.mjs` が通過する。

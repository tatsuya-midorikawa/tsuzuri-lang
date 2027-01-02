# PS30: 解放の時点を観測できるプログラムで、関数値を転送するだけの関数の「結果に演算を 1 つ適用する自己呼び出し」をループにする

| 項目 | 内容 |
| --- | --- |
| ID | PS30 |
| 分類 | 実行速度・スタック安全性（PS02 の決定事項 D10 の、型だけを見る保守的な判定へ、仮引数の渡し方の条件を追加する） |
| 優先度 | P2（`Rc`・`Arc`・`Drop` を実装した値などを扱うプログラムでは、コールバックを受け取る再帰（`List.cons (f v) (map f rest)`）が再帰のまま出力され、深さに比例してスタックを使う。PS02 より前の `main` と同じ動作で、デグレではない） |
| 規模 | M |
| 依存 | [PS02](_completed/PS02-trmc-associative-accumulator-and-borrowed-list-view-tail-loops.md) |
| 後続 | [PW43](PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md) |
| 親 | [PW43](PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md) |
| 関連 | [PR65](_completed/PR65-consuming-call-at-last-use-of-closure-values.md)（「最後の使用」の規則）・[PR66](_completed/PR66-io-direct-run-workers-and-tail-loops.md)（`drops_unseen` の元の用途）・[PS05](_completed/PS05-multi-arity-closure-entry-borrow-capture-views-and-read-callback-spec.md)（決定事項 D5: 同じ条件の規則）・[PS25](PS25-order-preserving-constant-stack-loops-for-wrapped-self-calls.md)・[GE25](../_features/GE25-reflect-self-tail-loop-plans-in-knowledge-graph-and-copy-diagnostics.md) |
| 状態 | todo |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PS02 の追加修正（`fixup`）の報告の起票候補 C と、PS02 のチケットの「残る課題」） |
| 承認 | 不要（`Drop` の実行順・解放の時点・`Arc.strong_count` の値を変えない範囲で、ループにする関数を増やす。値が変わる形は対象にしない） |
| 主な影響ファイル | `src/llvm/emitter_expr.rs`, `src/llvm_io_direct.rs`, `src/self_tail.rs`, `tests/tail_recursion.rs`, `_docs/language/06-numerics-recursion-abi.md`, `_docs/architecture/05-llvm-wasm-and-abi.md` |

## 実装者向け早見

- PS02 は、自己呼び出しの結果に演算を 1 つ適用する再帰（`x + f (..)`、`List.cons x (f ..)`、再帰する共用体のコンストラクタ）をループへ変換します。この自己呼び出しは末尾呼び出しではないので、ループにすると、関数が所有する値の解放が「自己呼び出しから戻った後」から「次の反復へ進む前」へ移ります。
- そのため PS02 の決定事項 D10 は、解放の時点を観測できるプログラム（`Rc`・`Arc`・`Drop` を実装した値・Objective-C / COM のオブジェクトのどれかを扱うプログラム）で、これらの値、関数値、`dyn C` の値を持つ型の仮引数・ローカル変数・一時値がある関数を、再帰のまま出力します。
- 判定は型だけを見ます。コールバックを仮引数のまま次の呼び出しへ転送するだけの関数（`List.cons (f v) (map f rest)` の `f`）も、関数値の仮引数を持つので再帰のままになります。転送するだけの仮引数は、ジャンプで解放されません。
- このチケットは、仮引数の渡し方（`ParamPass::FunctionCarrier`）と、関数値を複製しない使い方を判定に加えて、この形をループにします。

## 目的

1. コールバックを受け取るリストの再帰（`map`・`filter` を再帰で書いた関数）が、プログラムが `Rc`・`Arc`・`Drop` を扱うかどうかに関係なく、定数スタックで実行されるようにする。
2. `Drop` の実行順、解放の時点、`Arc.strong_count` の値を、再帰のままの実行と一致させる。

## 現状と計測

- PS02 の決定事項 D10（チケットの記録）: 「`Rc`・`Arc`（弱参照を含む）、`Drop` を実装した値、Objective-C・COM のオブジェクトのどれかを扱うプログラム（`io_direct::watches`）で、関数がこれらの値、関数値、または `dyn C` の値を持つ型の仮引数・ローカル変数・一時値を持つとき（`io_direct::drops_unseen` が偽）、`FunctionEmitter::wrap_plan` は計画を返さず、自己呼び出しは通常の呼び出しのまま出力される。（中略）判定は型による保守的なもので、仮引数のまま転送するだけのコールバック（`List.cons (f v) (map f rest)` の `f`）を持つ関数も、該当するプログラムでは再帰のままになる。」
- 判定の実装:
  - `src/llvm/emitter_expr.rs` の `FunctionEmitter::wrap_plan` は、`self.globals.consuming_calls`（`!io_direct::watches(module)`）が偽で、`io_direct::drops_unseen` が偽のとき、計画を返さない。
  - `src/llvm_io_direct.rs` の `drops_unseen` は、関数の仮引数の型に `seen_to_drop` が真のものが 1 つでもあれば偽を返す。仮引数が次の呼び出しへ転送されるだけかどうかは見ない。
- 影響する形（PS02 の追加修正の報告）: `List.cons (f v) (map_rec f rest)` は、該当するプログラムでは定数スタックにならない。PS02 より前の `main` と同じ動作である。
- PS02 の決定事項 D11: 末尾位置の自己呼び出し（規則 1〜7）は、プログラムが扱う値によらずループになる。D10 の条件が適用されるのは、結果に演算を適用する自己呼び出しだけである。
- 言語仕様（`_docs/language/06-numerics-recursion-abi.md` の「結果に演算を 1 つ適用する自己呼び出し」）は、対象外の形として「これらの値、関数値、または `dyn C` の値を持つ型の仮引数・ローカル変数・一時値がある関数の中の式」を挙げ、「関数値と `dyn C` の値は、内部にこれらの値を持つことがあるため同じ扱いです（`List.cons (f v) (map f rest)` の `f`）」と書いている。
- 現在の動作を固定しているテスト: `tests/tail_recursion.rs` の `ps02_wrapped_self_calls_keep_the_drops_that_the_program_sees`。`Drop` の実行順（`+`・`-`・`List.cons`・コンストラクタの各形と、所有する仮引数）と `Arc.strong_count` の値を、native と `wasm32` の `-O0`・`-O3`、オーバーフローレポートの有無の 8 通りで検査する。期待値は、変更前の `main`（`bc6d547fc` 相当）のコンパイラの実行結果である（`plus 3` の解放順 1・2・3、所有する仮引数の解放順 5・6・7・9、`owners 3` の `Arc.strong_count` 4）。D10 の条件を入れる前は、解放順が 3・2・1 と 9・7・6・5、`Arc.strong_count` が 1 だった。
- 同じ条件の規則: PS05 の決定事項 D5 は、`io_direct::watches` のプログラムで、環境が `io_direct::seen_to_drop` の値を持つ関数値に、全引数を一度に渡すエントリを出力しない。借りた関数値を 1 引数ずつ適用する呼び出しは、最初の適用で環境を複製するためである（計測: 所有者数を読むプローブの出力が `4554` から `4444` に変わった）。
- 該当するプログラムで、コールバックを転送する再帰が使うスタックの量と、完了できる深さの計測値は、実装報告にない。

## 変えてはいけない意味

- `Drop` の実行順、解放の時点、`Arc.strong_count` の値が、再帰のままの実行と一致する。`ps02_wrapped_self_calls_keep_the_drops_that_the_program_sees` の期待値を変えない。
- ループにするのは、該当する型の値が「仮引数のまま次の自己呼び出しへ転送されるだけ」で、ジャンプの前後で解放も複製もされない関数に限る。関数値をローカルへ複製する関数、関数値を別の値へ格納する関数、関数値を所有して呼び出しごとに作り直す関数は、再帰のままにする。
- 関数値を適用する呼び出し（`f v`）が環境を複製する場合（PS05 の決定事項 D5 の形）に、複製と解放の回数と時点を変えない。
- 末尾位置の自己呼び出し（PS02 の D11、PR69 の規則）の動作を変えない。
- 該当する値を扱わないプログラムの IR を変えない（`benchmarks/styles` の 18 プログラムの `-O0`・`-O3` の IR がバイト単位で一致する。PS02 が同じ確認をしている）。

## 進め方

### Phase 1: 条件の整理と計測
- `Drop` を実装した値を扱うプログラムの中で、`List.cons (f v) (map_rec f rest)` を深さ 1,000,000 で実行するテストプログラムを作り、現在の動作（再帰のまま出力されること、使うスタックの量）を記録する。
- ジャンプで解放されない仮引数の条件を決める。候補は、`self_tail::plan_wrapped` の計画がその仮引数を `ParamPass::FunctionCarrier`（同じ値をそのまま転送する）と分類していることである。
- 関数値を適用する呼び出しが環境を複製する条件（PS05 の D5）を確認し、反復の中の複製と解放の時点が、再帰とループで同じになる形を特定する。同じにならない形は対象外にする。

### Phase 2: 判定の変更
- `drops_unseen` の仮引数の判定に、「計画が転送と分類した仮引数は、解放が観測されない」条件を追加する。本体の式の判定（`unseen`）は、転送する引数の位置にあるローカルの読み取りを、関数が所有する値として数えない。
- 判定は `FunctionEmitter::wrap_plan` の 1 か所にまとめる（[GE25](../_features/GE25-reflect-self-tail-loop-plans-in-knowledge-graph-and-copy-diagnostics.md) の Phase 1 が、同じ条件をコード生成の外から呼び出せる関数にする場合は、その関数を変更する）。
- `_docs/language/06-numerics-recursion-abi.md` の対象外の一覧と、`_docs/architecture/05-llvm-wasm-and-abi.md` の `wrap_plan` の説明を更新し、`node scripts/gen-docs.mjs` で再生成する。`tsuzuri-docs` の再帰と末尾呼び出しのページも更新する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`（`tail_recursion` と `drop_plan` は `suite_codegen`）
- `node tests/stack_overflow.mjs target/debug/tsuzuri`
- `node tests/control.mjs target/debug/tsuzuri`
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`
- `node scripts/gen-docs.mjs --check`

## 受け入れ条件

- [ ] `Drop` を実装した値を扱うプログラムの中の `List.cons (f v) (map_rec f rest)`（`f` は仮引数のまま転送する関数値）が、深さ 1,000,000 で native と `wasm32` の `-O0`・`-O3` で完了し、IR で自己呼び出しがジャンプになっていることをテストが検査する。
- [ ] `tests/tail_recursion.rs` の `ps02_wrapped_self_calls_keep_the_drops_that_the_program_sees` が、期待値を変更せずに通過する。
- [ ] 同じテストに、環境に `Arc` を持つ関数値を転送する形を追加し、`Arc.strong_count` の値と `Drop` の実行順が、変更前のコンパイラの実行結果と一致することを、native と `wasm32` の `-O0`・`-O3` で検査する。
- [ ] 関数値をローカルへ複製する関数と、`Drop` を実装した値をローカルに持つ関数は、変更後も再帰のまま出力される（IR で検査する）。
- [ ] `benchmarks/styles` の 18 プログラムの `-O0`・`-O3` の IR が、変更の前後でバイト単位で一致する。
- [ ] `_docs/language/06-numerics-recursion-abi.md` の対象外の一覧が実装と一致し、`node scripts/gen-docs.mjs --check` が通過する。

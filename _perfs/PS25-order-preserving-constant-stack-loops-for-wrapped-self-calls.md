# PS25: 浮動小数点・`@checked`・オーバーフローレポート有効時の `+`・`*`・`Int.min`・`Int.max` を結果に適用する自己呼び出しの、演算の順序を保つ定数スタック化

| 項目 | 内容 |
| --- | --- |
| ID | PS25 |
| 分類 | 実行速度・スタック安全性（`src/self_tail.rs` の「結果に演算を 1 つ適用する自己呼び出し」のループ化の対象拡大） |
| 優先度 | P2（PS02 の対象外の演算で書いた再帰は、深さに比例してスタックを使う。`1 + f (n - 1)` 形の再帰は、オーバーフローレポートが有効な `tsuzuri test` でだけ深さ 1,000,000 でスタックオーバーフローになり、`tsuzuri run` と結果が分かれる） |
| 規模 | M |
| 依存 | [PS02](_completed/PS02-trmc-associative-accumulator-and-borrowed-list-view-tail-loops.md), ([PS30](PS30-wrapped-self-call-loops-for-forwarded-callbacks-in-drop-observing-programs.md)) |
| 後続 | [PW43](PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md) |
| 親 | [PW43](PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-A04 の改善案 2）・[PM36](_completed/PM36-main-thread-and-tzroutine-virtual-stack-reservation-controls.md)・[GE22](../_features/GE22-stack-reservation-for-test-and-bench-and-constant-stack-test-depths.md)・[PS21](_completed/PS21-divide-and-conquer-unrolling-owned-list-two-level-tail-and-mutual-ranges.md)・[PS30](PS30-wrapped-self-call-loops-for-forwarded-callbacks-in-drop-observing-programs.md) |
| 状態 | todo |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PS02 の実装報告の起票候補 2 と、PS02 のチケットの「残る課題」。基点は `origin/main` の `bc6d547fc`） |
| 承認 | 要承認（Phase 2 は、再帰の深さに比例するヒープ確保を新しく追加する。`Alloc` で観測できる確保回数が変わるため、対象と上限を計測値とともに確認する） |
| 主な影響ファイル | `src/self_tail.rs`, `src/llvm/emitter_expr.rs`, `src/llvm_control.rs`, `tests/tail_recursion.rs`, `tests/overflow_report.rs`, `tests/stack_overflow.mjs`, `_docs/language/06-numerics-recursion-abi.md`, `_docs/architecture/05-llvm-wasm-and-abi.md` |

## 実装者向け早見

- PS02 は、自己呼び出しの結果に演算を 1 つ適用する再帰（`x + f (..)`、`List.cons x (f ..)`、再帰する共用体のコンストラクタ）を定数スタックのループへ変換しました。アキュムレータにできる演算は、折り返し整数の `+`・`*`・`&`・`|`・`^` に限られています。
- PS02 の変換は、解放の時点を観測できる関数には適用されません（PS02 の決定事項 D10）。`Rc`・`Arc`・`Drop` を実装した値・Objective-C / COM のオブジェクトのどれかを扱うプログラムで、これらの値、関数値、`dyn C` の値を持つ型の仮引数・ローカル変数・一時値がある関数は、再帰のまま出力されます。このチケットが追加する形にも同じ条件を適用します。
- このチケットは、PS02 が対象外にした次の演算を扱います。
  1. **`Int.min`・`Int.max`**: 結合律と交換律を満たすので、PS02 と同じアキュムレータのループにします（報告書の FP-A04 の改善案 2 が挙げた `min`・`max` の未実装分）。
  2. **浮動小数点の演算、`@checked` の演算、オーバーフローレポートが有効なときの `+`・`*`**: 演算の順序を変えられないため、自己呼び出しより前に評価したオペランドをヒープ上のバッファへ順に記録し、再帰の終端に達した後で、記録と逆の順（元の再帰が戻る順）に演算を適用するループにします。

## 目的

1. PS02 の対象外の演算で書いた深さ 1,000,000 の再帰が、スタックオーバーフローせずに完了するようにする。
2. `tsuzuri run` ではループになり `tsuzuri test` では呼び出しのまま残る再帰の差をなくす。

## 現状と計測

- PS02 の決定事項 D3 は、アキュムレータの対象を折り返し整数の `+`・`*`・`&`・`|`・`^` に限った。浮動小数点・固定小数点・10 進浮動小数点（丸めの順序）、`-`・`/`・`%`・シフト（結合則なし）、`@checked`（例外の位置）、オーバーフローレポートが有効なときの `+`・`*`（演算ごとの報告）は対象外である。該当する判定は `src/self_tail.rs` の `Wraps::site`（`Wrap::Accumulate(_) => expression.ty.is_integer()`）にある。
- PS02 のチケットの「残る課題」は、浮動小数点の演算、`@checked`、オーバーフローレポートが有効なときの `+`・`*`、`Int.min`・`Int.max` を介した再帰が深さに比例してスタックを使うこと、オペランドをヒープへ記録して元の順序で適用するループにすれば順序を変えずに定数スタックにできることを記録している。
- 再現: `def rec f :: i64 -> i64` の本体を `1 + f (n - 1)` の形で書き、深さ 1,000,000 で `tsuzuri test` から実行すると、スタックオーバーフローになる。通常のビルド（`tsuzuri run`・`tsuzuri build`）ではループになるため完了する。言語仕様（`_docs/language/06-numerics-recursion-abi.md` の「再帰とスタック」）は、オーバーフローレポートが有効なビルド（`tsuzuri test` と `--overflow-report`）では `+` と `*` の形がループにならないと明記している。
- `tsuzuri test` の実行ファイルには PM36 のメインスレッドの予約（既定 256 MiB）が適用されず、OS の既定のスタックで実行される（PM36 の決定事項 D7。[GE22](../_features/GE22-stack-reservation-for-test-and-bench-and-constant-stack-test-depths.md) が扱う）。
- PS02 の決定事項 D10: 結果に演算を適用する自己呼び出しをジャンプにすると、反復のローカル値・仮引数・一時値の解放が「自己呼び出しから戻った後」から「次の反復へ進む前」へ移る。そのため `FunctionEmitter::wrap_plan`（`src/llvm/emitter_expr.rs`）は、プログラムが解放の時点を観測できる値を扱い（`Globals::consuming_calls` が偽）、`io_direct::drops_unseen`（`src/llvm_io_direct.rs`）が偽のとき、計画を返さない。`wrap_plan` は、早期 `return` を持つ関数、保証された末尾呼び出しを持つ関数、オーバーフローレポートが有効なときの `+`・`*` でも計画を返さない。
- PS02 のテストは、対象外の演算の現在の動作を固定している。
  - `tests/tail_recursion.rs` の `ps02_wrapped_self_calls_jump_and_order_sensitive_operations_stay_calls` は、順序に依存する演算の自己呼び出しが通常の呼び出しのまま出力されることを IR で検査する。
  - `tests/tail_recursion.rs` の `ps02_suffix_views_and_wrapped_self_calls_run_1m_rounds_in_constant_stack` は、実行結果を検査する。`@checked` は右結合のままで、左結合なら例外になる入力 `[i64::MAX, 1, -1]` が例外なしで完了する（`checked_sum`）。浮動小数点の `1/n + f (n - 1)` は、深さ 1,000 で右結合の和 `0x1.df11f45f4e618p+2` と一致し、左結合の和は末尾 3 ULP 異なる（`harmonic`）。
  - `tests/overflow_report.rs` の `wrapped_self_calls_stay_sites_under_the_report`: オーバーフローレポートが有効なときは `+`・`*` の自己呼び出しを通常の呼び出しのまま出力し、演算ごとの報告を保つ。
  - `tests/tail_recursion.rs` の `ps02_wrapped_self_calls_keep_the_drops_that_the_program_sees`: `Drop` の実行順（`+`・`-`・`List.cons`・コンストラクタの各形と、所有する仮引数）と `Arc.strong_count` の値を、native と `wasm32` の `-O0`・`-O3`、オーバーフローレポートの有無の 8 通りで検査する。期待値は、変更前の `main`（`bc6d547fc` 相当）のコンパイラの実行結果である（`plus 3` の解放順 1・2・3、所有する仮引数の解放順 5・6・7・9、`owners 3` の `Arc.strong_count` 4）。
- 報告書の FP-A04 の改善案 2 は、アキュムレータの対象に `min`・`max` を含めていた。PS02 は `Int.min`・`Int.max` を実装していない。

## 変えてはいけない意味

- 浮動小数点の丸め結果、`@checked` の例外の種別と位置、オーバーフローレポートの報告の位置と件数が、再帰のままの実行と一致すること。演算を再結合しない。
- 自己呼び出しより前に評価するオペランドの評価順と副作用の順序を変えない（PS02 の D6 と同じ条件: 自己呼び出しより後に評価されるオペランドは、リテラルまたは代入されないローカル変数に限る）。
- `@no_alloc` の関数には、ヒープ確保を追加しない（変換の対象外にする）。`@no_alloc` の判定（`src/effects.rs`）はコード生成より前に実行されるため、変換の有無で判定が変わらないこと。
- トラップはデストラクタを実行しない（PS02 の D9）。記録用のバッファは、正常終了・早期 `return`・例外（`@checked` の `OverflowException`）の各出口で 1 回だけ解放する。
- 早期 `return` と保証された末尾呼び出し（`musttail`、PM09）を持つ関数は、PS02 の D8 と同じく対象外のままにする。
- 解放の時点（`Drop` の実行順）と `Arc.strong_count` の値を変えない。Phase 1 のアキュムレータと Phase 2 のループは、どちらも反復のローカル値の解放を「自己呼び出しから戻った後」から「次の反復へ進む前」へ移すので、PS02 の D10 の条件（`FunctionEmitter::wrap_plan` の判定）をそのまま適用し、該当する関数は再帰のままにする。

## 進め方

### Phase 1: `Int.min`・`Int.max` のアキュムレータ
- `src/self_tail.rs` の `Wrap` に `Int.min`・`Int.max` の呼び出しを追加し、最初の反復のオペランドを初期値にするアキュムレータで出力する。整数型だけを対象にする（浮動小数点の `min`・`max` は NaN と符号付きゼロの扱いが順序に依存するため、Phase 2 の方式で扱う）。
- 計画を採用するかどうかは、PS02 と同じ `FunctionEmitter::wrap_plan` で判定する（早期 `return`、保証された末尾呼び出し、D10）。判定を複製しない。

### Phase 2: 演算の順序を保つループ（要承認）
- 自己呼び出しより前に評価したオペランドを、容量を 2 倍ずつ拡張するバッファへ 1 反復に 1 個記録する。終端の値を求めた後、バッファを末尾から読んで元の演算を 1 回ずつ適用する。
- 対象は、浮動小数点の `+`・`*`・`-`・`/`、`@checked` の整数演算、オーバーフローレポートが有効なときの `+`・`*` とする。固定小数点と 10 進浮動小数点は、Phase 2 の計測の後に追加するかを決める。
- 計測する項目: 深さ 1,000,000 での確保回数・最大 RSS・命令数（再帰のままの実行との比）。浅い再帰（深さ 10 前後）で確保が追加されて遅くなる場合は、最初の数十個をフレーム内の固定バッファに記録する方式を検討する。
- ヒープを制限した WebAssembly（`--allocator host` 以外）で変換するかどうかを、PS01 の決定事項 D3（上限付き WASM ヒープは対象外）と同じ基準で決める。
- `_docs/language/06-numerics-recursion-abi.md` の「再帰とスタック」の対象外の一覧を更新し、`node scripts/gen-docs.mjs` で再生成する。`tsuzuri-docs` の再帰と末尾呼び出しのページも更新する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_numeric --test suite_ownership`
- `node tests/stack_overflow.mjs target/debug/tsuzuri`
- `node tests/overflow_report.mjs target/debug/tsuzuri`
- `node scripts/gen-docs.mjs --check`

## 受け入れ条件

- [ ] `Int.max x (f (n - 1))` と `Int.min x (f (n - 1))` の形の深さ 1,000,000 の再帰が、native と `wasm32` の `-O0`・`-O3` でスタックオーバーフローせずに完了し、ヒープ確保を追加しない。
- [ ] 浮動小数点の `1/n + f (n - 1)` の深さ 1,000,000 の再帰が、native と `wasm32` の `-O0`・`-O3` で完了し、深さ 1,000 以下の入力の結果が再帰のままの実行とビット単位で一致する（`harmonic` の `0x1.df11f45f4e618p+2` を含む）。
- [ ] `@checked` の加算で、例外にならない入力 `[i64::MAX, 1, -1]` が例外なしで完了し、例外になる入力では例外の種別・位置・それまでに実行された副作用が再帰のままの実行と一致する。
- [ ] `tsuzuri test`（オーバーフローレポート有効）で `1 + f (n - 1)` の深さ 1,000,000 の再帰が完了し、オーバーフローが起きる入力での報告の位置と件数が変換前と一致する。
- [ ] `@no_alloc` の関数の同じ形の再帰は変換されず、確保回数が 0 回のままである。
- [ ] `tests/tail_recursion.rs` の `ps02_wrapped_self_calls_keep_the_drops_that_the_program_sees` が、期待値を変更せずに通過する。同じテストに `Int.max`・`Int.min` と浮動小数点の `+` の形を追加し、`Drop` を実装した値を持つ関数では `Drop` の実行順と `Arc.strong_count` が再帰のままの実行と一致することを、native と `wasm32` の `-O0`・`-O3` で検査する。
- [ ] 深さ 1,000,000 での確保回数（バッファの再確保回数）と最大 RSS が、再帰のままの実行（PM36 の予約内で完了する構成）の値とともにこのチケットに記録される。
- [ ] `_docs/language/06-numerics-recursion-abi.md` の対象外の一覧が実装と一致し、`gen-docs.mjs --check` が通過する。

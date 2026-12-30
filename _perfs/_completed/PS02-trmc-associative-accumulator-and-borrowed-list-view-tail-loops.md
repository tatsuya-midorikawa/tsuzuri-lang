# PS02: コンストラクタ法末尾再帰（TRMC）・結合的数値アキュムレータ変換・借用リスト残りビュー自己末尾ループ化

| 項目 | 内容 |
| --- | --- |
| ID | PS02 |
| 分類 | 実行速度・スタック安全性（`src/self_tail.rs` の非末尾単一再帰ループ化と `ref [|T|]` 分解末尾再帰のループ変換） |
| 優先度 | P0（素朴な `map`／`sum` 再帰の $O(N)$ スタック消費によるスタックオーバーフローを解消する。`lists-owned/sum-rec` の `-O3` の時間比 1.38・命令数比 2.07 は、所有リストを 1 要素ずつ取り出す費用（FP-H03）が残るため [PS21](../PS21-divide-and-conquer-unrolling-owned-list-two-level-tail-and-mutual-ranges.md) が扱う） |
| 規模 | L |
| 依存 | – |
| 後続 | [PW34](../PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md), ([PS21](../PS21-divide-and-conquer-unrolling-owned-list-two-level-tail-and-mutual-ranges.md)) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-A04 の 1・2、FP-A05、FP-E01）・[PR69](PR69-self-tail-loop-normalization-before-analyses.md) |
| 親 | [PW34](../PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-A04（TRMC・結合的演算部）, FP-A05, FP-E01 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | **要承認（委任済み）: D11**。規則 7 は、言語仕様が「通常の呼び出しになる」としていた自己末尾呼び出しをループに変える。ループになった関数では、ローカルの `Drop` が「呼び出しから戻った後」ではなく「次の反復へ進む前」に実行される（[PR69](PR69-self-tail-loop-normalization-before-analyses.md) の D1・D8 と同じ変更）。Phase 2 は承認不要（関数境界 ABI・`Maybe<ref [|T|]>` の 8 B ニッチサイズ・浮動小数点の丸め順・`@checked` の例外条件・オーバーフローレポートの報告内容・解放の時点・`Arc.strong_count` の値を変更しない内部ループ変換。D10） |
| 主な影響ファイル | `src/self_tail.rs`, `src/llvm/emitter_expr.rs`, `src/llvm_list.rs`, `src/llvm_control.rs`, `src/llvm.rs`, `tests/tail_recursion.rs`（`suite_codegen`）, `tests/ownership.rs`（`suite_ownership`）, `tests/overflow_report.rs`（`suite_numeric`）, `tests/stack_overflow.mjs`, `docs/language/06-numerics-recursion-abi.md`, `docs/architecture/04-ownership-and-lowering.md`, `docs/architecture/05-llvm-wasm-and-abi.md` |

## 実装者向け早見

- 関数型スタイルで頻出する 3 種類の再帰を `src/self_tail.rs` で定数スタックのループへ変換します。
  1. **FP-A05（修正案）**: `def rec loop :: ref [|T|] -> ...` が `match xs with | [||] -> ... | v :: rest -> loop (ref rest) ...` と自己末尾呼び出しする形で、`ref [|T|]` の関数間 ABI（16 B のリスト記述子 `{ chunk, len }` へのポインタ）や `Maybe<ref [|T|]>` の 8 B ニッチレイアウトは変えず、**PR69 規則 6（スライスの切り直し）と同じ扱いを借用リストの後続部分へ広げる（規則 7、`ParamPass::ListView`）**。フレームは後続部分の記述子を 1 つのスロットに保持し、自己末尾呼び出しは 1 つのループになる。
  2. **FP-A04 の 1（TRMC: Tail Recursion Modulo Cons）**: `List.cons x (f rest)` や `Node (l, v, f r)` のように、再帰呼び出しの結果が `List.cons` または再帰する共用体のコンストラクタのフィールド 1 つへ直接入る単一再帰を、`Vec` ビルダ（リスト）または書き込み先のフィールドのアドレス（コンストラクタ）を持ち回る定数スタックのループへ変換する。
  3. **FP-A04 の 2・FP-E01（結合的整数演算アキュムレータ変換）**: `x + f rest`・`x * f rest`・ビット演算（`&`・`|`・`^`。`&&&`・`|||`・`^^^` も同じ演算子）の**折り返し整数演算**に限り、アキュムレータを持つループへ変換する。Tsuzuri の整数演算は折り返しが言語仕様で、オーバーフローを検査するのは `@checked`（例外）とオーバーフローレポート（報告）だけである。この 2 つは変換の対象外にする。
- 2 と 3 の自己呼び出しは末尾呼び出しではないので、ループにすると関数が所有する値の解放が早まります。`Rc`・`Arc`・`Drop` を実装した値などを扱うプログラムで、関数がそれらの値や関数値を持つ場合は変換しません（D10）。

## 目的

1. 借用リスト `ref [|T|]` を `v :: rest` で辿る自己末尾再帰（`benchmarks/styles/list-scaling` の `ref-pattern`）のスタック消費を $O(N)$ から $O(1)$ にする。起票時はこの項目に `lists/sum-rec` の命令数比 2.07・時間比 1.38 の解消を含めていたが、`lists-owned/sum-rec` は所有リストに対する非末尾再帰 `f v + sum_rec rest`（目的 2 の対象）で、`ref [|T|]` の走査ではない。`-O3` の比は LLVM がすでにループへ変換した後の値であり、残る差は所有リストを 1 要素ずつ取り出す費用（FP-H03、[PS21](../PS21-divide-and-conquer-unrolling-owned-list-two-level-tail-and-mutual-ranges.md)）である（「実装と検証」の計測を参照）。
2. アキュムレータを手書きしない自然な `map` 風再帰（TRMC）および整数 `sum` 風再帰（`x + f rest`）が深さ $10^6$ 以上でもスタックオーバーフローせず高速に実行されるようにする。

## 現状と計測

- `src/self_tail.rs`（PR69 規則 6）は `ref [T]` スライスの切り直しをループにしているが、`ref [|T|]` の `v :: rest` パターンが作る後続部分の記述子（フレーム上の 16 B の `%tz.list` スロット）を `ref rest` で渡す呼び出しには未対応である。記述子が呼び出し元のフレームにあるため LLVM の `tailcallelim` も適用されず、1 要素ごとにスタックフレームを積む。`list-scaling` の `ref-pattern` は要素数 1,000,000 で `-O3`・`-O0` ともスタックオーバーフローでトラップする。
- 所有リストの非末尾再帰 `lists-owned/sum-rec` は、`-O3` では LLVM がアキュムレータのループへ変換するため完走する（時間比 1.38・命令数比 2.07）。`-O0` と、LLVM が変換できない `List.cons (f v) (map_rec f rest)`（`lists-owned/map-rec`、全最適化レベル）は、要素数 1,000,000 でトラップする。

## 変えてはいけない意味

- **浮動小数点（`f32`・`f64`）の `x + f rest` は絶対に変換しないこと**（右結合 `(x1 + (x2 + ...))` から左結合 `(((0 + x1) + x2) + ...)` へ変わると丸め誤差・`-0.0` が変化し AGENTS.md の数値意味論保全に反するため）。
- 整数のオーバーフローを観測する 2 つの経路（`@checked` の `OverflowException` と、`tsuzuri test`・`--overflow-report` のオーバーフローレポート）では、元の右結合の評価と左結合の評価で途中のオーバーフローが起きる入力が異なる（正負が混在する和など）。この 2 つの経路では `+`・`*` を変換しないこと。既定の折り返し演算は結合則と交換則が成り立つので、結果はビット単位で一致する。
- `ref [|T|]` の型サイズ（8 B）および `Maybe<ref [|T|]>` のサイズ（8 B）を維持すること。
- 結果に演算を適用する自己呼び出し（`x + f (..)`・`List.cons x (f ..)`・`Case (.., f ..)`）は末尾呼び出しではなく、関数が所有する値は自己呼び出しから戻った後に解放される。`Drop` の実行順と `Arc.strong_count` の値を、変換の前後、演算子の種類、`--overflow-report` の有無で変えないこと（[docs/language/01-overview-and-declarations.md](../../docs/language/01-overview-and-declarations.md) が関数値の消費に定める規則と同じ）。
- 途中でトラップした場合の扱いを既存の規則から変えないこと。起票時は「構築途中のリスト／木ノードが解放されること」を条件にしていたが、Tsuzuri のトラップはどのフレームのデストラクタも実行せず（プロセスを終了するか、`--trap-mode return` が境界でヒープ全体を回収する）、再帰のままでも構築途中の値は解放されない。そのため解放用のガードは追加しない。例外（`raise`）は同じ関数の `try` へしか届かず、変換した関数の出口は末尾位置の `ret` だけである。

## 進め方

### Phase 1: `ref [|T|]` 残りビューの自己末尾再帰ループ化（FP-A05）
- `src/self_tail.rs` に規則 7 を追加し、`ref [|T|]` の仮引数に対する `[||]`／`head :: tail` マッチと `self_fn (ref tail)` の末尾呼び出しを、フレーム内の記述子スロット（チャンクのポインタと残りの要素数）を更新するループへ変換する。

### Phase 2: リスト／単一コンストラクタ TRMC と結合的整数演算のループ化（FP-A04 の 1・2、FP-E01）
- `List.cons head_expr (self_fn next_args)` を、先頭要素を `Vec` ビルダへ蓄積し、出口で結果のリストの前へ一括して追加するループへ変換する。再帰する共用体のコンストラクタは、自己呼び出しのフィールドを空けたノードを先に作り、そのフィールドのアドレスへ次のノードを書き込むループへ変換する。
- 浮動小数点を除外し、折り返し整数演算（`+`・`*`・`&`・`|`・`^`）のアキュムレータを持つループへの変換を実装する。`@checked` とオーバーフローレポートが有効なときの `+`・`*` は変換しない。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership --test suite_numeric`
- `node tests/stack_overflow.mjs target/debug/tsuzuri`
- `node tests/overflow_report.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] 要素数 $1,000,000$ の `ref [|i64|]` に対する `v :: rest` 末尾再帰と TRMC リスト構築再帰が、ネイティブと wasm32 の `-O0`・`-O3` でスタックオーバーフローせず完了する（`tests/tail_recursion.rs` の `ps02_suffix_views_and_wrapped_self_calls_run_1m_rounds_in_constant_stack`、`tests/stack_overflow.mjs` の `wrapped`）。
- [ ] `lists/sum-rec` の命令数比が 1.10 以下になる。**未達**（`-O3` で 2.54、変更前と同じ）。`-O3` では変更前から LLVM がループへ変換しており、差は所有リストを 1 要素ずつ取り出す費用（1 要素あたり約 18 命令。基準の `for` は約 7 命令）である。この費用は FP-H03 の対象で、このチケットの担当提案（FP-A04・FP-A05・FP-E01）には含まれない。[PS21](../PS21-divide-and-conquer-unrolling-owned-list-two-level-tail-and-mutual-ranges.md) が扱う。`-O0` では、変更前はトラップしていた同じ再帰が完走する。
- [x] 正負が混在する整数の加算で途中のオーバーフローが起きる場合の結果・例外・報告が `-O0` と `-O3` で一致し、浮動小数点の再帰の丸め結果が変化しない。折り返し演算の結果は閉じた式の値と一致する（`mixed`）。`@checked` は右結合のままで、左結合なら例外になる入力 `[i64::MAX, 1, -1]` が例外なしで完了する（`checked_sum`）。オーバーフローレポートが有効なときは `+`・`*` の自己呼び出しを通常の呼び出しのまま出力し、演算ごとの報告を保つ（`tests/overflow_report.rs` の `wrapped_self_calls_stay_sites_under_the_report`）。浮動小数点の `1/n + f (n - 1)` は右結合の和 `0x1.df11f45f4e618p+2` と一致する（`harmonic`。左結合の和は末尾 3 ULP 異なる）。

## 設計判断

- **D1（借用リストの後続部分は記述子の複写で持ち回る）**: 親 PW34 の D3 のとおり、`ref [|T|]` を 24 B の値渡しにせず、`Maybe<ref [|T|]>` の 8 B も変えない。規則 7 の仮引数は、エントリーブロックが呼び出し元の記述子（16 B）をフレームのスロットへ複写し、バックエッジが後続部分の記述子をそのスロットへ書く。後続部分のチャンクは呼び出し元が貸したリストに属するため、フレームを再利用しても参照先は有効である。対象は、不変の `ref [|T|]` 仮引数へ、同じ関数の不変の `ref [|T|]` 仮引数のリストの後続部分（`_ :: rest` の `rest`、2 段以上を含む）を `ref rest` で渡す呼び出しに限る。可変仮引数と、フレームが所有するリストへの借用は通常の呼び出しのままにする。
- **D2（結果に演算を適用する自己呼び出しの計画はコード生成だけが使う）**: `self_tail::plan_wrapped` を追加し、`FunctionEmitter` だけが要求する。範囲解析（`ranges::entry_table`）・複写の一覧（`copies`）・属性（`llvm_facts`）・知識グラフ（`kg_capture`）は従来の `self_tail::plan` を参照し、これらの自己呼び出しを通常の自己呼び出しとして扱う。通常の自己呼び出しを持つ関数には `loop_candidates` が付かず、入口の事実は全呼び出しサイトの共通部分なので、ジャンプへ変えても事実は成り立つ（`TSUZURI_RANGE_FLAGS=audit` で確認）。そのため融合・知識グラフのレポートは、これらの関数を通常の再帰として表示する。
- **D3（アキュムレータは折り返し整数演算だけ）**: `+`・`*`・`&`・`|`・`^` を対象にし、エントリーで単位元（`0`・`1`・`-1`）を置いて、各反復がもう一方のオペランドを畳み込む。浮動小数点・固定小数点・10 進浮動小数点（丸めの順序）、`-`・`/`・`%`・シフト（結合則なし）、`@checked`（例外の位置）、オーバーフローレポートが有効なときの `+`・`*`（演算ごとの報告）は対象外にした。レポートが有効な `tsuzuri test` では `1 + f (n - 1)` 型の再帰が通常の呼び出しのまま残るため、深さ 1,000,000 の再帰は `tsuzuri test` でだけスタックを使い切る。言語仕様に明記した。
- **D4（`List.cons` は `Vec` ビルダと一括の前置き）**: 先に試した「先頭要素をリストへ逆順に積み、出口で 1 要素ずつ `List.cons` する」方式は `map-rec` が 1 要素あたり約 42 命令だった。採用した方式は、先頭要素を `%tz.vec` へ追加し、出口の `list_prepend_block` が、結果のリストの先頭チャンクの空きへ末尾側の要素を複写し、残りを 1 つの新しいチャンクとして前へ連結する。1 要素あたり約 30 命令で、手書きの `map-acc-rev`（約 32 命令）より少ない。リストの不変条件（先頭チャンクだけが右詰め、ほかは満杯）は保たれる。
- **D5（コンストラクタは書き込み先のアドレスを持ち回る）**: 各反復が `construct_value` でノードを作り（マッチした唯一所有セルの再利用を含む）、自己呼び出しのフィールドのアドレスを次の反復へ渡す。対象は、ペイロードそのもの、またはペイロードのタプルの 1 フィールドが自己呼び出しである再帰する共用体のコンストラクタで、レコードをペイロードに持つものは対象外にした。
- **D6（評価順序を変えない条件）**: 自己呼び出しより前のオペランドは引数より前に評価する。自己呼び出しより後に評価されるオペランドは、リテラルまたは代入されないローカル変数であるときだけ変換する（ジャンプの前に読んでも値と副作用が変わらないため）。自己呼び出しが 2 つある式（`f (n - 1) + f (n - 2)`）は、後に評価される呼び出しだけをループにする。
- **D7（1 つの関数は 1 種類の演算）**: アキュムレータ・ビルダ・書き込み先はフレームに 1 組だけ置く。2 種類以上の演算を自己呼び出しの結果に適用する関数では 1 種類だけをループにし、残りは通常の呼び出しのままにする。
- **D8（早期 `return` と保証された末尾呼び出しを持つ関数は対象外）**: 出口で累積値を適用する箇所を `emit_tail` の既定の分岐と `llvm_control.rs` のルックアップテーブルの `ret` の 2 箇所に限るため、早期 `return` を含む関数は変換しない。保証された末尾呼び出し（`musttail`、PM09）は結果をそのまま返す言語上の保証なので、それを持つ関数も変換しない。
- **D9（途中のトラップに解放ガードを置かない）**: 「変えてはいけない意味」に書いたとおり、トラップはデストラクタを実行しない。再帰のままでも構築途中の値は解放されないので、変換後も同じである。
- **D10（解放の時点を観測できる関数では、結果に演算を適用する自己呼び出しを変換しない）**: この形の自己呼び出しをジャンプにすると、反復のローカル値・仮引数・一時値の解放が「自己呼び出しから戻った後」から「次の反復へ進む前」へ移る。`Rc`・`Arc`（弱参照を含む）、`Drop` を実装した値、Objective-C・COM のオブジェクトのどれかを扱うプログラム（`io_direct::watches`）で、関数がこれらの値、関数値、または `dyn C` の値を持つ型の仮引数・ローカル変数・一時値を持つとき（`io_direct::drops_unseen` が偽）、`FunctionEmitter::wrap_plan` は計画を返さず、自己呼び出しは通常の呼び出しのまま出力される。判定には、PR66 が `IO.run` の書き換えでジャンプの可否を決める関数を使う（`Plan` のメソッドだった `drops_unseen`・`unseen` を、作られない `IO` の値を引数で受け取るモジュール関数にした）。PS05 の D5 と同じ規則である。これらの値を扱わないプログラムと、該当する値を持たない関数は、従来どおりループになる。判定は型による保守的なもので、仮引数のまま転送するだけのコールバック（`List.cons (f v) (map f rest)` の `f`）を持つ関数も、該当するプログラムでは再帰のままになる。
- **D11（要承認・委任済み: 規則 7 の解放の時点は、既存の自己末尾ループと同じにする）**: `ref rest` を渡す自己末尾呼び出しは、変更前は通常の呼び出しで、ローカル値は呼び出しから戻った後に解放されていた。規則 7 でループになると、PR69 の規則 4・5（D1・D8）と同じく、次の反復へ進む前に解放される（言語仕様の「ループへ変換される自己末尾呼び出しでは…次反復へのジャンプ直前」の記述がそのまま当てはまる）。`let held = token log v` を持つ `walk (ref rest) (acc + held.digit) log` を `[|1, 2, 3|]` に適用すると、`Drop` の実行順は変更前が 3・2・1、変更後が 1・2・3 である。末尾位置の自己呼び出しは、プログラムが扱う値によらず同じ規則でループにする（規則 1〜6 と同じ）。D10 の条件を規則 7 に適用すると、コールバックを受け取るリスト走査（関数値の仮引数）が、該当するプログラムでループにならず、Phase 1 の目的を満たせないためである。

## 実装と検証（2026-12-31）

### 実装

- **Phase 1**: `src/self_tail.rs` に `ParamPass::ListView`（規則 7）と、`match` の対象式・パターンの束縛を仮引数までたどる `Aliases` を追加した。`src/llvm/emitter_expr.rs` の `bind_list_view` がエントリーブロックで記述子をスロットへ複写し、`emit_self_tail_jump` が後続部分の記述子を全引数の評価と解放の後に同じスロットへ書く。
- **Phase 2**: `src/self_tail.rs` に `Wrap`（`Accumulate`・`Cons`・`Construct`）、`Wrapped`、`plan_wrapped` を追加した。`src/llvm/emitter_expr.rs` の `wrap_plan`・`open_wrap`・`emit_wrapped_jump`・`wrap_round`・`finish_wrap` がスロットの初期化、反復ごとの蓄積、出口での適用を出力する。`src/llvm_list.rs` に `list_prepend_block` を追加し、`src/llvm_control.rs` のルックアップテーブルの `ret` も `finish_wrap` を通す。
- **解放の時点の保存（D10）**: `src/llvm_io_direct.rs` の `Plan::drops_unseen`・`Plan::unseen` を、モジュール関数 `drops_unseen`・`unseen` にした。`IO.run` の書き換えで作られなくなる `IO` の値は、引数の関数（`Plan::unmade`）で受け取る。`FunctionEmitter::wrap_plan` は、プログラムが解放の時点を観測できる値を扱い（`Globals::consuming_calls` が偽）、`drops_unseen` が偽のとき計画を返さない。
- **文書**: `docs/language/06-numerics-recursion-abi.md`（ループになる例外の 6 つ目と「結果に演算を 1 つ適用する自己呼び出し」）、`docs/architecture/05-llvm-wasm-and-abi.md`（規則 ⑥ と `Wrap` の 3 種類）、`docs/architecture/04-ownership-and-lowering.md`（`plan_wrapped` の参照元）、`docs/architecture/03-frontend-and-types.md`（プリエンプション検査のバックエッジの規則）。
- **チケット本文の訂正**: (1) `lists/sum-rec` を `ref [|T|]` の走査として扱っていた箇所を、所有リストの非末尾再帰として書き直した。(2) 整数オーバーフローを「トラップ」としていた箇所を、折り返し・`@checked`・オーバーフローレポートの 3 つに書き直した。(3) 途中のトラップで構築途中の値を解放する条件を、既存のトラップの規則に合わせて削除した。(4) `ref [|T|]` の記述子の大きさ（16 B）と、ビット演算子の表記を実装に合わせた。

### 検証

- `cargo fmt --all -- --check`、`cargo clippy --workspace --lib --bins -- -D warnings`: 警告なし。
- `cargo nextest run --locked --test suite_codegen --test suite_ownership --test suite_numeric`: 1,159 件を実行し、1,157 件が合格した。失敗した 2 件（`tail_recursion::preserves_floating_arithmetic_order_and_ordinary_call_fallbacks`、`trap_backtrace::native::report_file_caps_a_deep_recursion_at_32_frames`）は、`f (n - 1) + 1` が通常の呼び出しのまま残ることを前提にした既存テストである。前提の式を `- 1` へ変更し、再実行して合格した。
- `node tests/stack_overflow.mjs target/debug/tsuzuri`: 30 cases 合格。`node tests/overflow_report.mjs target/debug/tsuzuri`: 合格（ネイティブと wasm32 の `-O0`・`-O3`、6 runs）。
- 影響範囲の確認として、残りの 6 スイート（`suite_frontend`・`suite_concurrency`・`suite_types`・`suite_tooling`・`suite_ffi`・`suite_stdlib`）を 1 回実行した。3,126 件のうち 3,123 件が合格し、失敗した 3 件を次のとおり修正して再実行し、合格した。
  - `preemption::checks_go_to_cycles_and_to_loops_that_call_and_never_to_leaves`、`preemption::gb21_recursion_through_data_polls_at_entry_without_false_drop_cycles`: `fib (n - 1) + fib (n - 2)` の後ろの呼び出しがジャンプになり、再帰呼び出しの前とバックエッジの前の 2 箇所にプリエンプション検査が入った。`src/llvm_preempt.rs` のバックエッジの規則を、latch のブロックが既に検査を持つループには追加しないように変更した（反復ごとの検査は 1 回のままである）。
  - `local_recursion::local_let_rec_calls_itself_directly_and_loops_in_tail_position`: 直接の自己呼び出しを 2 個数えるテストで、式を `go (k - 1) - go (k - 2)` へ変更した。
- 再帰の深さそのものを検査するテストは、自己呼び出しの結果を先に `let` で束縛する形へ変更して実際の再帰を保った（`tests/fixtures/control/Frames.tz` の `spread`、`tests/tzroutine.mjs` の PM13 の `deep_sum`）。`node tests/tzroutine.mjs target/debug/tsuzuri`（289 runs）、`node tests/control.mjs target/debug/tsuzuri`（755 cases）、`node tests/debugger.mjs target/debug/tsuzuri` は合格した。
- 追加したテスト: `tests/tail_recursion.rs` の `ps02_list_suffix_views_loop_and_other_lists_stay_calls`（ループになる形とならない形の IR）、`ps02_wrapped_self_calls_jump_and_order_sensitive_operations_stay_calls`（14 の変換形、8 の非変換形、2 種類の混在、保証された末尾呼び出しとの共存）、`ps02_suffix_views_and_wrapped_self_calls_run_1m_rounds_in_constant_stack`（ネイティブと wasm32 の `-O0`・`-O3` で深さ 1,000,000、確保と解放の数の一致、閉じた式の期待値）。`tests/ownership.rs` の `ps02_wrapped_self_calls_move_non_copy_operands_once`（`string` の先頭要素とコンストラクタの前後のフィールドのムーブ）。`tests/overflow_report.rs` の `wrapped_self_calls_stay_sites_under_the_report`。`tests/stack_overflow.mjs` の `wrapped`。
- 解放の時点（D10・D11）: `tests/tail_recursion.rs` の `ps02_wrapped_self_calls_keep_the_drops_that_the_program_sees` が、`Drop` の実行順（`+`・`-`・`List.cons`・コンストラクタの各形と、所有する仮引数）と `Arc.strong_count` の値を、ネイティブと wasm32 の `-O0`・`-O3`、オーバーフローレポートの有無の 8 通りで検査する。期待値は、同じプログラムを変更前の `main`（`bc6d547fc` 相当）のコンパイラで実行した結果である（`plus 3` の解放順 1・2・3、所有する仮引数の解放順 5・6・7・9、`owners 3` の `Arc.strong_count` 4）。D10 の条件を入れる前は、解放順が 3・2・1 と 9・7・6・5、`Arc.strong_count` が 1 で、`+` の形だけがオーバーフローレポートを有効にすると変更前の値に戻っていた。同じプログラムの中で、該当する値を持たない関数（`xors`・`range`）が深さ 1,000,000 をループで完走することと、規則 7 の関数（`walk`）が反復の順（1・2・3）に解放すること（D11）も検査する。
- D10 の条件を入れた後の確認（バッチトレインの統合ブランチで実行したため、件数は同じトレインのほかのチケットのテストを含む）: `cargo clippy --workspace --all-targets -- -D warnings` は警告なし。`cargo nextest run --locked --test suite_codegen --test suite_ownership` は 914 件を実行してすべて合格した。`node tests/stack_overflow.mjs target/debug/tsuzuri`（40 cases）、`node tests/control.mjs target/debug/tsuzuri`（755 cases）、`node tests/benchmark_styles.mjs target/debug/tsuzuri` は合格した。
- `benchmarks/styles` の 18 プログラムを `-O0`・`-O3` で `--emit llvm` した結果は、D10 の条件を入れる前後でバイト単位で一致した（これらのプログラムは該当する値を扱わない）。そのため「計測」の命令数は変わらない。
- 作業用プログラム（13 種類の再帰 × 要素数 0・1・5・1,000・1,000,000、`-O0`・`-O3`）の結果が、Python で計算した参照値とすべて一致した。`TSUZURI_DROP_PLAN=audit`・`off` と `TSUZURI_RANGE_FLAGS=audit` でも同じ結果である。

### 計測

条件: macOS arm64、`/usr/bin/time -l` の実行命令数（instructions retired）、独立 3 回の中央値。変更前は `main`（`bc6d547fc` 相当）の開発ビルドのコンパイラ、変更後はこのチケットの開発ビルドのコンパイラで、同じソースをビルドした。ほかのレーンのビルドが同じ機械で動いている状態での計測である。

`_reports/fp-perf-100x-improvement-plan-probes.md` のリストのプローブ（要素数 1,000,000、5 回反復。モード 0 は入力の生成だけ）:

| モード | `-O3` 変更前 | `-O3` 変更後 | `-O0` 変更前 | `-O0` 変更後 |
| --- | ---: | ---: | ---: | ---: |
| 0（入力の生成） | 21.10 M | 20.60 M | 60.58 M | 60.14 M |
| 13（`imp-copy`、基準） | 56.88 M | 56.34 M | 151.40 M | 150.94 M |
| 4（`sum-rec`） | 111.88 M | 111.36 M | トラップ | 495.99 M |
| 2（`map-rec`） | トラップ | 173.01 M | トラップ | 891.92 M |
| 3（`map-acc-rev`） | 179.60 M | 179.03 M | 1136.09 M | 1135.56 M |

- モード 0 を引いた基準比は、`sum-rec` が `-O3` で 2.54（変更前も 2.54）、`map-rec` が `-O3` で 4.26（`map-acc-rev` は 4.43）である。`map-rec` の最大 RSS は 31.9 MiB（`map-acc-rev` は 24.9 MiB）で、差は `Vec` ビルダの領域である。

`benchmarks/styles/list-scaling`（要素数 1,000,000）:

| モード | `-O3` 変更前 | `-O3` 変更後 | `-O0` 変更前 | `-O0` 変更後 |
| --- | ---: | ---: | ---: | ---: |
| 0（リストの生成） | 28.01 M | 27.62 M | 79.00 M | 78.51 M |
| 1（`for`、基準） | 29.08 M | 28.61 M | 91.97 M | 91.73 M |
| 2（所有リストの `v :: rest`） | 41.94 M | 41.42 M | 159.28 M | 158.54 M |
| 4（`ref-pattern`） | トラップ | 42.40 M | トラップ | 138.49 M |

- `ref-pattern` は `-O3` で 1 要素あたり約 14.8 命令（所有リストのパターンは約 13.8、`for` は約 1.0）である。残る費用は反復ごとにチャンクの位置を求める処理で、FP-H03（[PS21](../PS21-divide-and-conquer-unrolling-owned-list-two-level-tail-and-mutual-ranges.md)）の対象である。記述子を 24 B の値にして位置を持ち回る案は、親 PW34 の D3 に従い採用しなかった。

作業用プログラム（深さ 1,000,000。木は 2,000 キーの昇順挿入）:

| 再帰 | `-O3` 変更前 | `-O3` 変更後 | `-O0` 変更前 | `-O0` 変更後 |
| --- | ---: | ---: | ---: | ---: |
| `1 + count (n - 1)` | 13.28 M | 13.34 M | トラップ | 22.45 M |
| `List.cons a (range (a + 1) b)` と `map_rec` | トラップ | 60.06 M | トラップ | 213.92 M |
| `List.cons v (append rest ys)` | トラップ | 63.25 M | トラップ | 207.30 M |
| `List.cons $"n{n}" (labels (n - 1))` | トラップ | 219.93 M | トラップ | 537.14 M |
| `Chain.Link (n, chain (n - 1))` と `Chain.Link (v + 1, bump rest)` | トラップ | 87.37 M | トラップ | 228.59 M |
| `Peano.Succ (peano (n - 1))` | トラップ | 73.33 M | トラップ | 174.12 M |
| `Tree.Node (l, v, insert k r)` | 53.54 M | 41.73 M | 146.07 M | 146.05 M |
| 配列の添字による `xs[i] + nontail xs (i + 1)` | 完走 | 完走 | トラップ | 完走 |

### 残る課題（起票候補）

- 融合・知識グラフのレポート（`plan_for_kg`）は、結果に演算を適用する自己呼び出しを通常の再帰として表示する（D2）。レポートへの反映は別チケットで扱う。
- D10 の判定は型による保守的なものである。`Rc`・`Arc`・`Drop` を実装した値などを扱うプログラムでは、コールバックを仮引数のまま転送するだけの関数（`List.cons (f v) (map f rest)`）も再帰のままになる。転送するだけの仮引数はジャンプで解放されないので、仮引数の渡し方（`ParamPass::FunctionCarrier`）と、関数値を複製しない使い方を判定に加えれば、この形もループにできる。
- 浮動小数点の演算、`@checked`、オーバーフローレポートが有効なときの `+`・`*`、`Int.min`・`Int.max` を介した再帰は、深さに比例してスタックを使う。オペランドをヒープへ積み、元の順序で畳み込むループにすれば順序を変えずに定数スタックにできるが、このチケットでは扱わない。
- `tsuzuri-docs` の再帰と末尾呼び出しのページに、言語仕様へ追加した 2 つの段落（リストの後続部分、結果に演算を 1 つ適用する自己呼び出し）を反映する。

# GE25: コード生成だけが参照する自己末尾ループ化の計画を、知識グラフの再帰分類と複写の診断（`W1006`・`E1031`）へ反映する

| 項目 | 内容 |
| --- | --- |
| ID | GE25 |
| 分類 | 診断・ツール（知識グラフの `recursion` と、`--warn implicit-copy`・`@no_copy`・`@no_alloc` の判定が、PS02・PS03 でループになった自己呼び出しを反映していない） |
| 優先度 | P3（生成コードは正しい。知識グラフは定数スタックで実行される関数を通常の再帰と表示し、複写の診断は実行時に確保しない位置を複写として報告する） |
| 規模 | M |
| 依存 | [PS02](../../_perfs/_completed/PS02-trmc-associative-accumulator-and-borrowed-list-view-tail-loops.md), [PS03](../../_perfs/_completed/PS03-owned-array-rest-pattern-zero-copy-offset-transfer.md), [PS30](../../_perfs/_completed/PS30-wrapped-self-call-loops-for-forwarded-callbacks-in-drop-observing-programs.md), [PS25](../../_perfs/_completed/PS25-order-preserving-constant-stack-loops-for-wrapped-self-calls.md) |
| 後続 | [PW43](../../_perfs/_completed/PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md) |
| 親 | [PW43](../../_perfs/_completed/PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md) |
| 関連 | [GE19](GE19-fusion-and-optimization-budget-diagnostic-reports.md)・[GE20](GE20-quadratic-accumulation-warnings-and-fp-perf-guides.md)・[GE21](GE21-no-alloc-verdict-for-function-value-calls-matches-runtime-allocations.md)・[GE31](GE31-w1016-missed-part-copies-computed-slices-and-single-chunk-lists.md)・[PS25](../../_perfs/_completed/PS25-order-preserving-constant-stack-loops-for-wrapped-self-calls.md)・[PS30](../../_perfs/_completed/PS30-wrapped-self-call-loops-for-forwarded-callbacks-in-drop-observing-programs.md)・[A61](A61-ownership-propagation-traces-and-stack-escape-warnings.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PS02・PS03 の実装報告の起票候補 1・5 と、PS02 の決定事項 D2、PS03 の決定事項 D8） |
| 承認 | 知識グラフの `recursion` に新しい値を追加する場合は要承認（出力の形式が変わる）。既存の値 `self_tail` に含める場合と、複写の診断の変更は不要 |
| 主な影響ファイル | `src/self_tail.rs`, `src/kg_capture.rs`, `src/copies.rs`, `src/effects.rs`, `tests/kg.rs`, `tests/copy_cost.rs`, `tests/tail_recursion.rs`, `_docs/language/06-numerics-recursion-abi.md`, `_docs/language/07-diagnostics.md`, `_docs/architecture/05-llvm-wasm-and-abi.md` |

## 実装者向け早見

- PS02 と PS03 は、自己呼び出しをループにする形を増やしました。コード生成より前に実行される 2 つの解析は、増えた形を反映していません。
  1. **知識グラフの再帰分類**: `kg_capture` は `self_tail::plan_for_kg` で `recursion` を決めます。演算を 1 つ適用する自己呼び出し（`n + f (n - 1)`、`List.cons (g v) (f rest)`、再帰する共用体のコンストラクタ）は PS02 でループになりますが、`plan_for_kg` はこの計画（`self_tail::plan_wrapped`）を参照しないため、`"self"`（通常の再帰）と表示されます。
     - コード生成は、`plan_wrapped` の計画を条件付きで採用します（`FunctionEmitter::wrap_plan`）。早期 `return` を持つ関数、保証された末尾呼び出しを持つ関数、オーバーフローレポートが有効なときの `+`・`*`、解放の時点を観測できる関数（PS02 の決定事項 D10）では、計画を採用せず再帰のまま出力します。D10 の条件は、関数の型に加えて、プログラム全体が `Rc`・`Arc`・`Drop` を実装した値などを扱うかどうかで決まります。
  2. **複写の診断**: PS03 は、所有配列の `[v, ..rest] -> walk rest (acc + v)` で `rest` を渡す位置の複写を、コード生成で省きます。`copies::sites` はこの位置を引き続き複写として数えるため、`W1006` と、`@no_copy`・`@no_alloc` の `E1031` が報告されます。
- 複写の診断を変えるときは、コード生成がループにしない構成（ワーカーが仮引数を呼び出し元から借りる特殊化）で複写が残ることに注意します。受理した関数が、どのビルド構成でも複写しないことが条件です。

## 目的

1. 知識グラフの `recursion` が、関数が定数スタックで実行されるかどうかを、コード生成の結果と一致する形で示すようにする。
2. `W1006`・`@no_copy`・`@no_alloc` が、すべてのビルド構成で複写が省かれる位置を複写として報告しないようにする。

## 現状と計測

### 知識グラフの再帰分類

- `src/kg_capture.rs` は、自己再帰の関数について `self_tail::plan_for_kg` を呼び、`plan.has_jumps() && !plan.has_non_jump_self()` のとき `"self_tail"`、それ以外のとき `"self"` と分類する。相互再帰は `"mutual"`、再帰しない関数は `"none"` である。
- PS02 の決定事項 D2: 「`self_tail::plan_wrapped` を追加し、`FunctionEmitter` だけが要求する。範囲解析（`ranges::entry_table`）・複写の一覧（`copies`）・属性（`llvm_facts`）・知識グラフ（`kg_capture`）は従来の `self_tail::plan` を参照し、これらの自己呼び出しを通常の自己呼び出しとして扱う。（中略）そのため融合・知識グラフのレポートは、これらの関数を通常の再帰として表示する。」
- `tests/kg.rs` の `recursion_classes` は、`sum_to` が `"self_tail"`、`fib` が `"self"` であることを検査する。演算を 1 つ適用する自己呼び出しの関数は検査していない。
- `plan_wrapped` は、値が変わるローカルの集合（`call_specialization::mutated_locals`）とモジュールを引数に取る。`plan_for_kg` は、特殊化前の `GenericFunction` の自己参照を照合し、ノード数の上限（`node_budget`）を受け取る。2 つは引数が異なる。
- 演算を 1 つ適用する自己呼び出しが 2 つある関数（`f (n - 1) + f (n - 2)`）は、後に評価される呼び出しだけがループになる（PS02 の決定事項 D6）。この関数は、変換後も深さに比例してスタックを使う。
- ループにならない形（浮動小数点の加算、`@checked`、オーバーフローレポートが有効なときの `+`・`*`）は PS02 の決定事項 D3 が定める。オーバーフローレポートの有無によって、同じ関数がループになるかどうかが変わる。
- PS02 の決定事項 D10: `Rc`・`Arc`（弱参照を含む）、`Drop` を実装した値、Objective-C・COM のオブジェクトのどれかを扱うプログラム（`io_direct::watches`）で、関数がこれらの値、関数値、または `dyn C` の値を持つ型の仮引数・ローカル変数・一時値を持つとき（`io_direct::drops_unseen` が偽）、`FunctionEmitter::wrap_plan`（`src/llvm/emitter_expr.rs`）は計画を返さない。同じ関数が、同じプログラムのほかの宣言（`Drop` の実装の有無など）によって、ループになる場合と再帰のままの場合に分かれる。
- `wrap_plan` は、早期 `return` を持つ関数と、保証された末尾呼び出しを持つ関数でも計画を返さない（PS02 の決定事項 D8）。`plan_wrapped` は、これらの条件を判定しない。
- GE20 の `--warn perf` が使う `self_tail::copied_array_parts` も、`plan_wrapped` と同じ計画を `wrap_plan` の条件なしで使う。この不整合は [GE31](GE31-w1016-missed-part-copies-computed-slices-and-single-chunk-lists.md) が扱う。

### 複写の診断

- PS03 の後、`def rec walk :: own [i64] -> own i64 -> i64` の `[v, ..rest] -> walk rest (acc + v)` は、実行時の確保が 0 回である（`tests/tail_recursion.rs` の `ps03_parts_of_an_owned_array_pass_on_without_a_copy_and_other_uses_copy` が IR で検査する）。
- PS03 の決定事項 D8: 「`W1006`（`--warn implicit-copy`）と `@no_copy`・`@no_alloc`（`E1031`）は、この位置を引き続き複写として数える。ワーカーが仮引数を呼び出し元から借りる特殊化など、コード生成がループにしない構成では複写が残り、検査（`copies::sites`）はコード生成より前にこの位置を数えるためである。」
- PS03 の「残る課題」: 「規則 8 で省かれる複写を `copies::sites` から外すには、コード生成がループにしない構成（借用ワーカー）を検査の時点で判定する必要がある。」
- `src/copies.rs` の `sites` は、`self_tail::plan` の `skips_argument`（ジャンプになる自己末尾呼び出しへ転送する `FunctionCarrier` の引数。GD90）が真の読み取りだけを一覧から除く。PS03 で追加した `ParamPass::ArrayView` の引数は、この判定の対象になっていない。
- [GE20](GE20-quadratic-accumulation-warnings-and-fp-perf-guides.md) は、最終使用でない所有配列の `[v, ..rest]` の再帰分解に対する警告を追加する。GE20 の警告と PS03 の変換の対象が一致しているかは、このチケットで確認する。

## 変えてはいけない意味

- 生成される IR を変えない。変更するのは、知識グラフの出力と診断の判定だけである。
- `@no_copy`・`@no_alloc` で受理された関数は、native と `wasm32` の `-O0`・`-O3`、借用ワーカーへの特殊化の有無のどれでも、その位置で複写しない。最適化や特殊化によってだけ成立する複写の除去を、受理の根拠にしない。
- 知識グラフの出力は決定的で、ビルドオプション（最適化レベル、`--overflow-report`）に依存しない。ビルドオプションでループになるかどうかが変わる形の分類の規則を、仕様書に記載する。
- 定数スタックで実行されると表示した関数は、既定のビルドで実際にループになる。PS02 の D8・D10 の条件で再帰のまま出力される関数を、定数スタックと表示しない。
- 既存の分類（`sum_to` が `"self_tail"`、`fib` が `"self"`、相互再帰が `"mutual"`）を変えない。

## 進め方

### Phase 1: 知識グラフの再帰分類
- `plan_for_kg` が、演算を 1 つ適用する自己呼び出しの計画を参照できるようにする。`plan_wrapped` と `plan_for_kg` の引数の差（`mutated`、`GenericFunction` の照合、`node_budget`）を `build_plan` の引数で吸収し、判定を複製しない。
- `FunctionEmitter::wrap_plan` が計画を採用する条件（早期 `return`、保証された末尾呼び出し、D10 の `io_direct::watches` と `io_direct::drops_unseen`）を、コード生成の外から呼び出せる 1 つの関数にまとめ、`wrap_plan` と知識グラフの両方から呼び出す。[GE31](GE31-w1016-missed-part-copies-computed-slices-and-single-chunk-lists.md) の Phase 1 も同じ関数を必要とするので、先に着手したチケットがこの関数を用意する。
- 分類の値を決める。候補は、既存の `"self_tail"` に含める形と、新しい値（定数スタックで実行されるが末尾呼び出しではない再帰）を追加する形である。新しい値を追加する場合は、`tsuzuri kg` の利用者向けの文書と MCP の出力を同じ変更で更新する。
- オーバーフローレポートが有効なときにループにならない形（`+`・`*`）の分類は、ビルドオプションに依存しない規則（既定のビルドでの結果を表示する、など）で決める。

### Phase 2: 複写の診断
- `ParamPass::ArrayView` の引数の複写が残る構成を一覧にする（借用ワーカーへの特殊化、`plan` がジャンプを作らない呼び出し）。検査の時点で、その関数がこれらの構成でコード生成されないと判定できる条件を決める。
- 条件を満たす位置を `copies::sites` から除く。判定できない位置は、変更前と同じく複写として数える。
- GE20 の警告が、PS03 でループになる形を報告しないことを確認する。

## テスト計画

- `cargo nextest run --locked --test suite_tooling`（`kg`）
- `cargo nextest run --locked --test suite_codegen`（`tail_recursion`）
- `cargo nextest run --locked --test suite_types --test suite_ownership`（エフェクト検査と `copy_cost`）
- `node scripts/gen-docs.mjs --check`
- `node scripts/repo-kb.mjs build`

## 受け入れ条件

- [x] `tests/kg.rs` に、`n + f (n - 1)`、`List.cons (g v) (f rest)`、再帰する共用体のコンストラクタで結果を作る関数の `recursion` の検査を追加し、決めた分類の値（`"self_tail"`）が出力される。`f (n - 1) + f (n - 2)`、整数の `-`、および `@no_alloc` の浮動小数点加算は `"self"` のままである（PS25 Phase 2 の導入により、`@no_alloc` でない浮動小数点加算は既定ネイティブ構成で遅延ループになるため `"self_tail"` になる）。
- [x] 早期 `return` を持つ関数、保証された末尾呼び出しを持つ関数（`mutual_wrap` は `"mutual"`、`adopt_wrapped_plan` は `has_guaranteed_tail` で `None`）、`Drop` を実装した値を扱うプログラムでコールバックをローカルへ複製する関数（`map_cloned`）および `Drop` ローカルを保持する関数（`plus_drop`）の `recursion` は `"self"` である。`Drop` を扱わない同じプログラムでは `map_cloned` も `"self_tail"` になり、PS30 に従って転送のみを行う `map_wrap` は `Drop` 観測環境でも `"self_tail"` になる。
- [x] 同じソースの `recursion` が、`-O0`・`-O3`・`--overflow-report` の有無で変わらない（`overflow::Scope` 有効時と無効時で `facts/Main.jsonl` がバイト一致する）。
- [x] `def rec walk :: own [i64] -> own i64 -> i64` の `[v, ..rest] -> walk rest (acc + v)` について、`--warn implicit-copy` の `W1006` と `@no_copy`・`@no_alloc` の `E1031` が、借用ワーカー特殊化が起きないと証明できる場合に報告されない。
- [x] 上の条件で受理された関数の IR に、native と `wasm32` の `-O0`・`-O3` で `rest` の複写の確保（`@tz.alloc`）がないことを、テストが検査する。借用ワーカーへ特殊化される呼び出し元（部分適用・クロージャ化）を持つ関数は、引き続き `W1006`・`E1031` が報告される。
- [x] 別の関数へ `rest` を渡す位置と、ローカル変数へ束縛する `let ys = deref rest` の診断は、変更前と同じである。同じ仮引数へ渡す明示の `walk (deref rest) (acc + v)` は、暗黙の複写と同じ判定になる（PS03 の決定事項 D1 は、この位置の暗黙の複写と `deref` の両方を省く）。
- [x] `_docs/language/06-numerics-recursion-abi.md`・`_docs/language/07-diagnostics.md`・`_docs/architecture/05-llvm-wasm-and-abi.md` に、分類と診断の規則を記載する（生成文書 `_docs/language.md`・`_docs/architecture.md` と索引の更新は統合ブランチで一括実行する）。

## 実装と検証（2027-01-02）

### 決定事項と実装

- **Phase 1（採用判定の単一化と知識グラフ反映）**:
  - `src/self_tail.rs` に `pub(crate) struct WrapAdoption<'a>` と `pub(crate) fn adopt_wrapped_plan(...)` を追加し、保証された末尾呼び出しの不在・早期 `return` の不在・PS02 D10 / PS30 の転送コールバック例外（`io_direct::may_jump_wrapped_plan`）・PS25 の `@no_alloc` / `overflow_counted` / `wasm_limited_heap` 規則を 1 箇所へ集約した。`FunctionEmitter::wrap_plan`（`src/llvm/emitter_expr.rs`）と `self_tail::plan_for_kg` の双方が同一関数を呼び出し、後続の GE31（`copied_array_parts`）からもそのまま呼び出せる。
  - 知識グラフの `recursion` には後方互換性を保つため既存の `"self_tail"` を採用した。`src/kg_capture.rs::recursion` は、`builder.capture.include_std` が偽のとき非標準ライブラリ関数から参照グラフ経由で到達可能な関数だけに限定して `io_direct::watches_matching` を評価し、未使用の標準ライブラリ宣言（`Channel`・`Arc` など）によって純粋な利用者プログラムが `Drop` 観測ありと誤判定される問題を防いだ。ビルドオプション（`-O0`・`-O3`・`--overflow-report`）に依存しないよう、`plan_for_kg` は既定ネイティブ設定（`overflow_counted: false, wasm_limited_heap: false`）で判定する。
  - PS25 Phase 2・PS30 との整合: PS25 Phase 2 により `@no_alloc` でない浮動小数点 `+` は既定ネイティブ構成で遅延ループになるため `"self_tail"`、`@no_alloc` 付きの浮動小数点 `+` および整数 `-` は `"self"` と分類される。PS30 により、`Drop` 観測環境でも無変更転送コールバックのみの `map_wrap` は `"self_tail"`、ローカル複製を行う `map_cloned` と `Drop` ローカルを保持する `plus_drop` は `"self"` と分類される。
- **Phase 2（`ParamPass::ArrayView` の複写診断除外）**:
  - `src/self_tail.rs` の `Plan` に `array_view_args` と `Plan::array_view_param` を追加し、`src/copies.rs::sites_of` で `ParamPass::ArrayView` の自己末尾呼び出し実引数（暗黙複写・明示 `deref` の双方）を判定する。
  - `src/copies.rs` にモジュール全体を 1 回走査する `max_borrowed_bounds` を追加し、飽和直接呼び出し・飽和パイプ呼び出し以外の部分適用・クロージャ捕捉によって対象仮引数が借用ワーカー特殊化され得る上限位置を計算した。`!function.owned_captures && !DynDispatch && function.origin.cpu == 0 && max_borrowed <= param_index` が成り立つ関数に限り `copies::sites` から該当位置を除外する。これにより `W1006` と、`copies::sites` を参照する `src/effects.rs` の `@no_copy`・`@no_alloc`（`E1031`）のすべてが一貫して更新される。
  - `tests/copy_cost.rs` と `tests/tail_recursion.rs` で、受理された `@no_copy`・`@no_alloc` 関数（暗黙 `rest`・明示 `deref rest`）が native・`wasm32` の `-O0`・`-O3` すべてで `@tz.alloc` 0 件であることを検証し、部分適用・クロージャ化により借用ワーカーが発生する関数および別関数渡し・`let ys = deref rest` 束縛では従来どおり `W1006`・`E1031` が維持されることを確認した。

### 検証結果

- `cargo fmt --all -- --check`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `cargo nextest run --locked --test suite_tooling --test suite_codegen --test suite_ownership --test suite_types`: PASS（追加テスト `kg::ge25_wrapped_self_calls_reflect_codegen_adoption_in_recursion`・`copy_cost::ge25_array_view_self_tail_excludes_non_borrowed_workers_and_keeps_borrowed_ones`・`tail_recursion::ge25_no_copy_and_no_alloc_array_view_self_tail_runs_with_zero_allocs` を含む全件通過）

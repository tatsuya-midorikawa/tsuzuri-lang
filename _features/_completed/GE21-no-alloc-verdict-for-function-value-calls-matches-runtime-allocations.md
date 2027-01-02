# GE21: 関数値の多引数呼び出しと部分適用に対する `@no_alloc` の判定を、実行時の確保と一致させる

| 項目 | 内容 |
| --- | --- |
| ID | GE21 |
| 分類 | 不具合（エフェクト検査の検査漏れと過剰な `E1031`。`@no_alloc` が受理した関数が実行時にクロージャを確保する） |
| 優先度 | P1（`@no_alloc` は、関数がヒープを確保しないことを検査する属性である。受理された関数が実行時にクロージャを確保するため、属性が検査する性質が成り立たない） |
| 規模 | M |
| 依存 | [GE18](_completed/GE18-pipeline-function-call-no-alloc-effect-parity.md), [PS05](../_perfs/_completed/PS05-multi-arity-closure-entry-borrow-capture-views-and-read-callback-spec.md), ([GE29](GE29-vec-into-array-trap-fact-and-no-trap-callers.md)) |
| 後続 | [PW42](../../_perfs/_completed/PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 親 | [PW42](../../_perfs/_completed/PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-N14）・[PS06](../_perfs/_completed/PS06-wrapped-dynamic-record-and-stdlib-function-value-specialization.md)（FP-C05: 分岐で選ぶ関数値）・[PS23](../_perfs/_completed/PS23-immediate-packed-captures-field-projection-and-fastcc-closure-abi.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。GE18・PS05 の実装報告の起票候補 1・2 と、GE18 の決定事項 D2・D3。直接呼び出し側の検査漏れは `origin/main` の `bc6d547fc` にもある既存の不具合） |
| 承認 | 要承認（検査漏れを直すと、これまで受理されていた `@no_alloc` の関数が `E1031` になる。`std/`・`tests/`・`benchmarks/` で新たに `E1031` になる件数を添えて、判定の規則を確認する） |
| 主な影響ファイル | `src/effects.rs`, `src/call_specialization.rs`, `src/llvm/emitter_expr.rs`, `tests/effects_alloc.rs`, `tests/effects_higher_order.rs`, `_docs/language/05-control-and-expressions.md` |

## 実装者向け早見

- 関数値の呼び出しに対する `@no_alloc` の判定が、実行時の確保と 2 つの方向で食い違っています。
  1. **検査漏れ（受理されるが確保する）**: 型が `i64 -> i64 -> i64` の引数 `g` に対する直接呼び出し `g a n` は、`@no_alloc` で受理されます。実行時には、`g` が全引数を 1 回で受け取るエントリを持たない関数値のとき、1 引数ずつ適用する途中でクロージャが 1 回確保されます。
  2. **過剰な `E1031`（確保しないが拒否される）**: 局所の別名を経由する `n |> g 1`（`let g = add`）は、実行時の確保が 0 回ですが、`alloc` と判定されます。
- GE18 はパイプ `n |> g 1` を直接呼び出し `g 1 n` と同じ呼び出しとして扱う規則を入れました。それでも、引数 `g` に対する `g 1 n` は受理、`n |> g 1` は `E1031` で、同じ呼び出しの判定が分かれたままです。
- 検査（`src/effects.rs`）はコード生成より前に実行されます。PS05 のエントリによる確保の除去は実行時の関数値に依存するため、検査側は使えません（PS05 の決定事項 D6）。

## 目的

1. `@no_alloc` で受理された関数が、関数値の呼び出しでクロージャを確保しないようにする（検査漏れをなくす）。
2. 直接呼び出し `g a n` とパイプ `n |> g a` の判定を一致させる。
3. コード生成が直接呼び出しを出力する式（局所の別名を経由する名前付き関数の呼び出し）を、`alloc` と判定しないようにする。

## 現状と計測

### 検査漏れ: 未知の関数値の多引数呼び出し

- 再現: 次の関数は `@no_alloc` で受理される。

  ```text
  @no_alloc def apply2 :: (i64 -> i64 -> i64) -> i64 -> i64 -> i64 = \g a n -> g a n
  ```

  `g` に、途中で関数を返す関数値、または `Arc` を環境に持つ関数値を渡すと、途中のクロージャが 1 回確保される（`Alloc.since` で確認できる）。
- PS05 より前は、どの 2 引数の関数値でも 1 回確保された（GE18 の決定事項 D3。`-O0`・`-O3` とも 1 回）。PS05 は、関数値のディスクリプタに全引数を 1 回で受け取るエントリ（`whole`）と引数の数（`taken`）を追加し、`taken` が渡す引数の数と等しい関数値では確保を 0 回にした。次の 2 種類の関数値はエントリを持たないため、PS05 の後も確保が残る。
  - 途中で関数を返す関数（`\x -> (effect; \y -> ...)`）: ワーカーの仮引数が 1 個なので、`taken` が一致しない（PS05 の決定事項 D3）。
  - 解放の時点と `Arc.strong_count` が見える値を環境に持つ関数値（`io_direct::watches` のプログラムで、環境が `io_direct::seen_to_drop` の値を持つ）: エントリが出力されない（PS05 の決定事項 D5）。
- PS05 は検査を変更していない（決定事項 D6: 「エントリによる確保の除去は実行時の関数値に依存するので、検査側の判定（未知の関数値の部分適用は `alloc`）は変えていない」）。

### 過剰な `E1031` と、直接呼び出しとパイプの判定の差

- GE18 の計測（Apple M 系 macOS、`tsuzuri test`、`counting` アロケータ、`-O0`・`-O3` で同じ値）:

  | 式 | 検査 | 確保回数 |
  | --- | --- | --- |
  | `n \|> f`・`n \|> f \|> f`・`n \|> (deref f)`（実行時に選んだ関数値） | 受理 | 0 |
  | `n \|> add 1 \|> add3 1 2` | 受理 | 0 |
  | `n \|> g 1`（`g` は 2 引数の関数値） | `E1031` | 1 |
  | `g 1 n`（同上） | 受理（既存） | 1 |

- GE18 の決定事項 D2: 部分適用を `alloc` から除くのは、右辺が名前付き関数の部分適用で、パイプで全引数がそろう場合（`n |> add 1`）に限る。右辺が関数値の部分適用の場合（引数 `g` の `n |> g 1`、局所の別名 `let g = add` の `n |> g 1`、ラムダ式の部分適用、関数を返す関数の呼び出し `n |> make k`）は `alloc` と判定する。
- GE18 の決定事項 D3: 局所の別名を経由する `n |> g 1` は実行時の確保が 0 回だが、エミッタの既知クロージャの判定を検査側から参照できないため、`alloc` の判定を維持した。
- 関係する実装: `src/effects.rs` の `Scan::applied`・`Scan::lend_environment`・`partially_applies` と、`Scan` のフィールド `piped_partials`（パイプで全引数がそろい直接呼び出しになる部分適用の記録）。エミッタ側の判定は `can_emit_saturated_direct_call`（`src/call_specialization.rs`）である。
- 既存のテスト: `tests/effects_alloc.rs` の `pipe_has_the_verdict_of_its_call`・`accepted_pipes_allocate_nothing_at_run_time`、`tests/effects_higher_order.rs` の `piped_parameter_is_checked_like_its_call`。

### 未確認の候補

- GE18 の調査時に、`n |> (if c then f else g)` と対応する直接呼び出しで判定が分かれる可能性が挙がった。再現条件は整理されていない。このチケットの最初の作業で確認する。

## 変えてはいけない意味

- `@no_alloc` で受理された関数は、native と `wasm32` の `-O0`・`-O3` のどれでも、実行時のヒープ確保が 0 回である。最適化レベルによって成立する確保の除去を、受理の根拠にしない。
- `alloc` 以外の効果（`@no_trap`・`@no_copy`、たどれない関数値の呼び出しの記録）の判定を変えない。
- GE18 が受理するようにした式（`n |> f`、`n |> add 1`、`n |> add 1 |> add3 1 2`）を、引き続き受理する。
- 生成される IR を変えない。変更するのは検査の判定と、判定に使う関数の共有だけである。コード生成を変えて確保を除く場合は、PS05 の決定事項 D4・D5（引数の評価順、解放の時点、`Arc.strong_count`）を守る。

## 進め方

### Phase 1: 再現テストと件数の計測
- `apply2` の再現を `tests/effects_alloc.rs` に追加し、途中で関数を返す関数値と `Arc` を環境に持つ関数値を渡したときの確保回数を、`counting` アロケータで確認する。`apply2` を呼ぶ側の検査（渡した関数の本体の効果）がこの確保を数えているかも確認する。
- `n |> (if c then f else g)` と `(if c then f else g) n` の判定と確保回数を確認し、差があれば表に追加する。
- 未知の関数値に 2 個以上の引数を渡す呼び出しを `alloc` と判定した場合に、`std/`・`tests/`・`benchmarks/`・`examples/` の `@no_alloc` の関数で新たに `E1031` になる件数を数える。

### Phase 2: 判定の規則の決定と実装（要承認）
- 候補は次の 2 つである。Phase 1 の件数を添えて承認を取る。
  1. **検査を厳しくする**: 未知の関数値に 2 個以上の引数を渡す呼び出しを、直接呼び出しとパイプの両方で `alloc` と判定する。
  2. **コード生成で確保を除く**: 1 引数ずつ適用する途中のクロージャをヒープに確保しない経路（スタック上の環境など）を、全引数エントリを持たない関数値に追加し、検査は受理のままにする。
- どちらの候補でも、`g a n` と `n |> g a` の判定が一致するように、`Call` と `Pipe` の分岐が同じ関数（`Scan::applied`）で `alloc` を記録する。

### Phase 3: 局所の別名の判定
- 検査側で、不変の局所変数が名前付き関数に束縛されている場合（`let g = add`）に別名をたどり、`can_emit_saturated_direct_call` と同じ条件で直接呼び出しになる式を `alloc` から除く。エミッタと検査が同じ関数を呼ぶ形にし、条件を 2 か所に複製しない。

## テスト計画

- `cargo nextest run --locked --test suite_types`（`effects_alloc`・`effects_higher_order`・`effects_alloc_conservative`）
- `cargo nextest run --locked --test suite_codegen`（`call_specialization` の `ps05_*`）
- `node scripts/gen-docs.mjs --check`
- `node scripts/check-cli-docs.mjs`

## 受け入れ条件

- [x] `@no_alloc` で受理される、関数値を呼び出す関数のテスト（`apply2` を含む）で、途中で関数を返す関数値・`Arc` を環境に持つ関数値・2 引数のラムダ式・名前付き関数のどれを渡しても、native と `wasm32` の `-O0`・`-O3` で実行時の確保が 0 回である。確保が残る形は `E1031` になる。
- [x] 引数 `g` に対する `g a n` と `n |> g a` の検査結果が一致する。3 引数の関数値に対する `g a b n` と `n |> g a b` も一致する。
- [x] `let g = add` の後の `n |> g 1` と `g 1 n` が `@no_alloc` で受理され、実行時の確保が 0 回である。
- [x] `n |> (if c then f else g)` と `(if c then f else g) n` の検査結果と確保回数を、このチケットの表に記録する。差がある場合は、同じ変更で一致させる。
- [x] Phase 1 で数えた、新たに `E1031` になる件数と対象の関数名を、このチケットに記録する。
- [x] `_docs/language/05-control-and-expressions.md` の `alloc` の項に、関数値の多引数呼び出しと局所の別名の規則を記載する。`node scripts/gen-docs.mjs --check` が通過する（バッチトレイン統合フェーズで `_docs/language.md` を再生成し、`--check` を実行する）。

## 実装と検証（2027-01-02）

### Phase 1: 再現テスト・分岐呼び出しの比較表・`@no_alloc` 全件調査

#### `apply2` の実行時確保の再現（`counting` アロケータ、native / `wasm32`、`-O0` / `-O3`）

- 実行時に選んだ `Arc` 捕捉クロージャ（`let keep = Arc.share (ref box); let arc_fn = \a b -> a + b + deref (Arc.get (ref keep))`、プログラム内に `Arc.strong_count` があり `io_direct::watches` が真のため PS05 の `whole` エントリが出力されない）を `apply2` に渡すと、`-O0`・`-O3` とも確保 1 回・解放 1 回が発生する（`arc_fn` 本体は `@no_alloc` のため、呼び出し側の効果検査では検出されなかった）。
- 途中でクロージャを返す関数 `make_adder`（`let k1 = a + 1; let k2 = a + 2; \b -> k1 + k2 + b`、捕捉が 2 個で PS23 の 8 バイト即時パックに収まらない形）を実行時分岐経由で渡すと、`-O0`・`-O3` とも確保 1 回・解放 1 回が発生する（捕捉 1 個の `i64` は PS23 の即時パックで 0 回になる）。

#### `(if c then f else g)` の直接呼び出しとパイプの検査・確保回数（変更前 → 変更後）

| 式 | 変更前の検査 | 変更後の検査 | 実行時の確保回数（`-O0` / `-O3`） |
| --- | --- | --- | --- |
| `(if c then inc else dec) n`（1 引数の名前付き関数） | 受理 | 受理 | 0 / 0 |
| `n \|> (if c then inc else dec)`（同上） | 受理 | 受理 | 0 / 0 |
| `(if c then f else g) n`（1 引数の仮引数） | `E1031`（`effect_unknown_callee`） | `E1031`（`effect_unknown_callee`） | – |
| `n \|> (if c then f else g)`（同上） | `E1031`（`effect_unknown_callee`） | `E1031`（`effect_unknown_callee`） | – |
| `(if c then add else sub) a n`（2 引数の名前付き関数） | 受理（パイプと不一致） | `E1031`（`effect_alloc_in_no_alloc`） | 0 / 0（`Arc` 捕捉関数を含む分岐では 1 / 1） |
| `n \|> (if c then add else sub) a`（同上） | `E1031`（`effect_alloc_in_no_alloc`） | `E1031`（`effect_alloc_in_no_alloc`） | 0 / 0（同上 1 / 1） |

#### 候補 1 適用時に新たに `E1031` になる `@no_alloc` 関数の件数調査

`std/`・`benchmarks/`・`examples/`・`tests/` 全体を対象に集計した結果は次のとおり。

- `std/`: **0 件**（全 31 個の `@no_alloc` 関数および `effects_alloc_conservative` が検査する全 1,877 個の公開 std 関数すべて通過。`Array.fold`・`List.fold` 等の無属性の高階関数へ捕捉のない 2 引数関数を直接渡す呼び出しは、後述の `multi_arg_params` 伝播により `@no_alloc` のまま維持した）
- `benchmarks/`: **0 件**
- `examples/`: **0 件**
- `tests/`: **2 件**（いずれも `tests/effects_alloc.rs::giving_a_function_to_its_own_first_argument_is_alloc` 内で 2 引数の関数値仮引数 `g` を直接呼び出すテスト用関数）
  1. `Main.foldr`（`g i (foldr g last (i - 1))`）
  2. `Main.f`（`g 1 (use_two g)`）
- 過剰な `E1031` の解消: **1 件**（`tests/effects_alloc.rs::pipe_has_the_verdict_of_its_call` の `let g = curry_add; n |> g 1`）

### Phase 2・Phase 3: 採用した設計と実装内容

- **候補 1 + Phase 3（不変ローカル別名の共有解決）** を採用した。
- `src/call_specialization.rs`:
  - `resolve_direct_user_function`・`as_saturated_direct_call_with_aliases`・`direct_zero_alloc_callback_arity` を追加し、既存の `as_saturated_direct_call` は `as_saturated_direct_call_with_aliases(..., |_| None)` を呼ぶ形に統一して条件の複製をなくした。
  - `can_emit_saturated_direct_call` に `!function.is_once && !function.owned_captures` を明示し、不変のローカル別名（`let g = add`・推移的な `let h = g`・捕捉のないラムダ束縛）がコード生成側の `known_closures`＋`chained_closure_call` と同じ条件で 0 確保の直接呼び出しになることを共有関数で判定する。
- `src/effects.rs`:
  - `Scan::applied`（`BinaryOp::Pipe` と `TypedExprKind::Call` の両方が経由）で `direct_user_callee` により不変ローカル別名を解決し、直接呼び出し可能な名前付き関数・非捕捉ラムダの飽和呼び出しは `call_site` として扱う。
  - `callee` が未知の関数値のままで `values.len() >= 2` のとき、仮引数呼び出しなら `multi_arg_params`（`(param_index, arity) -> earliest_span`）へ記録し、それ以外（`if`／`match` 分岐・可変ローカル変数等）は直ちに `Effect::Alloc`（`"partial-application"`）を記録する。
  - `BinaryOp::Pipe` では `as_saturated_direct_call_with_aliases` が成立する場合、または `head` が仮引数の場合に右辺の部分適用ノードを `piped_partials` へ登録し、`K::Call` 訪問時に `piped_partials` 済みの式へ `applied` と `partially_applies` を二重適用しないようにした（これにより 3 引数の別名 `let g = add3; n |> g 1 2` と仮引数 `n |> g a b` の両方が直接呼び出しと完全一致する）。
  - `summarize_with` で `multi_arg_params` を呼び出しグラフ上で伝播させ、無属性の高階関数（`Array.fold` 等）へ `direct_zero_alloc_callback_arity == Some(arity)` な関数を直接渡す呼び出しは `@no_alloc` を維持しつつ、仮引数・分岐・アリティ不一致関数（`make_const` 等）を渡す呼び出しや `@no_alloc` 関数自身に `multi_arg_params` が残る場合は `E1031`（`effect_alloc_in_no_alloc`）を報告する。`.tzapi` 向けの `precompiled_summaries` では `multi_arg_params` 非空の関数へ `Effect::Alloc` を立てて保守性を保った。
- `_docs/language/05-control-and-expressions.md`: `alloc` の箇条書きに、未知の関数値の多引数呼び出し・パイプの一致、不変ローカル別名（推移的別名を含む）の直接呼び出し扱い、および無属性の高階関数へ直接渡す非捕捉 2 引数コールバックの扱いを追記した（`_docs/language.md` の再生成および `tsuzuri-docs` 同期は後続の統合フェーズで実施する）。
- テスト更新・追加:
  - `tests/effects_alloc.rs`: `giving_a_function_to_its_own_first_argument_is_alloc`・`pipe_has_the_verdict_of_its_call`・`accepted_pipes_allocate_nothing_at_run_time` を更新・拡充し、2 引数／3 引数の直接呼び出し・パイプ一致、不変別名（推移的含む）と可変ローカルの差、`(if c then ...)` の 1 引数・2 引数比較、IR の直接呼び出し確認（`@tz.fn.Main.add` / `@tz.fn.Main.add3`、`@tz.alloc` なし）、および native / `wasm32` の `-O0`・`-O3` での 0 確保と `apply2` の 1 確保再現を検証した。
  - `tests/effects_higher_order.rs`: `piped_parameter_is_checked_like_its_call` に 3 引数仮引数、無属性高階ヘルパ（直接・パイプ）の伝播、`Array.fold` への仮引数引き渡しの `E1031` 検証を追加した。

### 検証コマンドと結果

- `cargo fmt --all -- --check`: 通過
- `node scripts/slot.mjs -- cargo clippy --workspace --lib --bins -- -D warnings`: 通過
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_types -E 'test(/effects_alloc|effects_higher_order/)'`: 通過（`effects_alloc` 20 件・`effects_alloc_conservative` 全 6 スライス＋全 1,877 std 関数カバレッジ・`effects_higher_order` 16 件）
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_ownership -E 'test(/parameter_conventions::open_callbacks_that_meet_their_constraints_as_references_take_references/)'`: 通過
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_codegen -E 'test(/call_specialization::/)'`: 通過

### 変更したファイル

- `src/call_specialization.rs`
- `src/effects.rs`
- `tests/effects_alloc.rs`
- `tests/effects_higher_order.rs`
- `_docs/language/05-control-and-expressions.md`
- `_features/_completed/GE21-no-alloc-verdict-for-function-value-calls-matches-runtime-allocations.md`（`_features/` から移動）

# GE18: パイプライン経由の関数値呼び出し（`n |> f`）と直接呼び出し（`f n`）の `@no_alloc` エフェクト判定の一致化

| 項目 | 内容 |
| --- | --- |
| ID | GE18 |
| 分類 | 不具合（エフェクト検査の一貫性。`@no_alloc` 関数内におけるパイプライン呼び出しと直接呼び出しの判定不一致の解消） |
| 優先度 | P2（同値な 2 つの記述 `\f n -> n \|> f` と `\f n -> f n` で `@no_alloc` の `E1031` 合否が食い違う不整合を解消する） |
| 規模 | S |
| 依存 | – |
| 後続 | [PW33](../../_perfs/_completed/PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-N14）・[PR75](../../_perfs/_completed/PR75-pipeline-function-value-callee-escape-classification.md)・[A20](A20-effect-summary-and-checked-attributes.md) |
| 親 | [PW33](../../_perfs/_completed/PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 担当提案 ID | FP-N14 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（AGENTS.md「等価な組み込み・演算子形式が意図せず異なる経路を選んではならない」および PR75 の仕様整合修正） |
| 主な影響ファイル | `src/effects.rs`, `src/call_specialization.rs`, `src/llvm/emitter_expr.rs`, `tests/effects_alloc.rs`, `tests/effects_higher_order.rs`（ともに `suite_types`）, `docs/language/05-control-and-expressions.md` |

## 実装者向け早見

- `@no_alloc` が付与された関数内で、関数型引数 `f` に対する直接適用 `f n` は受理される一方、パイプ演算子を用いた `n |> f` が `E1031` で拒否される不一致を解消します（FP-N14）。
- コード生成で実際にヒープ確保が発生しない 1 引数パイプ適用ではエフェクト検査でも確保なしと判定し、逆に部分適用環境やキャプチャ複製で実際に確保が発生するケースでは両形式とも一貫して `E1031` を報告するよう揃えます。

## 目的

1. パイプ演算子 `x |> f`（および多引数パイプ `x |> g a`）の `@no_alloc`・`@no_copy`・`pure def` エフェクト判定を、等価な評価順の直接呼び出しおよび実際のコード生成での確保有無と一致させる。

## 現状と計測

`src/effects.rs` の `Pipe` の分岐は、直接呼び出しの `Call` の分岐と別の処理を持っていました。変更前の差は次の 3 点です（`tsuzuri check` で確認）。

| 式（`@no_alloc` の関数の本体） | 変更前のパイプ | 直接呼び出し | 原因 |
| --- | --- | --- | --- |
| `n \|> f`（`f` は関数型の引数） | `E1031`（copies a function value） | 受理 | `Call` だけが、呼び出す関数値の読み取りを環境の複製から除いていた |
| `n \|> add 1`（`add` は名前付き関数） | `E1031`（needs a closure environment） | 受理 | 右辺の `add 1` を部分適用として数えていた。エミッタは `add 1 n` の直接呼び出しを出力する |
| `n \|> g 1`（`g` は関数型の引数） | `E1031`（runs a function value that its caller can choose。`@no_copy`・`@no_trap` でも同じ） | 受理 | 右辺全体をたどれない関数値として扱っていた |

逆に、結果がまだ引数を受け取るパイプ（`n |> add`。エミッタは部分適用のクロージャを確保する）は、変更前は `alloc` として数えられていませんでした。

## 変えてはいけない意味

- 最適化レベル（`-O0`〜`-O3`）によって `@no_alloc`（`E1031`）・`pure def`（`E1029`）・`@no_copy` の静的検査の合否が変化してはならない（GA29 D2 の不変条件）。
- パイプ演算子の左辺先行の評価順序を変えないこと。
- 実際に `-O0` コード生成でクロージャ環境やキャプチャ複製のヒープ確保が発生する式に対して、`E1031` を見逃さないこと。

## 設計

- `src/effects.rs` の `Scan::applied` が、関数値を引数へ適用する呼び出しの記録（名前付き関数・クロージャ・コールバックを呼ぶ組み込み関数・たどれない関数値）を 1 か所で行います。`Call` の分岐と `Pipe` の分岐の両方がこれを呼びます。パイプ `x |> head a..` は、右辺が部分適用のとき `head a.. x` の呼び出しとして、それ以外のとき `right x` の呼び出しとして記録されます。
- `Scan::lend_environment` が、呼び出す関数値の読み取りを環境の複製から除きます（`Call` の分岐にあった処理を移し、`Pipe` の右辺にも適用します）。
- 右辺の部分適用を `alloc` から除く条件は、エミッタが飽和した直接呼び出しを出力する条件（`call_specialization::as_saturated_direct_call` が成立し、`call_specialization::can_emit_saturated_direct_call` が真）と同じ関数で判定します。`can_emit_saturated_direct_call` は `FunctionEmitter` のメソッドから `call_specialization` の関数へ移し、エミッタの 6 か所の呼び出しもこの関数を使います。

## 進め方

### Phase 1: エフェクト判定とコード生成の照合・統一
- `src/effects.rs` の関数値適用・パイプ適用の `Effect::Alloc` 付与箇所を特定し、1 引数および飽和パイプ呼び出しで確保が発生しない経路を直接呼び出しと同一判定に揃える。
- `@no_alloc` の規則を記述している `docs/language/05-control-and-expressions.md`（「効果の表明」の `alloc` の項）へ、パイプの規則を追記する（`docs/language/03-types-and-memory.md` にはパイプと `@no_alloc` の記述がなく、変更は不要だった）。

## テスト計画

- `cargo nextest run --locked --test suite_types`（`@no_alloc` での `f n` と `n |> f`、多引数パイプ、確保を伴う部分適用パイプの双方のテストを追加し、`--allocator counting` で実行時確保 0 回を検証する）

## 受け入れ条件

- [x] `@no_alloc` 関数内で `\f n -> n |> f` と `\f n -> f n` の検査結果が一致し、受理されるケースでは `-O0`・`-O3` ともに実行時のヒープ確保回数が 0 回である（`effects_alloc::pipe_has_the_verdict_of_its_call`・`effects_alloc::accepted_pipes_allocate_nothing_at_run_time`。native と `wasm32` の両方で確認）。
- [x] 実際にヒープ確保を伴うパイプ部分適用では引き続き `E1031` が報告される（`n |> add`・`n |> add3 1`・関数値の部分適用 `n |> g 1`）。

## 決定事項

- **D1（パイプは対応する呼び出しとして記録する）**: `alloc` 以外の効果（たどれない関数値の呼び出し、引数で受け取った関数の呼び出しの記録）は、`Scan::applied` を共有することで直接呼び出しと同じ結果になる。`@no_trap` の `\g x -> x |> g 1` は、`g 1 x` と同じく、呼び出し側が渡した関数で検査される（`effects_higher_order::piped_parameter_is_checked_like_its_call`）。
- **D2（部分適用を `alloc` から除くのは、エミッタが直接呼び出しを出力する場合に限る）**: 右辺が名前付き関数の部分適用で、パイプで全引数が揃うとき（`n |> add 1`）だけ、クロージャを作らないと判定する。右辺が関数値の部分適用のとき（引数 `g` の `n |> g 1`、局所の別名 `let g = add` の `n |> g 1`、ラムダ式の部分適用、関数を返す関数の呼び出し `n |> make k`）は、変更前と同じく `alloc` と判定する。エミッタは引数 `g` の `n |> g 1` で部分適用のクロージャを確保するため（計測: `-O0`・`-O3` とも 1 回）、この判定は受け入れ条件 2 に従う。ホスト関数のうち呼び出しごとにインライン展開されるもの（`can_emit_saturated_direct_call` が偽）も、クロージャを経由するので `alloc` のままとする。
- **D3（直接呼び出しとの差が残る式）**: 直接呼び出し `g 1 n`（`g` は 2 引数の関数型の引数）は、変更前から `@no_alloc` で受理されるが、実行時には 1 引数ずつ適用する途中でクロージャを 1 回確保する（計測: `-O0`・`-O3` とも 1 回）。これは直接呼び出し側の既存の検査漏れで、本チケットの範囲外である。[PS05](../../_perfs/_completed/PS05-multi-arity-closure-entry-borrow-capture-views-and-read-callback-spec.md) の多引数直接エントリが、この確保を実行時から除く。局所の別名を経由する `n |> g 1` は実行時の確保が 0 回だが、エミッタの既知クロージャの判定を検査側から参照できないため、`alloc` の判定を維持した。
- **D4（新たに `E1031` になる式）**: 結果がまだ引数を受け取るパイプ（`n |> add`、`n |> add3 1`）は、直接呼び出し `add n` と同じく部分適用として `alloc` になる。エミッタはこの式でクロージャを確保するので、変更前の受理は検査漏れだった。

## 実装と検証（2026-12-31）

- **変更内容**:
  - `src/effects.rs`: `Scan::applied`・`Scan::lend_environment`・`partially_applies` を追加し、`Call` と `Pipe` の分岐が共有する。`Scan::piped_partials` が、パイプで全引数が揃い直接呼び出しになる部分適用を記録する。同じ判定式の 5 か所のインライン実装を `partially_applies` に置き換えた。
  - `src/call_specialization.rs`・`src/llvm/emitter_expr.rs`: `can_emit_saturated_direct_call` を関数へ移し、エミッタの 6 か所の呼び出しを更新した（生成 IR は変わらない）。
  - `tests/effects_alloc.rs`: `pipe_has_the_verdict_of_its_call`（受理と `E1031` の両方）、`accepted_pipes_allocate_nothing_at_run_time`（実行時に選ばれる関数値を使い、native・`wasm32` の `-O0`・`-O3` で確保 0 回）。
  - `tests/effects_higher_order.rs`: `piped_parameter_is_checked_like_its_call`。
  - `docs/language/05-control-and-expressions.md`: `alloc` の項にパイプの規則を追記した。
- **実行時の確保回数（Apple M 系 macOS、`tsuzuri test`、`counting` アロケータ、`-O0`・`-O3` で同じ値）**:

  | 式 | 検査 | 確保回数 |
  | --- | --- | --- |
  | `n \|> f`・`n \|> f \|> f`・`n \|> (deref f)`（実行時に選んだ関数値） | 受理 | 0 |
  | `n \|> add 1 \|> add3 1 2` | 受理 | 0 |
  | `n \|> g 1`（`g` は 2 引数の関数値） | `E1031` | 1 |
  | `g 1 n`（同上。D3） | 受理（既存） | 1 |

- **検証結果**: `cargo nextest run --locked --test suite_types`（694 件通過。`effects_alloc_conservative` を含む）、全統合スイートからエフェクト・パイプ・部分適用・クロージャ・コールバックのテストを名前で選んだ `cargo nextest run --locked --tests -E 'test(/no_alloc|effect|pipe|partial|closure|callback|higher_order/)'`（14 バイナリの 456 件通過）、`cargo clippy --workspace --lib --bins -- -D warnings`、`cargo fmt --all -- --check`。

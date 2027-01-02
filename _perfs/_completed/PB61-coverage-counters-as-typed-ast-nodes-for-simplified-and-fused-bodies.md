# PB61: カバレッジのカウンタを型付き AST のノードとして持たせ、`tsuzuri test --coverage` の計測対象の関数でも簡約とループ融合を実行する

| 項目 | 内容 |
| --- | --- |
| ID | PB61 |
| 分類 | 実行速度（`--coverage` を指定した `-O1`〜`-O3` のランナーでは、ルートパッケージの関数とラムダが簡約・融合されない） |
| 優先度 | P3（`tsuzuri test` の既定は `-O0` で、影響を受けるのは `--coverage` と `-O1` 以上を同時に指定した実行だけである。カバレッジの結果は正しい） |
| 規模 | M |
| 依存 | [PB57](PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md), ([PB60](PB60-o0-light-simplify-by-default-for-builds-and-test-runner.md)) |
| 後続 | [PW44](../PW44-wave44-o0-default-simplify-typed-coverage-counters-and-inlined-debug-args.md) |
| 親 | [PW44](../PW44-wave44-o0-default-simplify-typed-coverage-counters-and-inlined-debug-args.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)・[G18](../../_features/_completed/G18-bench-coverage.md)・[GB24](../../_features/_completed/GB24-coverage-counts-lines-after-early-exit.md)・[PR70](PR70-typed-ir-simplifier-inlining-and-case-of-known-constructor.md)・[PR71](PR71-single-law-stream-fusion-and-state-machine-seq.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PB57 の受け入れ条件 3 のうち未達の部分と、PB57 の決定事項 D2） |
| 承認 | 要承認（型付き AST の内部表現の変更。G18 は「カバレッジのために `TypedExpr` の形を変える必要がある」ことを停止条件にしていた） |
| 主な影響ファイル | `src/coverage.rs`, `src/check.rs`, `src/llvm_simplify.rs`, `src/fusion_law.rs`, `src/llvm_accumulate.rs`, `src/llvm/emitter_expr.rs`, `src/inlined.rs`, `src/llvm.rs`, `tests/coverage.rs`, `_docs/language/01-overview-and-declarations.md` |

## 実装者向け早見

- PB57 は、`--coverage` のビルドでも簡約・ループ融合・追記の置き換え（PS01）を有効にしましたが、カバレッジが実行回数を数える関数（ルートパッケージの関数とラムダ）は対象外にしました。`simplify::Options::keeps` が `coverage::counted` の関数を書き換えず、ほかの関数へも展開しません。
- 対象外にした理由は、カウンタの持ち方です。`coverage::plan` は、簡約前のモジュールの式の位置（`Span`）と種類から領域の表を作り、エミッタは式を出力するときに同じ位置で表を引いてカウンタを加算します。簡約や融合が式を消すと、その領域のカウンタも出力されません。
- 領域の開始を表すノードを型付き AST に置き、簡約と融合がそのノードを「消せないが、順序を入れ替えてよい処理」として扱うと、計測対象の関数も書き換えられます。

## 目的

1. `tsuzuri test --coverage` の `-O1`〜`-O3` で、計測対象の関数のパイプラインとラムダ呼び出しが、`--coverage` なしのランナーと同じように簡約・融合されるようにする。
2. LCOV の出力（関数と行の実行回数）を、`-O0` と一致させたまま保つ。

## 現状と計測

- 再現: ルートパッケージに `xs |> Array.filter f |> Array.map g |> Array.fold h 0` を書き、`tsuzuri test --coverage out.info -O3` でビルドすると、IR に `Array.filter`・`Array.map` の呼び出しが残る（PB57・PB58 の実装報告。このチケットの起票時には再実行していない）。
- 書き換えを止めている箇所は、次の 4 つである。
  - `src/llvm_simplify.rs` の `Options::keeps` と、それを呼ぶ 3 か所（関数の書き換え、展開の候補、名前付き関数の展開）
  - `src/fusion_law.rs` の `run` と `can_expand_fn`
  - `src/llvm_accumulate.rs` の `run`
- カウンタの加算は、`src/llvm/emitter_expr.rs` の `cover`（分岐・ループ・`match` の分岐・`try` のハンドラ・短絡評価・早期脱出の後の文）、`cover_body`（関数の本体）、`cover_call`（展開された呼び出し）が出力する。加算の命令は `atomicrmw add … monotonic` である。
- 領域の種類は `coverage::RegionKind` の 8 種類である。関数の本体（`Body`）のキーは、本体の位置と関数の位置の組である（GB24）。
- PB57 は、複製したノードから書かれた位置を求める表（`src/inlined.rs` の `Inlined::written`・`origin`）を追加した。複製された式の位置から領域を引くことは、この表で可能になっている。残る問題は、書き換えで消える領域（ラムダの即時適用で消える `Body`、既知コンストラクタの `match` で消える `Arm`、融合で消えるループの `Loop`）のカウンタである。
- 影響するビルドの実行時間は計測していない（未確認）。

## 決定事項（案）

- **D1（カウンタの表現。要承認）**: 領域の開始を表す式を `TypedExprKind` に追加する案を推奨する。`--coverage` のビルドだけで、`coverage::plan` の直後に、計測対象の関数の本体へ挿入する。`--coverage` なしのビルドでは作られないので、既存の出力は変わらない。
  - 別案: 型付き AST を変えずに、書き換えの規則ごとに「消えた領域」を残った式の側の表へ移す。規則が増えるたびに移し忘れが起こりうるため、推奨しない。
- **D2（簡約と融合での扱い）**: カウンタの加算は、値を返さず、トラップせず、互いに順序を入れ替えても結果が変わらない。簡約と融合は、この式を副作用のない式と同じように移動できるが、削除・複製・実行回数の変更はできないものとして扱う。

## 変えてはいけない意味

- LCOV の出力（`FNDA`・`DA`・`FNF`・`FNH`・`LF`・`LH`）と、標準出力のカバレッジの要約が、`-O0`・`-O1`・`-O3` で一致する。
- トラップした場合の実行回数を変えない。融合は、段ごとの実行を要素ごとの実行へ変えるので、パイプラインの途中でトラップすると、`-O0` で実行済みだった前の段のカウンタの値と異なる可能性がある。失敗したテストはカウンタを書き出さない（G18 の決定事項 D12）が、`Domain.run` でトラップを捕捉して合格したテストの実行回数は集計される。この場合に値が変わらないことを確認し、変わる場合は、トラップしうるパイプラインを融合しない。
- `--coverage` なしのビルドの IR を変えない。
- カバレッジが実行回数を数えない関数（標準ライブラリ、依存パッケージ）の扱いを変えない。

## 進め方

### Phase 1: カウンタのノード化（D1 の承認後）
- 領域の開始を表す式を追加し、`coverage::plan` が作る領域と 1 対 1 で挿入する。エミッタの `cover`・`cover_body`・`cover_call` の計測対象の関数の経路を、この式の出力に置き換える。
- この時点では `Options::keeps` を残し、`tests/coverage.rs` の全件が期待値を変更せずに通過することを確認する。

### Phase 2: 簡約・融合・追記の置き換え
- 簡約の規則と融合則に D2 の扱いを追加し、`Options::keeps` を削除する。
- 展開で複製された本体のカウンタが、複製の数だけ加算されること（`half` が 2 か所へ展開された場合の合計が `-O0` と同じになること）を検査する。

## テスト計画

- `cargo nextest run --locked --test suite_tooling -E 'test(/coverage::/)'`
- `cargo nextest run --locked --test suite_codegen --test suite_stdlib`
- `node tests/features.mjs target/debug/tsuzuri fusion_traps fusion_order`

## 受け入れ条件

- [x] `tsuzuri test --coverage out.info -O3` で、`xs |> Array.filter f |> Array.map g |> Array.fold h 0` を持つルートパッケージの関数の IR に、`Array.filter`・`Array.map`・`Array.fold` の呼び出しと中間配列の確保が残らない。
- [x] `tests/coverage.rs` の `coverage_counts_pipelines_and_small_functions_that_the_passes_leave_alone` が、期待する LCOV の出力を変更せずに `-O0`・`-O1`・`-O3` で通過する（テスト名は、動作に合わせて変更してよい）。
- [x] ラムダの即時適用、既知コンストラクタの `match`、短絡評価、早期 `return`、`try` を含む関数で、`-O0` と `-O3` の LCOV の出力が一致するテストがある。
- [x] `--coverage` なしの `--emit llvm` の出力が、変更の前後で一致する。
- [x] 上のパイプラインを 1,000,000 要素で実行するテストの、`--coverage -O3` の命令数の変更前後の値が、このチケットに記録されている。

## 実装と計測（2027-01-02）

### 実装の要約

- **D1 採用**: `src/check.rs` に `TypedExprKind::CoverageCounter(usize)`（型 `Type::Unit`）を追加し、`src/coverage.rs::insert_counters` が `--coverage` ビルドでのみ `coverage::plan` の直後に計測対象関数（`coverage::counted`）の 8 種すべての領域（`Body`・`Then`・`Else`・`Arm`・`Loop`・`Handler`・`ShortCircuit`・`Continuation`）へ 1 対 1 で挿入する。`src/llvm/emitter_expr.rs` は `CoverageCounter(region)` を直接 `atomicrmw add ... monotonic` に出力し、旧 `cover`・`cover_body`・`llvm_ce_inline` の `$cover.body.` 経路を削除した。
- **D2 採用**:
  - `src/effects.rs`（`FusionEffects`）では `CoverageCounter` を副作用・トラップ・ヒープ確保なしのノードとして扱い、`src/llvm_simplify.rs`・`src/fusion_law.rs`・`src/llvm_tail_scratch.rs` の DCE や純粋破棄判定には含めないことで、カウンタの削除や再評価を防いだ。
  - `src/fusion_law.rs` では `p_counted` / `c_counted` を検出し、カウンタを含む生成側（プロデューサ）の view・長さ書き換え・早期脱出・2 パス `filter` を禁止し、さらに生成側（プロデューサ）または消費側（コンシューマ）がトラップしうる場合（`Domain.run` で捕捉される途中トラップなど）は融合を抑止して `-O0` と一致する LCOV カウントを維持する。
  - `src/llvm_simplify.rs`・`src/fusion_law.rs`・`src/llvm_accumulate.rs` から `Options::keeps` を削除した。
- **仕様書の同期**: `_docs/language/01-overview-and-declarations.md` の `TSUZURI_SIMPLIFY` と `--coverage` に関する説明を更新した。

### 計測結果（1,000,000 要素パイプライン、`tsuzuri test --coverage -O3`、macOS arm64、5 回実行中央値）

対象関数:

```tsuzuri
def run_pipe :: ref [i64] -> i64 = \xs ->
    xs
    |> Array.filter (\v -> v % 2 == 0)
    |> Array.map (\v -> v / 2)
    |> Array.fold (\acc v -> Int.wrapping_add acc v) 0
```

| 条件 | 実行命令数（中央値） | 実行命令数（最小〜最大） | ピーク RSS（中央値） | LCOV 一致 | `run_pipe` IR |
| --- | ---: | ---: | ---: | --- | --- |
| 変更前相当（`TSUZURI_SIMPLIFY=off`） | 37,021,951 | 36,958,708〜37,145,754 | 20.03 MiB | 基準 | 未融合（`Array.filter`/`Array.map`/`Array.fold`・中間配列あり） |
| 変更後（PB61 既定、`TSUZURI_SIMPLIFY=on`） | 25,293,931 | 25,276,554〜25,411,981 | 9.22 MiB | 完全一致 | 1 ループへ完全融合（中間確保 0、`atomicrmw add` 4 か所） |
| 変化率 | -31.7% | — | -54.0% | — | — |

- `--coverage` なしの `tsuzuri build examples/functional --emit llvm -O3`: 変更前後で 378,445 バイト完全一致（`cmp -s` 差分なし）。
- 検証: `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo nextest run --locked --test suite_tooling -E 'test(/coverage::/)'`、`cargo nextest run --locked --test suite_codegen --test suite_stdlib`、`node tests/features.mjs target/debug/tsuzuri fusion_traps fusion_order` をすべて通過。

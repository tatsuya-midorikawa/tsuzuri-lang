# GE18: パイプライン経由の関数値呼び出し（`n |> f`）と直接呼び出し（`f n`）の `@no_alloc` エフェクト判定の一致化

| 項目 | 内容 |
| --- | --- |
| ID | GE18 |
| 分類 | 不具合（エフェクト検査の一貫性。`@no_alloc` 関数内におけるパイプライン呼び出しと直接呼び出しの判定不一致の解消） |
| 優先度 | P2（同値な 2 つの記述 `\f n -> n \|> f` と `\f n -> f n` で `@no_alloc` の `E1031` 合否が食い違う不整合を解消する） |
| 規模 | S |
| 依存 | – |
| 後続 | [PW33](../_perfs/PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-N14）・[PR75](../_perfs/_completed/PR75-pipe-to-function-value-expression.md)・[A20](_completed/A20-effect-summary-and-checked-attributes.md) |
| 親 | [PW33](../_perfs/PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 担当提案 ID | FP-N14 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（AGENTS.md「等価な組み込み・演算子形式が意図せず異なる経路を選んではならない」および PR75 の仕様整合修正） |
| 主な影響ファイル | `src/effects.rs`, `src/check.rs`, `src/llvm/emitter_expr.rs`, `tests/suite_types.rs`, `docs/language/03-types-and-memory.md` |

## 実装者向け早見

- `@no_alloc` が付与された関数内で、関数型引数 `f` に対する直接適用 `f n` は受理される一方、パイプ演算子を用いた `n |> f` が `E1031` で拒否される不一致を解消します（FP-N14）。
- コード生成で実際にヒープ確保が発生しない 1 引数パイプ適用ではエフェクト検査でも確保なしと判定し、逆に部分適用環境やキャプチャ複製で実際に確保が発生するケースでは両形式とも一貫して `E1031` を報告するよう揃えます。

## 目的

1. パイプ演算子 `x |> f`（および多引数パイプ `x |> g a`）の `@no_alloc`・`@no_copy`・`pure def` エフェクト判定を、等価な評価順の直接呼び出しおよび実際のコード生成での確保有無と一致させる。

## 現状と計測

- PR75 で関数値式を右辺に持つパイプの分類が整理された後も、`src/effects.rs` における `Pipe` ノード（または脱糖後の関数値呼び出し経路）の確保エフェクト判定と直接呼び出し `Call` の確保エフェクト判定に差が残っており、`\f n -> n |> f` のみが `E1031` となる。

## 変えてはいけない意味

- 最適化レベル（`-O0`〜`-O3`）によって `@no_alloc`（`E1031`）・`pure def`（`E1029`）・`@no_copy` の静的検査の合否が変化してはならない（GA29 D2 の不変条件）。
- パイプ演算子の左辺先行の評価順序を変えないこと。
- 実際に `-O0` コード生成でクロージャ環境やキャプチャ複製のヒープ確保が発生する式に対して、`E1031` を見逃さないこと。

## 設計

- `src/effects.rs` でパイプ経由の関数値呼び出しと直接の関数値呼び出しが参照する確保判定ロジックを単一のヘルパへ統合し、`src/llvm/emitter_expr.rs` が `-O0` を含む全レベルで確保なしに直接アダプタ呼び出しできる条件と厳密に一致させる。

## 進め方

### Phase 1: エフェクト判定とコード生成の照合・統一
- `src/effects.rs` の関数値適用・パイプ適用の `Effect::Alloc` 付与箇所を特定し、1 引数および飽和パイプ呼び出しで確保が発生しない経路を直接呼び出しと同一判定に揃える。
- 必要に応じて `docs/language/03-types-and-memory.md` の `@no_alloc` 記述を確認・同期する。

## テスト計画

- `cargo nextest run --locked --test suite_types`（`@no_alloc` での `f n` と `n |> f`、多引数パイプ、確保を伴う部分適用パイプの双方のテストを追加し、`--allocator counting` で実行時確保 0 回を検証する）

## 受け入れ条件

- [ ] `@no_alloc` 関数内で `\f n -> n |> f` と `\f n -> f n` の検査結果が一致し、受理されるケースでは `-O0`・`-O3` ともに実行時のヒープ確保回数が 0 回である。
- [ ] 実際にヒープ確保を伴うパイプ部分適用では引き続き `E1031` が報告される。

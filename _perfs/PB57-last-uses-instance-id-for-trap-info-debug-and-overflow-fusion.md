# PB57: `LastUses` キーの展開インスタンス ID 拡張による `--trap-info`・`--coverage`・`--overflow-report`・`-g` での簡約・融合・インプレース更新の有効化

| 項目 | 内容 |
| --- | --- |
| ID | PB57 |
| 分類 | ビルド条件・フロントエンド最適化（`tsuzuri run` 既定 `--trap-info`、テスト既定 `--overflow-report`、`--coverage`、および `-g` における最適化無効化の解消） |
| 優先度 | P1（`tsuzuri run` の既定命令数比幾何平均 2.27 → 1.96、`-g` の 2.33 → 1.96 を解消し、`PB58` の `tsuzuri test` 高速化の前提基盤となる） |
| 規模 | L |
| 依存 | – |
| 後続 | [PW35](PW35-wave35-build-mode-optimization-parity-and-thinlto-cgu-placement.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-B01、FP-B02、FP-B04、FP-C25）・[PR70](_completed/PR70-typed-ir-simplifier-inlining-and-case-of-known-constructor.md)・[PR64](_completed/PR64-in-place-owned-parameter-result-abi.md) |
| 親 | [PW35](PW35-wave35-build-mode-optimization-parity-and-thinlto-cgu-placement.md) |
| 担当提案 ID | FP-B01, FP-B02, FP-B04, FP-C25 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（トラップ報告位置・カバレッジ位置・オーバーフロー報告位置・DWARF デバッグ表示精度を現行どおり維持した内部表現とパスの拡張） |
| 主な影響ファイル | `src/last_use.rs`, `src/llvm_simplify.rs`, `src/fusion_law.rs`, `src/llvm_inplace.rs`, `src/llvm_debug.rs`, `src/driver.rs`, `tests/overflow_report.mjs`, `tests/debug_info.mjs` |

## 実装者向け早見

- PR70 D8 で保留されていた「インライン展開後の AST ノードに呼び出し元のトラップ位置を引き継ぐと、`Span` のみをキーとする `LastUses` が衝突してムーブがディープコピーへ劣化する」問題を、`LastUses` のキーを **`(Span, InlinedInstanceId)` の組**へ拡張することで根本解決します（FP-C25、FP-B01）。
- この基盤の上で、`--trap-info`（`tsuzuri run` 既定、FP-B01）、`--overflow-report`（`tsuzuri test` 既定）および `--coverage`（FP-B04）、さらに DWARF `inlinedAt` と引数ポインタ `dbg.declare` を備えた `-g` ビルド（FP-B02）のすべてで、簡約パス・ループ融合・インプレース更新規約を有効化します。

## 目的

1. 同一関数が複数箇所へインライン展開された際、あるいは呼び出し元のトラップ位置を引き継いだ際に `LastUses` の最終使用ムーブ判定が衝突・退化しないようにする。
2. `tsuzuri run`（`--trap-info`）で標準ライブラリパイプラインが単一ループへ融合されるようにする（例: `reduce/pipeline-fold` の命令数比 `3.05〜3.07 → 同等`、`weighted/filter-map-sum` の `6.37〜6.44 → 同等`）。
3. `--overflow-report`・`--coverage`・`-g` 指定時も `-O1`〜`-O3` で簡約・融合・インプレース更新が動作するようにする（例: `-g` での `state-builder/state-ce` 命令数比 `12.69〜12.71 → 同等`、`state/rec` `6.39 → 同等`）。

## 現状と計測

- `src/llvm_simplify.rs:445-447` と `src/fusion_law.rs:406-408` は `--trap-info` 下で `inherits_trap_span` 関数を展開せず、`src/llvm.rs:3239-3247` と `src/driver.rs:5261-5280` は `-g`・`--coverage`・`--overflow-report` で簡約と融合を無効化している。
- 結果として `--trap-info` では 2 倍以上のバリアント数が 59 → 76 件、`-g` では 78 件に増えている。

## 変えてはいけない意味

- `--trap-info`・`--overflow-report` で報告されるトラップのファイル名・行・列番号・トラップ種別が現行出力から 1 文字も変化しないこと。
- `--coverage` の行・分岐カバレッジ集計位置が変わらないこと。
- `-g` ビルドで LLDB／GDB 上のブレークポイント停止行・バックトレース・引数／ローカル変数表示（`tests/debug_info.mjs`・`tests/debugger.mjs`）を損なわないこと。

## 進め方

### Phase 1: `(Span, InlinedInstanceId)` キー化と `--trap-info` での簡約・融合解禁（FP-C25、FP-B01）
- 型付き AST の展開ノード（または展開境界ラッパ）に一意の展開インスタンス ID と継承トラップ位置を保持させ、`src/last_use.rs` のルックアップキーを `(Span, InstanceId)` に拡張する。
- `llvm_simplify.rs` と `fusion_law.rs` で `--trap-info` 時も `inherits_trap_span` 関数の展開と融合を有効化し、展開内トラップが呼び出し元 `Span` を報告することを検証する。

### Phase 2: `--overflow-report`・`--coverage` での簡約・融合解禁（FP-B04）
- 展開後の算術演算およびカバレッジサイトが元のソース位置を保持したまま簡約・融合を通過するようにし、`tests/overflow_report.mjs` とカバレッジスイートで位置一致を検証する。

### Phase 3: `-g` での DWARF `inlinedAt` 付与とインプレース更新 `dbg.declare` 対応（FP-B02）
- 簡約・融合でインライン展開された式に DWARF `inlinedAt` スコープチェインを出力し、`llvm_inplace.rs` で昇格ポインタ引数に対する `dbg.declare` を出力して `-g -O3` で両最適化を有効化する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`
- `node tests/overflow_report.mjs target/debug/tsuzuri`
- `node tests/debug_info.mjs target/debug/tsuzuri`
- `node tests/debugger_static.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `--trap-info` での `reduce/pipeline-fold`・`weighted/filter-map-sum`・`find/map-exists` の命令数比が既定 `-O3` と同水準になり、トラップ位置テストが全件一致する。
- [ ] `--overflow-report` と `--coverage` でオーバーフロー報告位置・カバレッジ結果を変えずに融合が有効になる。
- [ ] `-g -O3` で `hof/compose5`・`state-builder/state-ce`・`state/rec` の命令数比が既定 `-O3` と同水準になり、`debug_info.mjs` が通過する。

# GE19: `--report fusion` の新設、`--report specialization` の予算外対象外理由出力、および内部最適化上限到達の一覧通知

| 項目 | 内容 |
| --- | --- |
| ID | GE19 |
| 分類 | 機能（コンパイラ診断レポート。ループ融合不成立理由・特殊化対象外理由・内部最適化予算上限到達の可視化） |
| 優先度 | P1（後続 Wave のループ融合・特殊化・大規模関数の性能改善とデグレ調査で、最適化不成立の原因を即座に特定する基盤となる） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW33](../_perfs/PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-N07、FP-N09、FP-M08、FP-M09）・[PR73](../_perfs/_completed/PR73-per-function-specialization-budget-and-refusal-report.md) |
| 親 | [PW33](../_perfs/PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md) |
| 担当提案 ID | FP-N07, FP-N09（および FP-M08・FP-M09 のレポート通知部） |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 要承認（CLI `--report` の受け付け値拡張を伴うため、出力形式を確認し `docs/language`・`tsuzuri-docs`・`check-cli-docs.mjs` を同一 PR で更新する） |
| 主な影響ファイル | `src/driver.rs`, `src/main.rs`, `src/specialization_report.rs`, `src/fusion_law.rs`, `src/call_specialization.rs`, `src/last_use.rs`, `src/ranges.rs`, `src/ranges_entry.rs`, `src/self_tail.rs`, `src/llvm_recursive.rs`, `src/llvm_simplify.rs`, `docs/language/07-tooling-and-cli.md` |

## 実装者向け早見

- PR73 で導入された `tsuzuri check --report specialization` はコールバック特殊化の予算上限到達を報告しますが、ループ融合が不成立となった理由を調べる手段がなく、また特殊化でも `BorrowOperand`（`own` なし読み取りコールバック）やエスケープ判定による対象外が出力されません（FP-N07）。
- さらに `last_use`（100,000 ステップ）、範囲解析、自己末尾再帰走査、セル再利用（4,000 IR 行）、簡約パスのラムダ生成数・インライン上限、ループ融合ラウンド数の内部予算上限に到達して最適化が打ち切られても通知が出ません（FP-N09、FP-M08、FP-M09）。
- `--report fusion` および `--report budgets`（または `--report all`）を追加し、`--report specialization` に予算外の対象外理由を拡充します。

## 目的

1. パイプラインや `for` 走査がループ融合されなかった箇所と拒否条件（エフェクト `E3`〜`E5`、エイリアス `E6`、複数回参照 `E1`、`Drop` 要素 `E2`、未対応コンシューマ／プロデューサなど）を `--report fusion` で一覧出力できるようにする。
2. `--report specialization` に、予算打ち切りだけでなく `BorrowOperand` や内側ラムダキャプチャ・エスケープによる特殊化対象外理由を出力する。
3. 内部最適化パスの固定予算上限に到達してフォールバックが発生した関数名・パス名・上限値・実測値を `--report` で出力できるようにする。

## 現状と計測

- `src/specialization_report.rs` は `call_specialization.rs` の予算超過のみを記録しており、`src/llvm/emitter_expr.rs:7962-7964` の `BorrowOperand` 除外（`table/read-capture` で 13,000 倍超の速度差を生んだ原因）は出力されない。
- `src/last_use.rs:20`（`BUDGET = 100_000`）、`src/ranges_entry.rs:23-25`（モジュール 8,000,000 ノード・関数 1,024 か所）、`src/ranges.rs:22`（65,536 ノード）、`src/self_tail.rs`（1,000,000 ノード）、`src/llvm_recursive.rs:1949`（`MAX_REUSE_IR_LINES = 4,000`）、`src/llvm_simplify.rs`（4,096 ラムダ・256 ノード上限）、`src/fusion_law.rs`（8 回 × 12 ラウンド）はいずれも超過時に無通知で最適化を打ち切る。

## 変えてはいけない意味

- `--report` 未指定時の通常ビルド・`tsuzuri check` のコンパイル速度、生成 IR、および既存の警告・エラー出力を変えないこと（レポート収集は `--report` 指定時のみ有効化する）。
- JSON 出力モード（`--json`）との組み合わせでも構造化された決定的な順序（ファイル名・行・列順）で出力すること。

## 進め方

### Phase 1: `--report specialization` の対象外理由拡充と `--report fusion` の実装
- `src/fusion_law.rs` に `--report fusion` 有効時のみ動作する拒否理由トレースを追加し、プロデューサ候補とコンシューマ候補の位置および最初に不成立となった条件コードを収集する。
- `src/specialization_report.rs` に `BorrowOperand`・エスケープ・再帰制限などの非予算除外理由を追加する。

### Phase 2: 内部最適化予算上限到達レポート（`--report budgets`）と CLI ドキュメント同期
- `last_use`・`ranges`・`ranges_entry`・`self_tail`・`llvm_recursive`・`llvm_simplify`・`fusion_law` の上限到達イベントを収集して一覧出力する。
- `docs/language/07-tooling-and-cli.md` を更新して `node scripts/gen-docs.mjs` と `node scripts/check-cli-docs.mjs` を通過させる。

## テスト計画

- `cargo nextest run --locked --test suite_tooling`
- `node scripts/check-cli-docs.mjs`
- `node scripts/gen-docs.mjs --check`

## 受け入れ条件

- [ ] `tsuzuri check --report fusion` が非融合パイプラインの位置と該当条件を決定的な順序で出力する。
- [ ] `tsuzuri check --report specialization` が `own` なしコールバック（`BorrowOperand`）およびエスケープによる対象外理由を出力する。
- [ ] 各内部予算上限に到達したテストケースで、到達した関数名・パス名・上限値がレポートに出力される。
- [ ] `--report` 未指定時のビルド時間と既存テスト出力が変化せず、`check-cli-docs.mjs` が通過する。

# PW36: Wave 36: クロージャ特殊化・スタック環境配置の拡張と大サイズ・共用体ラップ状態のインプレース引き渡し（フェーズ 3：5 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW36 |
| 分類 | Wave（実装単位の親チケット。[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 3：高階抽象の完全脱仮想化と値状態のゼロコピー遷移） |
| 優先度 | P1（レコード／共用体格納クロージャ・合成関数・ローカル関数束縛の特殊化、再帰／Windows スタック昇格、および 64 B 超状態・`Result` ラップ状態・レコード再構築のインプレース引き渡しを実現する） |
| 規模 | XL（子チケット 5 件：`PS06` L・`PS07` M・`PM37` M・`PM38` L・`PM39` M。対象提案 30 件） |
| 依存 | ([PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md)), ([PW35](PW35-wave35-build-mode-optimization-parity-and-thinlto-cgu-placement.md)), [PS06](PS06-wrapped-dynamic-record-and-stdlib-function-value-specialization.md), [PS07](PS07-ast-weighted-specialization-budget-simplify-fixpoint-and-rec-fusion.md), [PM37](PM37-recursive-transitive-and-win64-stack-closure-and-buffer-promotion.md), [PM38](PM38-in-place-state-handoff-for-fold-union-results-and-reconstructed-slots.md), [PM39](PM39-small-aggregate-phi-scalarization-union-forwarding-and-static-drops.md) |
| 後続 | [PW37](PW37-wave37-small-allocator-noalias-and-stream-fusion-expansion.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)・[PW06](PW06-wave6-ownership-lowering-static-drops-and-in-place-handoff.md)・[PR55](PR55-generic-pipeline-callback-specialization-and-uncurried-apply.md)・[PR63](PR63-owned-aggregate-slot-forwarding-within-functions.md)・[PR64](PR64-in-place-owned-parameter-result-abi.md) |
| 子チケット | PS06, PS07, PM37, PM38, PM39 |
| 状態 | done（2027-01-01） |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 3 に基づき起票。HEAD `cc81dddd`） |
| 承認 | 一部要承認（`PM38` 内の FP-F05：32 B 超 `Copy` レコードへの `llvm_inplace` 対象拡大のみ D-75 実測比較に基づき要承認。その他 29 提案は承認不要） |
| 主な影響ファイル | `src/call_specialization.rs`, `src/llvm_simplify.rs`, `src/llvm_escape.rs`, `src/llvm_frame.rs`, `src/llvm_inplace.rs`, `src/llvm_forward.rs`, `src/llvm_drop_plan.rs`, `src/llvm/emitter_expr.rs` |

## 実装者向け早見

- このチケットは **Wave 36（フェーズ 3：クロージャ抽象と不変状態引き回しのオーバーヘッド除去）** の親チケットです。
- Wave 34 の `PS05` で導入した多引数・借用コールバック特殊化をさらに推し進め、関数値がレコードフィールド・共用体・分岐・合成演算子・ローカル変数を経由しても直接呼び出しと融合へ到達させるとともに（`PS06`・`PS07`）、エスケープ解析のスタック昇格拡大（`PM37`）および `fold`・`Result<S, E>`・全フィールド再構築・小複合型 SSA `phi` のゼロコピー状態遷移（`PM38`・`PM39`）を完成させます。

## 目的

1. `state-inline/fold-with`（1.88 倍 → 同等）・`state-result/result`（2.09 倍 → 同等）・`records/*`・`hof/compose5` を手続き型のインプレース更新／直接呼び出しと同等にする。
2. ヘルパ関数分割や 1,600 式超の大関数でも特殊化・簡約・`last_use`・融合が途切れないようにする。
3. 再帰関数内・ネストラムダ・Windows 固定フレームでの不要な環境／小バッファヒープ確保を除去する。

## 着手条件と停止条件

- **着手条件**: `PS05`（Wave 34）完了後に `PS06` を着手するのが最も手戻りが少ない。`PM37`・`PM38`・`PM39` は独立して着手可能。
- **停止条件**: `PM37` の Windows スタック環境配置は必ずエントリブロックの固定 4,096 B フレーム予算内に限定し（ループ内動的 `alloca` は禁止）、`tests/windows.mjs`（または `ci:windows`）で `_chkstk` 問題が起きないことを確認する。`PM38` の FP-F04 は元ローカル変数の全フィールド（`Copy` を含む）が完全未参照であることを必須条件とする。

## 子チケット一覧

| ID | 領域 | 内容 | 担当提案 ID | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- | --- |
| [PS06](PS06-wrapped-dynamic-record-and-stdlib-function-value-specialization.md) | クロージャ特殊化 | 共用体／レコード格納クロージャ、関数合成 `>>`、分岐関数選択、変数経由 std 渡し、`IO` 高階特殊化 | FP-C04〜C09, FP-C11, FP-C22, FP-C23 | P1 | L | 不要 |
| [PS07](PS07-ast-weighted-specialization-budget-simplify-fixpoint-and-rec-fusion.md) | パス連携・スケーリング | AST 重み付き特殊化予算、簡約→末尾再帰→融合再適用、再帰内融合、大関数 `last_use` 線形化 | FP-C12, FP-C21, FP-C24, FP-D14, FP-M08, FP-M09 | P2 | M | 不要 |
| [PM37](PM37-recursive-transitive-and-win64-stack-closure-and-buffer-promotion.md) | エスケープ・スタック昇格 | 推移キャプチャ・再帰フレーム完結・Windows 固定枠でのクロージャ環境と一時小バッファのスタック配置 | FP-C10, FP-L08 | P1 | M | 不要 |
| [PM38](PM38-in-place-state-handoff-for-fold-union-results-and-reconstructed-slots.md) | インプレース状態遷移 | `fold` アキュムレータ、`Result`/`Maybe` ラップ状態、完全デッド変数のレコード再構築、複数引数/`sret` 直書き | FP-F01, FP-F02, FP-F04, FP-F05, FP-F06, FP-F07, FP-F08 | P1 | L | 一部要承認 |
| [PM39](PM39-small-aggregate-phi-scalarization-union-forwarding-and-static-drops.md) | 複合型 SSA・静的解放 | 32 B 以下複合型の SSA `phi` 合流、共用体・タプル転送、一時値・早期 `return` 静的ドロップ、エントリ `alloca` 集約 | FP-F03, FP-F09, FP-F10, FP-F11, FP-F13, FP-M01 | P1 | M | 不要 |

## 仕様・レーン構成（G70）

- **Lane 1（特殊化・簡約パイプライン）**: `PS06` → `PS07`（`src/call_specialization.rs`、`src/llvm_simplify.rs`、`src/last_use.rs`）
- **Lane 2（エスケープ・フレーム配置）**: `PM37`（`src/llvm_escape.rs`、`src/llvm_frame.rs`）
- **Lane 3（インプレース状態・スロット転送・ドロップ計画）**: `PM38` → `PM39`（`src/llvm_inplace.rs`、`src/llvm_forward.rs`、`src/llvm_drop_plan.rs`、`src/llvm/emitter_expr.rs`）

## 決定事項

- **D1（FP-F04 の完全デッド条件）**: レコードリテラル再構築のスロット再利用は、`Copy` フィールドを含む元の変数全体が以降どの経路でも一切読まれない場合に限定する。
- **D2（FP-F11 の重複除外）**: `Planner::repeat` で実装済みのループ先頭状態一致には手を加えず、式評価中の一時値と早期 `return` 経路の動的フラグ除去に集中する。

## 受け入れ条件

- [x] 子チケット 5 件すべてが完了して `_completed/` へ移動されている。
- [x] `state-inline/fold-with`（`-O3` 命令数・時間とも同等）・`hof/compose5`（同等）・`move/*`（0.00〜0.79 倍）・`stats/*`（1.02〜1.03 倍）・`wide/*`（0.45〜1.00 倍）・`state-result/result-rec`・`result-fold`（時間比 同等。命令数比はそれぞれ 1.27・1.60 倍）を `PW40-after` で確認し、非動的 `alloca` のエントリブロック集約を検証した。
- [x] ローカル T2（全 Rust テスト・対象 E2E スイート・`check-pr-ready.mjs`）を通過し、`ci:full`（Windows を含む）をバッチトレイン PR で検証する。

## 実装と検証（2027-01-01）

- 子チケット 5 件（`PS06`・`PS07`・`PM37`・`PM38`・`PM39`）をすべて実装・統合し、`_perfs/_completed/` へ移動した。
- `PM38` の `FP-F05`（32 B 超 `Copy` レコードへの `llvm_inplace` 対象拡大）は委任判断により採用・実装した。
- `PW40-after`（`docs/benchmarks.md`）で `table/read-capture` が 1,350〜1,358 倍 → 同等、`callback/param-direct` が 14.82〜14.84 倍 → 0.83 倍、`state-inline/fold-with` と `hof/compose5` が同等になったことを確認した。`state-result/result-rec`（命令数比 1.27 倍・時間比 同等）および `state-result/result-fold`（命令数比 1.60 倍・時間比 同等）は実行時間比 1.10 以下を満たす一方、命令数比は 1.10 を上回る残差がある。

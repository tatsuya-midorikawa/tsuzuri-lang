# PW42: Wave 42: ストリーム融合の残余パターン・捕捉束縛借用・線形コード生成時間とエフェクト検査（`@no_alloc`・`@no_trap`）・関数型診断表記の整合（7 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW42 |
| 分類 | Wave（実装単位の親チケット。Wave 33〜35 の実装・レビューで検出されたストリーム融合の残余パターン・捕捉束縛・コード生成計算量・トラップ網羅テストと、`@no_alloc`／`@no_trap` エフェクト検査および関数型 `E1003` 表記の一括編成） |
| 優先度 | P1（`@no_alloc` が受理した未知関数値の多引数呼び出しが実行時にクロージャを確保する唯一の未着手 P1 不具合 `GE21` を先頭で解消し、`@no_trap` の過剰拒否 `GE29`、ストリーム融合の未対応 4 形・捕捉余剰確保・トラップ網羅・長大 `let` 連鎖の非線形時間を `ci.yml` のみの高速スコープで完結させる） |
| 規模 | XL（子チケット 7 件：`GE21` M・`GE29` S・`GE30` S・`PS29` M・`PS26` M・`PB59` S・`GE27` S） |
| 依存 | ([PW41](../PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md)), [GE21](../../_features/_completed/GE21-no-alloc-verdict-for-function-value-calls-matches-runtime-allocations.md), [GE29](../../_features/_completed/GE29-vec-into-array-trap-fact-and-no-trap-callers.md), [GE30](../../_features/_completed/GE30-fusion-traps-suite-coverage-for-forall-skip-sub-tail-map2-zip.md), [PS29](PS29-borrowed-capture-bindings-for-fused-comprehensions-that-own-captures.md), [PS26](PS26-nested-map-chains-slice-producers-list-take-consumers-and-residual-loop-counters.md), [PB59](PB59-long-let-chain-fusion-codegen-time.md), [GE27](../../_features/_completed/GE27-e1003-displays-unflattened-function-types-distinctly.md) |
| 後続 | [PW43](PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md), [PW44](PW44-wave44-o0-default-simplify-typed-coverage-counters-and-inlined-debug-args.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)・[PW33](PW33-wave33-fp-benchmarks-fusion-reports-and-no-alloc-parity.md)・[PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md)・[PW37](PW37-wave37-small-allocator-noalias-and-stream-fusion-expansion.md)・[PW41](../PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 子チケット | GE21, GE29, GE30, PS29, PS26, PB59, GE27 |
| 状態 | done |
| 起票 | 2027-01-02（Wave 33〜35 実装・レビュー検出チケットの領域・CI スコープ別棚卸しに基づき起票） |
| 承認 | 一部要承認（`GE21` Phase 2 の未知関数値多引数呼び出しに対する `@no_alloc` 判定規則のみ、`std/`・`tests/`・`benchmarks/` での新規 `E1031` 件数計測値を添えて要承認。`GE21` Phase 1、`GE29`、`GE30`、`PS29`、`PS26`、`PB59`、`GE27` はすべて承認不要で先行着手可能） |
| 主な影響ファイル | `src/effects.rs`, `src/call_specialization.rs`, `src/fusion_law.rs`, `src/llvm_escape.rs`, `src/llvm_simplify.rs`, `src/llvm_bulk.rs`, `src/llvm.rs`, `src/llvm/emitter_expr.rs`, `src/optimization_report.rs`, `src/check.rs`, `std/List.tz`, `tests/effects_alloc.rs`, `tests/effects_higher_order.rs`, `tests/effects_trap.rs`, `tests/fusion_law.rs`, `tests/features.mjs`, `tests/fixtures/fusion_traps/Main.tz`, `tests/primitives.mjs`, `tests/anonymous_unions.rs`, `_docs/language/05-control-and-expressions.md`, `_docs/language/07-diagnostics.md`, `_docs/architecture/04-ownership-and-lowering.md` |

## 実装者向け早見

- Wave 33〜35（`PW33`〜`PW35`）で導入されたパイプライン `@no_alloc` 整合（`GE18`）・添字変換ビュー融合と残余トラップ検査ループ（`PS04`）・多引数クロージャ直接エントリ（`PS05`）・融合診断レポート（`GE19`）に対し、同じ `src/effects.rs`・`src/fusion_law.rs` 周辺に残っている **7 件**を、`ci.yml` のみで高速検証できる 1 つのバッチトレイン Wave としてまとめます。
- 作業は相互結合に沿った 3 系統で進めます。
  1. **エフェクト検査の健全性と上限付きビルダ整合（`GE29` → `GE21`）**:
     - 先に `GE29` で `Vec.__into_array` のトラップ有無を確定して `builtin_facts` と `std/List.tz` の上限付きビルダ終端を整理する。これにより、後続の `PS26` が `std/List.tz`（`List.take`）を触る際にも `@no_trap` 呼び出し元の `E1031` 回避策に縛られなくなる。
     - 続いて `GE21` で関数値の多引数呼び出し（`g a n` と `n |> g a`）および名前付き関数の局所別名（`let g = add`）に対する `@no_alloc` の判定を実行時の確保回数と一致させる。
  2. **ストリーム融合のトラップ網羅・捕捉束縛借用・残余 4 パターン・コード生成線形化（`GE30` → `PS29` → `PS26` → `PB59`）**:
     - `GE30` で `PS04` 既存の 6 パイプライン（`forall`・`skip`・`sub`・`tail`・`map2`・`zip`）の融合後トラップ実行検査と `--trap-info` 付き融合 IR 検査を先に固定し、後続の融合拡張に対する安全網を敷く。
     - `PS29` でデストラクタを持つ値を捕捉する内包表記の `cap_bindings` を移動から借用へ変え、`-O3` で増えていたヒープ確保と `owns_capture` 制限を解消する。
     - `PS26` で 3 段以上の入れ子 `Array.map`、スライス生成側（`Array.take k xs |> Array.map f`）、`List.take` 消費側、および残余ループの誘導変数共有を実装し、最後に `PB59` で数百〜2,000 段の `let` 連鎖における簡約・融合の走査回数を線形化して単体テストで固定する。
  3. **平坦化されない関数型の診断表記修正（`GE27`）**:
     - `PS05`・`GE21` と関連する `pure (i64 -> (i64 -> i64))` 等の結果が関数型である型の `Type::display_with` 表記を独立レーンで修正する。

## 目的

1. `@no_alloc` で受理された関数が native・`wasm32` の `-O0`・`-O3` いずれでも関数値呼び出しでヒープ確保せず、かつ直接呼び出しとパイプライン呼び出しの合否が完全に一致する状態にする（`GE21`）。
2. 上限付き `Vec` ビルダの `@no_trap` 整合（`GE29`）と融合後トラップ検査網羅（`GE30`）を確立した上で、捕捉内包表記の余剰確保（`PS29`）・入れ子 `Array.map`／スライス生成側／`List.take` 消費側／残余ループ 2 誘導変数（`PS26`）・長大 `let` 連鎖の非線形コンパイル時間（`PB59`）を解消する。
3. 平坦化されない関数型に対する `E1003` の `expected` と `found` が区別可能な表記になるようにする（`GE27`）。

## 着手条件と停止条件

- **着手条件**:
  - `GE29`・`GE30`・`PS29`・`PS26`・`PB59`・`GE27` および `GE21` Phase 1（再現テストと新規 `E1031` 件数計測）は承認不要で直ちに着手できる。
  - `PW41` と `src/llvm_bulk.rs`（`PS31` vs `GE29`）・`src/llvm_simplify.rs`（`PM44` vs `PB59`）が重なるため、`PW41` と同時進行する場合は別ブランチで進め、`PW41` マージ後にリベース統合する。
  - `GE21` Phase 2 は Phase 1 の発火件数表を提示して承認を確認した後に実装する。
- **停止条件**:
  - **S1**: `@no_alloc` または `@no_trap` で受理される関数が、native または `wasm32` の `-O0`／`-O3` のいずれかで実際にヒープ確保またはトラップを起こすケースが 1 件でも残る場合。
  - **S2**: ストリーム融合の拡張（`PS29`・`PS26`）によって、生成側・消費側のトラップ種別・位置・発生順、`Drop` の実行順、または `wasm32` の `WasmHeapFits` 検査が融合前と 1 件でも食い違った場合。
  - **S3**: 共有 CI にコンパイル時間や実行速度の合否しきい値を追加する変更が含まれた場合（`PB59` の回帰検査は `#[cfg(test)]` の決定的な走査回数カウンタで行う）。

## 子チケット一覧

| ID | 領域 | 内容 | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- |
| [GE21](../../_features/_completed/GE21-no-alloc-verdict-for-function-value-calls-matches-runtime-allocations.md) | エフェクト検査（`@no_alloc`） | 未知関数値の多引数呼び出し・パイプ適用・名前付き関数の局所別名に対する `@no_alloc` 判定と実行時確保の一致化 | P1 | M | 承認済み（2027-01-02、委任決定） |
| [GE29](../../_features/_completed/GE29-vec-into-array-trap-fact-and-no-trap-callers.md) | エフェクト検査（`@no_trap`） | `Vec.__into_array` のトラップ有無検証と `builtin_facts` 登録・`std/List.tz` 上限付きビルダ終端の見直し | P2 | S | 不要 |
| [GE30](../../_features/_completed/GE30-fusion-traps-suite-coverage-for-forall-skip-sub-tail-map2-zip.md) | 融合トラップ網羅テスト | `fusion_traps` スイートへの `forall`・`skip`・`sub`・`tail`・`map2`・`zip` 追加と `--trap-info` 融合 IR 検査 | P2 | S | 不要 |
| [PS29](PS29-borrowed-capture-bindings-for-fused-comprehensions-that-own-captures.md) | ストリーム融合・エスケープ解析 | デストラクタを持つ値を捕捉する内包表記の `cap_bindings` 借用化、`-O3` 余剰確保解消、`--report fusion` 理由整理 | P2 | M | 不要 |
| [PS26](PS26-nested-map-chains-slice-producers-list-take-consumers-and-residual-loop-counters.md) | ストリーム融合拡大 | 3 段以上の入れ子 `Array.map` 正規化、スライス生成側、`List.take` 消費側、および残余ループ誘導変数の 1 本化 | P2 | M | 不要 |
| [PB59](PB59-long-let-chain-fusion-codegen-time.md) | ビルド速度（簡約・融合） | 数百〜2,000 個の `let` 連鎖パイプラインにおける簡約・融合時間のプロファイル特定と線形化・走査回数単体テスト | P3 | S | 不要 |
| [GE27](../../_features/_completed/GE27-e1003-displays-unflattened-function-types-distinctly.md) | 型表示・診断メッセージ | 結果が修飾子なし関数型となる非平坦化関数型（`pure (i64 -> (i64 -> i64))`）の括弧付き区別表記 | P3 | S | 不要 |

## 仕様・レーン構成（G70）

本 Wave の全 7 件は `src/runtime/`・`vsc/`・プラットフォーム別ワークフローを変更しないため、プルリクエストの CI は **`ci.yml`（＋`docs.yml`・`repo-kb.yml`）のみ**で完結します。共有合成ホットスポット（`_docs/language.md`・`_docs/architecture.md`・`_features/README.md`・`_perfs/README.md`）は統合ブランチ末尾で 1 回だけ生成・更新します。

- **Lane 1（エフェクト検査・上限付きビルダ）**: `GE29` → `GE21`（`src/effects.rs` を共有するため直列；`src/call_specialization.rs`, `src/llvm_bulk.rs`, `src/llvm/emitter_expr.rs`, `std/List.tz`, `tests/effects_trap.rs`, `tests/effects_alloc.rs`, `tests/effects_higher_order.rs`）
- **Lane 2（ストリーム融合・トラップ網羅・線形コード生成時間）**: `GE30` → `PS29` → `PS26` → `PB59`（`src/fusion_law.rs`・`tests/fusion_law.rs`・`tests/fixtures/fusion_traps/Main.tz` を共有するため直列。`PS26` が `src/effects.rs` または `std/List.tz` を編集する場合は Lane 1 の `GE29` 完了コミットを取り込んでから実装する）
- **Lane 3（非平坦化関数型の診断表記）**: `GE27`（`src/check.rs`, `tests/anonymous_unions.rs` — Lane 1・Lane 2 とファイル非重複）

## 決定事項

- **D1（`ci.yml` 専用 Wave としての分離）**: クロスプラットフォーム `ci:full` を要するスタック予約・ツールチェーン・Windows ベンチマーク CI 案件（`PW45`）と分離することで、コンパイラ中核の融合・エフェクト修正を高速な Linux 並列シャードのみで反復検証できるようにする。
- **D2（`GE29` と `GE30` の先行配置）**: `PS26` で `List.take` コンシューマ融合とスライスプロデューサ融合を追加する前に、`GE29`（`Vec.__into_array` の `@no_trap` 整合）と `GE30`（既存 `PS04` 融合パイプラインのトラップ検査網羅）を先行コミットとし、設計制約とデグレ検出網を先に確定させる。

## テスト計画

- 各レーンでの対象テスト（`suite_types`・`suite_stdlib`・`suite_codegen`・`suite_frontend`、`tests/features.mjs` `fusion_traps` `fusion_order` `list_chunks`、`tests/primitives.mjs`、`tests/allocator.mjs`、`tests/wasm_heap.mjs`、`tests/benchmark_styles.mjs`）に加え、統合ブランチで T2 フル検証および `node scripts/check-pr-ready.mjs` を実行する。
- `PB59` の 250〜2,000 束縛プロファイル計測と `PS26` の 600 束縛 `--report budgets` 前後比較を静穏環境で記録する。

## 受け入れ条件

- [x] 全子チケット（`GE21`・`GE29`・`GE30`・`PS29`・`PS26`・`PB59`・`GE27`）が完了し、`_completed/` へ移動されている。
- [x] `@no_alloc`・`@no_trap` で受理される関数が native・`wasm32` の `-O0`・`-O3` 全構成でコントラクトどおり動作し、直接呼び出しとパイプライン呼び出しの判定不一致が 0 件である。
- [x] `PS26`・`PS29` の対象パイプラインで中間配列／余剰ヒープ確保が解消され、`fusion_traps`（`--trap-info` 有無の両構成）および `PB59` の走査回数線形性テストが通過する。
- [x] `_docs/language.md`・`_docs/architecture.md`（および必要な `tsuzuri-docs` ページ）が同期され、`node scripts/check-pr-ready.mjs`・全 Rust テスト・対象 Node スイートが通過する。

# PW44: Wave 44: ビルド・テスト・カバレッジ・最適化デバッグ条件（`-O0`・`tsuzuri test`・`--coverage`・`-g -O1`〜`-O3`）での簡約・融合・DWARF 引数表示の総仕上げ（3 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW44 |
| 分類 | Wave（実装単位の親チケット。Wave 35 `PB57`・`PB58` の後続として残された `-O0`／`tsuzuri test` 軽量簡約の既定化判断、`--coverage` カウンタの型付き AST ノード化による計測対象関数の融合解禁、および `-g -O1`〜`-O3` 展開フレームの DWARF 引数表示の一括編成） |
| 優先度 | P2（`-O0` スタイル命令数比の幾何平均 4.08→1.99 短縮とビルド時間のトレードオフに基づく既定動作の確定、`tsuzuri test --coverage -O1`〜`-O3` でルートパッケージ関数だけ簡約・融合されない非対称の解消、および最適化デバッグビルドでのインライン展開フレーム引数表示を `ci.yml` スコープ内で完結させる） |
| 規模 | L（子チケット 3 件：`GE35` M・`PB60` S・`PB61` M） |
| 依存 | ([PW41](../PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md)), ([PW42](PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md)), [GE35](../../_features/_completed/GE35-debug-parameters-of-inlined-frames-and-optimized-debug-test-runner.md), [PB60](PB60-o0-light-simplify-by-default-for-builds-and-test-runner.md), [PB61](PB61-coverage-counters-as-typed-ast-nodes-for-simplified-and-fused-bodies.md) |
| 後続 | [PW45](PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)・[PW35](PW35-wave35-build-mode-optimization-parity-and-thinlto-cgu-placement.md)・[PB57](PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md)・[PB58](PB58-o0-test-lightweight-simplify-size-fusion-and-thinlto-cgu-colocation.md) |
| 子チケット | GE35, PB60, PB61 |
| 状態 | done |
| 起票 | 2027-01-02（Wave 35 `PB57`・`PB58` の後続チケット 3 件が `src/llvm_simplify.rs`・`src/inlined.rs`・`src/test_runner.rs`・`_docs/language/01-overview-and-declarations.md` を密に共有するため、単一 Wave として起票） |
| 承認 | 一部要承認（`GE35` Phase 1 および `PB60` Phase 1 計測は承認不要。`PB60` D1〜D3 の `-O0`／`tsuzuri test` 既定切り替え範囲、`PB61` D1 の型付き AST カウンタノード追加、および `GE35` Phase 2 で `tsuzuri test -g -O1+` の簡約動作を変更する場合は要承認） |
| 主な影響ファイル | `src/llvm_simplify.rs`, `src/inlined.rs`, `src/llvm_debug.rs`, `src/coverage.rs`, `src/check.rs`, `src/fusion_law.rs`, `src/llvm_accumulate.rs`, `src/llvm/emitter_expr.rs`, `src/llvm.rs`, `src/driver.rs`, `src/test_runner.rs`, `src/main.rs`, `README.md`, `_docs/language/01-overview-and-declarations.md`, `_docs/architecture/04-ownership-and-lowering.md`, `tests/debug_info.rs`, `tests/debugger.mjs`, `tests/size.mjs`, `tests/overflow_report.mjs`, `tests/trap_locations.rs`, `tests/coverage.rs` |

## 実装者向け早見

- Wave 35（`PW35`：`PB57`・`PB58`）で `--trap-info`・`--overflow-report`・`-g`・`-Os`/`-Oz` の最適化共通化を着地させた際、設計承認または追加の内部表現拡張を要する残課題として切り出された **3 件（`GE35`・`PB60`・`PB61`）** を束ねる Wave です。
- 3 件とも `src/llvm_simplify.rs` と `_docs/language/01-overview-and-declarations.md`（さらに `src/inlined.rs`・`src/test_runner.rs`・`src/llvm/emitter_expr.rs`）を共有するため、承認不要の実装と計測を先行させながら 1 本のウォーム Worktree で順番に統合します。
  1. **`GE35`（`-g -O1`〜`-O3` 展開フレームの DWARF 引数表示と `test -g` ランナー整理）**:
     - Phase 1（承認不要）で `src/inlined.rs` の展開インスタンスに置換済み仮引数と実引数の対応を記録し、`-g -O1`〜`-O3` でインライン展開されたラムダ・標準ライブラリ関数のフレームにも `DILocalVariable`（`arg:` 付き）を出力する。あわせて Phase 2 で `tsuzuri test -g -O1+` の簡約有無を確認・決定する。
  2. **`PB60`（`-O0` ビルドと `tsuzuri test` における `Effort::Light` 既定化の計測判断と実装）**:
     - Phase 1（承認不要）で静穏環境の 4 指標（`run-build.mjs -O0`、`run-styles.mjs --opt O0`、`std/`・`examples/` の `tsuzuri test` 総時間、1 関数編集後の `-O0` CGU 再ビルド時間）を計測して D1（案 A：`test` のみ／案 B：`-O0` ビルド＋`test`／案 C：現行維持＋文書化）〜D3 の承認を仰ぎ、Phase 2 で承認案を反映する。
  3. **`PB61`（カバレッジカウンタの型付き AST ノード化と `--coverage -O1`〜`-O3` 簡約・融合）**:
     - D1 承認後、`--coverage` ビルド限定で領域開始カウンタノードを型付き AST に挿入し、LCOV の関数・行実行回数を `-O0` と完全一致させたまま `simplify::Options::keeps` によるルートパッケージ関数の簡約・融合抑止を撤廃する。

## 目的

1. 最適化付きデバッグビルド（`-g -O1`〜`-O3`）で、生成コードの最適化結果を一切損なわずに展開フレームの引数をデバッガ上で確認できるようにする（`GE35`）。
2. `-O0` ビルド時間（初回および 1 関数編集後の増分再ビルド）と `-O0`／`tsuzuri test` 実行時間の定量データに基づき、`Effort::Light` の既定適用範囲を確定・文書化する（`PB60`）。
3. `tsuzuri test --coverage -O1`〜`-O3` でも LCOV 出力を変えずにルートパッケージ関数のパイプライン簡約・ストリーム融合を有効化する（`PB61`）。

## 着手条件と停止条件

- **着手条件**:
  - `GE35` Phase 1 および `PB60` Phase 1（静穏環境での 4 項目実測）は承認不要で着手できる。
  - `PB60` Phase 2（D1〜D3）、`PB61` Phase 1〜2（D1）、および `GE35` Phase 2 で `test -g` の既定動作を変更する場合は、それぞれの承認確認後に実装する。
  - `PW41`（`PM44` の `src/llvm_simplify.rs`・`PS28` の `src/llvm_accumulate.rs`）および `PW42`（`src/fusion_law.rs`・`src/llvm_simplify.rs`）の後に着手するとマージ競合が発生しない。
- **停止条件**:
  - **S1**: `-g` の有無で `-O1`〜`-O3` の最適化結果（融合成立箇所・確保回数・計算結果・トラップ位置）が変化した場合、または `llvm-dwarfdump --verify` が失敗した場合（`GE35`）。
  - **S2**: `PB60` で `-O0 -g`／`tsuzuri test -g` の生成コードが変わった場合、またはトラップ位置・オーバーフローレポート・カバレッジ回数が簡約なし `-O0` と食い違った場合。
  - **S3**: `PB61` で `--coverage` なしビルドの生成 IR が 1 バイトでも変化した場合、または `-O0` と `-O3`（トラップ捕捉テストを含む）の LCOV 出力が不一致になった場合。

## 子チケット一覧

| ID | 領域 | 内容 | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- |
| [GE35](../../_features/_completed/GE35-debug-parameters-of-inlined-frames-and-optimized-debug-test-runner.md) | デバッグ情報（DWARF） | `-g -O1`〜`-O3` で簡約展開されたフレームの `DILocalVariable` 引数出力と `tsuzuri test -g -O1+` の簡約方針確定 | P3 | M | 承認済み（2027-01-02、委任決定） |
| [PB60](PB60-o0-light-simplify-by-default-for-builds-and-test-runner.md) | `-O0`／`test` ビルド・実行速度 | `TSUZURI_SIMPLIFY=light` を `-O0` ビルドおよび `tsuzuri test` の既定にするかの 4 指標計測・承認判断・実装 | P2 | S | 承認済み（2027-01-02、委任決定・案 A） |
| [PB61](PB61-coverage-counters-as-typed-ast-nodes-for-simplified-and-fused-bodies.md) | `--coverage` 簡約・融合 | カバレッジ領域カウンタの型付き AST ノード化による `tsuzuri test --coverage -O1`〜`-O3` 計測対象関数の簡約・融合 | P3 | M | 承認済み（2027-01-02、委任決定） |

## 仕様・レーン構成（G70）

3 件すべてが `src/llvm_simplify.rs` と `_docs/language/01-overview-and-declarations.md` を共有し、かつ `ci.yml`（＋`docs.yml`）のみで検証可能なため、**1 本のウォーム Worktree 上の直列レーン**で実装します。

- **Lane 1（ウォーム Worktree 直列）**: `GE35` → `PB60` → `PB61`（Phase 1 時点で `GE35` Phase 1 実装と `PB60` Phase 1 静穏計測を完了して `PB60` D1〜D3・`PB61` D1 の承認を一括確認し、続けて `PB60` Phase 2 → `PB61` を積み上げる）

## 決定事項

- **D1（承認事項の一括提示）**: `PB60`（D1〜D3）と `PB61`（D1）および `GE35` Phase 2 はいずれもビルドモード別の簡約適用ポリシーに関わるため、`PB60` Phase 1 の 4 指標実測値と `GE35` Phase 2 のデバッガ調査結果を揃えた上で 1 回の確認でまとめて承認を仰ぐ。

## テスト計画

- `suite_codegen`（`debug_info`）・`suite_tooling`（`coverage`）・`suite_numeric`、`node tests/debugger.mjs`、`node tests/debugger_static.mjs`、`node tests/debug_info.mjs`、`node tests/size.mjs`、`node tests/overflow_report.mjs`、`node tests/fast_backend.mjs`、`node tests/features.mjs`（`fusion_traps` `fusion_order`）、および統合ブランチでの T2 フル検証と `node scripts/check-pr-ready.mjs` を実行する。

## 受け入れ条件

- [x] 全子チケット（`GE35`・`PB60`・`PB61`）が完了し、`_completed/` へ移動されている。
- [x] `-g -O1`〜`-O3` で展開されたラムダ・標準ライブラリ関数のフレーム引数が DWARF／デバッガ検査を通過し、デバッグ情報を除いた `-O3` 命令列が不変である。
- [x] `PB60` の 4 計測値と承認案が記録され、採用案に応じた既定動作・`TSUZURI_SIMPLIFY=off` 退避・CLI／仕様書記載が一致している。
- [x] `tsuzuri test --coverage -O3` でルートパッケージ関数のパイプラインが簡約・融合され、`-O0`・`-O1`・`-O3` の LCOV 出力が一致し、`--coverage` なしの生成 IR が変更前後で一致する。
- [x] `node scripts/check-pr-ready.mjs`・ワークスペース全 Rust テスト・対象 Node スイートがすべて通過する。

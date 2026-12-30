# PW32: Wave 32: ストリーム融合の要素インスタンスエフェクト検査の補完・PR #408 標準ライブラリデグレ修正・完了済み付録整理・macOS CI 異常終了ログ監査（2 件＋条件付き調査 1 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW32 |
| 分類 | Wave（実装単位の親チケット。未着手残存チケット `GE12` の修正、検証中に発見した `main` デグレ修正 `GE16`、完了済みチケットの付録モデル 3 件の `_completed/` 整理、および `G64` の macOS CI ログ再監査） |
| 優先度 | P2（[PW31](PW31-wave31-direct-io-functions-borrowed-os-apis-and-stack-path-transcoding.md) 完了後に `_features/`・`_perfs/` に残存していた未着手チケット `GE12` を修正し、ローカル T2 全テスト検証で検出した PR `#408` の標準ライブラリデグレ 4 件を `GE16` として解消し、完了済みチケットの付録ファイル 3 件を `_completed/` へ収容するとともに、期限切れ前の `G64` crash report を記録する） |
| 規模 | S（子チケット `GE12` S・`GE16` S の計 2 件＋条件付き調査 `G64` S 1 件＋付録整理 3 件） |
| 依存 | [PW31](PW31-wave31-direct-io-functions-borrowed-os-apis-and-stack-path-transcoding.md), [GE12](../../_features/_completed/GE12-effects-expr-disjoint-skips-structural-and-interpolation-element-instances.md), [GE16](../../_features/_completed/GE16-stdlib-borrow-and-capability-ledger-regressions-after-slop-audit.md) |
| 後続 | – |
| 関連 | [PW05](PW05-wave5-package-distribution-and-target-conditional-sources.md)（`G64` 条件付き子チケット運用の前例）・[PW14](PW14-wave14-p1-optimizer-soundness-contracts-prove-and-const-eval.md)（`GC78`・`GE12` 起票元）・[G64](../../_features/G64-macos-test-process-heap-corruption-abort.md)・[G70](../../_features/_completed/G70-batch-train-workflow-and-ci-sharding.md) |
| 子チケット | GE12, GE16（条件付き `G64` は経路 C により締めくくり時に Wave 外へ維持） |
| 状態 | done |
| 起票 | 2026-12-30（`_features/`・`_perfs/` 残存チケット棚卸しおよび G70 バッチトレイン完遂依頼に基づき起票） |
| 承認 | 不要（既存言語仕様・`GC78` に沿ったストリーム融合前提検査の修正、既存 `GA27`・`GB52`・`E15` コントラクトの復元、付録ファイル整理、および調査記録の追記のみ） |
| 主な影響ファイル | `src/effects.rs`, `tests/fusion_law.rs`, `tests/fixtures/fusion_traps/Main.tz`, `tests/features.mjs`, `std/Iter.tz`, `std/SmallVec.tz`, `std/List.tz`, `tests/capabilities.rs`, `docs/architecture/04-ownership-and-lowering.md`, `docs/architecture.md`, `_features/G64-macos-test-process-heap-corruption-abort.md`, `_features/_completed/GE12-effects-expr-disjoint-skips-structural-and-interpolation-element-instances.md`, `_features/_completed/GE16-stdlib-borrow-and-capability-ledger-regressions-after-slop-audit.md`, `_features/_completed/GB53-appendix-model.md`, `_features/_completed/GD04-appendix-model.md`, `_perfs/_completed/PR77-appendix-model.md` |

## 実装者向け早見

- このチケットは **Wave 32（PW32）の親チケット**です。[PW31](PW31-wave31-direct-io-functions-borrowed-os-apis-and-stack-path-transcoding.md) 完了時点で `_features/`・`_perfs/` に残っていた未着手 `todo` チケット `GE12`、ローカル T2 全テスト実行で検出した `main`（PR `#408`）デグレ修正 `GE16`、条件付き `blocked` 調査 `G64`、および完了済みチケットの付録 3 件（`GB53-appendix-model.md`・`GD04-appendix-model.md`・`PR77-appendix-model.md`）を 1 本の G70 バッチトレインで処理します。
- 共有合成ホットスポット（`docs/architecture.md`・`_features/README.md`・`_perfs/README.md`・移動済みファイルへのリンク更新）はチケットコミットでは変更せず、統合ブランチ `train/all` の最終合成コミットで 1 回のみ一括更新します（G70）。

## 目的

1. **ストリーム融合の要素インスタンスエフェクト検査の補完（`GE12`）**:
   - `FusionEffects::expr_disjoint_with_env`（`src/effects.rs`）が `StructuralCompare`・`StructuralHash`・`StructuralDisplay`・`Interpolated` の要素インスタンスメソッドを検査していなかった抜けを修正し、要素の `Eq`・`Ord`・`Hash`・`Display`・`Format` インスタンスが `Trap`・`Alloc`・`Diverge`・`Extern`・`Atomic` 等を持つ場合にストリーム融合がトラップ順序や副作用順序を壊さないようにする。
   - 純粋かつ非トラップな通常要素インスタンスの融合（0 アロケーション）は維持する。
2. **PR `#408` 由来デグレの解消（`GE16`）**:
   - `main`（`97aa0323b` / PR `#408`）の標準ライブラリ整理で失敗していた 4 テスト（`ga27_region_contract_results_through_reference_parameters`、`gb52_` 2 件、`std_world_primitives_are_referenced_only_by_the_known_files`）について、`std/Iter.tz`・`std/SmallVec.tz`・`std/List.tz`・`tests/capabilities.rs` を最小差分で修正する。
3. **完了済みチケット付録の `_completed/` 収容**:
   - 完了済みチケット本体（`_features/_completed/GB53-...`・`_features/_completed/GD04-...`・`_perfs/_completed/PR77-...`）と相対リンク整合を取るため、未移動だった `GB53-appendix-model.md`・`GD04-appendix-model.md`・`PR77-appendix-model.md` を各 `_completed/` へ移動する。
4. **`G64` の macOS CI ログ再集計と run `#900` crash report 記録**:
   - 2026-12-22 の `main` run `#900`（`51120463604`）で発生していた `SIGSEGV` と G57 crash report（`tsuzuri-b04e46b2e875ae61-2026-12-22-173411.ips`）を artifact 保存期限前に解析・記録し、`#901`〜`#975` の連続無再発実績（63 run / 95 スライス job）を反映する。

## 子チケット一覧

| ID | 領域 | 内容 | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- |
| [GE12](../../_features/_completed/GE12-effects-expr-disjoint-skips-structural-and-interpolation-element-instances.md) | エフェクト検査・ストリーム融合 | `FusionEffects::expr_disjoint_with_env` で `StructuralCompare`・`StructuralHash`・`StructuralDisplay`・`Interpolated` の要素インスタンスメソッドを検査する | P2 | S | 不要 |
| [GE16](../../_features/_completed/GE16-stdlib-borrow-and-capability-ledger-regressions-after-slop-audit.md) | 標準ライブラリ・所有権・capability 台帳 | PR `#408` で生じた `Iter.to_vec`・`SmallVec.to_array`・`List.list_of` の借用デグレと `tests/capabilities.rs` の `Dir.tz` 参照数不一致を解消する | P1 | S | 不要 |
| [G64](../../_features/G64-macos-test-process-heap-corruption-abort.md)（条件付き・経路 C で外した） | macOS CI 調査 | `targets.yml` run `#863`〜`#975` の再集計と run `#900`（`SIGSEGV`）crash report の解析記録 | P2 | S | 不要 |

## 仕様・レーン構成（G70）

`node scripts/repo-kb.mjs train --limit 30 --lanes 4` の出力（`GE12`・`ci_labels: (none)`）に、ローカル T2 検証で起票した `GE16` を独立コミットとして加え、ウォーム Worktree 上で 3 コミット列として統合する。

| コミット順 | 対象 | 内容 |
| --- | --- | --- |
| 1 | `GE12`（Lane 1） | `src/effects.rs` 修正、`tests/fusion_law.rs`・`tests/fixtures/fusion_traps/Main.tz`・`tests/features.mjs` 回帰テスト、`docs/architecture/04-ownership-and-lowering.md` 更新、`GE12` の `_completed/` 移動 |
| 2 | `GE16`（別チケット起票・解消） | `std/Iter.tz`・`std/SmallVec.tz`・`std/List.tz`・`tests/capabilities.rs` の最小差分修正、`GE16` チケット作成（`_features/_completed/`） |
| 3 | `PW32` 遅延合成 | 付録 3 件の `_completed/` 移動、`G64` の run `#900` 解析記録と再集計、`PW32` 完了記録、`PW14`・`_features/README.md`・`_perfs/README.md` 更新、`docs/architecture.md` と `repo-kb` 再生成 |

## 決定事項

- **D1（`GE12` のテストバイナリ名最新化）**: `tests/fusion_law.rs` は現行構成で `tests/suite_stdlib.rs` に属するため、`GE12` 受け入れ条件の `--test suite_codegen fusion_law` を `--test suite_stdlib fusion_law` へ最新化して検証する。
- **D2（組み込み関数メソッド参照の扱い）**: `StructuralDisplay` 等に含まれる `FunctionRef::Builtin`（`Builtin::DisplayQuoted`・`Builtin::DisplayQuotedInto`）は `resolve_callees` ではなく既存の `stack` 上の `K::Function(FunctionRef::Builtin(inst))` 検査経路へ委譲し、純粋な文字列・文字要素タプルの融合をデグレさせない。
- **D3（`G64` の経路 C 維持）**: run `#900` の crash report 解析で、クラッシュ時点には `tsuzuri-frontend` 作業スレッドが存在せず外部クレートのスタックフレームも観測されなかったことを記録した。ただしクラッシュ時のスタックだけでは先行実行によるヒープ破損を含め外部依存やコンパイラ側を除外できないため、原因は未確定のまま投機的な回避コードを追加せず、経路 C（[PW05](PW05-wave5-package-distribution-and-target-conditional-sources.md) と同じ規則）で `PW32` から外して `blocked` を維持する。
- **D4（`GE16` の独立チケット化）**: ローカル T2 全 5,494 テスト実行で検出した `main`（`97aa0323b` / PR `#408`）由来の 4 テスト失敗は `GE12` とは独立した既存不具合のため、別チケット `GE16` として起票し、バッチトレイン内の独立コミットとして解消する。

## 受け入れ条件

- [x] `GE12` および `GE16` がすべての受け入れ条件を満たして完了し、`_features/_completed/` へ移動されている。
- [x] 完了済みチケットの未移動付録 3 件（`GB53-appendix-model.md`・`GD04-appendix-model.md`・`PR77-appendix-model.md`）が各 `_completed/` へ移動され、相対リンク検査（`check-links.mjs`）が通過している。
- [x] `G64` に run `#900` の crash report 解析結果と `#863`〜`#975` の集計結果が記録されている。
- [x] `node scripts/check-pr-ready.mjs --base origin/main`、ワークスペース全 Rust テスト（`cargo nextest run --locked --workspace` の全 5,494 テスト＋`GE16` 修正後の対象 73 テスト）、および `node tests/features.mjs target/debug/tsuzuri fusion_traps` がすべて通過している。
- [x] `docs/architecture.md`・`_features/README.md`・`_perfs/README.md`・`repo-kb` が同期更新されている（内部最適化器の前提検査修正および既存標準ライブラリコントラクトの復元のため `docs/language.md`・`README.md`・`tsuzuri-docs` の利用者向け仕様変更はなし）。

## 完了の記録（2026-12-30）

- Lane 1（`GE12`）の修正により、`StructuralCompare`（`Eq`/`Ord`/`__order`）・`StructuralHash`・`StructuralDisplay`・`Interpolated`（`Display`/`Format`）の要素インスタンスにトラップや副作用がある場合のストリーム融合抑止と、純粋・非トラップ要素インスタンスに対する 0 アロケーション融合の両立を native・WASM の `-O0`/`-O3` で確認した。
- `GE16` の修正により、PR `#408` でデグレしていた `Iter.to_vec`・`SmallVec.to_array`・`List.list_of` の借用コントラクトと `tests/capabilities.rs` の `Dir.tz` 参照数台帳を復元し、対象テストと `audit-slop.test.mjs` の全通過を確認した。
- 完了済みチケットの付録 3 件を `_completed/` へ移動し、`_features/` の残存チケットは経過観察中（`blocked`）の `G64` 1 件のみ、`_perfs/` の残存未完了チケットは 0 件となった。
- `G64` について 2026-12-22 の run `#900`（`SIGSEGV`）の `.ips` クラッシュレポートを記録し、`#901`〜`#975` の連続 63 run（95 スライス job）で再発 0 件（残り 87 run）であることを反映して経路 C で継続監視とした。

# PW30: Wave 30: Blood・Rust 比較に基づく所有権コントラクト透明化・opt-in 線形リソース・検査付きゼロコピービュー（7 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW30 |
| 分類 | Wave（実装単位の親チケット。Blood・Rust・Tsuzuri のメモリ管理方式比較から特定した構造的弱点 3 領域の解消） |
| 優先度 | P1（[PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) 完了後に、① 関数間所有権解析と自動ヒープ昇格の透明化・API 互換性検知、② 新予約語なしの opt-in 線形リソース消費検査と `use!` / `Owned.function` 拡張、③ `unsafe` なしの非 `Copy` 要素置換とゼロコピー型付きバイトビューを 4 本の並列レーンで実装する） |
| 規模 | XL（子チケット 7 件：S 1 件・M 4 件・L 2 件） |
| 依存 | [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md), [E39](../../_features/_completed/E39-api-diff-effective-ownership-contracts.md), [A61](../../_features/_completed/A61-ownership-propagation-traces-and-stack-escape-warnings.md), [A62](../../_features/_completed/A62-mutable-local-per-region-slot-tracking.md), [A63](../../_features/_completed/A63-must-consume-linear-resource-attributes.md), [B18](../../_features/_completed/B18-computation-dispose-protocol-and-multi-arg-owned-function.md), [C25](../../_features/_completed/C25-array-slice-in-place-element-replace.md), [C26](../../_features/_completed/C26-safe-zero-copy-pod-slice-views.md) |
| 後続 | – |
| 関連 | [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md)・[A60](../../_features/_completed/A60-zero-cost-refinement-types-and-static-contracts.md)・[C17](../../_features/_completed/C17-bump-arena-scoped-allocator.md)・[E38](../../_features/_completed/E38-api-diff-and-doc-read-only-the-host-target.md) |
| 子チケット | E39・A61・A62・A63・B18・C25・C26 |
| 状態 | done（2026-12-29） |
| 起票 | 2026-12-29（`anomalyco/blood`・Rust・Tsuzuri のメモリ管理方式比較および `src/`・`std/`・`docs/` 監査に基づき起票） |
| 承認 | 承認済み（[GUIDE D-80](../../_features/GUIDE.md#d-80-wave-30所有権コントラクト透明化opt-in-線形リソース検査付きゼロコピービューの起票pw30e39a61a63b18c25c26)） |
| 主な影響ファイル | `src/api_diff.rs`, `src/ownership.rs`, `src/ownership/call_facts.rs`, `src/ownership/checker_body.rs`, `src/ownership_control.rs`, `src/llvm_escape.rs`, `src/syntax.rs`, `src/parser.rs`, `src/syntax_codec.rs`, `src/computation.rs`, `src/check.rs`, `src/check/builtins.rs`, `src/check/checker_expr.rs`, `src/llvm_layout.rs`, `src/llvm/emitter_builtins.rs`, `crates/tsuzuri-fast-backend/src/lib.rs`, `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`, `std/Array.tz`, `std/Bytes.tz`, `std/BumpArena.tz`, `std/Owned.tz` |

## 実装者向け早見

- このチケットは **Wave 30（PW30）の親チケット**です。別端末で実装進行中の **[PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md)（11 件）がすべて完了して `main` にマージされた状態を着手前提**としています。
- Blood（`anomalyco/blood`）および Rust とのメモリ管理比較で見つかった Tsuzuri の 3 つの課題領域を、Tsuzuri の原則（新しい予約語を増やさない・`unsafe` を導入しない・標準ライブラリ全体に `Discard` 境界を波及させない・関数型パイプラインの記述性を損なわない）を守ったまま解消する **7 件の子チケット**を束ねています。
- 共有合成ホットスポット（`docs/language.md`・`docs/architecture.md`・`_features/README.md`・`_perfs/README.md`）は各並列レーンでは編集せず、章ファイル（`docs/language/*.md`・`docs/architecture/*.md`）の更新と `_completed/` への移動のみを各コミットで行い、トレイン統合ブランチの最終コミットで `node scripts/gen-docs.mjs` と `node scripts/repo-kb.mjs build` を 1 回実行します（G70）。

## 目的

1. **領域 1（関数間所有権解析・自動ヒープ昇格の透明化と精度向上）**:
   - `tsuzuri api-diff --effective` で関数本体から算出される実効所有権コントラクトの破壊的変更を公開前に検知する（[E39](../../_features/_completed/E39-api-diff-effective-ownership-contracts.md)）。
   - 多段呼び出しを跨ぐ `E1013`・`E1014` に原因箇所の伝播トレース（最大 3 ホップ）を付与し、局所リテラルの暗黙ヒープ昇格を `--warn stack-escape`（`W1015`）と `tsuzuri fix` で可視化・修正可能にする（[A61](../../_features/_completed/A61-ownership-propagation-traces-and-stack-escape-warnings.md)）。
   - 多リージョン型を `let mut` に束縛した際の全リージョン統合を廃止し、スロット単位で借用を追跡する（[A62](../../_features/_completed/A62-mutable-local-per-region-slot-tracking.md)）。
2. **領域 2（opt-in 線形リソース消費と失敗可能クリーンアップ・所有クロージャ拡張）**:
   - `@must_consume` と `@consumes` 属性によって、`instance Drop` を使えないハンドルやトランザクションの閉じ忘れをコンパイル時に `E1012` で防止する（[A63](../../_features/_completed/A63-must-consume-linear-resource-attributes.md)）。
   - `.tc` ビルダーの `Dispose` 操作による非 `Drop` リソースの `use!` 対応と、2〜8 引数 `Owned.function` のタプル脱糖を実装する（[B18](../../_features/_completed/B18-computation-dispose-protocol-and-multi-arg-owned-function.md)）。
3. **領域 3（`unsafe` なしの検査付き低レベル操作プリミティブ）**:
   - 排他スライス上の非 `Copy` 要素をゼロ確保で入れ替えて旧所有値を返す `Array.replace_in`・`Array.try_replace_in` を追加する（[C25](../../_features/_completed/C25-array-slice-in-place-element-replace.md)）。
   - パディング 0 バイト・全ビットパターン有効な平坦 `@c_layout` レコードを自動検証する封印クラス `PlainBytes<'a>` と、`Bytes` / `BumpArena` のゼロコピー型付きスライス投影 API を追加する（[C26](../../_features/_completed/C26-safe-zero-copy-pod-slice-views.md)）。

## 着手条件と停止条件

### 着手条件

- [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) の全 11 子チケット（特に `src/ownership.rs`・`src/frontend_cache.rs` を変更する [PB56](PB56-disk-persisted-root-incremental-check-and-kg-reuse.md) と `src/llvm_drop_plan.rs`・`std/Array.tz` を変更する [PM33](PM33-sort-last-use-buffer-theft-and-single-scratch-mut-sort.md)・[PM34](PM34-pure-heap-early-free-and-slice-copy-new-array.md)）が完了して `main` にマージ済みであること。
- 着手対象チケットの `要承認` 事項（[GUIDE D-80](../../_features/GUIDE.md#d-80-wave-30所有権コントラクト透明化opt-in-線形リソース検査付きゼロコピービューの起票pw30e39a61a63b18c25c26)）が利用者に承認されていること（`A61` Phase 1 のみ承認不要）。

### 停止条件

- **S1**: 新機能を使用しない既存のプログラムで、型検査結果の変化、生成 LLVM IR の非決定性、実行速度やメモリ確保数の悪化、または `honors_the_exact_specialization_limit` / 2 MiB スタック深度上限回帰テストの失敗が発生した場合。
- **S2**: バッチトレイン CI で特定の子チケットのみが失敗した場合。`git rebase --onto` で該当コミットを切り離して `blocked` とし、健全なコミット群を先にマージする（G70）。

## 子チケット一覧

| ID | 領域 | 内容 | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- |
| [E39](../../_features/_completed/E39-api-diff-effective-ownership-contracts.md) | 1. 所有権透明化 | `tsuzuri api-diff --effective` での実効所有権コントラクト 4 項目の非互換検出 | P1 | M | 承認済み（D1） |
| [A61](../../_features/_completed/A61-ownership-propagation-traces-and-stack-escape-warnings.md) | 1. 所有権透明化 | 関数間借用エラーの `related` 伝播トレースと `--warn stack-escape`（`W1015`） | P1 | M | 承認済み（D1） |
| [A62](../../_features/_completed/A62-mutable-local-per-region-slot-tracking.md) | 1. 所有権透明化 | `let mut` 可変ローカル変数における多リージョン型のスロット別借用追跡 | P2 | M | 承認済み（D1） |
| [A63](../../_features/_completed/A63-must-consume-linear-resource-attributes.md) | 2. 線形リソース | 型属性 `@must_consume` と `@consumes` による opt-in 線形リソース消費検査 | P1 | L | 承認済み（D1〜D3） |
| [B18](../../_features/_completed/B18-computation-dispose-protocol-and-multi-arg-owned-function.md) | 2. 線形リソース | `.tc` ビルダーの `Dispose` 操作（非 `Drop` 型 `use!`）と 2〜8 引数 `Owned.function` | P2 | M | 承認済み（D1〜D2） |
| [C25](../../_features/_completed/C25-array-slice-in-place-element-replace.md) | 3. 低レベル操作 | 排他スライス上の非 `Copy` 要素置換 `Array.replace_in`・`Array.try_replace_in` | P1 | S | 承認済み（D1） |
| [C26](../../_features/_completed/C26-safe-zero-copy-pod-slice-views.md) | 3. 低レベル操作 | 封印クラス `PlainBytes<'a>` と `Bytes` / `BumpArena` ゼロコピー型付きビュー投影 | P2 | L | 承認済み（D1〜D3） |

## 仕様

### レーン構成（ファイル非重複・並列実装単位）

`PW29` マージ後、以下の 4 本のレーンに分割して並列または段階的バッチトレイン（`node scripts/repo-kb.mjs train`）で実装できる。

| レーン | 子チケット（着手の順） | 前提となる PW29 チケット | 主に変えるファイル |
| --- | --- | --- | --- |
| 1. 公開 API 実効所有権差分 | [E39](../../_features/_completed/E39-api-diff-effective-ownership-contracts.md) | `PB56` | `src/api_diff.rs`, `docs/stability.md`, `tests/api_diff.rs` |
| 2. 所有権診断・多リージョン `let mut`・`@must_consume` | [A61](../../_features/_completed/A61-ownership-propagation-traces-and-stack-escape-warnings.md) → [A62](../../_features/_completed/A62-mutable-local-per-region-slot-tracking.md) → [A63](../../_features/_completed/A63-must-consume-linear-resource-attributes.md) | `PB56`, `PM34` | `src/ownership.rs`, `src/ownership/checker_body.rs`, `src/ownership_control.rs`, `src/llvm_escape.rs`, `src/parser.rs`, `src/syntax_codec.rs` |
| 3. コンピュテーション式 `Dispose` と多引数 `Owned.function` | [B18](../../_features/_completed/B18-computation-dispose-protocol-and-multi-arg-owned-function.md)（`@must_consume` 結合テストのみレーン 2 `A63` 合流後） | – | `src/computation.rs`, `src/check/checker_expr.rs`, `src/closures.rs`, `std/Owned.tz` |
| 4. 排他スライス要素置換とゼロコピー `PlainBytes` ビュー | [C25](../../_features/_completed/C25-array-slice-in-place-element-replace.md) → [C26](../../_features/_completed/C26-safe-zero-copy-pod-slice-views.md) | `PM33`, `PM34` | `src/check/builtins.rs`, `src/llvm_layout.rs`, `src/llvm/emitter_builtins.rs`, `crates/tsuzuri-fast-backend/src/lib.rs`, `std/Array.tz`, `std/Bytes.tz`, `std/BumpArena.tz` |

- レーン 2 の `A63` とレーン 3 の `B18` がともに `src/syntax_codec.rs`（`FRONTEND_FORMAT`）を変更するため、別 Worktree で並列実装した場合は統合ブランチへのリベース時に `FRONTEND_FORMAT` を連番で 1 回分インクリメント調整する。

## 決定事項

- **D1（レーンと依存の分離）**: 子チケットの `依存` 欄には `PW29` 親 ID ではなく、実際にコード上で前提とする `PW29` 内の個別子チケット（`PB56`・`PM33`・`PM34`）および同一レーン内の先行チケットのみを記載する。これにより `PW29` の個別チケットが完了していく過程でも `node scripts/repo-kb.mjs train` が正確な実行可能順序を算出できる。
- **D2（非破壊原則）**: 7 件すべての新機能は opt-in（`--effective`、`--warn stack-escape`、属性 `@must_consume` / `@consumes`、`.tc` の `Dispose`、多引数 `Owned.function`、新規関数 `Array.*replace_in` / `Bytes.*` / `BumpArena.alloc_records`）または過剰拒否の緩和（`A62`）であり、既存の正しい Tsuzuri ソースコードを 1 行も破壊しない。

## 受け入れ条件

- [x] [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) 完了後、子チケット 7 件（`E39`・`A61`・`A62`・`A63`・`B18`・`C25`・`C26`）がそれぞれの受け入れ条件を満たして完了し、`_completed/` へ移動されている。
- [x] 全追加機能の回帰テスト（native / wasm32 / wasm64、`-O0` / `-O3`、ASan、`live == 0`）、`node scripts/check-pr-ready.mjs`、および必要な `ci:*` ラベル付き CI がすべて通過している。
- [x] `docs/language.md`、`docs/architecture.md`、`docs/stability.md`、`README.md`、および `tsuzuri-docs` が同期更新されている。

# PW39: Wave 39: `Seq` パイプライン静的脱仮想化、分割統治・2 段リスト再帰・決定木 `match`、再帰共用体セル再利用拡張、および `small` アロケータ解放高速化（フェーズ 6：5 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW39 |
| 分類 | Wave（実装単位の親チケット。[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 6：遅延列・木構造再帰・パターンマッチ・FBIP 再利用・アロケータ解放の深部最適化） |
| 優先度 | P1（`lazy/seq-*` の毎要素クロージャ呼び出し、`List.to_seq` の先行全コピー、`tree/*` の命令数比 2.27・呼び出しオーバーヘッド、ネスト `match` の重複タグ分岐、および `small` アロケータの解放コストを解消する） |
| 規模 | XL（子チケット 5 件：`PS20` L・`PS21` L・`PS22` M・`PM41` M・`PM42` M。対象提案 28 件） |
| 依存 | ([PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md)), [PS20](PS20-seq-pipeline-devirtualization-in-place-step-abi-and-lazy-list-to-seq.md), [PS21](PS21-divide-and-conquer-unrolling-owned-list-two-level-tail-and-mutual-ranges.md), [PS22](PS22-decision-tree-switch-lowering-and-last-use-payload-list-tail-moves.md), [PM41](PM41-per-arm-cross-union-cell-reuse-noalias-and-lazy-null-clear.md), [PM42](PM42-sized-inline-small-free-large-buffer-tls-cache-and-alloc-attributes.md) |
| 後続 | [PW40](PW40-wave40-closure-abi-aggregate-noundef-and-fast-backend-polish.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)・[PR67](PR67-exhaustive-match-unreachable-default-and-tag-range.md)・[PR68](PR68-owned-list-cons-pattern-tail-consumes-at-last-use.md)・[PR69](PR69-self-tail-loop-normalization-before-analyses.md)・[PM40](PM40-preserve-noalias-on-dynamic-small-allocator-array-builders.md) |
| 子チケット | PS20, PS21, PS22, PM41, PM42 |
| 状態 | done（2027-01-01） |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 6 に基づき起票。HEAD `cc81dddd`） |
| 承認 | 一部要承認（`PM42` 内の FP-L04・FP-L07・FP-L10 の TLS キャッシュサイズ／返却ヒステリシス変更のみピーク RSS 実測提示の上で要承認。その他は承認不要） |
| 主な影響ファイル | `std/Seq.tz`, `src/llvm_simplify.rs`, `src/self_tail.rs`, `src/ranges_entry.rs`, `src/llvm_control.rs`, `src/llvm_recursive.rs`, `src/runtime/heap-small-native.ll`, `src/runtime/heap-small.c` |

## 実装者向け早見

- このチケットは **Wave 39（フェーズ 6：遅延シーケンス・木構造／相互再帰・決定木パターンマッチ・FBIP セル再利用・アロケータ解放最適化）** の親チケットです。
- 5 件の子チケットがそれぞれ独立したサブシステム（`PS20`: `Seq`、`PS21`: `self_tail`/`ranges_entry`、`PS22`: `llvm_control`、`PM41`: `llvm_recursive`、`PM42`: `runtime/heap-small*`）を担当するため、ほぼ完全にファイル非重複で並列開発できます。

## 目的

1. 非エスケープ `Seq` パイプラインをゼロ確保ステートマシンへ脱仮想化し、`List.to_seq |> Seq.take k` を真の $O(k)$ 遅延走査にする。
2. リスト `v :: rest` 再帰のチャンク内内側ループ SIMD 化、2 分岐木構造再帰の片側末尾ループ化、相互末尾再帰 SCC の定数スタックループ化、ネスト `match` の単一 `switch` 決定木化を達成する。
3. 再帰共用体の分岐単位・同サイズ異型セル再利用と遅延 null クリア、および `small` アロケータの `@tz.free.sized`（`go` 未使用時のみインライン）と一時中サイズバッファ再利用を導入する。

## 着手条件と停止条件

- **着手条件**: `PS20` は Wave 38 の `C27`（`Seq` 終端 API）完了後、`PS21` は Wave 34 の `PS02` 完了後に着手する。`PS22`・`PM41`・`PM42` はいつでも独立着手可能。
- **停止条件**: `PM42` で `go`（`tzroutine`）を含むバイナリに対し TLS を読む解放パスが決してインライン展開されないこと（FP-L03 取り下げ理由と同一の非同期スレッド移動安全性）、および `PM41` で `MAX_REUSE_IR_LINES` フォールバック経路の直前に遅延 null クリアが必ず出力されることをテストで確認するまでマージしない。

## 子チケット一覧

| ID | 領域 | 内容 | 担当提案 ID | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- | --- |
| [PS20](PS20-seq-pipeline-devirtualization-in-place-step-abi-and-lazy-list-to-seq.md) | `Seq` 脱仮想化 | 非エスケープ `Seq` の値ステートマシン簡約、インプレース `step` ABI、`List.to_seq` チャンク遅延化 | FP-G01, FP-G02, FP-G03, FP-G04, FP-G06 | P1 | L | 不要 |
| [PS21](PS21-divide-and-conquer-unrolling-owned-list-two-level-tail-and-mutual-ranges.md) | 高度な再帰最適化 | リスト末尾再帰の 2 段チャンクスライスループ、2 分岐木片側ループ、相互末尾再帰 SCC、再帰範囲証明 | FP-E02, FP-H03, FP-E07〜E13, FP-E23 | P1 | L | 不要 |
| [PS22](PS22-decision-tree-switch-lowering-and-last-use-payload-list-tail-moves.md) | パターンマッチ | ネスト `match` の決定木 `switch` 統合、ガード確定後のゼロクローンムーブ、`x :: y :: rest` 高速抽出 | FP-E06, FP-E14, FP-E15 | P1 | M | 不要 |
| [PM41](PM41-per-arm-cross-union-cell-reuse-noalias-and-lazy-null-clear.md) | FBIP セル再利用 | 分岐単位セル再利用、確保サイズ・整列一致の異型再利用、ムーブ専用 `noalias`、遅延 null クリア | FP-E03, FP-E04, FP-E05, FP-E16 | P1 | M | 不要 |
| [PM42](PM42-sized-inline-small-free-large-buffer-tls-cache-and-alloc-attributes.md) | `small` アロケータ | `@tz.free.sized`、再帰構造バッチ解放、中サイズ TLS キャッシュ、アロケータ宣言属性統一（`ci:full`） | FP-L02, FP-L04, FP-L05, FP-L07, FP-L09, FP-L10 | P1 | M | 一部要承認 |

## 仕様・レーン構成（G70）

- **Lane 1**: `PS20`（`std/Seq.tz`、`src/llvm_simplify.rs`）
- **Lane 2**: `PS21`（`src/self_tail.rs`、`src/ranges_entry.rs`）
- **Lane 3**: `PS22` → `PM41`（`src/llvm_control.rs`、`src/llvm_recursive.rs`）
- **Lane 4**: `PM42`（`src/runtime/heap-small*`、`src/llvm.rs`）

## 決定事項

- **D1（`FP-L03` の完全取り下げと `go` 使用時の `noinline` 厳守）**: TLS アドレス CSE によるスレッド移動後メモリ破壊を防ぐため、`go` を含むバイナリでは確保・解放とも TLS アクセスをインライン展開しない。
- **D2（`FP-L09` の段階適用）**: まずは全 CGU・ThinLTO でのアロケータ宣言属性統一を行い、未使用確保・解放ペア除去の最適化依存は単体検証で安全・有効な範囲のみとする。

## 受け入れ条件

- [x] 子チケット 5 件すべてが完了して `_completed/` へ移動されている。
- [x] `PW40-after` で `seq/seq-map-filter`（22.11〜22.15 倍 → 命令数比 1.64 倍・時間比 1.04〜1.06 倍）・`range/seq-unfold`（20.41〜20.45 倍 → 命令数比 1.43 倍・時間比 0.87 倍）・`lists-owned/sum-rec`（同等）・`bst-sum`/`bst-map`/`bst-height`（命令数比 1.17〜1.34 倍）を確認し、深さ再帰テストと `List.to_seq |> Seq.take` の $O(k)$ 遅延テストを通過した。
- [x] `sh scripts/check-runtime-includes.sh`・`allocator.mjs`・`small_allocator.mjs`・`tzroutine.mjs` をローカルで通過し、`ci:full` をバッチトレイン PR で検証する。

## 実装と検証（2027-01-01）

- 子チケット 5 件（`PS20`・`PS21`・`PS22`・`PM41`・`PM42`）をすべて実装・統合し、`_perfs/_completed/` へ移動した。
- `PM42` で `go` 使用時の `noinline` を厳守したサイズ指定インライン解放・バッチ解放・中サイズ TLS キャッシュ・アロケータ宣言属性統一を実装し、`apps/tree_transform` 7.024 ms（対 C 0.63×・対 Rust 0.58×）・`apps/binary_trees` 12.171 ms（対 C 0.56×・対 Rust 0.48×）を達成した。

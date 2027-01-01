# PW37: Wave 37: 既定 `small` アロケータの動的ビルダ `noalias` 復元、ストリーム融合・SIMD 水平還元の全面拡大、および `Iter`/`String` 融合（フェーズ 4：5 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW37 |
| 分類 | Wave（実装単位の親チケット。[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 4：パイプライン融合の制約解除と自動 SIMD ベクトル化の全面有効化） |
| 優先度 | P0（`build/mapi` の 8.15〜8.54 倍の原因である `small` アロケータ `noalias` 消失を最優先で修正し、`fuse-flat/collect-sum` 6.8 倍・`fuse-build/filter-map` 2.4 倍・`fuse-trap/checked-fold` 2.1 倍・`reduce/pipeline-reduce` 2.1 倍・`partition` 2.1 倍を一挙に解消する） |
| 規模 | XL（子チケット 5 件：`PM40` M・`PS08` L・`PS09` L・`PS10` M・`PS11` M。対象提案 33 件） |
| 依存 | ([PW36](PW36-wave36-closure-specialization-and-in-place-state-handoff.md)), [PM40](PM40-preserve-noalias-on-dynamic-small-allocator-array-builders.md), [PS08](PS08-silent-producer-consumer-trap-fusion-multistage-builders-and-drop-items.md), [PS09](PS09-horizontal-reduction-two-pass-filter-owned-array-reuse-and-simd-max.md), [PS10](PS10-iter-terminal-inlining-exact-size-reservation-zip-chain-and-advance.md), [PS11](PS11-string-chars-encoding-hoist-split-fusion-simd-ranges-and-join-producers.md) |
| 後続 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)・[PR71](PR71-single-law-stream-fusion-and-state-machine-seq.md)・[GD14](../../_features/_completed/GD14-fused-output-allocated-before-producer-traps.md)・[C19](../../_features/_completed/C19-zero-alloc-value-iterator-protocol.md) |
| 子チケット | PM40, PS08, PS09, PS10, PS11 |
| 状態 | done（2027-01-01） |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版 §5.2 フェーズ 4 および §1.1 優先着手項目に基づき起票。HEAD `cc81dddd`） |
| 承認 | 一部要承認（`PS08` の FP-D01 における動的ヒープ残量 OOM 順序の現行融合準拠扱いのみ確認。なお `PM40` は P0 優先項目として前 Wave を待たずに先行実装・マージしてよい） |
| 主な影響ファイル | `src/runtime/heap-small-native.ll`, `src/llvm.rs`, `src/fusion_law.rs`, `src/effects.rs`, `std/Iter.tz`, `std/String.tz`, `src/llvm_strings.rs` |

## 実装者向け早見

- このチケットは **Wave 37（フェーズ 4：配列ビルダの `noalias` ベクトル化復元とストリーム融合の全面展開）** の親チケットです。
- まず **`PM40`（`small` アロケータ動的配列ビルダの `noalias` 保証復元）** によって、融合・非融合すべての配列構築ループで LLVM の SIMD ベクトル化を復活させます（`PM40` は他チケットと競合しないため Wave 34 直後に先行着地させて構いません）。
- その上で、無トラッププロデューサに対するコンシューマ `Trap` 解禁・多段ビルダ・`flat_map`・非 `Copy` 融合（`PS08`）、`@llvm.smax`/`smin` 正規化＋空検査ホイストによる `reduce` SIMD 化と所有配列インプレース再利用（`PS09`）、`Iter` 多段チェーン最適化（`PS10`）、および `String.chars` 幅分岐ホイスト・`split`／`join` 融合（`PS11`）を統合します。

## 目的

1. 既定の `--allocator small` で `build/mapi`・`build/init`・`fuse-build/map` を手続き型 SIMD ループと同等（時間比 1.10 以下）にする。
2. チェック付き算術 `fold`、多段 `filter |> map`、`flat_map`、`partition`、`String.split |> fold`、`Array.map |> String.join` の中間配列確保を **0 回**にする。
3. 整数 `reduce`（`min`/`max`/wrapping 和）および `String.chars` 文字クラス判定ループで実機 SIMD ベクトル命令を出力させる。

## 着手条件と停止条件

- **着手条件**: `PM40`・`PS10` は即着手可能。`PS09` は `PM40` および `PS08` の後に統合すると融合＋ベクトル化の相乗効果を一度に検証できる。`PS11` は Wave 34 の `PS04`（`StringLength` 範囲証明）完了後に着手する。
- **停止条件**: `PS08`（FP-D01）でプロデューサ側がトラップし得るパイプラインのトラップ順序が変わる場合、または `PS09`（FP-D08）で逆アセンブル上にベクトル命令が確認できない型（や浮動小数点丸めが変わる型）への適用は行わない。

## 子チケット一覧

| ID | 領域 | 内容 | 担当提案 ID | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- | --- |
| [PM40](PM40-preserve-noalias-on-dynamic-small-allocator-array-builders.md) | アロケータ・SIMD | 既定 `small` アロケータにおける動的サイズ配列ビルダの `noalias` 保証復元（`ci:full`） | FP-L01 | P0 | M | 不要 |
| [PS08](PS08-silent-producer-consumer-trap-fusion-multistage-builders-and-drop-items.md) | ストリーム融合拡大 | 無トラッププロデューサの `Trap` 許容コンシューマ融合、多段ビルダ、`flat_map`、`partition`、非 `Copy` 融合 | FP-D01〜D04, FP-D06, FP-D07, FP-D10, FP-D13, FP-D27, FP-K02 | P1 | L | 一部要承認 |
| [PS09](PS09-horizontal-reduction-two-pass-filter-owned-array-reuse-and-simd-max.md) | 融合ループ SIMD・再利用 | `smax`/`smin` 正規化＋`reduce` 空検査ホイスト SIMD 化、最終使用所有配列再利用、2 パス `filter`/`partition` | FP-D08, FP-D11, FP-D12, FP-D15, FP-D17〜D20, FP-D24〜D26, FP-F12 | P1 | L | 不要 |
| [PS10](PS10-iter-terminal-inlining-exact-size-reservation-zip-chain-and-advance.md) | `Iter` 最適化 | 6 段 `Iter` 終端展開、サイズヒント 1 回確保、`chain` 2 ループ化、`skip` $O(1)$ 前進、プッシュ型内部 `fold` | FP-G07, FP-G08, FP-G09, FP-G10, FP-G11, FP-G12 | P1 | M | 一部要承認 |
| [PS11](PS11-string-chars-encoding-hoist-split-fusion-simd-ranges-and-join-producers.md) | 文字列融合・SIMD | `String.chars` 幅タグ分岐ホイストと SIMD 範囲判定、`String.split`/`lines` 融合、`String.join` 終端融合 | FP-K01, FP-K03, FP-K04, FP-K11 | P1 | M | 不要 |

## 仕様・レーン構成（G70）

- **Lane 1（アロケータ `noalias`）**: `PM40`（`src/runtime/heap-small-native.ll`、`src/llvm.rs`）
- **Lane 2（`fusion_law.rs` コア・文字列融合）**: `PS08` → `PS09` → `PS11`（`src/fusion_law.rs`、`src/effects.rs`、`src/llvm_strings.rs`）
- **Lane 3（`Iter` 標準ライブラリ＆簡約）**: `PS10`（`std/Iter.tz`、`src/llvm_simplify.rs`）

## 決定事項

- **D1（`FUSION_FORBIDDEN_FOLD` の分離保護）**: `PS08` では既存 `FUSION_FORBIDDEN_FOLD` を書き換えず、silent プロデューサ最終段専用の `FUSION_FORBIDDEN_SILENT_CONSUMER` を新設してプロデューサ無トラップ証明を破壊しない。
- **D2（FP-D19 → FP-D08 の順序固定）**: `reduce` のループ形変更（FP-D08）は必ず整数 `min`/`max` の `@llvm.smax`/`smin` 正規化（FP-D19）の後に行い、`PX10` の融合 SIMD 検査で実機ベクトル命令を確認する。

## 受け入れ条件

- [x] 子チケット 5 件すべてが完了して `_completed/` へ移動されている。
- [x] `PW40-after` で `build/mapi`・`build/init`（0.00 倍）・`fuse-build/*`（時間比 0.86〜0.89 倍）・`flat/collect`（同等）・`reduce/pipeline-*`（0.41〜0.42 倍）・`partition/partition`（同等）・`upper/chars-*`（同等）・`fuse-len/iter-count`（全 6 条件で同等）が目標を達成した（`split/split-ranges` は命令数比 0.40 倍・時間比 1.45 倍、`filter-build/filter-map` は命令数比 1.28 倍・時間比 1.68〜1.69 倍）。
- [x] `sh scripts/check-runtime-includes.sh`・`wasm_simd.mjs`・`wasm_heap.mjs` をローカルで通過し、`ci:full` をバッチトレイン PR で検証する。

## 実装と検証（2027-01-01）

- 子チケット 5 件（`PM40`・`PS08`・`PS09`・`PS10`・`PS11`）をすべて実装・統合し、`_perfs/_completed/` へ移動した。
- `PM40` により既定 `small` アロケータの動的サイズ配列ビルダで `noalias` 保証を復元し、`PS08`〜`PS11` により `flat/collect`（45.78〜46.06 倍 → 同等）・`fuse-len/iter-count`（12.40〜12.58 倍 → 同等）・`fuse-prefix/map-take`（2N で 2,491〜2,508 倍 → 0.54〜0.55 倍）・`fuse-pick/map-index`（2N で 17,066〜18,696 倍 → 同等）を達成した。`--check-simd` で実体ループが残る全ケースの SIMD 後退 0 件を確認した。

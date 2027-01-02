# PW41: Wave 41: 純粋関数型アルゴリズム残差（`deflate`・`dijkstra`・`regex_dfa`）の汎用コンパイラ／標準ライブラリ高速化と純粋関数型実装・スキャナ API 改善（7 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW41 |
| 分類 | Wave（実装単位の親チケット。`benchmarks/algorithm` の `Tsuzuri (FP)` 対 `Tsuzuri` 残差分析から特定した汎用コンパイラ／標準ライブラリ改善 6 件と純粋関数型データ表現・スキャナ改善 2 件の一括編成） |
| 優先度 | P1（`regex` で達成済みの手続き型比 `1.10×` 水準に対し、遅れが残る `deflate` `1.28×`・`dijkstra` `1.47×`・`regex/dfa` `1.27×` の構造的要因を、FP ソース無変更の汎用改善層と純粋関数型制約維持の実装／標準 API 層の 2 段階で解消する） |
| 規模 | XL（子チケット 7 件＋既存統合 1 件＝計 8 件：既存 `PS28` L、新規 `PS31` M・`PS32` M・`PS33` M・`PM44` L・`PM45` S・`D35` S・`PS34` L） |
| 依存 | ([PW40](_completed/PW40-wave40-closure-abi-aggregate-noundef-and-fast-backend-polish.md)), [PS28](PS28-accumulator-promotion-for-self-tail-recursion-moved-buffers-and-size-levels.md), [PS31](PS31-bytes-repeat-copy-short-match-registers-and-short-span-find-swar.md), [PS32](PS32-priority-queue-loop-bounds-proofs-and-flat-copy-single-pass-sift.md), [PS33](PS33-hashmap-cold-sip13-outline-reflexive-eq-elision-and-scalar-probe.md), [PM44](PM44-unpack-helper-slot-forwarding-and-multi-scalar-union-tag-packing.md), [PM45](PM45-single-threaded-large-buffer-delayed-free-cache-evaluation.md), [D35](../_features/D35-bytes-32bit-ascii-integer-scanners-and-fast-digit-loops.md), [PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) |
| 後続 | [PW42](PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md), [PW43](PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md), [PW44](PW44-wave44-o0-default-simplify-typed-coverage-counters-and-inlined-debug-args.md), [PW45](PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)・[PW04](_completed/PW04-wave4-idiomatic-functional-performance-parity.md)・[PW06](_completed/PW06-wave6-ownership-lowering-static-drops-and-in-place-handoff.md)・[PW38](_completed/PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md)・[PW40](_completed/PW40-wave40-closure-abi-aggregate-noundef-and-fast-backend-polish.md) |
| 子チケット | PS28, PS31, PS32, PS33, PM44, PM45, D35, PS34 |
| 状態 | todo |
| 起票 | 2027-01-02（`tsuzuri 2027.1.1+stable.4` における `benchmarks/algorithm/{deflate,regex,dijkstra}` 全 9 種目の命令数・確保プローブ・CPU サンプル・ARM64 逆アセンブリ比較に基づき起票） |
| 承認 | 一部要承認（`D35` Phase 2 の `std/Bytes` 公開 32-bit スキャナ 4 関数追加、および `PM45` Phase 2 の単一スレッド大ブロック保持上限拡大のみ要承認。`PS28`・`PS31`・`PS32`・`PS33`・`PM44`・`D35` Phase 1・`PM45` Phase 1・`PS34` はすべて承認不要で先行着手可能） |
| 主な影響ファイル | `src/llvm_bulk.rs`, `src/llvm_bytes_search.rs`, `src/llvm_accumulate.rs`, `src/self_tail.rs`, `src/llvm_simplify.rs`, `src/llvm_forward.rs`, `src/llvm_drop_plan.rs`, `src/llvm_layout.rs`, `src/runtime/heap-small.c`, `std/PriorityQueue.tz`, `std/HashMap.tz`, `std/HashSet.tz`, `std/Bytes.tz`, `benchmarks/algorithm/deflate/tsuzuri_fp/Deflate.tz`, `benchmarks/algorithm/dijkstra/tsuzuri_fp/Dijkstra.tz`, `_docs/benchmarks.md` |

## 実装者向け早見

- Wave 33〜40（`PW40`）完了後、`benchmarks/algorithm` における純粋関数型 `Tsuzuri (FP)` と手続き型 `Tsuzuri` の幾何平均速度比は `regex` が **`1.10×`**（`prefilter` `1.02×`・`captures` `1.02×`・`dfa` `1.27×`）まで到達した一方、`deflate` が **`1.28×`**、`dijkstra` が **`1.47×`** の差を残しています。
- 本 Wave（`PW41`）は、この残差の原因を **2 つの明確に分離された層** として編成し、段階ごとに効果を検証します。
  1. **Stage A — コンパイラ・標準ライブラリ側の汎用改善（`tsuzuri_fp` ソース無変更で効く施策：`PS31`・`PS32`・`PS33`・`PS28`・`PM44`・`D35` Phase 1）**:
     - ベンチマーク固有の特別扱いを一切入れず、手続き型・関数型の双方で共有されるバイト反復複写／検索（`PS31`）、`PriorityQueue`（`PS32`）、`HashMap` / `HashSet`（`PS33`）、`Bytes.read_i64` / `read_u64`（`D35` Phase 1）、および値渡し・再帰・共用体を使う一般プログラム全般に効くアキュムレータ昇格（既存 `PS28`）・分解ヘルパ越しのスロット再構築と狭幅共用体圧縮（`PM44`）を実装する。
     - Stage A 完了時点で **`tsuzuri_fp` を 1 行も変更せずに** `benchmarks/algorithm`・`benchmarks/styles`・`benchmarks/handoff` を中間計測し、純粋にコンパイラ・標準ライブラリ改善だけで縮まった割合を記録する。
  2. **Stage B — 純粋関数型実装（`tsuzuri_fp`）・標準スキャナ API 側の改善と大ブロックキャッシュ採否判定（`D35` Phase 2・`PS34`・`PM45`）**:
     - `D35` Phase 2（承認後）で汎用 32-bit ASCII 整数スキャナ（`Bytes.read_i32` / `read_u32` / `parse_i32` / `parse_u32`）を追加し、`PS34` で `tests/benchmark_algorithm.mjs` の純粋関数型制約（`let mut` / `ref mut` / `while` / `for` / `break` / `continue` / `return` = 0）を 100% 維持したままデータ表現幅・インライン境界・線形 `Vec` ハフマン構築・単一パス CSV スキャナへ刷新する。
     - あわせて `PM45` Phase 1 で単一スレッド大ブロック（`64 KiB < size <= 2 MiB`）遅延返却キャッシュの実行時間対ピーク RSS トレードオフを `PS34` 適用前後で A/B 計測し、承認と明確な実益がある場合のみ Phase 2 を適用する（不要なら既定ランタイム無変更で閉じる）。

## 目的

1. 手続き型・関数型を問わず利用される標準ライブラリ（`Bytes`・`PriorityQueue`・`HashMap`・`HashSet`）とコード生成（`@tz.bytes.repeat_copy`・短スパン検索・アキュムレータ昇格・分解ヘルパスロット再構築・狭幅共用体レイアウト）の汎用ボトルネックを解消する。
2. 純粋関数型スタイルを維持したまま、`deflate` および `dijkstra` でも `regex` と同水準（手続き型比 `1.05〜1.12×` 前後）の実行速度とゼロ余剰ヒープ確保を達成する。

## 着手条件と停止条件

- **着手条件**:
  - 承認不要の 6 件＋2 Phase（`PS31`・`PS32`・`PS33`・`PM44`・`PS28`・`D35` Phase 1・`PS34`・`PM45` Phase 1）は直ちに並列レーンで着手できる。
  - `D35` Phase 2（公開 API 4 関数追加）と `PM45` Phase 2（ランタイム保持上限変更）は、それぞれの承認確認後にのみ着手する（未承認のまま Wave を締めくくる場合は、`D35` Phase 2 または `PM45` Phase 2 を規定に従い別チケットへ分離または不採用記録で完了させる）。
- **停止条件**:
  - **S1**: `tests/benchmark_algorithm.mjs` の純粋関数型静的ガード・全境界テスト（25/28/28 件）・1 MiB コーパス完全一致に 1 件でも失敗した場合。
  - **S2**: 手続き型 `Tsuzuri` 側のアルゴリズムベンチマークや `benchmarks/styles`・`benchmarks/apps` で有意な速度低下または未承認のピーク RSS 増加が発生した場合。
  - **S3**: CI に実行速度の合否しきい値を追加する変更が含まれた場合（`AGENTS.md` により禁止）。

## 子チケット一覧

| ID | 層 | 領域 | 内容 | 汎用性の区分 | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| [PS31](PS31-bytes-repeat-copy-short-match-registers-and-short-span-find-swar.md) | Stage A（コンパイラ） | `Bytes` 組み込みコード生成 | `@tz.bytes.repeat_copy` 非重複 `<= 16 B` レジスタ直接複写化と `Bytes.find` / `find_from` 短スパン GPR SWAR 経路 | 手続き型・FP 双方に効く | P1 | M | 不要 |
| [PS32](PS32-priority-queue-loop-bounds-proofs-and-flat-copy-single-pass-sift.md) | Stage A（標準ライブラリ） | `std/PriorityQueue.tz` | シフトループ境界検査消去、`pop` 前処理整理、小サイズ平坦 `Copy` 要素向け単一パス 4 分ヒープシフト | 手続き型・FP 双方に効く | P1 | M | 不要 |
| [PS33](PS33-hashmap-cold-sip13-outline-reflexive-eq-elision-and-scalar-probe.md) | Stage A（標準ライブラリ） | `std/HashMap.tz`・`HashSet.tz` | `sip13` の `@cold` 非インライン分離、`probe_*` 単一参照化・境界検査統合、スカラキー比較軽量化 | 手続き型・FP 双方に効く | P1 | M | 不要 |
| [PS28](PS28-accumulator-promotion-for-self-tail-recursion-moved-buffers-and-size-levels.md) | Stage A（コンパイラ・既存起票） | `src/llvm_accumulate.rs`・`self_tail.rs` | 自己末尾再帰アキュムレータ昇格、ムーブ行バッファ、自己参照更新、`-Os`/`-Oz`、`List.to_array` 往復除去 | 主に再帰・値渡し＋一部手続き型ループに効く | P2 | L | 不要 |
| [PM44](PM44-unpack-helper-slot-forwarding-and-multi-scalar-union-tag-packing.md) | Stage A（コンパイラ） | スロット転送・共用体レイアウト | フィールド分解小ヘルパ前段展開による元スロット再構築と、複数狭幅スカラ共用体のワード圧縮 | 前者は値渡し専用、後者は `union` 全般に効く | P2 | L | 不要 |
| [D35](../_features/D35-bytes-32bit-ascii-integer-scanners-and-fast-digit-loops.md) | Stage A / B（標準ライブラリ API） | `std/Bytes.tz` | Phase 1: `read_i64`/`read_u64` 18/19 桁高速ループ。Phase 2: `read_i32`/`read_u32`/`parse_i32`/`parse_u32` 追加 | 手続き型・FP 双方に効く | P2 | S | Phase 2 のみ要承認 |
| [PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) | Stage B（純粋 FP 実装） | `benchmarks/algorithm/*/tsuzuri_fp` | `walk_chain` 展開、線形 `Vec` 2 キュー Huffman、狭幅 `Token`/`DecodeEntry`、`const def` Fixed 表、単一パス CSV、SSSP `Vec<i32>` 分離 | 純粋 FP 実装（制約 100% 維持） | P1 | L | 不要 |
| [PM45](PM45-single-threaded-large-buffer-delayed-free-cache-evaluation.md) | Stage B（ランタイム評価） | `src/runtime/heap-small*` | 単一スレッド `64 KiB < size <= 2 MiB` 1 スロット遅延返却キャッシュの A/B 計測とピーク RSS トレードオフ判定 | 大ブロック反復確保に効くが常駐 RSS トレードオフあり | P3 | S | Phase 2 のみ要承認 |

## 仕様・レーン構成（G70）

共有合成ホットスポット（`_docs/language.md`・`_docs/architecture.md`・`_docs/benchmarks.md`・`_perfs/README.md`・`_features/README.md`）は統合ブランチ末尾で 1 回だけ生成・更新し、以下のファイル非重複レーンで並列実装します。

- **Lane 1（バイト複写・検索コード生成）**: `PS31` → `D35` Phase 1（`tests/bytes.rs` を共有するため直列；`src/llvm_bulk.rs`, `src/llvm_bytes_search.rs`, `std/Bytes.tz`, `tests/bytes.rs`）
- **Lane 2（`PriorityQueue` 標準ライブラリ）**: `PS32`（`std/PriorityQueue.tz`, `tests/priority_queue.rs`）
- **Lane 3（`HashMap` / `HashSet` 標準ライブラリ）**: `PS33`（`std/HashMap.tz`, `std/HashSet.tz`, `tests/hash_map.rs`）
- **Lane 4（分解ヘルパスロット転送・共用体圧縮）**: `PM44`（`src/llvm_simplify.rs`, `src/llvm_forward.rs`, `src/llvm_drop_plan.rs`, `src/llvm_layout.rs`, `crates/tsuzuri-fast-backend/src/lower.rs`, `tests/in_place_abi.rs`, `tests/value_layout.rs`）
- **Lane 5（アキュムレータ昇格 → `Bytes` 32-bit 公開 API 章更新）**: `PS28` → `D35` Phase 2（`_docs/language/05-control-and-expressions.md` を共有するため直列）
- **Lane 6（純粋 FP アルゴリズム実装 — Stage A 中間計測後に統合）**: `PS34`（`benchmarks/algorithm/{deflate,dijkstra}/tsuzuri_fp/*.tz`, `tests/benchmark_algorithm.mjs`）
- **Lane 7（ランタイム大ブロックキャッシュ A/B 評価 — `ci:full` 分離レーン）**: `PM45`（Phase 1 計測で不採用なら `src/runtime/` 変更なし・`ci.yml` のみで完結；Phase 2 採用時のみ独立または `ci:full` 付きで統合）

## 決定事項

- **D1（Stage A / Stage B の 2 段階計測による汎用改善効果の可視化）**: `PS34`（ベンチマークの FP 実装リファクタリング）を同時に混ぜるとコンパイラ・標準ライブラリ改善単体の寄与が分離できなくなるため、必ず Stage A 統合時点（`tsuzuri_fp` 無変更）の中間計測値と Stage B 統合時点（`PW41-after`）の最終計測値の両方を記録する。
- **D2（既存 `PS28` の取り込み）**: 自己末尾再帰アキュムレータ昇格と `List.to_array` 往復除去は、既に未親チケットとして起票されていた `PS28` と同一領域であるため重複起票せず、本 Wave の子チケット（Lane 5）として統合する。

## テスト計画

- 各子チケットの単体検証（T1）に加え、統合ブランチで T2 フル検証および `node scripts/check-pr-ready.mjs` を実行する。
- 静穏環境で `PW41-before`・`PW41-stageA`（FP ソース無変更）・`PW41-after` を取得する（`benchmarks/algorithm/run.mjs` 独立 3 試行、`benchmarks/run-styles.mjs`、`benchmarks/run-handoff.mjs`、`benchmarks/run-apps.mjs`）。

## 受け入れ条件

- [ ] 全子チケット（`PS28`・`PS31`・`PS32`・`PS33`・`PM44`・`PM45`・`D35`・`PS34`）が完了（または未承認 Phase 分離規則に従い整理）され、`_completed/` へ移動されている。
- [ ] Stage A（`tsuzuri_fp` 無変更）時点で `deflate/inflate`・`dijkstra/{build,sssp,bidir}`・`regex/dfa` の 1 反復あたり命令数・実行時間の改善が実測記録され、手続き型 `Tsuzuri` および `benchmarks/styles`・`benchmarks/apps` にデグレがない。
- [ ] Stage B（`PW41-after`）時点で `tests/benchmark_algorithm.mjs` の純粋関数型静的制約を 100% 満たしたまま `deflate`・`dijkstra`・`regex` 全 9 種目の実測結果が `_docs/benchmarks.md` に記録されている。
- [ ] `node scripts/check-pr-ready.mjs`・ワークスペース全 Rust テスト・該当 Node E2E スイートがすべて通過する。

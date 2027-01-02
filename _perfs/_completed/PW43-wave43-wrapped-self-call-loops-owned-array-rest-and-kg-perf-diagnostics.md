# PW43: Wave 43: ラップ自己呼び出しの順序保持・コールバック転送定数スタック化、非 `Copy` 所有配列分解、および知識グラフ・複写／2 乗警告（`W1006`・`W1016`）整合（5 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW43 |
| 分類 | Wave（実装単位の親チケット。`src/self_tail.rs` と `FunctionEmitter::wrap_plan` を共有するラップ自己呼び出しループ化 2 件、その採用判定を共有する知識グラフ・`W1006`・`W1016` 診断整合 2 件、および非 `Copy` 所有配列の先頭消費分解 1 件の一括編成） |
| 優先度 | P2（`PS02`・`PS03`・`GE20` の実装後に残っている再帰スタック枯渇（`Int.min`／`max`、浮動小数点／`@checked`／オーバーフローレポート時 `+`・`*`、`Drop` 共存下の転送コールバック）と、コード生成のループ化計画が知識グラフ・`W1006`・`E1031`・`W1016` に反映されない不整合、および非 `Copy` 所有配列の先頭分解手段の欠落を一括で解消する） |
| 規模 | XL（子チケット 5 件：`PS30` M・`PS25` M・`GE25` M・`GE31` M・`GE26` L） |
| 依存 | ([PW41](../PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md)), ([PW42](PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md)), [PS30](PS30-wrapped-self-call-loops-for-forwarded-callbacks-in-drop-observing-programs.md), [PS25](PS25-order-preserving-constant-stack-loops-for-wrapped-self-calls.md), [GE25](../../_features/_completed/GE25-reflect-self-tail-loop-plans-in-knowledge-graph-and-copy-diagnostics.md), [GE31](../../_features/_completed/GE31-w1016-missed-part-copies-computed-slices-and-single-chunk-lists.md), [GE26](../../_features/_completed/GE26-owned-rest-pattern-for-non-copy-array-elements.md) |
| 後続 | [PW45](PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)・[PS02](PS02-trmc-associative-accumulator-and-borrowed-list-view-tail-loops.md)・[PS03](PS03-owned-array-rest-pattern-zero-copy-offset-transfer.md)・[GE20](../../_features/_completed/GE20-quadratic-accumulation-warnings-and-fp-perf-guides.md)・[PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md)・[PW41](../PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 子チケット | PS30, PS25, GE25, GE31, GE26 |
| 状態 | done |
| 起票 | 2027-01-02（Wave 33〜35 実装・レビュー検出チケットのうち `src/self_tail.rs`・`wrap_plan`・所有配列分解を共有する 5 件を集約して起票） |
| 承認 | 一部要承認（`PS25` Phase 2 の深さ比例ヒープ記録ループ、`GE25` で知識グラフ `recursion` に新規分類値を追加する場合、および `GE26` の非 `Copy` 所有配列分解構文／標準 API 仕様のみ要承認。`PS30`、`PS25` Phase 1、`GE25` の既存 `"self_tail"` 統合＋複写診断整合、および `GE31` は承認不要で即着手可能） |
| 主な影響ファイル | `src/self_tail.rs`, `src/llvm/emitter_expr.rs`, `src/llvm_io_direct.rs`, `src/llvm_control.rs`, `src/llvm_quadratic.rs`, `src/llvm_drop_plan.rs`, `src/kg_capture.rs`, `src/copies.rs`, `src/effects.rs`, `src/control.rs`, `src/syntax.rs`, `src/ownership.rs`, `benchmarks/list-memory/Main.tz`, `tests/tail_recursion.rs`, `tests/overflow_report.rs`, `tests/stack_overflow.mjs`, `tests/kg.rs`, `tests/copy_cost.rs`, `tests/diagnostics.rs`, `tests/ownership.rs`, `tests/pattern_matching.rs`, `_docs/language/05-control-and-expressions.md`, `_docs/language/06-numerics-recursion-abi.md`, `_docs/language/07-diagnostics.md`, `_docs/architecture/04-ownership-and-lowering.md`, `_docs/architecture/05-llvm-wasm-and-abi.md` |

## 実装者向け早見

- Wave 33〜35 の後続チケットのうち、**`src/self_tail.rs`・`FunctionEmitter::wrap_plan`・`tests/tail_recursion.rs`・`_docs/language/06-numerics-recursion-abi.md` に集中する全 5 件**を 1 つの Wave に集約します。
- これら 5 件を別々の Wave に分散させると、`wrap_plan` の採用条件をコード生成とフロントエンド解析（知識グラフ・`copies::sites`・`W1016`）の間で何度も書き換える競合が発生します。本 Wave では **「先にコード生成側のループ化対象を確定させ、次にその単一の採用判定関数を知識グラフと診断へ接続し、最後に非 `Copy` 所有配列分解を統合する」** という一貫した順序で着地させます。
  1. **Step 1 — ラップ自己呼び出しループ化の対象確定（`PS30` → `PS25`）**:
     - `PS30` で、`Drop`／`Rc`／`Arc` を扱うプログラムでも仮引数のまま転送するだけのコールバック（`ParamPass::FunctionCarrier`）を持つ関数（`List.cons (f v) (map f rest)` など）を定数スタックループ化する。
     - `PS25` Phase 1（承認不要）で `Int.min`・`Int.max` をアキュムレータループに追加し、Phase 2（承認後）で浮動小数点・`@checked`・オーバーフローレポート有効時の `+`・`*` を評価順保持の定数スタックループにする。
  2. **Step 2 — 単一の `wrap_plan` 採用判定の抽出と知識グラフ・診断の同期（`GE25` → `GE31`）**:
     - `GE25` と `GE31` の双方が要求している「コード生成の外から呼び出せる単一の `wrap_plan` 採用判定関数」を Step 1 完了後の条件で 1 回だけ抽出し、`GE25` で知識グラフ `recursion` と `PS03` `ParamPass::ArrayView` の `W1006`／`@no_copy`／`@no_alloc` 除外へ反映し、続けて `GE31` で `--warn perf`（`W1016`）の非ループ化残り複写・終端包含 `..`／`^k` スライス・1 チャンクリスト誤検出解消へ反映する。
  3. **Step 3 — 非 `Copy` 要素の所有配列先頭消費分解（`GE26`）**:
     - Step 1〜2 と並行して `GE26` Phase 1（所有の残りパターン／所有スライス型／標準ライブラリ消費 API の設計比較と承認）を進め、承認後に `src/control.rs`・`src/ownership.rs`・`src/llvm_drop_plan.rs`・`src/self_tail.rs` へ実装する。

## 目的

1. `Drop`／`Arc` を含むプログラムのコールバック転送再帰（`PS30`）、`Int.min`／`Int.max` 再帰および順序依存の数値／`@checked`／オーバーフローレポート再帰（`PS25`）を深さ 1,000,000 でも定数スタックで完走させ、`Drop` 順序・丸め結果・例外／レポート位置を 100% 維持する。
2. コード生成のループ化可否と知識グラフ `recursion`・暗黙複写警告 `W1006`・エフェクト検査 `E1031`（`GE25`）・2 乗時間警告 `W1016`（`GE31`）の判定を単一の共通関数で完全に一致させる。
3. 非 `Copy` 要素の所有配列（`[string]` など）を要素複製なし・未消費要素 1 回解放保証付きで先頭から消費する手段を提供する（`GE26`）。

## 着手条件と停止条件

- **着手条件**:
  - `PS30`・`PS25` Phase 1・`GE25`（既存 `"self_tail"` 分類を使う場合）・`GE31`・`GE26` Phase 1（設計比較）は承認不要で着手できる。
  - `PW41` の `PS28`（`src/self_tail.rs`・`src/llvm_quadratic.rs`）および `PM44`（`src/llvm_drop_plan.rs`）と対象ファイルが重なるため、`PW41` 完了後のウォーム Worktree で着手することを推奨する。
  - `PS25` Phase 2、`GE25` で `recursion` に新分類値を設ける場合、および `GE26` Phase 2 はそれぞれの承認確認後に実装する（未承認のまま先行分を着地させる場合は該当 Phase を分離または保留できる）。
- **停止条件**:
  - **S1**: `tests/tail_recursion.rs` の `ps02_wrapped_self_calls_keep_the_drops_that_the_program_sees` における `Drop` 実行順または `Arc.strong_count`、浮動小数点の ULP、`@checked` の例外位置、オーバーフローレポートの位置・件数が再帰実行と 1 件でも異なった場合。
  - **S2**: `@no_copy` または `@no_alloc` で受理した関数が、借用ワーカー特殊化や `-O0`／`-O3`・native／`wasm32` のいずれかの構成で実際に複写・確保を実行する場合。
  - **S3**: `GE31` の `W1016` 拡張により、`examples/`・`benchmarks/` で線形時間コードへの誤検出が増えた場合。

## 子チケット一覧

| ID | 領域 | 内容 | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- |
| [PS30](PS30-wrapped-self-call-loops-for-forwarded-callbacks-in-drop-observing-programs.md) | 再帰ループ化・解放観測 | `Drop`／`Rc`／`Arc` を扱うプログラムで仮引数のまま転送するコールバックを持つラップ自己呼び出しのループ化 | P2 | M | 不要 |
| [PS25](PS25-order-preserving-constant-stack-loops-for-wrapped-self-calls.md) | 再帰ループ化・数値順序 | Phase 1: `Int.min`／`Int.max` アキュムレータ。Phase 2: 浮動小数点・`@checked`・オーバーフローレポート時の順序保持定数スタック化 | P2 | M | 承認済み（2027-01-02、委任決定） |
| [GE25](../../_features/_completed/GE25-reflect-self-tail-loop-plans-in-knowledge-graph-and-copy-diagnostics.md) | 知識グラフ・複写診断 | `wrap_plan` 採用条件の共通関数化、知識グラフ `recursion` への反映、`PS03` `ArrayView` の `W1006`／`E1031` 除外 | P3 | M | 不要（既存 `"self_tail"` 使用） |
| [GE31](../../_features/_completed/GE31-w1016-missed-part-copies-computed-slices-and-single-chunk-lists.md) | `--warn perf`（`W1016`）精度 | 非ループ化自己呼び出し残り複写と `..`／`^k` スライスの検出、および局所 1 チャンクリスト添字誤検出の抑止 | P3 | M | 不要 |
| [GE26](../../_features/_completed/GE26-owned-rest-pattern-for-non-copy-array-elements.md) | 言語機能／所有配列分解 | 非 `Copy` 要素の所有配列を先頭から複製なしで消費する構文（または標準 API）と未消費範囲の解放計画 | P3 | L | 承認済み（2027-01-02、委任決定・候補 3） |

## 仕様・レーン構成（G70）

全 5 件が `src/self_tail.rs` を共有し、かつ `src/runtime/`・`vsc/`・ホスト別 CI ワークフローを変更しないため、**1 本のウォーム Worktree 上の直列コミット列（＋並行設計検討）** として構成し、プルリクエストの CI は **`ci.yml`（＋`docs.yml`・`repo-kb.yml`）のみ**で検証します。

- **Lane 1（`self_tail.rs` コア＆知識グラフ・診断同期 — ウォーム Worktree 直列）**: `PS30` → `PS25` → `GE25` → `GE31` → `GE26` Phase 2
- **並行設計トラック（コード編集なし）**: Lane 1 で `PS30`・`PS25` Phase 1・`GE25`・`GE31` を実装している間に、`PS25` Phase 2 の計測条件と `GE26` Phase 1（候補 1〜3 の構文・解放規則比較）の承認判断を並行して確定させる。

## 決定事項

- **D1（`wrap_plan` 採用条件の単一実装化）**: `GE25` Phase 1 と `GE31` Phase 1 が共通して必要とする `wrap_plan` の採用条件関数は、`PS30`・`PS25` のループ化条件を反映した上で 1 箇所だけに定義し、`FunctionEmitter::wrap_plan`・`kg_capture`・`llvm_quadratic` の 3 者から呼び出す（条件の複製を禁止する）。
- **D2（`src/self_tail.rs` 競合の単一レーン封じ込め）**: 5 子チケットすべてが `src/self_tail.rs` を編集するため、無理に並列 Worktree へ分割してマージ競合を起こすのではなく、1 つのウォーム Worktree で 1 チケット = 1 コミットの直列トレインとして積み上げる。

## テスト計画

- 各ステップで `suite_codegen`（`tail_recursion`）・`suite_ownership`（`copy_cost`・`ownership`）・`suite_numeric`（`overflow_report`）・`suite_tooling`（`kg`）・`suite_frontend`（`diagnostics`・`pattern_matching`）・`suite_types`、`node tests/stack_overflow.mjs`、`node tests/overflow_report.mjs`、`node tests/control.mjs`、`node tests/benchmark_list_memory.mjs`、`node tests/allocator.mjs`、`node tests/wasm_heap.mjs` を実行する。
- 統合ブランチ末尾で `_docs/language.md`・`_docs/architecture.md`・`repo-kb` を一括再生成し、T2 フル検証と `node scripts/check-pr-ready.mjs` を通過させる。

## 受け入れ条件

- [x] 全子チケット（`PS30`・`PS25`・`GE25`・`GE31`・`GE26`）が完了（または未承認 Phase 分離規則に従い整理）され、`_completed/` へ移動されている。
- [x] `PS30`・`PS25` の対象再帰が native・`wasm32` の `-O0`・`-O3` で深さ 1,000,000 を完走し、`Drop` 実行順・`Arc.strong_count`・浮動小数点丸め・`@checked` 例外・オーバーフローレポートが再帰実行と一致する。
- [x] 知識グラフ `recursion`・`W1006`・`@no_copy`／`@no_alloc`（`E1031`）・`W1016` の判定が実際のコード生成ループ化および 1 チャンクリスト表現と一致し、`examples/`・`benchmarks/` で `W1016` の誤検出が 0 件である。
- [x] `GE26` で承認された方式により、非 `Copy` 所有配列の先頭消費走査と途中脱出時の未消費要素 1 回解放が native・`wasm32` で検証されている。
- [x] `node scripts/check-pr-ready.mjs`・ワークスペース全 Rust テスト・対象 Node スイートがすべて通過する。

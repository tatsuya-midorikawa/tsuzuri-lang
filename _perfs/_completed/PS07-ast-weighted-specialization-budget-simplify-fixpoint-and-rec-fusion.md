# PS07: AST コスト重み付き特殊化予算、簡約→末尾再帰→融合の再適用パイプライン、および大関数 `last_use` 分割スケーリング

| 項目 | 内容 |
| --- | --- |
| ID | PS07 |
| 分類 | 実行速度・ビルド時間スケーリング（パス順序の相互作用解消と大関数での最適化一括打ち切り回避） |
| 優先度 | P2（小さなラッパ関数展開の予算枯渇やパス 1 回実行による融合取りこぼし、および 1,600 式超の大関数での `last_use`／簡約スキップによる急激な性能崖を解消する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW36](PW36-wave36-closure-specialization-and-in-place-state-handoff.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-C12、FP-C21、FP-C24、FP-D14、FP-M08 の本体実装部、FP-M09 の閾値調整部）・[PR73](_completed/PR73-per-function-specialization-budget-and-refusal-report.md)・[GE19](../_features/_completed/GE19-fusion-and-optimization-budget-diagnostic-reports.md) |
| 親 | [PW36](PW36-wave36-closure-specialization-and-in-place-state-handoff.md) |
| 担当提案 ID | FP-C12, FP-C21, FP-C24, FP-D14, FP-M08（予算スケール部）, FP-M09（閾値調整部） |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（コンパイル時間とバイナリサイズ悪化なきことを実測検証した上での内部パス順序・予算モデル改善） |
| 主な影響ファイル | `src/call_specialization.rs`, `src/llvm_simplify.rs`, `src/self_tail.rs`, `src/fusion_law.rs`, `src/last_use.rs`, `std/Iter.tz`, `tests/suite_codegen.rs` |

## 実装者向け早見

- 各最適化パス単体は正しくても「パスの実行順序」や「一律の個数上限」によって最適化が不成立になる 6 件の構造問題を解消します。
  1. **FP-C12 / FP-M09**: 関数ごとの特殊化上限（現在の一律個数カウント、PR73）を、展開先関数の AST ノード数とホットループ内重みに基づくコスト予算へ精緻化し、1〜3 行の軽量コンビネータが個数上限だけで打ち切られないようにしつつコード膨張を防ぐ。
  2. **FP-C21**: 「簡約（インライン展開・定数畳み込み）→ 自己末尾再帰ループ化（`self_tail`）→ ストリーム融合（`fusion_law`）→ 融合後ループの軽量事後簡約」のパイプライン連携を整え、ヘルパ関数を展開した結果として現れた末尾再帰や融合パイプラインを確実に取り切る。
  3. **FP-C24**: `std/Iter.tz` 等の多相コンビネータで単相化・簡約後に定数タグ（`Step::Yield`／`Done`）が露出する高階ヘルパのインライン閾値を調整し、抽象イテレータ層が残らないようにする。
  4. **FP-D14**: 自己再帰関数の本体内部に含まれる標準ライブラリパイプライン（例: 分割統治の各段での `Array.filter`／`Array.fold`）に対しても、再帰呼び出し自体を展開することなく本体内パイプラインの融合が確実に適用されるようにする。
  5. **FP-M08**: 大規模関数（生成コードや長いテスト関数・パーサ等）で式数上限（例: 1,600 式）を超えた瞬間に `last_use` や簡約が関数丸ごと無効になってクローンだらけになる「性能の崖」を防ぐため、独立したトップレベル文／分岐ブロック単位での局所解析・線形ビットセット化によって大関数でもコンパイル時間を線形に保ったまま最適化する。

## 目的

1. ヘルパ関数で分割して書いたパイプライン・末尾再帰と、1 関数にベタ書きしたコードとの性能差をなくす。
2. 大きな関数の中に書かれたパイプラインや所有値ムーブが、関数全体のサイズを理由に突然ディープクローンへ劣化する現象を解消する。

## 現状と計測

- 簡約パスがインライン展開した後に初めて自己末尾再帰形や融合可能形が現れるケース、および融合展開後に既知コンストラクタ分解（case-of-known-constructor）が残るケースで、1 パス固定順序では取りこぼしが生じる。
- `last_use.rs`／`llvm_simplify.rs` の固定上限を超えた大関数では最適化が一括スキップされる（診断通知自体は Wave 33 の `GE19` で追加する）。
- `src/llvm_simplify.rs` の `apply_subst_only` は、置き換えた式の `Span` を使用位置ごとに分けない（[PB57](_completed/PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md) の前からの動作。結果が誤る入力は見つかっていない）。不動点と予算を変更するときに確認する。

## 変えてはいけない意味

- フルワークスペースビルド時間および `std` 込みコンパイル時間を 5% 以上悪化させないこと（再適用は「前段パスで実際に新規パイプラインまたは自己再帰候補が露出した関数のみ」に限定し、無変化関数を再走査しない）。
- 再帰関数のインライン無限展開を起こさないこと。

## 進め方

### Phase 1: 変更フラグ駆動の簡約→末尾再帰→融合→事後簡約パイプラインと再帰関数内融合（FP-C21、FP-D14、FP-C24）
- 簡約パスで新規呼び出し／パイプラインが露出した関数のみ `self_tail` と `fusion_law` を通し、融合が発生した関数には軽量な局所簡約（既知レコード／タプル／`Maybe` 射影除去）を 1 回適用する。
- 再帰関数の本体内パイプラインに対する `fusion_law` 適用漏れがないことを検証・修正する。

### Phase 2: AST 重み付き特殊化予算と大関数 `last_use` の線形スケーリング（FP-C12、FP-M08、FP-M09）
- `call_specialization.rs` に AST サイズ重みとループ深度ボーナスを導入する。
- `last_use.rs` の変数追跡をコンパクトなローカル ID ビットセット／逆順 1 パス走査に整理し、数千式の関数でも二次時間にならずムーブ判定が維持されるようにする。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] ヘルパ関数越しに書いた末尾再帰・融合パイプラインと、2,500 式規模の大関数内に置かれたパイプライン／所有値ムーブの双方で、小関数直書きと同じ最適化結果が得られる。
- [x] `benchmarks/styles` 全体のビルド時間とバイナリサイズが悪化しない。

## 実装と検証（2026-12-31）

### 実装内容
- **Phase 1（FP-C21、FP-D14、FP-C24）**:
  - `src/llvm_simplify.rs`: 変更フラグ駆動の差分不動点（`MAX_SIMPLIFY_ROUNDS = 4`、変更済み関数および小型変更済み関数の直接呼び出し元のみ再走査）、`record_field_knowns` での `Block`／`Local`／`Field` 経由の既知関数フィールド伝播、`arg_has_known_fields` の可変借用透過、`SCRUTINEE_BODY_NODES = 192` 調整、`apply_subst_only` での使用位置 `Span` 保持を実装。
  - `std/Iter.tz`: `Unfold` の `Iterator` 実装へ直接の `fn __step` を追加。
  - `src/fusion_law.rs`: `self_tail::plan` を用いた前方順次走査の自己末尾再帰コンシューマ展開（`expand_self_tail_seq_consumer`、Form 1b／Form 2 共通）、融合後の軽量局所簡約（`post_fusion_simplify`）、および複数プッシュ時の合計複製ノード上限（`push_count * k_body_nodes <= DUPLICATE_BODY_NODES`）を実装。
- **Phase 2（FP-C12、FP-M08、FP-M09）**:
  - `src/call_specialization.rs`・`src/llvm/emitter_expr.rs`: 展開先 AST ノード数重み付き特殊化コスト（`SMALL_SPEC_NODES = 32`、プログラム予算はループ深度非依存で並列／直列の決定性を維持）と、ホットループ内のコスト割引および小型コンビネータ（`<= 24` ノード）向けの有界ボーナス（`enter_loop`／`leave_loop`）を実装。
  - `src/last_use.rs`: 密ローカル ID インデックス（`LocalIndex`）＋ビットセット `Live`（`Vec<u64>`）による線形スケーリングと、`BUDGET` 超過時にトップレベル文／分岐ブロック単位へフォールバックする分割解析（`analyze_partitioned`）を実装。

### 検証コマンドと結果
- `cargo fmt --all -- --check`: 通過
- `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）
- `node scripts/slot.mjs -- cargo test --locked --lib llvm::simplify`: 20 passed, 0 failed
- `node scripts/slot.mjs -- cargo test --locked --lib specialization_limits`: 4 passed, 0 failed
- `node scripts/slot.mjs -- cargo test --locked --lib list_cons_tail_handoff_survives_last_use_budget_exhaustion`: 1 passed, 0 failed
- `node scripts/slot.mjs -- cargo test --locked --test suite_codegen simplify`: 21 passed, 0 failed（新規 2 件追加）
- `node scripts/slot.mjs -- cargo test --locked --test suite_codegen call_specialization`: 36 passed, 0 failed（新規 1 件追加）
- `node scripts/slot.mjs -- cargo test --locked --test suite_ownership last_use`: 45 passed, 0 failed（新規 2 件追加）
- `node scripts/slot.mjs -- cargo test --locked --test suite_stdlib fusion_law`: 32 passed, 0 failed
- `node scripts/slot.mjs -- cargo test --locked --test suite_stdlib std_argument_order`: 24 passed, 0 failed
- `node scripts/slot.mjs -- node tests/benchmark_styles.mjs target/debug/tsuzuri`: 通過（`hof` 1517 ms / 53,848 B、`lazy` 700 ms / 54,216 B、`fuse` 564 ms / 53,672 B、`reduce` 496 ms / 53,240 B、`arrays` 518 ms / 53,256 B。`fp_user_combinators` の中間配列確保と `fp_iter_unfold`／`fp_iter_range` のループ内間接呼び出しが消滅し IR 行数も減少）

### 変更ファイル
- `src/call_specialization.rs`
- `src/fusion_law.rs`
- `src/last_use.rs`
- `src/llvm/emitter_expr.rs`
- `src/llvm_simplify.rs`
- `std/Iter.tz`
- `tests/call_specialization.rs`
- `tests/last_use.rs`
- `tests/simplify.rs`
- `_perfs/_completed/PS07-ast-weighted-specialization-budget-simplify-fixpoint-and-rec-fusion.md`

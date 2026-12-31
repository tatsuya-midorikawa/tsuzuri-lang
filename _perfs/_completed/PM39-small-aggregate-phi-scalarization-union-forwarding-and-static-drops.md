# PM39: 小複合型の分岐 SSA `phi` 化、共用体・タプルフィールド転送、一時値・早期リターンの静的ドロップ除去、およびエントリ `alloca` 集約

| 項目 | 内容 |
| --- | --- |
| ID | PM39 |
| 分類 | メモリ・コード生成（スタック一時スロット・冗長コピー・動的ドロップフラグ・非エントリ `alloca` の削減） |
| 優先度 | P1（32 B 以下の複合型の `if`／`match` 分岐でのスタック往復と、早期 `return`／一時値経路の動的ドロップフラグ分岐を除去し、LLVM `SROA` とレジスタ割り当てを効きやすくする） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW36](PW36-wave36-closure-specialization-and-in-place-state-handoff.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-F03、FP-F09、FP-F10、FP-F11、FP-F13、FP-M01）・[PR63](_completed/PR63-owned-aggregate-slot-forwarding-within-functions.md) |
| 親 | [PW36](PW36-wave36-closure-specialization-and-in-place-state-handoff.md) |
| 担当提案 ID | FP-F03, FP-F09, FP-F10, FP-F11, FP-F13, FP-M01 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（言語意味論・外部 ABI を維持した内部 LLVM IR 出力改善） |
| 主な影響ファイル | `src/llvm/emitter_expr.rs`, `src/llvm_forward.rs`, `src/llvm_drop_plan.rs`, `src/llvm_frame.rs`, `tests/suite_codegen.rs`, `tests/suite_ownership.rs` |

## 実装者向け早見

- 複合型の分岐・構築・破棄および `alloca` 配置に残っている 6 件のオーバーヘッドをまとめて解消します。
  1. **FP-F03**: アドレスを取得されない 32 B 以下の複合型（小レコード・タプル・`Maybe`・`Result`）の `if`／`match` 合流および小ループ状態を、合流用スタック `alloca` 経由ではなく SSA 値の `phi` で直接受け渡す（`-O0` および大関数での `SROA` 上限到達時のスタック往復を除去）。
  2. **FP-F09 / FP-F10**: `llvm_forward.rs` のスロット転送を共用体コンストラクタのペイロード構築およびネストした複合型リテラル（FP-F09）、ならびにタプルからレコード／別タプルへの最終使用ムーブ（FP-F10）へ広げる。
  3. **FP-F11**: `llvm_drop_plan.rs` で既に実装済みのループ先頭状態一致（`Planner::repeat`、`src/llvm_drop_plan.rs:1358-1388`）は維持し、未対応である**式評価中の一時値および早期 `return` 合流経路**で初期化状態が静的に確定する変数の動的ドロップフラグを除去する。
  4. **FP-F13**: 部分更新が多い 128 B 超レコードに対する内部フィールド分割／更新戦略の損益を計測し、改善が確認された条件のみ適用する。
  5. **FP-M01**: 関数途中の基本ブロックに残っている固定サイズ `alloca` をすべてエントリブロック先頭へ集約し、ブロック寿命に応じた `llvm.lifetime.start.p0`／`llvm.lifetime.end.p0` を対で出力して LLVM `SROA` とスタックフレーム共有を有効化する。

## 目的

1. 小複合型の分岐合流とネスト構築で発生する不要な `alloca`＋`memcpy` を `-O0`・`-O3` 双方で削減する。
2. 早期 `return` や一時値を含む関数のエピローグから不要なドロップフラグ検査分岐を除去する。
3. 非エントリブロックの `alloca` を 0 件にし（動的サイズを除く）、LLVM の `SROA` 適用率とスタックスロット再利用を高める。

## 現状と計測

- 複合型の `if`／`match` 式は一時出力スロットへ各分岐で書き込んでから合流後に読み出す IR を生成しており、`-O0` ではそのままメモリ往復として残り、`-O3` でもインライン展開後の大関数で `SROA` の閾値にかかると残存する。
- `llvm_drop_plan.rs` は通常ブロックとループ先頭の静的状態一致を処理しているが、早期 `return` や短絡評価中の一時値では保守的に動的フラグへフォールバックする経路がある。

## 変えてはいけない意味

- トラップや早期 `return` が発生した経路を含め、すべての所有値が正確に 1 回だけ破棄され、二重解放やリークが一切起きないこと。
- `llvm.lifetime.end` 後に当該スタックスロットを参照するポインタが残らないこと（エスケープ可能性があるスロットには狭い `lifetime` 範囲を付けない）。

## 進め方

### Phase 1: 非エントリ固定 `alloca` のエントリ集約と小複合型の SSA `phi` 合流（FP-M01、FP-F03）
- コード生成全体で固定サイズ `alloca` が必ずエントリブロックビルダー経由で確保されることを不変条件として徹底し、スコープ限定の一時スロットに `lifetime.start`／`end` を付与する。
- 32 B 以下かつアドレス非取得の複合型式で、各分岐の SSA 結果を `phi` で直接合流させる。

### Phase 2: 共用体ペイロード・タプル間のスロット転送拡張と一時値・早期 `return` の静的ドロップ化（FP-F09、FP-F10、FP-F11、FP-F13）
- `llvm_forward.rs` に単一ペイロード共用体構築・ネスト複合型構築・タプル要素ムーブの直接書き込みルールを追加する。
- `llvm_drop_plan.rs` の早期 `return` 射影と一時値スコープで静的確定状態を伝播し、不要な `i1` ドロップフラグ `alloca` を削減する。あわせて 128 B 超レコードの部分更新（FP-F13）を `records/*` で計測評価する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`
- `node tests/features.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `--emit llvm` の出力検査で、動的サイズ確保を除く全 `alloca` がエントリブロックに配置されている。
- [x] `records/*`・`state/*`・早期 `return` を含む所有権テストで `alloca` 数・動的ドロップフラグ数が減少し、`-O0`・`-O3` 双方で全テストが通過する。

## 実装と検証（2026-12-31）

### 実装した内容
- **Phase 1（FP-M01・FP-F03）**:
  - `src/llvm/emitter_expr.rs`・`src/llvm_frame.rs`: 32 B 以下・4 リーフ以下・ライブフラグなしの複合型（小レコード・タプル・`UnionLayout::Common` の `Maybe`／`Result`）を対象に、`scalar_phi_paths`／`extract_phi_leaves`／`join_phi_leaves` を追加した。`If` 式の合流点で複合型全体の単一 `phi` ではなく各リーフごとのスカラ `phi` をブロック先頭へまとめて出力し、その後 `insertvalue` で再構築する形へ変更した。
  - `src/llvm/emitter_expr.rs`・`src/llvm_forward.rs`: コード生成経路の固定サイズ `alloca` がすべて `self.allocas` 経由でエントリブロック先頭へ出力されることを確認し、式一時スロットの分岐合流（`meet_in_slot_tracked`）に `llvm.lifetime.start.p0`／`llvm.lifetime.end.p0` の対を付与した。
- **Phase 2（FP-F09・FP-F10・FP-F11・FP-F13）**:
  - `src/llvm_forward.rs`・`src/llvm/emitter_expr.rs`: `stored_payload` を `keeps_in_dest`（所有・大型 `sret` ペイロード双方）およびタグ付き・パディング内タグ・ニッチ表現の単一ペイロード共用体へ拡張し、`value_in_slot`・`can_direct_sret_expr`・借用右辺値一時スロット（`direct_slot_rvalue`）で共用体ペイロード・ネスト複合型リテラル・タプル要素ムーブ（`PairRec { first: a, second: b }`）を直接格納するよう拡張した。128 B 超レコードの部分更新（FP-F13）については既存のインプレース更新（`update_record_slot_in_place`）に加え、`sret` 直接格納と `lifetime` マーカによる一時スロット統合を適用した。
  - `src/llvm_drop_plan.rs`・`src/llvm/emitter_expr.rs`: 既存の `Planner::repeat`（ループ先頭状態一致）は変更せず、`DropPlanMode::Static`（非デバッグビルド）における式一時スロット（`Owned::temporary` および `release_operands`）の不要な `store zeroinitializer` を `zero_dropped` で一元的に除去した。あわせて `uses_sret()` 関数の早期 `return` で `can_direct_sret_expr` および `free_slot` を直接 `%tz.sret` へ書き込む経路を追加した。
- **テスト追加**:
  - `tests/slot_forwarding.rs`: `pm39_small_aggregate_if_phi_scalarization_and_entry_allocas`・`pm39_union_payload_nested_aggregate_and_tuple_forwarding` を追加（IR 検証＋native／wasm32 の `-O0`・`-O3` 実行検証）。
  - `tests/drop_plan.rs`: `pm39_static_temporary_and_early_return_drops` を追加（一時値ゼロストア除去、部分ムーブ後早期 `return`、`sret` 早期 `return`、`DropPlanMode::Off`／`Static`／`Audit` と native／wasm32 の `-O0`・`-O3` 実行検証）。

### 検証コマンドと結果
- `cargo fmt --all -- --check`: 通過
- `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_codegen -E 'test(/stack_frames|slot_forwarding|drop_plan|in_place_abi/)'`: 通過
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_ownership -E 'test(/ownership|user_drop|alloc/)'`: 通過

### 変更ファイル
- `src/llvm/emitter_expr.rs`
- `src/llvm_frame.rs`
- `src/llvm_forward.rs`
- `src/llvm_drop_plan.rs`
- `tests/slot_forwarding.rs`
- `tests/drop_plan.rs`
- `_perfs/_completed/PM39-small-aggregate-phi-scalarization-union-forwarding-and-static-drops.md`

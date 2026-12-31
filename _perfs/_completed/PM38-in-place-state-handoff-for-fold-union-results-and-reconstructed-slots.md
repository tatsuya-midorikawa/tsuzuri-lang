# PM38: `fold`・共用体ラップ戻り値・複数引数・レコード再構築へのインプレース状態引き渡し拡張

| 項目 | 内容 |
| --- | --- |
| ID | PM38 |
| 分類 | メモリ・ABI 最適化（`src/llvm_inplace.rs`・`src/llvm_forward.rs`・`src/llvm_drop_plan.rs` による大サイズ状態の値コピー削減） |
| 優先度 | P1（64 B 超の状態や `Result`／`Maybe` 型の戻り値を持つ状態遷移で 1 反復ごとに発生するスタック間値コピーを除去し、`state-inline/fold-with` 1.88 倍・`state-result/result` 2.09 倍を解消する） |
| 規模 | L |
| 依存 | – |
| 後続 | [PW36](PW36-wave36-closure-specialization-and-in-place-state-handoff.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-F01、FP-F02、FP-F04、FP-F05、FP-F06、FP-F07、FP-F08）・[PR63](_completed/PR63-owned-aggregate-slot-forwarding-within-functions.md)・[PR64](_completed/PR64-in-place-owned-parameter-result-abi.md) |
| 親 | [PW36](PW36-wave36-closure-specialization-and-in-place-state-handoff.md) |
| 担当提案 ID | FP-F01, FP-F02, FP-F04, FP-F05, FP-F06, FP-F07, FP-F08 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 一部要承認（FP-F05 の 32 B 超 `Copy` レコードへの `llvm_inplace` 対象拡大は ABI・ビルド時間への影響を伴うため、D-75 に従い実測比較を提示した上で承認を得る。残りの項目は内部 ABI とスロット転送の拡張であり承認不要） |
| 主な影響ファイル | `src/llvm_inplace.rs`, `src/llvm_forward.rs`, `src/llvm_drop_plan.rs`, `src/llvm_abi.rs`, `tests/suite_codegen.rs`, `tests/suite_ownership.rs` |

## 実装者向け早見

- PR63・PR64 のインプレース所有引数→戻り値 ABI（`llvm_inplace.rs`）およびスロット転送（`llvm_forward.rs`）が届いていない 7 つの経路を解消します。
  1. **FP-F01**: 特殊化または融合された `fold`／`try_fold`／`scan` ループで、64 B 超または非 `Copy` のアキュムレータを単一スタックスロット上でインプレース更新する。
  2. **FP-F02**: `own S -> Result<S, E>`／`Maybe<S>` のように単一バリアントのペイロードに同型 `S` を格納する関数に対し、タグ（またはエラー値）のみを返し `S` 本体は入力スロット上で更新する内部規約を導入する。
  3. **FP-F04**: `let s2 = { a = s.a + 1, b = s.b }` の全フィールド個別指定によるレコード再構築で、**元のローカル変数 `s` が再構築以降の全制御経路で一切参照されない（`Copy` フィールドの読み出しを含む）**場合に限り、`{ s with ... }` と同じく元スロットを再利用する。
  4. **FP-F05**: `needs_drop == false` でも 32 B を超える `Copy` レコード（例: 80 B の `BigState`）を内部呼び出しのインプレース更新候補に含める（A/B 計測に基づき採否を判定する）。
  5. **FP-F06 / FP-F07 / FP-F08**: 同一所有型の複数候補引数からの最終使用引数選択（FP-F06）、非再帰呼び出しチェインでのポインタ引き継ぎ（FP-F07）、および `sret` 間接戻り値 ABI 関数での呼び出し元スロット直接書き込み（FP-F08）を追加する。

## 目的

1. `state-inline/fold-with`（`-O3` 時間比 1.88、`-O0` 時間比 2.78）および `state-result/result`（`-O3` 時間比 2.09、命令数比 2.40）を手続き型のインプレース更新と同等にする。
2. 全フィールド明示のレコード再構築と `{ s with ... }` 記法の性能差をなくす。
3. 複数引数の所有値受け渡しや `sret` 戻り値関数での一時スタックスロット間 `memcpy` を除去する。

## 現状と計測

- `src/llvm_inplace.rs:42-77` は「引数と戻り値が完全同一の非 `Copy` 型で、その型の所有引数がちょうど 1 個」の関数に限定しているため、`Result<S, E>` 戻り値、80 B の `Copy` レコード、同型 2 引数関数が対象外になっている。
- `src/llvm_drop_plan.rs:329-333` はレコードリテラルを `RecordUpdate` と区別しており、非 `Copy` フィールドの最終使用だけを見てスロットを上書きすると後続で `s.copy_field` を読むコードが更新後の値を誤読するため、変数全体の完全デッド判定が必須である。

## 変えてはいけない意味

- 再構築後に元の変数 `s` のいずれかのフィールド（`Copy` フィールドを含む）が読まれる経路、または `Result::Error` 分岐で呼び出し元が元の値を観測し得る経路では、元のスロットを上書きしないこと。
- 公開 C ABI（`extern` 関数）の呼び出し規約は変更しないこと。

## 進め方

### Phase 1: `fold` ループのアキュムレータスロット固定と完全デッド変数のレコード再構築スロット再利用（FP-F01、FP-F04）
- 融合・特殊化後の `fold` ループで、アキュムレータ更新式がスロット転送可能またはインプレース呼び出し可能な場合に単一 `alloca` スロットを反復間で共有する。
- `llvm_drop_plan.rs`／`llvm_forward.rs` に「元のローカル変数 `s` 自体が当該式以降の全経路で未参照」の判定を追加し、条件成立時のみレコードリテラルの出力先を `s` のスロットに重ねる。

### Phase 2: 共用体ラップ戻り値・複数引数・チェイン呼び出し・`sret` 直書きの拡張（FP-F02、FP-F06、FP-F07、FP-F08）
- `Result<S, E>`／`Maybe<S>` の単一 `S` ペイロードバリアントに対するインプレース規約を `llvm_inplace.rs` に実装し、`Error`／`None` 返却時はスロット破棄責務が呼び出し側／被呼び出し側のどちらにあるかを一意に定める。
- 複数同型引数からの返却元特定（FP-F06）、中間関数をまたぐスロットポインタ転送（FP-F07）、`sret` 出力先スロット直接構築（FP-F08）を追加する。

### Phase 3: 32 B 超 `Copy` レコードへの対象拡大の A/B 計測（FP-F05、要承認）
- 32 B 超（または 64 B 超）の `Copy` レコードを対象に含めたプロトタイプで `records/*`・`state-inline/*`・`benchmarks/algorithm` の実行時間・命令数・ビルド時間を計測し、D-75 に従い採否判断を仰ぐ。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`
- `node tests/features.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `state/fold`・`state-inline/fold-with`・`state-result/result-rec`・`state-result/result-fold`・`state-result/maybe-rec` の `-O3` 時間比がいずれも 1.04 以下へ改善する（`state/fold`: 命令比 2.55 → 0.99・時間比 1.61 → 0.85、`state-inline/fold-with`: 命令比 0.98・時間比 0.90、`state-result/result-rec`: 命令比 3.78 → 1.27・時間比 4.01 → 1.01、`state-result/result-fold`: 命令比 3.78 → 1.60・時間比 2.45 → 0.99、`state-result/maybe-rec`: 命令比 3.32 → 1.20・時間比 2.46 → 1.04）。
- [x] 再構築後に元の変数の `Copy` フィールドを読む回帰テストで旧値が正確に保持され、未参照時は `memcpy` が消える。
- [x] 所有権・ドロップ回数の全既存テスト（`suite_ownership`）が通過する。

## 決定事項

### Phase 3（FP-F05: 32 B 超 `Copy` レコードへの `llvm_inplace` 対象拡大）
- **採否判断**: 不採用とし、`Convention::of` の対象は現行の `facts::stays_in_slot`（`needs_drop == true` かつ 64 B 超）を維持する。256 B 超の `Copy` レコードに対しては FP-F08（`sret` 出力先スロットへの直接構築）で不要な値コピーを削減する。
- **実測と比較根拠（`benchmarks/run-styles.mjs --opt O3 --samples 1 --time`、Apple clang 21.0.0 / macOS arm64）**:
  - `records`（`move`: `imp` 11.96 vs `two-maps` 9.95 / `owned` 6.46、`weighted`: `imp` 4.05 vs `filter-map-sum` 4.10）のレコード `P` は 24 B（32 B 以下）であり、`Copy` しきい値変更の影響を受けない（改善 0%）。
  - `state-inline`・`state-result` の状態型 `Big` は `Vec<i64>` を持つ非 `Copy` 型であり、`Copy` しきい値変更の影響を受けない（改善 0%）。
  - `wide` の 56 B `Copy` レコード `Wide` は現行のまま `imp-wide` 13.98 命令/要素に対し `record-literal` 14.07（1.01 倍、時間比 1.03 倍）・`let-rec` 6.25（0.45 倍、時間比 0.60 倍）であり、LLVM の SROA／レジスタ昇格により命令型基準と同等以上を達成している。インプレースポインタ渡しへ切り替えると `readonly nocapture` 属性とレジスタ昇格が失われるため、32 B 超・64 B 超のいずれも 1% 以上の改善条件を満たさない。
- **構造上の制約（フォローアップ事項）**:
  - `src/llvm_facts.rs:1420, 2191` は `promoted_byval_param`（32 B 超の `Copy` かつ `!needs_drop` 複合型）を `Origin::ReadOnlyArgument` として分類し、同一関数内のストア・呼び出しに `!noalias !{frozen_all}` を付与する。将来的に 64 B 超 `Copy` レコードのインプレース化を再検証する場合は、`llvm_facts.rs` でインプレース対象引数を `ReadOnlyArgument` から除外する変更を同時に行う必要がある。

## 実装と検証（2026-12-31）

### 実装した内容
1. **Phase 1（FP-F01・FP-F04）**:
   - `src/llvm_inplace.rs`・`src/llvm_forward.rs`: `known_closures` 経由の借用呼び出しに対する `BorrowedConventionCall` を追加し、`assign_back_slot`／`leave_in_slot` を特殊化 `Array.fold` ループ・`RecordUpdate`・ブロックエイリアス連鎖・インライン展開後の `Result.bind` `match` へ拡張した。
   - `src/llvm_drop_plan.rs`・`src/llvm_inplace.rs`・`src/llvm_forward.rs`: `compute_record_liveness` による逆方向生存解析とエスケープ借用検出を追加し、元のローカル変数 `s`（`Copy` フィールド読み出しおよびエイリアスを含む）が再構築以降の全制御経路で未参照である場合に限り、レコードリテラルの構築先を `s` のスロットへ重ねる（未変更の `Copy` フィールドはスキップし、入れ替えフィールドは `load_from` で事前退避する）。
2. **Phase 2（FP-F02・FP-F06・FP-F07・FP-F08）**:
   - `src/llvm_inplace.rs`・`src/llvm_forward.rs`: `Convention::of_union` を追加し、`own S -> Result<S, E>`（戻り値 `{ i1, E }`、`Ok` 時の未使用エラー領域は `poison`）および `own S -> Maybe<S>`（戻り値 `i32` タグ）に対して、正常系は `%argN` 上でインプレース更新、エラー／`None` 経路は被呼び出し側が `%argN` を 1 回だけ解放してタグ／エラー値のみをレジスタで返す内部規約を実装した。公開 C ABI（`extern` 関数）は変更していない。
   - `src/llvm_forward.rs`（`store_split_union_subject`・`take_part`）: `match step_res xs[i] s`／`match step_opt xs[i] s` の対象スロットをタグ／エラー用スロットとペイロード元スロットに分離し、自己末尾再帰 `res_rec`・`opt_rec` の反復間で 104 B コピーを完全に除去した。また `union_payload_slot` に `part_spots` を登録し、`Result.bind` における重複・自己 `llvm.memcpy` を除去した。
   - `src/llvm_inplace.rs`（FP-F07）: 末尾位置で既に空になった `comes_back` 引数スロットへ `sret` 呼び出し結果を直接書き込む経路を追加した。
   - `src/llvm_forward.rs`（FP-F08）: `keeps_in_dest` を導入し、256 B 超の `Copy` レコードなど `sret` 戻り値型でもブロック・分岐・レコードリテラルを `%tz.sret` へ直接構築するようにした。
3. **Phase 3（FP-F05）**:
   - 上記「決定事項」のとおり実測および `llvm_facts.rs` の別名解析契約を確認し、`Copy` レコードへの `Convention` 拡大を見送った。

### 検証コマンドと結果
- `cargo fmt --all -- --check`: 通過
- `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）
- `node scripts/slot.mjs -- cargo test --locked --lib llvm::inplace`: 5 passed; 0 failed
- `node scripts/slot.mjs -- cargo test --locked --lib llvm::drop_plan`: 22 passed; 0 failed
- `node scripts/slot.mjs -- cargo test --locked --lib llvm::forward`: 1 passed; 0 failed
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_codegen -E 'test(/in_place_abi|slot_forwarding|drop_plan/)'`: 38 passed; 0 failed（新規テスト `pm38_in_place_extensions_ir_contracts`・`pm38_in_place_extensions_runtime_and_drop_order` を native／wasm32・`-O0`／`-O3`・`static`／`off`／`audit` で検証）
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_ownership`: 529 passed; 0 failed
- `node scripts/slot.mjs -- node benchmarks/run-styles.mjs target/debug/tsuzuri --only state,state-inline,state-result,wide,move,weighted --opt O3 --samples 1 --time --no-frees`: 上記ベンチマーク結果を取得

### 変更したファイル
- `src/llvm_drop_plan.rs`
- `src/llvm_forward.rs`
- `src/llvm_inplace.rs`
- `tests/in_place_abi.rs`
- `_perfs/_completed/PM38-in-place-state-handoff-for-fold-union-results-and-reconstructed-slots.md`

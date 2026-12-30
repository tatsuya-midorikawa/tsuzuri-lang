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
| 状態 | todo |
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

- [ ] `state-inline/fold-with` および `state-result/result` の `-O3` 命令数比・時間比が 1.10 以下に改善する。
- [ ] 再構築後に元の変数の `Copy` フィールドを読む回帰テストで旧値が正確に保持され、未参照時は `memcpy` が消える。
- [ ] 所有権・ドロップ回数の全既存テスト（`suite_ownership`）が通過する。

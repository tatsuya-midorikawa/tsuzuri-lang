# PS12: 非 `Copy` 対応 `Vec`→単一チャンクリスト一括移動ビルトイン、組み込み `List` 関数のストリーム融合登録、および `List.rev |> List.fold` 逆順チャンク走査融合

| 項目 | 内容 |
| --- | --- |
| ID | PS12 |
| 分類 | 実行速度（アンロールドリスト `[|T|]` の単一チャンク構築高速化と組み込み `List` パイプライン融合） |
| 優先度 | P1（PR71 手順 13 で非 `Copy` 出力の `List.of_vec` ボトルネックにより保留されていた組み込み `List.map`/`rev`/`foldr` の融合を解禁し、`list-reduce/pipeline` の 3.01〜3.08 倍と `lists/map-acc-rev` の 3.32〜3.44 倍を解消する） |
| 規模 | L |
| 依存 | – |
| 後続 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md), ([PS13](PS13-list-stdlib-direct-chunk-scanning-reverse-traversal-and-owned-skip.md)), ([PS01](_completed/PS01-loop-accumulator-builder-promotion-for-array-string-and-list.md)) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-H02、FP-H01、FP-H04 の逆順走査融合部）・[PR71](_completed/PR71-single-law-stream-fusion-and-state-machine-seq.md)・[A31](../_features/_completed/A31-in-place-writes-keep-stored-borrows.md) |
| 親 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 担当提案 ID | FP-H01, FP-H02, FP-H04（`List.rev \|> List.fold` 逆順走査融合部） |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（`[|T|]` チャンク表現・A31 借用要素寿命規則・PR71 D9 を厳守した内部ビルトインと融合規則の実装） |
| 主な影響ファイル | `src/llvm_list.rs`, `src/llvm_bulk.rs`, `src/check/builtins.rs`, `src/fusion_law.rs`, `std/List.tz`, `tests/suite_stdlib.rs`, `tests/suite_ownership.rs` |

## 実装者向け早見

- PR71 手順 13 で一度検証された際に「出力が `[|T|]` になる多段パイプラインで非 `Copy` 要素が `List.of_vec`（1 要素ずつの `cons` 逆順構築）を経由するため元の単一チャンク組み込み `List.map` より遅くなる」という理由で保留された構造問題を、**必ず FP-H02 → FP-H01 の順序**で解決します。
  1. **Phase 1 — FP-H02（修正案）**: `Vec<T>` の連続バッファから単一チャンクの `[|T|]` ノードへ**非 `Copy` 要素を含め `memcpy` 1 回で一括ムーブ転送**し、元の `Vec` バッファ殻だけを `@tz.free` で解放（要素デストラクタは実行せず所有権を単一チャンクへ移転）する内部ビルトイン（例: `List.__of_vec_move`）を実装し、`fusion_law.rs` のリスト出力ビルダ終端に登録する。
  2. **Phase 2 — FP-H01**: 上記ビルダ終端が揃った状態で、コンパイラ組み込みの `List.map`・`List.mapr`・`List.rev`・`List.fold`・`List.foldr` を `fusion_law.rs` のプロデューサ／トランスフォーマ／コンシューマに登録し、`List.map f |> List.filter p |> List.fold ...`（`list-reduce/pipeline`）および `List.map f |> List.map g` の中間リスト確保を **0 回**にする。
  3. **Phase 3 — FP-H04（逆順融合部）**: 既に実装済みの `List.cons` 最適化（`src/llvm_list.rs:585-626`）には触れず、インプレース `List.rev` 案も取り下げた上で、`List.rev xs |> List.fold ...`（および `List.rev` プロデューサ）を中間反転リスト確保なしのチャンク逆順走査へ融合する（ループ内の `cons`＋出口 `rev` は `PS01` で `Vec` 昇格として処理する）。

## 目的

1. `list-reduce/pipeline`（`-O3` 時間比 3.01〜3.08、命令数比 2.10〜3.02）の中間リスト確保・走査を完全に除去し、単一チャンク走査ループと同等にする。
2. 非 `Copy` 要素（`[|String|]`・参照要素リスト）の出力を伴う `List.filter |> List.map` でも、1 回の一括ブロック移動のみで単一チャンクリストを生成できるようにする。
3. `List.rev |> List.fold` で中間リスト確保を 0 回にする。

## 現状と計測

- `std/List.tz` 側の `List.filter` 等には融合属性が付いている一方、`Builtin::ListMap`・`Builtin::ListRev`・`Builtin::ListFold` 等のコンパイラ組み込み側が `fusion_law.rs` で未統合のため、`List.filter |> List.map |> List.fold` で中間チャンクリストが実体化されている。
- 現行の `List.of_vec` は `Copy` 要素以外で `Vec` を末尾から 1 要素ずつ取り出して `cons` するため、チャンク分割と要素移動コストが発生していた。

## 変えてはいけない意味

- **A31（参照要素リストの借用寿命保存）および PR71 D9**: `[|ref T|]` のような参照を含む要素型で、`List.map`／`List.mapr` の借用検査・生存期間推論が現在どおり機能し、`suite_ownership` および `GE16`/`GB52` の回帰を一切起こさないこと。
- `List.__of_vec_move` で `Vec` から単一チャンクへ `len` 要素を `memcpy` した後、`Vec` 側の `len` を `0` にしてバッファのみを解放し、要素デストラクタが二重に実行されないこと（また `len == 0` のときは空リスト `null` を返してチャンク確保自体を 0 回にすること）。
- 複数チャンクからなる `[|T|]` に対する `List.rev |> List.fold` 逆順融合は、チャンクポインタ配列（小チャンク数ならスタック固定枠、超過時のみ一時ポインタ配列）を使って末尾チャンクから先頭チャンクへ正確に逆順走査すること。

## 進め方

### Phase 1: `Copy` 不要の `Vec` → 単一チャンクリスト一括ムーブ組み込みの実装（FP-H02）
- `src/llvm_list.rs`／`src/check/builtins.rs` に単一チャンク確保＋`memcpy` 所有権移転組み込みを追加し、`std/List.tz` の `List.of_vec` および `fusion_law.rs` の `[|T|]` ビルダ終端をこれに切り替える。

### Phase 2: 組み込み `List.map`/`mapr`/`rev`/`fold`/`foldr` のストリーム融合統合（FP-H01、FP-H04）
- `fusion_law.rs` に組み込み `List` ステージ群を統合し、チャンク二重ループ（外側チャンクポインタ走査＋内側連続要素スライス走査）への単一融合と、`List.rev` の逆順チャンク走査プロデューサを実装する。
- 非 `Copy` 要素（`[|String|]`）単段 `List.map` および多段 `List.map |> List.map` で PR71 手順 13 時点の速度悪化が発生しないことをベンチマークで確認する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_ownership`
- `node tests/features.mjs target/debug/tsuzuri`
- `node tests/allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `list-reduce/pipeline` の中間リスト確保が **0 回**になり、`-O3` 時間比・命令数比が 1.15 以下になる（IR および `--allocator counting` / `Alloc.snapshot` で 0 回確保を確認）。
- [x] `[|String|]` に対する `List.of_vec`・`List.filter |> List.map` の要素クローンが **0 回**、チャンク確保が最大 **1 回**になる。
- [x] 複数チャンク（1,000 要素以上）のリストに対する `List.rev xs |> List.fold` が `List.rev` 実体化と完全に同一の順序・結果を返し、`suite_ownership`（A31 参照要素テストを含む）が全件通過する。

## 実装と検証（2026-12-31）

- **Phase 1（FP-H02）**: 内部ビルトイン `List.__of_vec_move :: own Vec<'a> -> [|'a|]`（`Builtin::ListOfVecMove`）を追加し、非 `Copy` 要素（`string`・ユーザー定義 `Drop` 構造体を含む）を `llvm.memcpy` 1 回で単一チャンクへ所有権移転して元の `Vec` バッファ殻のみを `@tz.free` で解放するようにした（空 `Vec` ではチャンク確保 0 回）。`std/List.tz` の `of_vec`・`prefix`・`where`・`collect`・`partition`・`scan` および `src/fusion_law.rs` の `[|T|]` ビルダ終端をこれへ統一した。
- **Phase 2（FP-H01・FP-H04 逆順走査融合）**: 内部ビルトイン `List.__rev_scan :: ref [|'a|] -> ref [|'a|]`（`Builtin::ListRevScan`）と `list_loop_control_rev`（単一チャンク高速経路＋64 チャンク以下スタック固定枠＋超過時一時ヒープ配列の早期 `return`/`break` 含む解放）を実装し、`src/fusion_law.rs` に組み込み `List.map`・`List.mapr`・`List.rev`・`List.foldr`・`List.to_array` をプロデューサ／コンシューマとして統合した。ループ内 `List.cons` 蓄積に対する `List.rev` は PS01（`llvm_accumulate`）へ譲る判定を追加し、A31 借用要素リスト（`carries_loans`）を除外して借用寿命規則を維持した。
- **検証結果**:
  - `cargo fmt --all -- --check`: 通過
  - `cargo clippy --locked --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）
  - `cargo test --locked --test suite_stdlib -- ps12_`: 3 件通過（Native / Wasm32、`-O0` / `-O3`）
  - `cargo nextest run --locked --lib -E 'test(/capabilities|effects|polymorph/)'`: 通過
  - `cargo nextest run --locked --test suite_stdlib -E 'test(/lists|list_fsharp|fusion_law|std_argument_order|std_element_types/)'`: 通過
  - `cargo nextest run --locked --test suite_ownership -E 'test(/ownership|user_drop|alloc|copy/)'`: 通過
- **変更ファイル**: `src/check.rs`, `src/check/builtins.rs`, `src/effects.rs`, `src/pinned_rules.rs`, `src/capabilities.rs`, `src/polymorph.rs`, `src/llvm_list.rs`, `src/llvm_bulk.rs`, `src/llvm/emitter_expr.rs`, `src/fusion_law.rs`, `std/List.tz`, `tests/lists.rs`, `_perfs/_completed/PS12-non-copy-vec-into-single-chunk-list-and-builtin-list-stream-fusion.md`
- **更新文書**: なし（内部ビルトインと最適化のため公開言語仕様の変更なし）

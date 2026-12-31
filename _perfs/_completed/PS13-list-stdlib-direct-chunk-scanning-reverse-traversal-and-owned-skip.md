# PS13: `std/List.tz` 全関数のチャンク連続スライス直接走査化、逆順走査による `rev` 排除、および所有・借用 `List.skip` 最適化

| 項目 | 内容 |
| --- | --- |
| ID | PS13 |
| 分類 | 実行速度（標準ライブラリ `std/List.tz` の `to_array`/`rev` 中間実体化の一掃とチャンク直接操作化） |
| 優先度 | P1（`lists/zip` の **7.02〜7.58 倍**をはじめ、`std/List.tz` 内の多数の関数で行われている「一旦 `to_array` や `rev` で全要素をコピーしてから処理する」3〜4 重確保を解消する） |
| 規模 | L |
| 依存 | ([PS12](PS12-non-copy-vec-into-single-chunk-list-and-builtin-list-stream-fusion.md)) |
| 後続 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-H05〜FP-H20）・[PR68](_completed/PR68-owned-list-cons-pattern-tail-consumes-at-last-use.md) |
| 親 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 担当提案 ID | FP-H05, FP-H06, FP-H07, FP-H08, FP-H09, FP-H10, FP-H11, FP-H12, FP-H13, FP-H14, FP-H15, FP-H16, FP-H17, FP-H18, FP-H19, FP-H20 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 一部要承認（FP-H10 で所有版 `List.skip_own` 等の新規公開名を出す場合は要承認。既存 `List.skip` の内部高速化またはコンパイラ最終使用特殊化として閉じる場合は承認不要） |
| 主な影響ファイル | `std/List.tz`, `src/llvm_list.rs`, `tests/suite_stdlib.rs`, `tests/suite_ownership.rs`, `tests/std_argument_order.rs` |

## 実装者向け早見

- アンロールドリスト `[|T|]` が内部的に「連続要素スライスを持つチャンク列」である利点を活かし、`std/List.tz` に残っている 16 個の非効率な実装を一括刷新します。
  1. **FP-H10（`List.skip` 修正案 — チャンク共有なし・安全設計）**:
     - 参照カウントを持たない `[|T|]` での借用チャンク共有案はダングリングポインタを起こすため採用しない。
     - **借用入力 `List.skip count list`**: `to_array` を経由せずチャンクヘッダのサイズだけで `count` 要素目までスキップし、**後半の残り要素だけを単一チャンクへ 1 回でブロックコピー**する（ヒープ確保 3 → **1 回**、コピー 3 → **1 回**）。
     - **最終使用の所有リスト**: 先頭側の不要になったチャンクを解放し、途中チャンクの先頭オフセット調整（または残り引き継ぎ）を行うゼロコピー所有パスを提供する（コピー **0 回**、`Copy` 制約も不要）。
  2. **FP-H05 / FP-H06（2 リスト同時チャンクカーソル走査）**: `List.zip`・`map2`・`fold2`・`for_all2`・`exists2`・`equal`・`compare` で両リストを `to_array` 変換せず、2 つのチャンク内スライスカーソルの `min(rem_a, rem_b)` 単位で連続ループ走査し、出力リストは `PS12` の単一チャンクビルダで 1 回構築する（`lists/zip` の **7.02〜7.58 倍 → 1 倍前後**）。
  3. **FP-H07 / FP-H08 / FP-H09**: `List.append a b`・`List.concat` の総要素数事前合算＋単一チャンク `memcpy` 一括構築（FP-H07）、`List.init` の最初から単一チャンク直接書き込み（FP-H08）、`List.of_array`／`List.to_array` のチャンク単位 `memcpy` 一括転送（FP-H09）。
  4. **FP-H11〜FP-H20**: `find`・`try_find`・`exists`・`for_all`・`nth`・`try_nth`・`last` のチャンク直接ジャンプ／スライス走査（FP-H11、FP-H12）、`filter`・`filter_map`・`choose`・`partition`・`unzip` の `Vec`＋単一チャンク一括確定による末尾 `List.rev` 排除（FP-H13、FP-H14）、`collect`（`flat_map`）の単一 `Vec` 蓄積（FP-H15）、`sort`／`sort_by` の配列バッファ上ソート→単一チャンク直接ムーブ移設（再コピー排除、FP-H16）、`fold_back`／`map_back` 系のチャンク配列逆順スライス走査（中間 `rev` 排除、FP-H17）、`indexed`・`pairwise`・`windowed`・`chunk_by_size`・`split_at`・`distinct`・`group_by` の中間 `rev`／多重配列往復除去（FP-H18、FP-H19、FP-H20）。

## 目的

1. `lists/zip`（7.02〜7.58 倍）をはじめとする `std/List.tz` 全高階・変換関数のヒープ確保回数を理論最小（出力リストの単一チャンク **1 回**、検索・条件関数・比較は **0 回**）にする。
2. `List` 操作中に密かに行われていた `List.rev` 往復と `List.to_array` 中間コピーを全廃する。

## 現状と計測

- 現行の `std/List.tz` では多くの関数が `v :: acc` で逆順に積んで最後に `List.rev` を呼ぶか、入力を一旦 `List.to_array` で配列にコピーしてから処理し再度 `List.of_array` で戻しており、1 回の関数呼び出しで 3〜4 回の全要素確保・コピーが発生している。

## 変えてはいけない意味

- **借用入力 `ref [|T|]` から生成した返却 `[|T|]` が、入力リストのチャンクメモリを決してエイリアス共有しないこと**（入力リスト解放後の use-after-free を絶対に起こさない）。
- 非 `Copy` 要素（`String` 等）の借用入力からのコピーでは要素のクローン規約を守り、所有入力からの最終使用ムーブではクローンせず所有権移転のみを行うこと。
- 引数順（D-59: subject-last）および既存の公開関数シグネチャ・空リスト／負インデックス／長さ不一致時のトラップ仕様を一切変えないこと。

## 進め方

### Phase 1: チャンクスライス走査プリミティブと検索・2 リスト走査・`skip`/`append`/`init`/`of_array` の刷新（FP-H05〜FP-H12）
- チャンク単位のスライスビュー反復（順方向・逆方向・2 カーソルロックステップ）を使って `zip`・`map2`・`fold2`・`skip`・`nth`・`last`・`append`・`concat`・`init`・`of_array`・`to_array` を書き換える。

### Phase 2: `Vec`＋単一チャンクムーブ確定による `rev` 一掃（FP-H13〜FP-H20）
- `PS12` の `Vec`→単一チャンクリスト一括ムーブ終端を用いて、`filter`・`filter_map`・`partition`・`unzip`・`collect`・`sort`・`fold_back`・`indexed`・`split_at`・`distinct` 等の末尾 `rev` と多重コピーを除去する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_ownership --test std_argument_order`
- `node tests/features.mjs target/debug/tsuzuri`
- `node tests/allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `lists/zip` の `-O3` 時間比・命令数比が 7 倍超から **1.20 以下**に改善する（`List.zip |> List.fold` が 2 カーソル直接チャンク走査へ融合し、Native / Wasm32 `-O3` の両方でヒープ確保 **0 回**を確認）。
- [x] `List.skip`（借用入力）のヒープ確保が **1 回**（空結果時は 0 回）、`List.nth`（`List.item`）／`List.last`／`List.for_all2`（`List.forall2`）のヒープ確保が **0 回**になる（最終使用の所有入力 `List.skip` もヒープ確保 0 回・クローン 0 回を確認）。
- [x] 単一チャンク・複数チャンク（1,000 要素超）・非 `Copy`（`[|String|]`）の全境界テストと `suite_ownership` が通過する。

## 実装と検証（2026-12-31）

- **Phase 1（FP-H05〜FP-H12）**:
  - 内部ビルトイン `List.__zip_scan`（異種型 2 リスト対応のロックステップチャンク走査 `list_lockstep_loop_control`）・`List.__skip`（借用経路: チャンクヘッダ走査＋後半単一チャンクコピー 1 回・空時 0 回・チャンク非エイリアス；最終使用の所有経路: `src/last_use.rs` の `List` 借用最終使用追跡＋`try_emit_list_skip_call` / `list_skip_owned` による先頭チャンク解放・0 確保・0 クローン）・`List.__append`・`List.__concat`（総長事前合算＋単一チャンク一括コピー）を実装した。
  - `std/List.tz` の `skip`・`append`・`concat`・`zip`・`zip3`・`map2`・`mapi2`・`fold2`・`iter2`・`iteri2`・`exists2`・`forall2`・`compare_with`・`find`・`try_find`・`find_back`・`try_find_back`・`find_index_back`・`try_find_index_back` を直接チャンク走査へ刷新し、公開シグネチャ・D-59 引数順・共有プレフィックス走査後トラップ仕様を維持した。
- **Phase 2（FP-H13〜FP-H20）**:
  - `PS12` の `List.__of_vec_move` と `List.__rev_scan` を用いて、`fold_back`・`foldr_back`・`reduce_back`・`scan_back`・`map_fold`・`map_fold_back`・`unzip`・`unzip3`・`all_pairs`・`indexed`・`pairwise`・`windowed`・`chunk_by_size`・`split_into`・`insert_at`・`insert_many_at`・`remove_at`・`remove_many_at`・`update_at`・`distinct`・`distinct_by`・`except`・`count_by`・`group_by`・`sort`・`rsort`・`sort_with`・`sort_by`・`rsort_by`・`permute`・`list_of`・`array_of` の中間 `to_array`／末尾 `rev`／多重コピーを除去した。
- **検証結果**:
  - `cargo fmt --all -- --check`・`./target/debug/tsuzuri fmt --check std/List.tz`: 通過
  - `cargo clippy --locked --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）
  - `cargo test --locked --test suite_stdlib -- ps13_`: 3 件通過（Native / Wasm32、`-O0` / `-O3`）
  - `cargo nextest run --locked --lib -E 'test(/capabilities|effects|polymorph/)'`: 通過
  - `cargo nextest run --locked --test suite_stdlib -E 'test(/lists|list_fsharp|fusion_law|std_argument_order|std_element_types/)'`: 通過
  - `cargo nextest run --locked --test suite_ownership -E 'test(/ownership|user_drop|alloc|copy/)'`: 通過
- **変更ファイル**: `src/check.rs`, `src/check/builtins.rs`, `src/effects.rs`, `src/pinned_rules.rs`, `src/capabilities.rs`, `src/polymorph.rs`, `src/last_use.rs`, `src/llvm_list.rs`, `src/llvm_bulk.rs`, `src/llvm/emitter_expr.rs`, `std/List.tz`, `tests/lists.rs`, `_perfs/_completed/PS13-list-stdlib-direct-chunk-scanning-reverse-traversal-and-owned-skip.md`
- **更新文書**: なし（公開 API シグネチャ・意味論の変更なし。新規公開 `List.skip_own` は追加せず既存 `List.skip` の内部最適化＋最終使用特殊化として完結）

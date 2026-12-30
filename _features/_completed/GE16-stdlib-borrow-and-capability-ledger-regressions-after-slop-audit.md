# GE16: PR #408 の標準ライブラリ整理で生じた `Iter.to_vec`・`SmallVec.to_array`・`List.list_of` の借用デグレと `Dir.tz` ホスト参照数台帳の不一致を解消する

| 項目 | 内容 |
| --- | --- |
| ID | GE16 |
| 分類 | 不具合（所有権・リージョンコントラクトのデグレおよび capability 検査台帳の同期漏れ） |
| 優先度 | P1（`main` のコミット `97aa0323b` / PR `#408` が `[skip ci]` でマージされた結果、`suite_ownership`・`suite_stdlib`・`suite_types` の計 4 テストが常時失敗する状態になっており、`ci.yml` をブロックする） |
| 規模 | S |
| 依存 | – |
| 後続 | – |
| 関連 | [GA27](GA27-iter-filter-over-reference-items-fails-with-e1014-inside-std.md)（貸出イテレータの `E1014` コントラクト）, [GB52](GB52-std-functions-reject-function-and-reference-elements.md)（関数・参照要素の `SmallVec.to_array`・`List` 受理コントラクト）, [E15](E15-trust-boundary-and-capabilities.md)（標準ライブラリ capability 台帳） |
| 親 | [PW32](../../_perfs/_completed/PW32-wave32-stream-fusion-element-instance-effects-and-macos-ci-audit.md) |
| 状態 | done |
| 起票 | 2026-12-30（Wave 32 のローカル T2 全 5,494 テスト検証中に発見） |
| 承認 | 不要（既存の `GA27`・`GB52` コントラクトの復元および `Dir.tz` 整理に伴うテスト台帳の同期のみ） |
| 影響 | 貸出イテレータに対する `Iter.to_vec` の診断コード、関数・参照要素を持つ `SmallVec`・`List` の型・借用検査、および `tests/capabilities.rs` の標準ライブラリ host プリミティブ参照数検査 |
| 主な影響ファイル | `std/Iter.tz`, `std/SmallVec.tz`, `std/List.tz`, `tests/capabilities.rs` |
| 再現 | 「現状」を参照 |

## 現状

`main` HEAD `97aa0323b`（PR `#408`、`[skip ci]` マージ）の標準ライブラリ整理により、以下の 4 テストが失敗していた。

1. `tsuzuri::suite_ownership borrowed_records::ga27_region_contract_results_through_reference_parameters`:
   `std/Iter.tz` の `Iter.to_vec` が `collect_into iter (ref mut out)`（`ref mut Vec<'a>` 引数経由の保存＝`store_through`）へ委譲された結果、貸出イテレータ（`Lend`・`Own`）に対して `E1014` ではなく `E1013` が報告される。
2. `tsuzuri::suite_stdlib std_element_types::gb52_all_44_collection_functions_accept_function_reference_and_record_elements` および `gb52_runtime_behavior_native_and_wasm`:
   - `std/SmallVec.tz` の `SmallVec.to_array` のインライン分岐が `Array.copy (ref values.inline[0 ..< values.len])` へ書き換えられた結果、ローンを含む `Copy` 要素（`i64 -> i64`・`ref i64`・関数フィールドを持つレコード）で戻り値がローカル `values` の借用を持ち、`E1013: cannot return a reference to a local value` で拒否される。
   - `std/List.tz` の `list_of` が `Array.to_list (ref items)` へ書き換えられた結果、ローカル `items` の明示借用が戻り値へ残り、同様に `E1013` で拒否される。
3. `tsuzuri::suite_types capabilities::std_world_primitives_are_referenced_only_by_the_known_files`:
   `std/Dir.tz` から 1 行ラッパ `read_os` を削除して `Os.__read` を直接呼ぶ形へ整理した際、`Dir.tz` 内のホストプリミティブ参照数が `3` から `4`（合計 `78` → `79`）へ増えたが、`tests/capabilities.rs` の期待値テーブルが未更新だった（公開 capability 一覧 `tests/fixtures/capabilities/std-table.txt` に変更はない）。

## 修正方針

- `std/Iter.tz`（`Iter.to_vec`）をローカル `out` への直接 `Vec.push_mut` ループへ復元し、再発防止のため理由を `//` 内部コメントで明記する。
- `std/SmallVec.tz`（`SmallVec.to_array`）のインライン分岐を `Vec.with_cap` と要素単位 `Vec.__push_mut`・`Vec.to_array` へ復元し、同様に理由を `//` 内部コメントで明記する。
- `std/List.tz`（`list_of`）を `let vec = Vec.of_array items` と `Array.to_list (Vec.to_array vec)` の 2 行へ復元し、`Array.to_list` へ所有一時値を渡してローカル `items` の借用を残さないようにする。
- `tests/capabilities.rs` の `std_world_primitives_are_referenced_only_by_the_known_files` で `Dir.tz` の期待値を `4`、合計を `79` へ更新する。

## 受け入れ条件

- [x] `borrowed_records::ga27_region_contract_results_through_reference_parameters` が通過する。
- [x] `std_element_types::gb52_all_44_collection_functions_accept_function_reference_and_record_elements` と `gb52_runtime_behavior_native_and_wasm` が通過する。
- [x] `capabilities::std_world_primitives_are_referenced_only_by_the_known_files` を含む `capabilities::` が通過する。
- [x] `node --test .claude/skills/code-slop-audit/scripts/audit-slop.test.mjs` および `honors_the_exact_specialization_limit` が通過する。

## 実装と検証（2026-12-30）

- **変更内容**: `std/Iter.tz`（`Iter.to_vec`）、`std/SmallVec.tz`（`SmallVec.to_array`）、`std/List.tz`（`list_of`）、および `tests/capabilities.rs`（`Dir.tz` 参照数 `3 -> 4`・合計 `78 -> 79`）を修正した。
- **検証結果**: Wave 32 統合検証で上記 4 テスト、`small_vec`、`list_fsharp`、`std_argument_order`、`honors_the_exact_specialization_limit`、`audit-slop.test.mjs`、および `check-pr-ready.mjs` の全項目が通過することを確認した。

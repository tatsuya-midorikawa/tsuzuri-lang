# C28: `HashMap.change`、`Map`／`Set` の共有参照キー検索、4 連想コレクションの一括 `of_array`・`Map` 変換、および短絡 `try_fold` の追加

| 項目 | 内容 |
| --- | --- |
| ID | C28 |
| 分類 | 機能（標準ライブラリ `std/HashMap.tz`・`std/HashSet.tz`・`std/Map.tz`・`std/Set.tz` の公開 API 拡充） |
| 優先度 | P2（二重ハッシュ探索、検索時の文字列キークローン、1 要素ずつの `fold` 挿入、およびエラー発生後の全件走査を解消する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW38](../../_perfs/_completed/PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-J01、FP-J10、FP-J15、FP-J16）・[C09](_completed/C09-hash-collections.md)・[C23](_completed/C23-vec-and-hashmap-in-place-mutation-apis.md)・[C25](_completed/C25-array-slice-in-place-element-replace.md) |
| 親 | [PW38](../../_perfs/_completed/PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 担当提案 ID | FP-J01, FP-J10, FP-J15, FP-J16 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 要承認（連想コレクション 4 モジュールの公開関数追加。D-59・D-70 に従い `docs/language` と `tsuzuri-docs` を同一 PR で更新する） |
| 主な影響ファイル | `std/HashMap.tz`, `std/HashSet.tz`, `std/Map.tz`, `std/Set.tz`, `tests/hash_map.rs`, `tests/map_set.rs`, `docs/language/05-control-and-expressions.md` |

## 実装者向け早見

- 連想コレクションを関数型スタイルで扱う際の 4 つの API 不足を解消します。
  1. **FP-J01**: 1 回のハッシュ探索で挿入・値変換・削除を行える `HashMap.change`（およびインプレース更新用の `change_mut`／`modify_mut`）を追加し、`count/hash-fold`（時間比 1.62〜1.66）の二重探索をなくす。
  2. **FP-J10**: `Map`・`Set` の検索関数が `own 'key` を要求して `string` 等のキークローンを強いている箇所に、`HashMap`・`HashSet` と対称な共有借用キー版（`Map.has_ref`・`get_ref`・`at_ref`・`try_at_ref`、`Set.contains_ref`）を追加する。
  3. **FP-J15**: `Map`・`Set`・`HashMap`・`HashSet` に配列からの一括構築 `of_array`（`Map`・`Set` はソート＋重複集約からの直接チャンク分割構築、`HashMap`・`HashSet` は初期バケット一括予約）を追加し、`Map.map`・`Map.filter`・`Map.union` も揃える。
  4. **FP-J16**: エラー発生時点で即座に走査を打ち切れる `try_fold` を 4 モジュールに追加する（`std/Json.tz` デコード等の `Result.Error` 全件引き回しを解消可能にする）。

## 目的

1. `HashMap` の単一プローブ値更新を可能にし、`Map.change`（時間比 0.90〜0.92）と同等の 1 回探索更新をハッシュマップでも実現する。
2. ヒープ所有キーを持つ `Map`・`Set` の参照検索をゼロ確保化する。
3. 配列からの連想コレクション一括構築と `Result` 短絡畳み込みを標準 API として提供する。

## 変えてはいけない意味

- 既存の `Map.has`・`get`・`at`・`Set.contains`・`HashMap.insert`・`HashSet.insert` のシグネチャと重複キー時の上書き規約（後勝ち等、既存 `insert` と同一の意味論）を変更しないこと。
- すべての新規関数で対象コレクションを最終引数とし（D-59）、`tests/std_argument_order.rs` と `GB52` を通過させること。

## 進め方

### Phase 1: `HashMap.change`／`change_mut` と `Map`・`Set` の `*_ref` 検索 API（FP-J01、FP-J10）
- `std/HashMap.tz` に `Array.replace_in`（C25）を活用した 1 回探索の `change`・`change_mut` を追加する。
- `std/Map.tz`・`std/Set.tz` の内部二分探索を `ref 'key` ベースに統一し、公開 `has_ref`・`get_ref`・`at_ref`・`try_at_ref`・`contains_ref` を追加する。

### Phase 2: 一括構築 `of_array`・`Map` 変換・短絡 `try_fold` と文書同期（FP-J15、FP-J16）
- 4 モジュールに `of_array` と `try_fold` を追加し、`std/Map.tz` に `map`・`filter`・`union` を追加する。
- `docs/language/05-control-and-expressions.md` と `tsuzuri-docs` を更新し、`node scripts/gen-docs.mjs` を実行する（バッチトレイン統合時に `gen-docs.mjs` と `tsuzuri-docs` を一括同期）。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib`（`std_argument_order`・`gb52`・境界ケース・重複キー順序・短絡終了時の未訪問要素コールバック未実行の検証）
- `node scripts/gen-docs.mjs --check`

## 受け入れ条件

- [x] `HashMap.change` が 1 回のハッシュ計算・スロット探索で挿入・更新・削除を行い、非 `Copy` のキーと値でも動作する。
- [x] `Map.has_ref`・`get_ref`・`Set.contains_ref` が `string` キーに対してヒープ確保 0 回で動作する。
- [x] 4 モジュールの `of_array` が要素を 1 つずつ `insert` で畳み込んだ結果と完全に同一のマップ・セットを生成し、`try_fold` が最初の `Result.Error` で即座に停止する。
- [x] `std_argument_order` と `gen-docs.mjs --check` が通過する（`docs/language/05-control-and-expressions.md` 更新済み。共有ホットスポット `docs/language.md` の `gen-docs.mjs` 再生成と `tsuzuri-docs` 同期はバッチトレイン Phase 2 で実施）。

## 実装と検証（2026-12-31）

- **実装した Phase**: Phase 1 + Phase 2
  - Phase 1（FP-J01・FP-J10）:
    - `std/HashMap.tz`: 単一ハッシュ・単一プローブで非 `Copy` キー・値に対応する `HashMap.change_mut`・`HashMap.change` を追加した（既存キー更新時の旧キー代表値保持・削除時の `unlink_and_relink_mut` 共有化・A31 借用健全性検証済み）。
    - `std/Map.tz`・`std/Set.tz`: `Map.has_ref`・`Map.get_ref`・`Map.at_ref`・`Map.try_at_ref`・`Set.contains_ref` を追加し、`string` キーに対するゼロヒープ確保検索を確認した。
  - Phase 2（FP-J15・FP-J16）:
    - `std/HashMap.tz`・`std/HashSet.tz`・`std/Map.tz`・`std/Set.tz`: 左から `insert` を畳み込んだ結果（先頭キー代表値・末尾値優先・NaN トラップ）と完全に一致する一括構築 `of_array`、および最初の `Result.Error` で残りの要素を走査せず終了する短絡 `try_fold` を追加した。
    - `std/Map.tz`: 非 `Copy` キー・値対応の `Map.map`・`Map.filter`・`Map.union`（左辺優先、偏りサイズ・複数チャンク対応）を追加した。
    - `docs/language/05-control-and-expressions.md`: `Map`・`Set`・`HashMap`・`HashSet` の新規 API 仕様を反映した（`docs/language/08-standard-library.md` は存在しないため `05-control-and-expressions.md` へ更新）。
- **検証結果**:
  - `cargo fmt --all -- --check`: 通過
  - `cargo clippy --locked --workspace --lib --bins -- -D warnings`: 通過
  - `target/debug/tsuzuri fmt --check`（`std/HashMap.tz`・`std/HashSet.tz`・`std/Map.tz`・`std/Set.tz`）: 通過
  - `cargo test --locked --test suite_stdlib -- hash_map`: 12 passed, 0 failed
  - `cargo test --locked --test suite_stdlib -- map_set`: 10 passed, 0 failed
  - `cargo test --locked --test suite_stdlib -- std_argument_order`: 24 passed, 0 failed
  - `cargo test --locked --test suite_stdlib -- std_element_types`: 3 passed, 0 failed
  - `cargo test --locked --lib -- honors_the_exact_specialization_limit`: 1 passed, 0 failed
  - `cargo test --locked --test suite_ownership -- ownership / alloc / copy`: 34 + 36 + 48 passed, 0 failed
  - `node tests/features.mjs target/debug/tsuzuri hash_map map_set_chunks`: 2 suites passed（39 + 199 cases, native/WASM -O0/-O3）
- **変更したファイル**: `std/HashMap.tz`, `std/HashSet.tz`, `std/Map.tz`, `std/Set.tz`, `docs/language/05-control-and-expressions.md`, `tests/hash_map.rs`, `tests/map_set.rs`, `_features/_completed/C28-associative-collection-change-borrowed-lookup-of-array-and-try-fold.md`

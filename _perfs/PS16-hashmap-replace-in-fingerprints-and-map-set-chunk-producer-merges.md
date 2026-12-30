# PS16: `HashMap` の `Array.replace_in` 値更新・フィンガープリント照合・プローブ削減、および `Map`/`Set` のチャンク直接融合マージ

| 項目 | 内容 |
| --- | --- |
| ID | PS16 |
| 分類 | 実行速度（連想コレクション `std/HashMap.tz`・`std/HashSet.tz`・`std/Map.tz`・`std/Set.tz` のホットパス最適化） |
| 優先度 | P1（`distinct/set-fold` の **2.02〜2.16 倍**、`maps/map-*`・`maps/hashmap-*` の既存キー更新クローン・空バケット走査・`to_array` 3 重変換を解消する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-J02、FP-J03、FP-J04、FP-J05、FP-J06、FP-J07、FP-J09、FP-J11、FP-J12、FP-J13、FP-J14） |
| 親 | [PW38](PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md) |
| 担当提案 ID | FP-J02, FP-J03, FP-J04, FP-J05, FP-J06, FP-J07, FP-J09, FP-J11, FP-J12, FP-J13, FP-J14 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（FP-J08 は取り下げ済み、`HashSet.insert` 等の公開シグネチャも一切変更せず、既存の `Array.replace_in` とチャンク直接走査のみで完結する内部高速化） |
| 主な影響ファイル | `std/HashMap.tz`, `std/HashSet.tz`, `std/Map.tz`, `std/Set.tz`, `tests/suite_stdlib.rs`, `tests/suite_ownership.rs` |

## 実装者向け早見

- 取り下げとなった FP-J08（非 `Copy` キー境界配列化のための `Map` 構造変更）を除き、新しいコンパイラプリミティブを追加することなく `HashMap`・`HashSet`・`Map`・`Set` の 11 項目を最適化します。
  1. **FP-J02（実機検証済みの `Array.replace_in` 方式）**:
     - `HashMap.insert`（旧値を返さない更新）では既存エントリの `.value` フィールドだけを直接上書きして引数キーをドロップする。
     - 旧値を `Maybe<V>` で返す `HashMap.insert_mut` でも新しい内部プリミティブは不要であり、**既存の `Array.replace_in` でスロットの `{ key, value, ... }` エントリを入れ替えた後、返ってきた旧エントリから `old_key` を取り出してスロットの `.key` にフィールド代入で書き戻し（新キーを破棄し旧キーを保持する既存仕様を維持）、`Some old_val` を返す**ことで、非 `Copy` のキー・値であってもクローン 0 回で完結させる。
  2. **FP-J05（公開シグネチャ維持）**: `HashSet.insert` の公開型は変えず、`HashSet.insert_mut` でキーが既に存在する場合にスロットへの不要な再書き込み・クローンをスキップして即座に `false` を返す。
  3. **FP-J03 / FP-J04 / FP-J06 / FP-J07**: 下位ハッシュ／上位 7〜8 bit フィンガープリントによる `Eq` 呼び出し前の高速不一致棄却（特に `String` キーでの `memcmp` 回避、FP-J03）、`HashMap.fold` および `Iter.next` での占有ビットマスク／メタデータワード一括スキップ（疎なテーブルでの空バケット空振り削減、FP-J04）、負荷率・2 のべき乗マスクと二次／線形クラスタリング抑制プローブ（FP-J06）、および整数キー用の高速 avalanche ミキサ特化（FP-J07）。
  4. **FP-J09（`add_entry` 直接 `Vec.at_mut` 化）**: B 木ベース `Map`／`Set` のノード変更ヘルパ（`add_entry` 等）で、`take_chunk`／`put_chunk` による一時ダミー配列との入れ替え往復をやめ、`Vec.at_mut` 経由で対象チャンクスロットを直接更新する。
  5. **FP-J11 / FP-J12（修正案） / FP-J13 / FP-J14**:
     - `Set.union`・`intersect`・`difference` および `Map.merge` で、両入力を一旦 `to_array` に変換してから再構築していたのをやめ、**リーフチャンクごとの連続スライスを直接 2 カーソルマージ走査し、`Vec.with_cap`／`__push_within`／`__into_array` ベースの容量確定済み単一レベル／ボトムアップビルダで構築**する（`Vec.extend_slice` の `Copy` 制約に依存しないため非 `Copy` キー・値でも動作し、かつ融合プロデューサにも対応する、FP-J11・FP-J12）。
     - ソート済み入力からの `Map`/`Set` ボトムアップ $O(N)$ バルク構築（FP-J13）と、最終使用所有 `Map`/`Set` の `insert`/`remove` でのユニークチャンクインプレース更新（`distinct/set-fold` の COW コピー削減、FP-J14）を追加する。

## 目的

1. `distinct/set-fold`（`-O3` 時間比 2.02〜2.16）および `maps/*`（`Map.insert`・`Set.union`・`HashMap.insert_mut`・`HashMap.fold`）の確保回数と命令数を大幅に削減する。
2. 非 `Copy`（`String` 等）のキー・値を持つ `HashMap`・`Map`・`Set` で不要なキー／値クローンを 0 回にする。

## 現状と計測

- `Set.union`／`intersect`／`difference` は左右の `Set` をそれぞれ配列へ全コピーし、マージ配列を作った上で再度二分探索木／B 木ノードへ挿入しており、3〜4 回のヒープ確保と要素移動が発生している。
- `distinct/set-fold` ではループ内で所有 `Set` を `let s = Set.insert x s` で更新しているにもかかわらず、チャンクの再確保コピーが多発している。

## 変えてはいけない意味

- **`HashMap`／`HashSet`／`Map`／`Set` で既存キーに対する `insert`／`insert_mut` を行った際、マップ内に保持されるキーインスタンスに関する既存仕様（旧キー保持 vs 上書き）を変えないこと**（特にカスタム `Eq` で同値だが付随フィールドが異なる非 `Copy` キーのテストで検証する）。
- `Map`・`Set` の昇順イテレーション順序と B 木チャンク不変条件を維持すること。
- 公開関数のシグネチャと引数順（D-59: `Map.insert key value map`、`Set.insert value set`）を一切変更しないこと。

## 進め方

### Phase 1: `HashMap`/`HashSet` の `Array.replace_in` 更新・フィンガープリント・整数ハッシュ・空スロットスキップ（FP-J02〜J07）
- `std/HashMap.tz` と `std/HashSet.tz` の更新パス・フィンガープリント配列・整数ハッシュ特化・占有スキップ走査を実装する。

### Phase 2: `Map`/`Set` の `Vec.at_mut` 直接チャンク操作・最終使用インプレース更新・チャンクスライス 2 カーソル集合演算（FP-J09、FP-J11〜J14）
- `std/Map.tz` と `std/Set.tz` から `take_chunk`/`put_chunk` 往復と集合演算の `to_array` 中間配列を除去し、ボトムアップバルク構築と最終使用所有更新を実装する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_ownership --test std_argument_order`
- `node tests/features.mjs target/debug/tsuzuri`
- `node tests/allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] 非 `Copy` キー・値（`String` およびドロップカウンタ付きレコード）の `HashMap.insert_mut` 既存キー更新でクローン回数が **0 回**になり、旧キー保持・旧値返却テストが通過する。
- [ ] `distinct/set-fold` および `Set.union`/`intersect`/`difference` のヒープ確保回数と `-O3` 実行時間が大幅に減少する。

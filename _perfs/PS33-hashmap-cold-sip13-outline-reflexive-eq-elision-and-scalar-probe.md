# PS33: `std/HashMap.tz`／`HashSet.tz` の `sip13` コールド分離・反射的 `Eq` 自己比較消去・スカラキー探査軽量化

| 項目 | 内容 |
| --- | --- |
| ID | PS33 |
| 分類 | 実行速度（標準ライブラリ `std/HashMap.tz`・`std/HashSet.tz` のコード膨張抑止と探査ループ軽量化） |
| 優先度 | P1（`dijkstra/build` FP 版の CPU 時間約 32% を占める頂点インターニングと `intern_node` の 733 命令へのコード膨張を解消し、非シード `HashMap`／`HashSet` 全般の検索・挿入を高速化する） |
| 規模 | M |
| 依存 | [PS16](_completed/PS16-hashmap-replace-in-fingerprints-and-map-set-chunk-producer-merges.md), [PM14](_completed/PM14-hashmap-compact-slot-indices-and-scalar-keys.md) |
| 後続 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 関連 | [C28](../_features/_completed/C28-associative-collection-change-borrowed-lookup-of-array-and-try-fold.md)・[PS24](_completed/PS24-aggregate-noundef-empty-array-zero-alloc-and-fast-backend-range-facts.md)・[PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) |
| 親 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 状態 | todo |
| 起票 | 2027-01-02（`benchmarks/algorithm/dijkstra` `build` の逆アセンブリ・命令数分析および `std/HashMap.tz` 監査から起票。`tsuzuri 2027.1.1+stable.4`） |
| 承認 | 不要（`Hash.hash` の 64-bit FNV-1a 値、`with_seed` の SipHash-1-3 意味論、`NaN` キーのトラップ契約、および全公開シグネチャを維持する内部最適化） |
| 主な影響ファイル | `std/HashMap.tz`, `std/HashSet.tz`, `tests/hash_map.rs` |

## 実装者向け早見

- [_docs/language/05-control-and-expressions.md](../_docs/language/05-control-and-expressions.md) が定める `Hash.hash`（64-bit FNV-1a）および `HashMap.with_seed`（SipHash-1-3）の仕様を 1 ビットも変えずに、既定の非シード `HashMap` / `HashSet`（`empty`・`with_cap`・`of_array` 等、`keyed == false`）の呼び出し先コード膨張と探査コストを削減します。
  1. **`sip13` のコールド・非インライン分離（`std/HashMap.tz:46-90`）**:
     - 現在 `hash_of_parts` は `if keyed then (sip13 key0 key1 (Hash.hash key)) as i64 else mix (Hash.hash key)` をそのままインライン展開しており、5 ラウンドの SipRound（約 100〜120 命令）がすべての `HashMap` 操作（`get_ref`・`insert`・`insert_mut`・`get_or_insert`・`get_or_insert_mut`）の具体化関数へ複製されている。この結果、`dijkstra/tsuzuri_fp` の `intern_node` は単一関数で **733 命令**まで膨張している。
     - `keyed == true` 分岐を `@cold` かつ `@inline(never)` の専用ヘルパ `hash_keyed` へ分離し、ホットな `hash_of_parts` 本体を数命令の `mix (Hash.hash key)` のみに保つ。
  2. **非浮動小数点キーでの反射的 `assert (Eq.eq key key)` オーバーヘッド排除と探査ループ（`probe_i8`〜`probe_i64`）の軽量化**:
     - `hash_of_parts` 冒頭の `assert (Eq.eq key key)`（`NaN` キー拒否用）は整数では畳み込まれるものの、`string`・`utf8string`・`[ubyte]` キーでは検索・挿入のたびに自己等値比較を実行し得る。また `probe_i8`〜`probe_i64`（`std/HashMap.tz:113-180`）では、`Slots` 上位ビットタグ一致後に `entries[index].hash` と `entries[index].key` で `entries` スライスの境界検査および 64-bit `hash`＋`key` の二重比較を実行している。
     - `probe_*` に `entries` インデックスの範囲ガード（または単一参照束縛 `let entry = ref entries[index]`）を導入して重複境界検査を消去し、さらに 1 ワードのスカラキーで `entries[index].key == key` が 1 命令で完結するケースの比較命令数を最小化する。

## 目的

1. 非シード `HashMap` / `HashSet` を使うあらゆる関数（手続き型・関数型の双方）のインライン展開後コードサイズとレジスタ圧を削減する。
2. `probe_i8`〜`probe_i64` の 1 プローブあたり命令数と `hash_of_parts` の不要な自己比較コストを削減する。

## 着手条件と停止条件

- **着手条件**: 先行チケットの完了を待たずに独立着手できる。
- **停止条件**: `f16` / `f32` / `f64` の `NaN`（または `NaN` をフィールドに持つ複合型、あるいは非反射的なユーザー定義 `instance Eq`）をキーに渡した際の `AssertionFailed` トラップが消えた場合、`HashMap.with_seed` のハッシュ分散・衝突耐性が変化した場合、または既存キー更新時の旧キー保持仕様（`PS16`）が変化した場合はマージしない。

## 現状と計測

ベースライン（`tsuzuri 2027.1.1+stable.4`、`-O3 --cpu generic`）：

- `dijkstra/tsuzuri_fp` の `build`（`2.307 ms` vs 手続き型 `1.202 ms`）で、頂点 ID インターニング（`intern_node`＋`HashMap` 探査・再構築）が CPU 時間の **約 32%** を占めている。
- ARM64 逆アセンブリでは `intern_node` が **733 命令**に膨張しており、`keyed == false` 固定のマップであるにもかかわらずインライン展開された `sip13` のビット回転・XOR 連鎖が含まれている。

## 変えてはいけない意味

1. **`Hash.hash` と `HashMap.with_seed` のハッシュ契約維持**: `Hash.hash` の 64-bit FNV-1a 出力値および `with_seed` の SipHash-1-3 計算式は変更しない。
2. **非反射的キー（`NaN` およびカスタム `Eq`）でのトラップ維持**: `Eq.eq key key` が `false` になり得る型（浮動小数点を含む型やユーザー定義 `Eq` を持つ型）では、必ず従来どおり `assert (Eq.eq key key)` が評価されてトラップする。標準の反射的プリミティブ／バイト列でのみ安全に定数 `true` とできる条件を厳密に確認する（カスタム `Eq` を区別できない場合は無条件スキップを行わず、`let entry = ref entries[index]` による境界検査統合と `sip13` 分離を優先する）。
3. **公開 API と D-59 引数順の不変性**: `std/HashMap.tz`・`std/HashSet.tz` の公開関数名・型シグネチャ・引数順は一切変更しない。

## 進め方

### Phase 1: `sip13` の `@cold` / `@inline(never)` 分離とコードサイズ・命令数計測
- `std/HashMap.tz` で `sip13` 呼び出しを `@cold`・`@inline(never)` 付きヘルパへ切り出し、`hash_of_parts` に `@inline` を付与する。
- `dijkstra/tsuzuri_fp` の `intern_node` 逆アセンブリ命令数および `benchmarks/styles`（`maps/*`・`key-count/*`）の命令数・バイナリサイズの変化を確認する。

### Phase 2: `probe_*` の単一エントリ参照化・境界検査削減とキー比較の最適化
- `probe_i8`・`probe_i16`・`probe_i32`・`probe_i64` で `index < entries.length` 判定を 1 回に統合し、`let entry = ref entries[index]` で `.hash` と `.key` の二重境界検査を除去する。
- 整数キー・文字列キー双方の `HashMap` 検索・挿入ベンチマーク（`maps/*`・`key-count/*`・`dijkstra/build`）で命令数と実行時間が改善することを検証する。

## テスト計画

- `cargo fmt --all -- --check`
- `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib -E 'test(/hash_map|std_argument_order|std_element_types/)'`
- `node scripts/slot.mjs -- node tests/features.mjs target/debug/tsuzuri hash_map`
- `node scripts/slot.mjs -- node tests/benchmark_algorithm.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `dijkstra/tsuzuri_fp` の `intern_node`（`-O3`）の生成機械語命令数が 733 命令から大幅に縮小し、FP ソース無変更で `dijkstra/build` および `benchmarks/styles` の `HashMap` 系グループ（`maps/*`・`key-count/*`）の命令数が改善または非悪化する（変更前後の実測値を本チケットに記録する）。
- [ ] `f64` の `NaN` キー・`NaN` を含むタプル／レコードキー・非反射的カスタム `instance Eq` キーで従来どおり `AssertionFailed` トラップが発生し、`HashMap.with_seed` の全テストが通過する。
- [ ] `suite_stdlib`（`hash_map`）および `tests/features.mjs hash_map`（Native / WASM × `-O0` / `-O3`）が全件通過する。

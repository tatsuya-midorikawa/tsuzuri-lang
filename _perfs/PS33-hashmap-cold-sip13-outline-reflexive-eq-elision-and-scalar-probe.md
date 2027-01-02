# PS33: `std/HashMap.tz`／`HashSet.tz` の `sip13` コールド分離・探査ヘルパのインライン展開・反射的 `Eq` 自己比較消去・スカラキー探査軽量化

| 項目 | 内容 |
| --- | --- |
| ID | PS33 |
| 分類 | 実行速度（標準ライブラリ `std/HashMap.tz`・`std/HashSet.tz` のコード膨張抑止と探査ループ軽量化） |
| 優先度 | P1（`dijkstra/build` FP 版の CPU 時間約 32% を占める頂点インターニングで、`HashMap` のハッシュ計算と探査のヘルパ呼び出しのコストを減らし、非シード `HashMap`／`HashSet` 全般の検索・挿入を高速化する） |
| 規模 | M |
| 依存 | [PS16](_completed/PS16-hashmap-replace-in-fingerprints-and-map-set-chunk-producer-merges.md), [PM14](_completed/PM14-hashmap-compact-slot-indices-and-scalar-keys.md) |
| 後続 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 関連 | [C28](../_features/_completed/C28-associative-collection-change-borrowed-lookup-of-array-and-try-fold.md)・[PS24](_completed/PS24-aggregate-noundef-empty-array-zero-alloc-and-fast-backend-range-facts.md)・[PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) |
| 親 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 状態 | todo |
| 起票 | 2027-01-02（`benchmarks/algorithm/dijkstra` `build` の逆アセンブリ・命令数分析および `std/HashMap.tz` 監査から起票。`tsuzuri 2027.1.1+stable.4`。同日、試作計測の結果を追記し、`intern_node` の命令数の記述を訂正） |
| 承認 | 不要（`Hash.hash` の 64-bit FNV-1a 値、`with_seed` の SipHash-1-3 意味論、`NaN` キーのトラップ契約、および全公開シグネチャを維持する内部最適化） |
| 主な影響ファイル | `std/HashMap.tz`, `std/HashSet.tz`, `tests/hash_map.rs` |

## 実装者向け早見

- [_docs/language/05-control-and-expressions.md](../_docs/language/05-control-and-expressions.md) が定める `Hash.hash`（64-bit FNV-1a）および `HashMap.with_seed`（SipHash-1-3）の仕様を 1 ビットも変えずに、既定の非シード `HashMap` / `HashSet`（`empty`・`with_cap`・`of_array` 等、`keyed == false`）の呼び出し先コード膨張と探査コストを削減します。
  1. **`sip13` のコールド・非インライン分離（`std/HashMap.tz:46-90`）**:
     - 現在 `hash_of_parts` は `if keyed then (sip13 key0 key1 (Hash.hash key)) as i64 else mix (Hash.hash key)` の両方の分岐を 1 つの関数に持ち、5 ラウンドの SipRound が `keyed == false` のマップでも同じ関数に含まれる。`dijkstra/tsuzuri_fp` のビルドでは、`hash_of_parts` は 108 命令（`ror` 9 個を含む）の独立した関数として `intern_node` から呼び出されている。
     - `keyed == true` 分岐を `@cold` かつ `@inline(never)` の専用ヘルパ `hash_keyed` へ分離し、ホットな `hash_of_parts` 本体を数命令の `mix (Hash.hash key)` のみに保つ。
     - 試作では、`hash_of_parts` だけを呼び出し元へインライン展開しても `dijkstra/build` のサイクル数は減らず、`probe_parts` も合わせてインライン展開すると 5.0% 減った（「試作計測」の節）。`sip13` の分離は `probe_parts` のインライン展開と組み合わせて実施する。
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
- ベンチマークと同じビルドオプション（`-O3 --cpu generic --no-kg`）の ARM64 バイナリでは、`intern_node` は 467 命令で、`ror` 命令を含まない。`intern_node` は `HashMap.hash_of_parts`（108 命令、`sip13` の分岐を含む）を 1 回、`HashMap.probe_parts`（145 命令）を 2 回、独立した関数として呼び出している。起票時の記述（`intern_node` が 733 命令で、`sip13` がインライン展開されている）は、このバイナリでは再現しなかった。

### 試作計測（2027-01-02）

計測条件は [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) の「試作計測」の節と同じです（Apple M1 Max、`dijkstra/build` の 1 反復あたり、5 回の中央値と［最小..最大］）。標準ライブラリを変更せず、コンパイラが出力した LLVM IR の関数定義へ `alwaysinline` 属性を付けて、インライン展開の効果だけを計測しました。

| 構成 | 命令数（M） | サイクル数（M） |
| --- | ---: | ---: |
| 手続き型版（手書きのオープンアドレス表） | 13.86 | 2.84〜3.00 |
| FP 版（現状） | 23.35 | 5.52 ［5.50..5.53］ |
| `hash_of_parts` をインライン展開 | 23.06 | 5.62 ［5.52..5.70］ |
| `hash_of_parts` と `probe_parts` をインライン展開 | 21.89 | 5.24 ［5.23..5.34］ |

- `hash_of_parts` だけのインライン展開は、命令数を 0.29 M 減らしますが、サイクル数は減りません。`probe_parts` も合わせると 0.28 M サイクル（5.0%）減り、範囲は現状と重なりません。
- 手続き型版の手書きの表を標準の `HashMap` へ置き換えると、`build` は 1.27 M サイクル遅くなります（2.998 → 4.269）。FP 版と手続き型版の差 2.7 M サイクルのうち、`HashMap` に由来する部分の上限はこの 1.27 M です。
- 今回のプロファイルでの FP 版 `build` のサンプルの内訳は、`HashMap.probe_parts` が 16.7%、`intern_node` が 8.7%、`hash_of_parts` が 3.8%（合計 29.2%）です。
- 標準の `HashMap` は、スロット表の添字を読んでからエントリ配列を読むため、1 回の検索で依存関係のあるメモリ読み込みが 2 回あります。手書きの表はキーを直接読むため 1 回です。この差はインライン展開では縮まりません。
- `alwaysinline` 属性は、`PATH` の先頭に置いた Clang のラッパスクリプトで付けました。環境変数 `TSUZURI_CLANG` でラッパを指定するとビルドの構成が変わり、通常のビルドと比較できなくなります（`PW41` の「計測条件」）。

## 変えてはいけない意味

1. **`Hash.hash` と `HashMap.with_seed` のハッシュ契約維持**: `Hash.hash` の 64-bit FNV-1a 出力値および `with_seed` の SipHash-1-3 計算式は変更しない。
2. **非反射的キー（`NaN` およびカスタム `Eq`）でのトラップ維持**: `Eq.eq key key` が `false` になり得る型（浮動小数点を含む型やユーザー定義 `Eq` を持つ型）では、必ず従来どおり `assert (Eq.eq key key)` が評価されてトラップする。標準の反射的プリミティブ／バイト列でのみ安全に定数 `true` とできる条件を厳密に確認する（カスタム `Eq` を区別できない場合は無条件スキップを行わず、`let entry = ref entries[index]` による境界検査統合と `sip13` 分離を優先する）。
3. **公開 API と D-59 引数順の不変性**: `std/HashMap.tz`・`std/HashSet.tz` の公開関数名・型シグネチャ・引数順は一切変更しない。

## 進め方

### Phase 1: `sip13` の `@cold` / `@inline(never)` 分離とコードサイズ・命令数計測
- `std/HashMap.tz` で `sip13` 呼び出しを `@cold`・`@inline(never)` 付きヘルパへ切り出し、`hash_of_parts` に `@inline` を付与する。
- `probe_parts`（および `probe`）にも `@inline` を付けた構成を計測する。`probe_parts` は `Slots` の 4 バリアントの分岐を持つため、呼び出し箇所ごとにコードが増える。`dijkstra/build` のサイクル数と、`benchmarks/styles`（`maps/*`・`key-count/*`）のバイナリサイズの両方を記録し、サイズの増加に対して速度の改善がない呼び出し箇所には付けない。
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

- [ ] `dijkstra/tsuzuri_fp` の `intern_node`（`-O3`）から `hash_of_parts`・`probe_parts` の関数呼び出しがなくなり、FP ソース無変更で `dijkstra/build` の 1 反復あたりのサイクル数が減り（試作値は −5.0%）、`benchmarks/styles` の `HashMap` 系グループ（`maps/*`・`key-count/*`）の命令数が改善または非悪化する（変更前後の実測値を本チケットに記録する）。
- [ ] `f64` の `NaN` キー・`NaN` を含むタプル／レコードキー・非反射的カスタム `instance Eq` キーで従来どおり `AssertionFailed` トラップが発生し、`HashMap.with_seed` の全テストが通過する。
- [ ] `suite_stdlib`（`hash_map`）および `tests/features.mjs hash_map`（Native / WASM × `-O0` / `-O3`）が全件通過する。

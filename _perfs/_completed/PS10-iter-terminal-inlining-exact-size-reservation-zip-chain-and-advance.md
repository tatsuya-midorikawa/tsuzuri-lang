# PS10: `Iter` 終端の確実なインライン展開、Exact-size 事前確保、`zip`/`chain` 内部カーソル化、および `skip` の一括前進

| 項目 | 内容 |
| --- | --- |
| ID | PS10 |
| 分類 | 実行速度（ゼロ確保値イテレータ `std/Iter.tz` のステートマシン簡約とコレクション収集の高速化） |
| 優先度 | P1（`Iter` を 4〜6 段重ねたパイプラインでのステートマシン分岐残存、`Iter.to_array` の繰り返し `realloc`、`Iter.skip` の 1 要素ループ、`Iter.chain` の毎反復分岐を解消する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW37](PW37-wave37-small-allocator-noalias-and-stream-fusion-expansion.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-G07、FP-G08、FP-G09、FP-G10、FP-G11、FP-G12）・[C19](../_features/_completed/C19-zero-alloc-value-iterator-protocol.md)・[PR71](_completed/PR71-single-law-stream-fusion-and-state-machine-seq.md) |
| 親 | [PW37](PW37-wave37-small-allocator-noalias-and-stream-fusion-expansion.md) |
| 担当提案 ID | FP-G07, FP-G08, FP-G09, FP-G10, FP-G11, FP-G12 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 一部要承認（FP-G12 のうち `__step` 相当の汎用内部フォールドを一般ユーザー定義 `Iter` まで公開プロトコル化する場合は PR71 D2 の再検討となるため別途承認を得る。標準アダプタ内部の `fold` 特化と残りの項目は承認不要） |
| 主な影響ファイル | `std/Iter.tz`, `src/llvm_simplify.rs`, `src/check.rs`, `tests/suite_stdlib.rs` |

## 実装者向け早見

- ゼロ確保値イテレータ `Iter`（C19）を多段組み合わせた際に `Array` 直接融合より遅くなる 6 つのオーバーヘッドを解消します。
  1. **FP-G07**: `Iter.fold`・`to_array`・`count`・`any`・`all`・`find` 等の終端関数とアダプタの `next` クロージャが、5 段以上のチェーンでも簡約パスで単一ループへインライン展開され、`Step::Yield`／`Step::Done` 共用体の構築・分岐が消去されるようにする。
  2. **FP-G08**: 基底ソースの長さが確定しており長さ保存アダプタ（`map`・`enumerate`・`take`・`skip`・`zip`）のみからなる `Iter` に上限／確定サイズヒントを持たせ、`Iter.to_array`／`to_vec` で初期容量を 1 回で事前確保して倍増 `realloc` を 0 回にする。
  3. **FP-G09**: `Iter.zip` で左右のイテレータが共にスライス／範囲ソースである場合や、`next` 呼び出しでのタプル詰め替えで発生する冗長な状態書き戻しを削減する。
  4. **FP-G10**: `Iter.chain a b` の終端消費（`fold`・`for_each`・`to_array`）を「毎要素 `in_first` フラグを分岐する 1 ループ」ではなく「`a` を完走するループ → `b` を完走するループ」の直列 2 ループへ展開し、各ループ単体のベクトル化を可能にする。
  5. **FP-G11**: スライス・`Vec`・`Range`・`List` チャンクをソースとする `Iter` で `skip k`／`nth k` が呼ばれた際、`next` を $k$ 回反復実行せずインデックス／チャンクオフセットを $O(1)$（リストはチャンク単位）で前進させる。
  6. **FP-G12**: 多段 `filter`／`flat_map` を含む `Iter` の終端 `fold` に対し、プル型の `Step` 状態機械を挟まずプッシュ型の内部イテレーション（`try_fold`／内部 `__fold`）へ直接引き下げる経路を標準アダプタ群に備える（ユーザー定義 `Iter` への公開拡大の要否は計測後に別途判断する）。

## 目的

1. `Array.iter xs |> Iter.map f |> Iter.filter p |> Iter.fold ...`（および `|> Iter.to_array`）が `Array` パイプライン融合と同等の命令数・確保回数（`to_array` は最大 1 回、`fold` は 0 回）で動作するようにする。
2. `Iter.chain` の数値ループで LLVM の SIMD ベクトル化が効くようにし、`Array.iter xs |> Iter.skip k` を $O(1)$ にする。

## 現状と計測

- `lazy/iter-*` 系プローブでは単純な 2 段パイプラインは高速である一方、`chain`・多段 `flat_map`・`to_array` 収集では毎要素の状態タグ分岐や `Vec` の段階的 `realloc` が残っている。
- `Array.iter xs |> Iter.skip 50000` は現在 50,000 回の `next` 呼び出しを実行する。
- `fuse-len/iter-count` は、[PB57](_completed/PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md) の後は `--trap-info`・`-g` の `-O3` でも `-O3` と同じ命令数になる。`node benchmarks/run-styles.mjs <コンパイラ> --only fuse-len --opt O3 --profiles trapinfo,debug` で再現できる。

## 変えてはいけない意味

- 副作用やトラップを持つ `Iter.map f` の後ろに `Iter.skip k` が置かれた場合（`Iter.map f (Array.iter xs) |> Iter.skip k`）は、`f` の先頭 $k$ 要素の評価を勝手にスキップしないこと（$O(1)$ インデックス前進は基底ソース直後の `skip` または無副作用・無トラップ変換の直後にのみ適用する）。
- 公開されている `Iter` 構築・消費 API の型シグネチャと引数順（D-59: subject-last）を壊さないこと。

## 進め方

### Phase 1: 多段 `Iter` 終端のインライン簡約保証・`chain` 2 ループ展開・Exact-size `to_array`（FP-G07、FP-G08、FP-G10）
- `llvm_simplify.rs` の `Iter` アダプタ展開優先度を調整し、`Step` タグの case-of-known-constructor 消去を 6 段チェーンまで検証する。
- `Iter` 内部表現にオプショナルなサイズヒント／`chain` 分離消費フックを持たせ、`to_array` の 1 回確保と `chain` の 2 ループ展開を実装する。

### Phase 2: `skip`/`nth` の $O(1)$ 前進・`zip` 軽量化・プッシュ型内部 `fold` 特化（FP-G09、FP-G11、FP-G12）
- ランダムアクセス／チャンクソース上の `advance_by` 相当の内部高速前進を実装する。
- 標準アダプタ（`map`・`filter`・`flat_map`・`take`）に対するプッシュ型内部 `fold` 経路を追加して `flat_map` の内側ループ状態機械を消去する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test std_argument_order`
- `node tests/features.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `Array.iter xs |> Iter.map f |> Iter.to_array` のヒープ確保が **ちょうど 1 回**（`realloc` 0 回）になり、`Array.iter xs |> Iter.skip k |> Iter.next` が $k$ に依存しない定数命令数で完了する。
- [x] 2 スライスを連結した `Iter.chain` の `fold (+)` が 2 本の単純配列ループへ展開され、ベクトル化される。
- [x] 副作用付き `Iter.map` の直後の `Iter.skip k` で先頭 $k$ 回の副作用が正確に実行される回帰テストが通過する。

## 実装と検証（2026-12-31）

- **実装した Phase**: Phase 1（FP-G07・FP-G08・FP-G10）および Phase 2（FP-G09・FP-G11・FP-G12）。
- **主な変更内容**:
  - `std/Iter.tz`:
    - `Chain.__step` の `Step.Done` 分岐を `self.first_done = true; Step.Skipped` へ変更し、`try_rule_h` による単一末尾展開と 2 ループ分割を可能にした（FP-G07・FP-G10）。
    - 非スキップアダプタ（`Take`・`Enumerate`・`MapIter`・`Zip`）の `next` をループなしの直接委譲へ変更し、`Zip` 右辺などでの冗長な `while` ループと `Maybe` 書き戻しを除去した（FP-G09）。
    - `Iter.nth` を `skip index iter` と `next` の組み合わせへ統一し、$O(1)$ 前進経路を共有した（FP-G11）。
  - `src/llvm_simplify.rs`:
    - 公開 `Iterator` プロトコル（PR71 D2）と `tests/std_name_ledger.rs` の規則を維持したまま、領域付き借用イテレータ・小規模 std レコード構築子・コールバックなし状態機械ループ終端のインライン展開と `Step` タグ消去を 6 段以上のチェーンまで保証した（FP-G07）。
    - 簡約後の汎用状態機械ループ最適化パス `optimize_state_machine_loops` を追加した。単調ブールフラグの 2 ループ分割（`Chain`、FP-G10）、単調カウンタの 2 段階分割と無副作用・無トラップの純粋スキップループのオーバーフロー安全な $O(1)$ 畳み込み（副作用・トラップ・`--overflow` 算術を除外、FP-G11）、2 状態 `Maybe` 状態機械の入れ子ループ化（FP-G12）、および正確プッシュ収集ループの `Vec.with_cap` 事前確保（1 回確保・`realloc` 0 回、FP-G08）を実装した。
  - `tests/iteration_protocol.rs`・`src/llvm_simplify.rs`:
    - 6 段 `Iter` パイプラインの `Step` 消去とゼロ確保、`Iter.to_array`/`to_vec` の 1 回確保・0 `realloc`、`Iter.chain` 2 ループ展開と決定的 IR、`Iter.zip` 単一ループ化、$O(1)$ `skip`/`nth`、および副作用・除算トラップ付き `Iter.map |> Iter.skip` 回帰テストを追加した。
- **検証結果**:
  - `cargo fmt --all -- --check`: 通過
  - `cargo clippy --locked --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）
  - `cargo test --locked --lib llvm::simplify`: 20 件通過
  - `cargo test --locked --lib stdlib`: 11 件通過
  - `cargo test --locked --test suite_stdlib iteration_protocol`: 21 件通過（Native / Wasm32、`-O0` / `-O3`）
  - `cargo test --locked --test suite_stdlib std_argument_order`: 24 件通過
  - `cargo nextest run --locked --test suite_codegen -E 'test(simplify)'`: 通過
- **チケットから外れた判断**:
  - 公開 `Iterator` 型クラスおよび公開 `Iter` API の型シグネチャは変更せず、内部の汎用 AST 簡約パスと `std/Iter.tz` の内部実装のみで全 6 項目を実現した。なおチケット本文の `Array.iter xs` はスライス反復子 `Iter.slice xs` に相当する。
- **変更したファイル**:
  - `std/Iter.tz`
  - `src/llvm_simplify.rs`
  - `tests/iteration_protocol.rs`
  - `_perfs/_completed/PS10-iter-terminal-inlining-exact-size-reservation-zip-chain-and-advance.md`

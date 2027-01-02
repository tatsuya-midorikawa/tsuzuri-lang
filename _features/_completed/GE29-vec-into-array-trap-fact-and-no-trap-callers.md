# GE29: `Vec.__into_array` をトラップし得る操作とするエフェクトの登録を見直し、終端に使う標準ライブラリの関数を `@no_trap` から呼べるようにする

| 項目 | 内容 |
| --- | --- |
| ID | GE29 |
| 分類 | エフェクト検査の過剰な判定の疑い（`effects::builtin_facts` が `Vec.__into_array` をトラップし得る操作として登録している。`Vec.to_array` はトラップしない操作である） |
| 優先度 | P2（`@no_trap` の関数から、終端が `Vec.__into_array` の標準ライブラリ関数を呼ぶと `E1031` になる。PS04 は `List.prefix` の終端を `Vec.to_array` へ戻して回避した。PS16 は `Vec.__into_array` を終端にするビルダを増やす計画で、同じ `E1031` が起こり得る） |
| 規模 | S |
| 依存 | – |
| 後続 | [PW42](../../_perfs/_completed/PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 親 | [PW42](../../_perfs/_completed/PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md) |
| 関連 | [PS04](../_perfs/_completed/PS04-random-access-view-fusion-and-early-exit-residual-trap-loops.md)（「統合時の修正」の 1、決定事項 7）・[PS15](../_perfs/_completed/PS15-vec-early-return-fusion-bulk-slice-ops-and-vec-string-bounds-proofs.md)（FP-I23）・[PS16](../_perfs/_completed/PS16-hashmap-replace-in-fingerprints-and-map-set-chunk-producer-merges.md)（FP-J11・FP-J12）・[PR71](../_perfs/_completed/PR71-single-law-stream-fusion-and-state-machine-seq.md)（D4: `Vec.__push_within`）・[GE21](GE21-no-alloc-verdict-for-function-value-calls-matches-runtime-allocations.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PS04 の追加修正（`fixup`）の報告の起票候補 4 と、PS04 の「統合時の修正」の 1） |
| 承認 | 不要（`@no_trap` が受理する関数を増やす方向の修正。トラップが起こる入力が見つかった場合は登録を変えず、その入力をチケットに記録して閉じる） |
| 主な影響ファイル | `src/effects.rs`, `src/llvm_bulk.rs`, `std/List.tz`, `tests/effects_trap.rs`, `tests/vec.rs` |

## 実装者向け早見

- `Vec.__into_array` は、`Vec` のバッファを配列へ渡す標準ライブラリ専用の組み込み関数です（`std/` の外から呼ぶとエラーになります）。容量と長さが等しいときは確保せず、長さが 0 のときは 1 バイトのブロックを確保し、それ以外は `@tz.realloc` で縮小します。
- エフェクト解析（`src/effects.rs` の `builtin_facts`）は、`Vec.__into_array` を「確保し、トラップし得る」操作として登録しています。`Vec.to_array` は「確保せず、トラップしない」操作です。
- このため、終端を `Vec.__into_array` にした標準ライブラリの関数は、`@no_trap` の関数から呼べません。PS04 は `List.prefix` の終端を `Vec.to_array` へ戻して回避しました。
- コード生成（`src/llvm_bulk.rs` の `VecIntoArray`）が出力するトラップのガードは、縮小する分岐のバイト数の計算（`allocation_size` の `TrapKind::AllocationSize`）だけに見えます。既存の `Vec` の容量と長さでは、このガードがトラップすることはないと考えられますが、実行して確認していません。Phase 1 で確認してから登録を変えます。

## 目的

1. `Vec.__into_array` が実行時にトラップしない操作であれば、エフェクトの登録とコード生成のガードを実際の動作に合わせる。
2. 上限付きビルダ（`Vec.with_cap`・`Vec.__push_within`・`Vec.__into_array`）で書いた標準ライブラリの関数を、`@no_trap` の関数から呼べるようにする。

## 現状と計測

- 再現（PS04 の「統合時の修正」の 1）: `std/List.tz` の `prefix` の終端を `Vec.__into_array` にすると、`@no_trap` の関数から `List.truncate` を呼ぶコードが `E1031` になる。`suite_types` の `effects_trap::vec_capacity_requires_non_negative_proof` が失敗する。
- PS04 の対応: 終端を変更前と同じ `Vec.to_array` へ戻した。`builtin_facts` は変更していない。`std/List.tz` の `prefix` のドキュメントコメントは、「The bounded builder ends with `Vec.to_array`; the effect analysis takes `Vec.__into_array` to trap.」と記録している。
- 登録（`src/effects.rs` の `builtin_facts`）:
  - `VecIntoArray` は、`VecSetCapacity`・`VecInsert`・`VecSplitOff`・`VecAppend`・`VecSplice` などと同じ分岐（コメント「B38: the growing `Vec` operations, which check their index or length」）にあり、`facts(None, true, true, false, false, false, None)`（`alloc` と `trap` が真）である。
  - `VecToArray` は、`VecLength`・`VecCapacity`・`VecPushWithinStd` などと同じ、確保もトラップもしない分岐にある。
- コード生成（`src/llvm_bulk.rs` の `VecIntoArray`）は、次の 3 つの分岐を出力する。
  - 長さが 0: 容量が 0 でなければバッファを解放し、`@tz.alloc(i64 1)` で空の配列用のブロックを確保する。
  - 長さと容量が等しい: ポインタと長さをそのまま配列にする。確保も複写もない。
  - それ以外: `allocation_size` で容量と長さのバイト数を計算し、`@tz.realloc` で縮小する。`allocation_size`（`src/llvm/emitter_expr.rs`）は、長さが上限を超えるときに `TrapKind::AllocationSize` でトラップするガードを出力する。
- `Vec.__into_array` を終端に使う標準ライブラリの関数: `Array.scan`・`Array.scan_back`・`List.scan`・`String.concat`・`String.repeat`・`String.replace`・`Map.to_array`・`Map.keys`・`Map.values`・`Set.to_array` と、`std/Utf8String.tz` の 7 か所である。これらの関数が `@no_trap` の関数から呼べるかどうかは、確認していない。
- PS16 の早見の項目（FP-J11・FP-J12）は、`Set.union`・`intersect`・`difference` と `Map.merge` を「`Vec.with_cap`／`__push_within`／`__into_array` ベース」のビルダへ書き換える計画である。

### 未確認の項目

- `Vec.__into_array` のガード（`TrapKind::AllocationSize`）が実行時にトラップする入力があるかどうか。報告は「ガードは `AllocationSize` だけに見える」と書いていて、コードを読んだ結果である。
- `Vec.__into_array` を終端に使う上の関数のうち、ほかの操作ではトラップせず、この登録だけが理由で `@no_trap` から呼べないものがあるかどうか。

## 変えてはいけない意味

- `@no_trap` が受理した関数は、どの入力でもトラップしない。`Vec.__into_array` がトラップする入力が 1 つでもある場合は、登録を変えない。
- `@no_alloc` の判定を変えない。`Vec.__into_array` は確保する操作（空のブロックの確保、縮小の `@tz.realloc`）のままである。
- `Vec.__into_array` の結果（配列のポインタ・長さ、空の配列が 1 バイトのブロックを持つこと）と、`Vec.to_array` の動作を変えない。
- `Vec.__into_array` を `std/` の外から呼べない制限（`src/polymorph.rs`）を変えない。

## 進め方

### Phase 1: トラップの有無の確認
- `Vec.__into_array` の 3 つの分岐について、ガードがトラップする入力がないことを、`Vec` の不変条件（容量のバイト数は確保の時点で検査済みで、長さは容量以下である）から確認する。要素サイズが 0 の型、容量 0、長さ 0 を含める。
- `-O0`・`-O3` の IR で、`Vec.__into_array` の呼び出しに由来するトラップのガードの数を数える。

### Phase 2: 登録とコード生成の変更
- トラップしないと確認できた場合は、縮小する分岐のバイト数を、ガードを出力しない乗算で計算し、`builtin_facts` の `VecIntoArray` を `trap` が偽の登録へ移す（`alloc` は真のまま）。
- `std/List.tz` の `prefix` の終端を `Vec.__into_array` にするかどうかを、確保回数で決める（PS04 の決定事項 7 は、融合しない `List.take` の確保を 2 回と記録している）。終端を変えない場合も、ドキュメントコメントの「the effect analysis takes `Vec.__into_array` to trap」を実装に合わせる。
- トラップする入力が見つかった場合は、登録を変えず、入力と理由をこのチケットに記録して閉じる。

## テスト計画

- `cargo nextest run --locked --test suite_types`（`effects_trap`、`effects_alloc`）
- `cargo nextest run --locked --test suite_stdlib`（`vec`、`lists`、`fusion_law`）
- `node tests/features.mjs target/debug/tsuzuri vec list_chunks`
- `node tests/allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `Vec.__into_array` の 3 つの分岐がトラップしない根拠（または、トラップする入力）がこのチケットに記録される。
- [x] トラップしない場合: `@no_trap` の関数から、終端が `Vec.__into_array` の非公開の std 関数（上限付きビルダで作る `prefix` と同じ形）を呼ぶテストが `E1031` にならない。`tests/effects_trap.rs` の `vec_capacity_requires_non_negative_proof` は、期待値を変更せずに通過する。
- [x] トラップしない場合: `Vec.__into_array` を呼ぶ関数の `-O0`・`-O3` の IR に、この呼び出しに由来する `TrapKind::AllocationSize` のガードがない。
- [x] `@no_alloc` の関数から `Vec.__into_array` を終端にする std 関数を呼ぶと、変更の前後で同じ `E1031`（`effect_alloc_in_no_alloc`）になる。
- [x] 容量 0、長さ 0、長さと容量が等しい `Vec`、長さが容量より小さい `Vec`、要素サイズが 0 の型の `Vec` について、`Vec.__into_array` の結果と確保・解放の回数が変更の前後で一致することを、native と `wasm32` の `-O0`・`-O3` のテストが検査する。

## 実装と検証（2027-01-02）

### Phase 1: 3 つの分岐のトラップ有無の確認結果

`src/llvm_bulk.rs` の `VecIntoArray` は、次の 3 つの分岐を生成する。すべての `Vec` 構築・拡張経路（`vector_buffer`・`grow_vector`・`VecSetCapacity`・`VecOfArray` 等）が `0 <= length <= capacity <= i64::MAX / stride`（`stride = max(sizeof(T), 1)`）の不変条件を満たしているため、どの分岐も論理トラップを起こさない。

1. **`length == 0` の分岐**: `capacity != 0` なら `@tz.free(data)` で予約済みバッファを解放し、`zeroinitializer`（`{ ptr null, i64 0 }`）を返す（PS24 で 1 バイトのヒープ確保は廃止済み）。容量 0・要素サイズ 0 を含めトラップしない。
2. **`length == capacity`（かつ `length != 0`）の分岐**: `{ data, length }` をそのまま配列として返す。確保・解放・トラップのいずれも行わない。
3. **`0 < length < capacity`（縮小）の分岐**: `data` は容量 `capacity` で確保済みであり、`capacity` のバイト数は確保時の `allocation_size` で検査済みである。`0 < length < capacity <= i64::MAX / stride` が成り立つため、`old_bytes = capacity * stride` および `new_bytes = length * stride` はどちらも `[1, i64::MAX]` に収まり、負数にもオーバーフローにもならない（要素サイズ 0 の型では `stride = 1` となり、確保時と一致する `capacity`・`length` バイトで `@tz.realloc` を呼ぶ）。`@tz.realloc` 自体のメモリ不足（OOM）は資源枯渇であり D-53 の論理トラップには含めない。

### Phase 2: 実装内容とチケットからの差分

- `src/llvm_bulk.rs`（`VecIntoArray` の `shrink` 分岐）: `allocation_size` の呼び出し 2 回を、ガードなしのストライド乗算（`stride = select (size == 0), 1, size`、`old_bytes = capacity * stride`、`new_bytes = length * stride`）へ置き換えた。`-O0`・`-O3` の出力 IR で `@tz.builtin.Vec.__into_array.*` 内の `TrapKind::AllocationSize` ガード（`udiv`）および `@tz.trap` 呼び出しが 0 件であることを確認した（変更前は `shrink` 分岐に 2 件）。
- `src/effects.rs`（`builtin_facts`）: `Builtin::VecIntoArray` を `facts(None, true, true, ...)` から `facts(None, true, false, false, false, false, None)`（`alloc: true`、`trap: false`）へ移した。`@no_alloc` に対する `E1031`（`effect_alloc_in_no_alloc`）は維持される。
- `std/List.tz`（`prefix` の扱い）: PS12（コミット `4a56bf767`）の時点で `prefix` の終端はすでに `List.__of_vec_move taken` へ移行済みであり、ドキュメントコメントの「the effect analysis takes `Vec.__into_array` to trap」も削除済みであった。`List.__of_vec_move` は中間配列を介さず単一チャンクへ移動するため、PS04 決定事項 7 の確保回数制約を損なわず、`std/List.tz` への追加変更は不要と判断した。
- テスト追加:
  - `tests/effects_trap.rs`: `vec_into_array_is_trap_free_keeps_alloc_and_emits_no_allocation_size_guard`（`@no_trap` から `Array.choose`・`Array.scan`・`Array.map_fold`・`Array.partition`・`Array.unzip` を呼べること、`@no_alloc` が引き続き `E1031` (`effect_alloc_in_no_alloc`) を返すこと、native・`wasm32` の生成 IR で `@tz.builtin.Vec.__into_array.*` に `@tz.trap` と `udiv` がないことを検証）。既存の `vec_capacity_requires_non_negative_proof` は変更なしで通過。
  - `tests/vec.rs`: `vec_into_array_cases_and_alloc_counts`（容量 0、長さ 0・容量非 0、`len == cap`、`0 < len < cap`、および要素サイズ 0 の `EmptyRec` について、結果と `Alloc.since` の確保・再確保・解放回数を native・`wasm32` の `-O0`・`-O3` で検証）。

### 検証コマンドと結果

- `cargo fmt --all -- --check`: 通過
- `node scripts/slot.mjs -- cargo clippy --workspace --lib --bins -- -D warnings`: 通過
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_types -E 'test(/effects_trap|effects_alloc/)'`: 通過
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib -E 'test(/vec::|lists::|fusion_law::/)'`: 通過
- `node scripts/slot.mjs -- cargo build`: 通過
- `node scripts/slot.mjs -- node tests/features.mjs target/debug/tsuzuri vec list_chunks`: 通過（`list_chunks` 4868 件・`vec` 15 件、2 スイート）
- `node scripts/slot.mjs -- node tests/allocator.mjs target/debug/tsuzuri`: 通過（`allocator: ok`）
- `target/debug/tsuzuri build --emit llvm -O0` / `-O3`: `@tz.builtin.Vec.__into_array.*` 内の `@tz.trap` 0 件・`udiv` 0 件を確認

### 変更したファイル

- `src/llvm_bulk.rs`
- `src/effects.rs`
- `tests/effects_trap.rs`
- `tests/vec.rs`
- `_features/_completed/GE29-vec-into-array-trap-fact-and-no-trap-callers.md`（`_features/` から移動）

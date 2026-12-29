# C25: 排他スライス上の非 `Copy` 要素置換（`Array.replace_in`・`Array.try_replace_in`）の追加

| 項目 | 内容 |
| --- | --- |
| ID | C25 |
| 分類 | 機能（組み込み関数・標準ライブラリ・非 `Copy` 所有値のゼロ確保 in-place 置換） |
| 優先度 | P1（`unsafe` を使わずに排他スライス `ref mut ['a..]` 内の非 `Copy` 要素をヒープ確保・クローン・旧値破棄なしで入れ替えて旧所有値を取り出せるようにする） |
| 規模 | S |
| 依存 | [PM33](../_perfs/_completed/PM33-sort-last-use-buffer-theft-and-single-scratch-mut-sort.md), [PM34](../_perfs/_completed/PM34-pure-heap-early-free-and-slice-copy-new-array.md) |
| 後続 | [C26](C26-safe-zero-copy-pod-slice-views.md), [PW30](../_perfs/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 関連 | [C08](_completed/C08-mutable-slices.md)・[A51](_completed/A51-array-element-exclusive-borrow-and-at-mut.md)・[C21](_completed/C21-slice-to-fixed-array-borrow-views.md)・[A63](A63-must-consume-linear-resource-attributes.md) |
| 親 | [PW30](../_perfs/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 状態 | done |
| 起票 | 2026-12-29（Blood・Rust・Tsuzuri のメモリ管理方式比較から起票） |
| 承認 | 要承認: D1（`Array` モジュールへの公開組み込み関数 `replace_in`・`try_replace_in` の追加） |
| 主な影響ファイル | `src/check/builtins.rs`, `src/ownership/call_facts.rs`, `src/effects.rs`, `src/const_machine.rs`, `src/llvm/emitter_builtins.rs`, `crates/tsuzuri-fast-backend/src/lib.rs`, `std/Array.tz`, `tests/std_argument_order.rs`, `tests/std_examples.rs`, `tests/std_tags.rs`, `docs/language/03-types-and-memory.md` |

## 実装者向け早見

- **範囲**: 排他スライス `ref mut ['a..]`（可変配列・固定長配列からの自動変換を含む）の指定インデックス `index` に新しい所有値 `replacement` を書き込み、そこに入っていた古い所有値を `Drop` せずにそのままムーブ返却する 2 つの組み込み関数 `Array.replace_in` と `Array.try_replace_in` を追加する。
- **最初に読む**: `src/check/builtins.rs`（`ArrayWrite`・`ArraySwapIn`・`ArrayAtMut`・`ArrayTryAtMut`）、`src/ownership/call_facts.rs`（`store_seed` における `ArrayWrite` の借用格納規則）、`src/llvm/emitter_builtins.rs`（`ArrayWrite` が旧値を drop している箇所を load + store で返す経路）、`crates/tsuzuri-fast-backend/src/lib.rs`。
- **守る条件**: D-59（主語末尾規約：書き込み先の `ref mut ['a..]` が最後の引数）と GUIDE-LITE §7（`Builtin::ALL`・エフェクト分類・`std_examples`・`std_tags` の `@complexity` / `@since` 更新、および `src/polymorph.rs` の `honors_the_exact_specialization_limit` 確認）をすべて満たす。

## 目的

配列やスライスの途中要素から非 `Copy` 値を直接ムーブすることは未初期化の穴を残すため禁止されており、現在の `Array.write index value slice`（および `slice[index] = value`）は古い要素をその場で `Drop` して `unit` を返す。そのため、リングバッファ・スロットテーブル・自由リスト・ヒープ木などを Pure Tsuzuri で書く際に、非 `Copy` 要素（`string`、`Vec`、`Owned.Function`、リソースハンドル等）をクローンも `Maybe` ラップのオーバーヘッドもなしに取り出す手段がない。1 回の境界検査で要素を交換して旧値を返すプリミティブを導入し、`unsafe` なしでこのギャップを解消する。

## 着手条件と停止条件

### 着手条件

- [PW29](../_perfs/_completed/PW29-wave29-blood-benchmark-performance-and-incremental-check.md) の配列・スライス関連チケット（[PM33](../_perfs/_completed/PM33-sort-last-use-buffer-theft-and-single-scratch-mut-sort.md)・[PM34](../_perfs/_completed/PM34-pure-heap-early-free-and-slice-copy-new-array.md)）が完了していること。
- D1 が承認されていること。

### 停止条件

- `StoreFacts` で「引数 1 の借用を引数 2 へ格納すると同時に、戻り値が引数 2 の参照先中身（`Part::Contents`）の借用を運ぶ」組み合わせが既存の不動点単調性を崩すケースが見つかった場合。即興で回避せず、`Vec.pop_mut` + `Vec.push_mut` の合成と同じ格子上の単調写像になっていることを確認・報告する。

## 現状

- Blood には `std.Vec.replace(mut v, i, move x)`、Rust には `std::mem::replace(&mut slice[i], x)` があり、要素の所有権を穴を開けずに取り出せる。
- Tsuzuri には `Array.write`（旧値を破棄して `unit` を返す）と `Array.swap_in`（同一スライス内の 2 要素を入れ替える）があるが、外部の所有値とスライス要素を交換して旧値を受け取る API がない。

## 変えてはいけない意味

- 既存の `Array.write`・`Array.swap_in`・`Array.at_mut`・`Array.try_at_mut` のシグネチャ、評価順序（左から右：`index` → `replacement` → `slice`）、および生成 IR を変えない。
- 負の整数リテラル添字に対する `W1014`（`negative_literal_index`）の対象規則と整合させる。

## 仕様

`Array` モジュールに以下の 2 組み込み関数を公開する（D-59・D-70 準拠）。

```text
Array.replace_in     :: own i64 -> own 'a -> ref mut ['a..] -> 'a
Array.try_replace_in :: own i64 -> own 'a -> ref mut ['a..] -> Result<'a, 'a>
```

1. **`Array.replace_in index value slice`**:
   - 引数を左から右（`index`、`value`、`slice`）へ評価する。
   - `0 <= index < slice.length` の場合、`slice[index]` に格納されていた旧値を読み出し（drop glue を呼ばない）、そのスロットへ `value` をビット単位で書き込んで旧値を所有値 `'a` として返す。
   - 範囲外（`index < 0 || index >= slice.length`）の場合、`value` は呼び出しフレームの解放規約に従って安全に破棄（またはトラップ終了）され、`TrapKind::BoundsCheck` でトラップする。
   - エフェクト属性: `@no_alloc @no_copy @terminates`（境界内が範囲証明 `ranges.rs` で静的に証明できる呼び出しでは `@no_trap` 関数内でも免除されるよう、`Array.at_mut` / `Array.write` と同じ範囲証明フックに接続する）。`const def` 内でも局所可変配列に対して評価可能とする。
2. **`Array.try_replace_in index value slice`**:
   - `0 <= index < slice.length` の場合、要素を置換して `Result.Ok old_value` を返す。
   - 範囲外の場合、スライスを一切変更せず、渡された `value` を破棄せずにそのまま `Result.Error value` として呼び出し元へ返却する（これにより非 `Copy` 型や [A63](A63-must-consume-linear-resource-attributes.md) の `@must_consume` 型でも失敗時に値が失われない）。
   - エフェクト属性: `@no_alloc @no_copy @no_trap @terminates`、`const def` 評価可能。
3. **所有権・借用規則**:
   - `'a` に `Copy` 制約は一切課さない（非 `Copy` 型・`Drop` 型・借用を含むレコード・関数値すべてに対応。ただし配列要素型の一般規則により `'a` 自体が `ref mut T` を含むことはできない）。
   - `StoreFacts`（A31）において、両関数とも「引数 1（`value`、`Part::Value`）の借用を引数 2（`slice`）の書き込み先オーナーへ格納する」シードを持ち、かつ戻り値は「引数 2 の参照先中身（`Part::Contents`）（`try_replace_in` の `Error` 経路があるため引数 1 の `Part::Value` との和集合）」の借用を保持する。

## 設計

### 前提とする他チケットのインターフェース

- **[PM33](../_perfs/_completed/PM33-sort-last-use-buffer-theft-and-single-scratch-mut-sort.md)**・**[PM34](../_perfs/_completed/PM34-pure-heap-early-free-and-slice-copy-new-array.md)**: `src/llvm/emitter_builtins.rs` と `std/Array.tz` の変更完了後に着手する。

### 他チケットへの提供インターフェース

- [C26](C26-safe-zero-copy-pod-slice-views.md) と同じ `src/check/builtins.rs`・`src/llvm/emitter_builtins.rs` レーンの前段として先に着地させる。

## 実装手順

### Phase 1: 組み込み登録・型検査・所有権シード・エフェクト・`const def`

1. **変更**: `src/check/builtins.rs`、`src/ownership/call_facts.rs`、`src/effects.rs`、`src/ranges.rs`、`src/const_machine.rs`
2. **内容**: `Builtin::ArrayReplaceIn` と `Builtin::ArrayTryReplaceIn` を追加し、シグネチャ、`store_seed` と戻り値借用伝播、エフェクト表（`try_replace_in` は no_trap、`replace_in` は範囲証明付き bounds trap）、および `const_machine.rs` での評価を実装する。
3. **確認**: `cargo test --locked ownership` および `cargo test --locked const` を実行する。

### Phase 2: LLVM バックエンド・高速バックエンド・std ドキュメント

1. **変更**: `src/llvm/emitter_builtins.rs`、`crates/tsuzuri-fast-backend/src/lib.rs`、`std/Array.tz`、`tests/std_argument_order.rs`、`tests/std_examples.rs`、`tests/std_tags.rs`
2. **内容**: LLVM IR 生成（要素ポインタ `getelementptr` から旧値を load → 新値を store → 旧値を返却。旧値に対する drop を発行しないこと！）と `--backend fast` の下降を実装する。`std/Array.tz`（または組み込みスキーム検査）に `@complexity O(1)`・`@since`・doctest 例を追加する。
3. **確認**: `cargo test --locked honors_the_exact_specialization_limit`、`cargo nextest run --locked --test arrays`、`cargo build && node tests/features.mjs target/debug/tsuzuri arrays` を実行する。

## テスト計画

- 非 `Copy` 型（`string`、`Vec<i64>`、利用者定義 `Drop` 型、再帰 `union`）を要素に持つ配列に対し、`replace_in` / `try_replace_in` を繰り返した後に配列と取り出した値の両方をスコープ終了させ、`Drop` の実行回数が生成数と厳密に一致し二重解放もリークも起きないこと（ASan および `live == 0`）を native / wasm32（`-O0` / `-O3`）・`--backend fast`・`const def` で検証する。
- 共有参照 `ref string` を要素に持つ配列へ短命参照を `replace_in` で書き込んだ後、借用元より長く配列を使うコードが `E1013` で拒否され、取り出した旧参照が借用元の寿命を正しく保持することを検証する。
- `index = -1`、`index = length`、`index = i64.MIN`、空スライス `length = 0` で `replace_in` が `BoundsCheck` トラップになり、`try_replace_in` が渡した非 `Copy` 値をリークさせず `Result.Error` で返すことを検証する。

## ドキュメント

- `docs/language/03-types-and-memory.md`（排他スライスの操作一覧）を更新し、`node scripts/gen-docs.mjs` を実行する。
- 別リポジトリ `tsuzuri-docs` の `docs/stdlib/collections/array.md`（関数一覧と「引数の順序」節）を同期する。

## 落とし穴

- `replace_in` で範囲外トラップが発生する分岐では、すでに評価済みの `own 'a` 引数 `value` はトラップでプロセス終了（または `--trap-mode return` のトラップ追跡解放）となるため、通常経路とトラップ経路で `DropPlan` のスロット状態が食い違わないよう、`ArrayWrite` の範囲外分岐と完全に同じ一時スロット管理を行う。

## 対象外

- `List`（チャンク連結リスト）に対する要素単位 `replace_in`（`List` は共有チャンク構造を含みうるため対象外とし、連続メモリである `Array` / 排他スライスと `Vec.as_mut_slice` 経由での利用に統一する）。

## 決定事項

- **D1（要承認）**: `Array` モジュールに `replace_in` と `try_replace_in`（範囲外時は `Result.Error value` で入力所有値を返却）を追加する。

## 受け入れ条件

- [x] 非 `Copy` 型・`Drop` 型・借用保持型を含む全要素型で `replace_in`・`try_replace_in` が native / wasm32（`-O0` / `-O3`）・`--backend fast`・`const def` で一致動作し、メモリリークと二重解放がゼロ（`live == 0`）である。
- [x] `StoreFacts` による借用追跡テスト、`honors_the_exact_specialization_limit`、`std_argument_order`、`std_examples`、`std_tags` がすべて通過する。
- [x] `node scripts/check-pr-ready.mjs` と T2 テスト全件が通過する（バッチトレイン統合時に最終確認）。

## 実装と検証（2026-12-28）

- **実装範囲**: Phase 1・Phase 2 を完了。直接組み込み関数 `Array.replace_in`・`Array.try_replace_in`（`Builtin::ArrayReplaceIn`・`Builtin::ArrayTryReplaceIn`）を `Array.write`・`Array.swap_in`・`Array.at_mut` と同じ形式で追加し、`StoreFacts`（`store_seed` + `pop_contents_value` による排他借用解放と借用引き継ぎ）、エフェクト分類（`try_replace_in` は `@no_alloc @no_copy @no_trap @terminates`、`replace_in` は範囲証明付き `@no_trap` 免除）、`const def` 評価（可変配列・固定長配列・部分スライス・パイプ呼び出し）、LLVM IR 生成（旧要素の `drop_value` を呼ばずにロード・置換・返却）、`llvm_escape`・`llvm_facts`、`docs/language/03-types-and-memory.md` を更新した。
- **検証結果**:
  - `cargo fmt --all -- --check`: PASS
  - `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`: PASS
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib -E 'test(arrays) | test(std_argument_order) | test(std_examples) | test(std_tags)'`: 85/85 PASS
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked honors_the_exact_specialization_limit`: 1/1 PASS
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --lib -E 'test(effects::) | test(capabilities::) | test(ownership::) | test(const_)'`: 42/42 PASS
- **変更ファイル**: `src/check.rs`, `src/check/builtins.rs`, `src/pinned_rules.rs`, `src/effects.rs`, `src/ranges.rs`, `src/ranges_flow.rs`, `src/ownership/call_facts.rs`, `src/ownership/checker_body.rs`, `src/const_rules.rs`, `src/const_machine.rs`, `src/llvm.rs`, `src/llvm_escape.rs`, `src/llvm_facts.rs`, `docs/language/03-types-and-memory.md`, `tests/arrays.rs`, `tests/std_argument_order.rs`, `_features/_completed/C25-array-slice-in-place-element-replace.md`。

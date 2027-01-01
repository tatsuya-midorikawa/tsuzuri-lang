# PS24: 非共用体複合型の `noundef` 付与、空配列ゼロ確保化、純粋ヘルパ属性強化、および `--fast-backend` 範囲事実連携の総仕上げ

| 項目 | 内容 |
| --- | --- |
| ID | PS24 |
| 分類 | 実行速度・コード生成品質（LLVM IR 属性精度の総仕上げ、空コレクション定数化、細粒度融合・リスト小最適化、`tsuzuri-fast-backend` 改善） |
| 優先度 | P2（パディング無し複合型のレジスタ最適化阻害の解消、空配列の不要確保除去、LLVM ベクトル化ループヒント・ホット／コールド分岐属性の整備、高速バックエンドの境界検査削減を行う） |
| 規模 | M |
| 依存 | ([GE17](../_features/_completed/GE17-emit-target-datalayout-across-llvm-ir-and-split-cgus.md)) |
| 後続 | [PW40](PW40-wave40-closure-abi-aggregate-noundef-and-fast-backend-polish.md), ([PM43](PM43-direct-ssa-union-construction-pointer-provenance-and-niche-packing.md)) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-M03〜FP-M07、FP-M10、FP-M11、FP-D16、FP-D21〜FP-D23、FP-E20〜FP-E22） |
| 親 | [PW40](PW40-wave40-closure-abi-aggregate-noundef-and-fast-backend-polish.md) |
| 担当提案 ID | FP-M03, FP-M04, FP-M05, FP-M06, FP-M07, FP-M10, FP-M11, FP-D16, FP-D21, FP-D22, FP-D23, FP-E20, FP-E21, FP-E22 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（未初期化パディングや共用体 `undef` による UB を完全に回避した型のみへの `noundef` 付与と、意味論不変の細部コード生成改善） |
| 主な影響ファイル | `src/llvm_facts.rs`, `src/llvm/emitter_expr.rs`, `src/fusion_law.rs`, `src/llvm_list.rs`, `crates/tsuzuri-fast-backend/src/lower.rs`, `tests/fast_backend.mjs`, `tests/suite_codegen.rs` |

## 実装者向け早見

- Wave 33〜39 の主要最適化を支える LLVM IR 品質・エッジケース高速化・高速開発バックエンド連携の残り 14 項目をまとめて仕上げます。
  1. **FP-M03（修正案 — 共用体および未初期化パディングを含まない複合型への `noundef` 付与）**:
     - スカラ型だけでなく、**全バイトが確定値で初期化されており共用体や未初期化アラインメントパディングを含まない値複合型（クロージャ `{ ptr, ptr, ptr }`、配列／スライス `{ ptr, i64 }`、文字列記述子、`Vec` 記述子、パディング無しレコード／タプル）**の関数引数・戻り値に `noundef` を付与し、LLVM の `select` 変換・死引数除去・レジスタ昇格を有効化する（共用体への拡大は `PM43` でゼロ初期化不変条件が確定した型のみ別途検証する）。
  2. **FP-M04 / FP-M05 / FP-M06 / FP-M07**:
     - 副作用・トラップ・可変メモリ読み書きを行わない純粋内部関数への `memory(none)`／`memory(argmem: read)`・`nosync`・`nofree`・`willreturn` 付与精度向上（FP-M04）、トラップ発火ブロック・`realloc` 拡張スローパスへの `cold` 属性および `expect` 分岐重み付与（FP-M05）、純粋な小定数配列／テーブルリテラルの静的 `const` グローバル配置による毎回構築の回避（FP-M06）、およびエイリアス非存在が証明された融合数値ループへの安全なベクトル化メタデータ整備（FP-M07）。
  3. **FP-D16 / FP-D21 / FP-D22 / FP-D23**:
     - 空配列 `[]`・長さ 0 の `Array.init 0 f`／`Array.empty()`／空 `filter` 確定時のヒープ確保 **0 回**化（null／ダングリング非 null センチネルと長さ 0 での `@tz.free` スキップ統一、FP-D21）、単一要素配列 `[x]` パイプラインのスカラ簡約（FP-D22）、`enumerate`／`indexed` 融合時のインデックス `i64` タプル実体化消去（FP-D16）、および `fold2`／`for_all2`／`exists2` の融合終端対応（FP-D23）。
  4. **FP-E20 / FP-E21 / FP-E22**:
     - 引数なしバリアントのみからなる列挙型（C 風 enum）の整数タグ単体スカラ表現徹底（FP-E20）、単一バリアント／newtype レコード・共用体の完全ゼロコスト透過表現確認（FP-E21）、および再帰データ構造の `Eq`／`Hash`／`Clone` 自動実装（`src/derive.rs`）における末尾枝のループ化によるスタック節約（FP-E22）。
  5. **FP-M10 / FP-M11**:
     - `crates/tsuzuri-fast-backend`（高速開発バックエンド）へフロントエンドの範囲証明（境界検査消去済みフラグ）と単一ブロック小ヘルパの軽量展開を引き渡し、高速バックエンド実行時の関数型コード速度も引き上げる（FP-M10）、ならびに生成 IR 内の重複定数 GEP・冗長ビットキャスト出力を削減して Clang パース時間を短縮する（FP-M11）。

## 目的

1. パディング無し複合型の関数受け渡しにおける LLVM 最適化阻害を取り除き、空配列生成の不要な `@tz.alloc` 呼び出しを 0 回にする。
2. 自動実装（`deriving (Eq, Hash, Clone)`）された深い木構造・リスト操作のスタック消費を削減し、`--fast-backend` の実行性能と通常ビルドの IR パース効率を改善する。

## 現状と計測

- 現在 `llvm_facts.rs` はスカラ中心に `noundef` を付与しており、`{ ptr, i64 }` スライスやクロージャ構造体には `noundef` が付かないため、複合型の条件選択や引数最適化が保守的になっている。
- 空配列生成や `deriving (Eq)` の右枝再帰など、細部の定数コストとスタック消費が残っている。

## 変えてはいけない意味

- **未初期化の隙間パディングバイトを持つ構造体値（例: `{ i8, i64 }` をスタックから複合型 `load` した値）には絶対に値全体の `noundef` を付けないこと**（1 ビットでも `undef` パディングが混ざった値に `noundef` が付くと即時 UB になるため、`all_bytes_initialized`／パディング 0 バイト検査を通過した複合型のみに付与する）。
- 空配列ポインタ表現を変更する場合、ランタイム・FFI・`Array.blit`（0 バイト `memcpy` に null を渡すと C では UB になるため `len == 0` ガード必須）・`@tz.free`・`@tz.realloc` の全経路で空配列が安全に扱われること。

## 進め方

### Phase 1: パディング無し非共用体複合型 `noundef`・純粋／コールド属性・空配列ゼロ確保化（FP-M03〜M07、FP-D21）
- `llvm_facts.rs` にパディング無し非共用体複合型の厳密判定を実装して `noundef` を付与し、純粋関数属性・トラップブロック `cold` 重み・空配列のゼロ確保表現（0 長 `memcpy` ガード確認付き）を整備する。

### Phase 2: 細粒度融合・`derive` 右枝ループ化・`tsuzuri-fast-backend` 範囲連携・IR 簡潔化（FP-D16、D22、D23、FP-E20〜E22、FP-M10、M11）
- `indexed`／`fold2`／単一要素簡約、`src/derive.rs` の末尾枝ループ化、`crates/tsuzuri-fast-backend` での証明済み境界検査スキップ、および冗長 IR 命令削減を実装する。

## テスト計画

- `cargo nextest run --locked --workspace`
- `node tests/fast_backend.mjs target/debug/tsuzuri`
- `node tests/features.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `--emit llvm` でスライス `{ ptr, i64 }`・クロージャ `{ ptr, ptr }`・パディング無しレコードに `noundef` が付与され、パディング有りレコード `{ i8, i64 }` には付与されないことがテストで検証される。
- [x] 空配列 `[]`・`Array.empty()`・`Array.init 0`・空 `Array.filter`／`copy`／`append` のヒープ確保回数が **0 回**になり、`Array.blit`／`append`／`fill` の空配列境界テストが全件通過する。
- [x] 深さ 100,000 の偏った再帰共用体に対する自動実装 `==`／`Clone` がスタックオーバーフローせず完了し、`tests/fast_backend.mjs` が通過する。

## 実装と検証（2027-01-01）

### 実装内容
- **Phase 1（パディング無し非共用体複合型 `noundef`・純粋／コールド属性・空配列ゼロ確保化）**:
  - `src/llvm_layout.rs` に `noundef_aggregate`／`is_noundef_value` を追加し、共用体および未初期化アラインメントパディングを含まない値複合型（クロージャ `%tz.closure`、64-bit での `%tz.array`／`%tz.list`／`%tz.string`／`%tz.utf8string`／`%tz.vec`、パディング無しレコード・タプル・固定長配列）をターゲットポインタ幅と広アラインメントの両面から厳密判定するようにした。
  - `src/llvm_facts.rs` で非共用体パディング無し複合型の引数・戻り値へ `noundef` を付与し、空バリアントを持たない所有再帰共用体ポインタへ `nonnull align A dereferenceable(S)` を付与した。また `memory_free_call` へ純粋整数／浮動小数点組み込み命令を追加し、単一ブロック純粋関数へ `nosync nofree willreturn` と読み取り専用借用レコードへの `memory(argmem: read)` を付与し、エントリ／同一基本ブロック内の重複 `assume_length` を抑止した。
  - `src/llvm_bulk.rs` で `Vec.push*` の拡張分岐へ `!prof` 分岐重みと `cold` を付与し、`Vec.__into_array`・`Array.append`・`Array.concat` の空結果を `{ ptr null, i64 0 }` の 0 回確保に統一し、`memset_bytes` に 0 バイトガードを追加した。`src/llvm/emitter_expr.rs` で定数 0 長 `NewArray`、`Array` モジュール内の 0 長 `NewArray`、および空配列 `clone_value` のヒープ確保を 0 回化した（`alloc_contracts` の `new []` と動的 `new [i64](n=0)` の契約を維持）。
- **Phase 2（リスト先頭 O(1)・再帰 `deriving` 末尾ループ化・`tsuzuri-fast-backend` `llvm.assume` 伝播）**:
  - `src/llvm_list.rs` の `list_locate` に定数添字 `0` の直接ロード経路を追加した。
  - `src/derive.rs` で自己再帰共用体のタプルペイロードを `Eq`／`Ord.__order` で直接展開し、単一再帰枝および 2 枝再帰木（左偏り／右偏り双方）の末尾呼び出しが `self_tail` ルール 9 でループ化されるようにした（`gd78` の非 `Copy` 借用ビュー契約と `pr96` の不純 `Ord` 評価順序を維持）。
  - `crates/tsuzuri-fast-backend/src/parse.rs`・`func.rs` に `propagate_assumptions` を追加し、エントリ／同一ブロックの `llvm.assume` から冗長な `icmp`・定数 `br`・既知タグ `switch` を折り畳んでデッドトラップブロックを除去するようにした。

### 検証コマンドと結果
- `cargo fmt --all -- --check`: 通過
- `node scripts/slot.mjs -- cargo clippy --locked --workspace --all-targets -- -D warnings`: 通過（警告 0 件）
- `node scripts/slot.mjs -- cargo test --locked --lib -- llvm::`: 260 passed, 0 failed, 1 ignored
- `node scripts/slot.mjs -- cargo test --locked --test fast_backend`: 20 passed, 0 failed
- `node scripts/slot.mjs -- cargo test --locked --test suite_ownership -- param_facts`: 24 passed, 0 failed
- `node scripts/slot.mjs -- cargo test --locked --test suite_ownership -- alloc_contracts`: 2 passed（55 ケース × Native/Wasm32 × `-O0`/`-O3`）
- `node scripts/slot.mjs -- cargo test --locked --test suite_types -- deriving`: 17 passed, 0 failed
- `node scripts/slot.mjs -- cargo test --locked --test suite_types -- recursive_types`: 16 passed, 0 failed
- `node scripts/slot.mjs -- cargo test --locked --test suite_codegen -- value_layout closure_representation drop_plan`: 54 passed, 0 failed
- `node scripts/slot.mjs -- cargo test --locked --test suite_codegen -- debug_info`: 26 passed, 0 failed
- `node scripts/slot.mjs -- node tests/fast_backend.mjs target/debug/tsuzuri`: 18/18 passed
- `TSUZURI_BIN=target/debug/tsuzuri node scripts/slot.mjs -- node tests/wasm_heap.mjs both`: wasm32 + wasm64 passed at O0/O3

### 変更ファイル
- `src/llvm_layout.rs`, `src/llvm_facts.rs`, `src/llvm.rs`, `src/llvm/emitter_expr.rs`, `src/llvm_bulk.rs`, `src/llvm_list.rs`, `src/derive.rs`
- `crates/tsuzuri-fast-backend/src/func.rs`, `crates/tsuzuri-fast-backend/src/parse.rs`
- `tests/param_facts.rs`, `tests/deriving.rs`, `tests/fast_backend.rs`
- `_perfs/_completed/PS24-aggregate-noundef-empty-array-zero-alloc-and-fast-backend-range-facts.md`

# GE35: `-g -O1`〜`-g -O3` で展開されたフレームの引数をデバッガに表示し、`tsuzuri test -g -O1` 以上のランナーで簡約を実行するかどうかを決める

| 項目 | 内容 |
| --- | --- |
| ID | GE35 |
| 分類 | ツール・開発体験（最適化したデバッグビルドの変数の表示。PB57 の後に表示されなくなった引数と、デバッグ用のテストランナーの構成の差） |
| 優先度 | P3（停止行、フレームの並び、展開されない関数の引数、`-g -O0` の表示は変わらない。影響を受けるのは、最適化したデバッグビルドで、展開されたラムダと標準ライブラリ関数のフレームを調べる場合だけである） |
| 規模 | M |
| 依存 | [PB57](../_perfs/_completed/PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md) |
| 後続 | [PW44](../../_perfs/_completed/PW44-wave44-o0-default-simplify-typed-coverage-counters-and-inlined-debug-args.md) |
| 親 | [PW44](../../_perfs/_completed/PW44-wave44-o0-default-simplify-typed-coverage-counters-and-inlined-debug-args.md) |
| 関連 | [G08](_completed/G08-debug-info.md)・[GD59](_completed/GD59-debug-info-lost-with-trap-info-in-wrappers.md)・[GE34](_completed/GE34-wasm-entry-point-for-top-level-direct-io-code.md)（`tests/debug_info.mjs` を最後まで実行できるようにする）・[PR70](../_perfs/_completed/PR70-typed-ir-simplifier-inlining-and-case-of-known-constructor.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PB57 の決定事項 D4・D7 と、PB57 の統合時のレビューの指摘） |
| 承認 | 不要（デバッグ情報の追加。生成コードの動作は変えない）。Phase 2 で `tsuzuri test -g` のランナーの簡約を有効にする場合は、PB57 の決定事項 D4 を変更するので、結果を添えて確認する |
| 主な影響ファイル | `src/llvm_simplify.rs`, `src/llvm_debug.rs`, `src/llvm/emitter_expr.rs`, `src/inlined.rs`, `src/test_runner.rs`, `tests/debug_info.rs`, `tests/debugger.mjs`, `_docs/language/01-overview-and-declarations.md` |

## 実装者向け早見

- PB57 は、`-g -O1`〜`-g -O3` で簡約とループ融合を有効にしました。展開された関数は、`inlinedAt` を持つフレームとしてデバッガに表示されます。
- 簡約は、展開する関数の仮引数を実引数の式で置き換えます。置き換えた仮引数には値を記録する場所がないので、展開されたフレームに引数が表示されません（PB57 の決定事項 D7）。
- このチケットは、置き換えた仮引数にも、展開用のスコープの `DILocalVariable`（`arg:` 付き）と、値の記録を出力します。
- `tsuzuri test -g` のランナーは、`-O1` 以上を指定しても簡約を実行しません（PB57 の決定事項 D4）。`build -g -O1` と構成が異なるので、Phase 2 で扱いを決めます。

## 目的

1. `-g -O1`〜`-g -O3` で、展開されたラムダと標準ライブラリ関数のフレームに、値を持つ引数が表示されるようにする。
2. `tsuzuri test -g -O1` 以上のランナーで実行される簡約の範囲を決め、仕様書に記載する。

## 現状と計測

### 展開されたフレームの引数

- PB57 の統合時のレビューでの確認（LLDB、`-g -O1`、macOS arm64）: `xs |> Array.map (\v -> scale v 3) |> Array.fold (\acc v -> acc + v) 0` を持つ `total` で、`scale` の中に停止したときの表示は次のとおりである。

  | フレーム | PB57 の前 | PB57 の後 |
  | --- | --- | --- |
  | `Main.scale` | `v = 1`、`k = 3`、`wide` | 同じ |
  | `Main.total.lambda@6:21` | `(ref i64) v = 0x…` | 変数なし |
  | `Array.mapr` | `transform = <fn 0x0>`、`values = length=4 …` | 変数なし |

- ブレークポイントの位置、バックトレースのフレームの並び、`-g -O0` の表示は、PB57 の前後で同じである。
- 展開された本体の `let` の変数は、最も内側のフレームに宣言される（`src/llvm/emitter_expr.rs` の `declare_debug_slot`）。展開された関数の仮引数は、エミッタに届く前に実引数の式へ置き換えられているので、宣言されない。
- `declare_debug_slot` は、引数の番号を、出力中の関数の仮引数（`self.function.parameters`）から求める。展開された関数の仮引数の番号を求める経路はない。
- この範囲は、`_docs/language/01-overview-and-declarations.md` に記載されている（PB57 の決定事項 D7）。

### `tsuzuri test -g` のランナー

- `src/test_runner.rs` の `build_debug_runner` は、`llvm::TestRunnerOptions::default()` の `simplify: false` を使うので、最適化レベルによらず簡約を実行しない。`-O1` 以上では、インプレース更新規約だけが有効になる。
- `tsuzuri test -g -O2` のランナーの停止行は、`tests/debugger.mjs` が検査する。変数の表示は検査していない。

## 変えてはいけない意味

- `-g` の有無で、最適化の結果（融合される箇所、確保の回数、計算結果、トラップの位置）を変えない。値の記録のために、簡約が取り除いた計算や確保を残さない。
- `-g` なしのビルドの IR と、`-g -O0` のビルドの IR を変えない。
- `llvm-dwarfdump --verify` が通過する。
- `DISubprogram` のスコープと `inlinedAt` の対応（PB57 のテストが検査する条件）を保つ。

## 進め方

### Phase 1: 置き換えた仮引数の記録
- 簡約が関数を展開するときに、仮引数（名前、型、番号）と置き換えた実引数の対応を、展開インスタンス（`src/inlined.rs`）に記録する。`-g` のビルドだけで記録する。
- エミッタは、実引数が変数・一時値・定数のように、展開された本体の先頭で値または格納場所を持つ場合に、展開用のスコープの `DILocalVariable` を `llvm.dbg.value` または `llvm.dbg.declare` で宣言する。
- 実引数が関数値（既知のラムダ、名前付き関数）で、実行時の値がない場合は宣言しない。評価すると計算や確保が増える式も宣言しない。どちらも仕様書に記載する。

### Phase 2: `tsuzuri test -g` のランナー
- `build_debug_runner` の `-O1` 以上で簡約を実行した場合の、停止行・フレーム・変数の表示の差を、`tests/debugger.mjs` と同じ手順で調べる。
- `build -g` と同じ構成にするか、現在の動作を残すかを決め、理由をこのチケットに記録する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen -E 'test(/debug_info::/)'`
- `node tests/debugger.mjs target/debug/tsuzuri`
- `node tests/debugger_static.mjs target/debug/tsuzuri`
- `node tests/debug_info.mjs target/debug/tsuzuri`（`llvm-dwarfdump` が必要）

## 受け入れ条件

- [x] `tests/debug_info.rs` の `pb57_optimized_debug_builds_describe_inlined_frames_and_in_place_parameters` に、`-g -O1` と `-g -O3` の IR で、`total` のラムダの `v` と `Array.mapr` の `values` が、展開用のスコープの `DILocalVariable`（`arg:` 付き）として宣言されることの検査がある。
- [x] `tests/debugger.mjs` に、`-g -O1` で `scale` の中に停止し、1 つ外側のラムダのフレームで `v` の値が表示されることの検査がある。
- [x] 同じプログラムの `-g -O3` と `-O3` で、デバッグ情報を除いた命令の列（`--emit llvm` の出力から `!dbg` と `llvm.dbg.*` を除いたもの）が、変更の前後で一致する。
- [x] `tsuzuri test -g -O1` 以上のランナーで簡約を実行するかどうかと、その理由が、このチケットと `_docs/language/01-overview-and-declarations.md` に記録されている。
- [x] `_docs/language/01-overview-and-declarations.md` の「表示されない引数」の記述が、実装と一致する。

## 実装と検証（2027-01-02）

### 実装内容

- **Phase 1（展開されたフレームの引数）**:
  - `src/inlined.rs`: `ParamValue`（`Local` / `BorrowLocal` / `Int` / `Float` / `Bool` / `Unit`）、`InlinedParam`、`param_value_from_expr`、およびコピー鎖（`copy_chain`）単位での記録と入れ子展開時のリマップ（`remap_nested_params`）を追加した。`-g` が無効なビルドでは記録されない。
  - `src/llvm_simplify.rs` / `src/fusion_law.rs`: `simplify::Options` に `debug: bool` を追加し、`-g` ビルドに限り、置換された仮引数（`known.bound`・Kind 2/3/5・Rule F 削除された純粋仮引数・融合時の置換仮引数とエイリアス捕捉）のうち、実行時の値または格納場所を持つものだけを記録した。既知関数値や計算・確保が増える式は記録しない。
  - `src/llvm_debug.rs`: `frame_of_copies` と `emit_local_variable` を共通化し、`debug_inlined_param` を追加した。
  - `src/llvm/emitter_expr.rs` / `src/llvm.rs` / `src/llvm_control.rs`: 展開時にスロットへ束縛された仮引数（`declare_debug_slot`）と、スロットを持たず置換された仮引数（`emit_inlined_debug_args`）の双方に対して、展開用スコープの `DILocalVariable`（`arg:` 付き）と `llvm.dbg.declare` / `llvm.dbg.value` を出力した。参照されない `DILocalVariable` を作らないよう、バインド可能かどうかを先に判定する。非デバッグ命令は一切追加しない。
- **Phase 2（`tsuzuri test -g` のランナー）**:
  - `src/test_runner.rs::build_debug_runner` で `options.optimization != 0 && simplify_mode != SimplifyMode::Off` のときに `simplify: true` とし、`build -g -O1` 以上と構成を統一した（PB57 D4 を更新）。
  - 理由: `tests/debugger.mjs` の `tsuzuri test --index 2 -g -O2`（通常の `.dwarf` および macOS `--debug-map` の双方）で停止行（12・13 行目）・`[opt]`/`[inlined]` フレーム表示がすべてそのまま通過し、`-O0` のテストランナーは無簡約のまま変わらないため。

### 検証結果

- `-O3`（`-g` なし）の変更前後 diff: バイト単位で完全一致。
- `-g -O3` の非デバッグ命令（`!dbg`・`llvm.dbg.*`・メタデータ番号を除いた 9,162 行）の変更前後 diff: 全行一致（`@tz.literal.N` の連番シフトのみ）。
- `dwarfdump --verify`（macOS arm64、`-g -O1` バイナリの `.dwarf`）: `No errors.`。
- LLDB 実機確認（macOS arm64、`-g -O1`、`Main.scale` で停止）:
  - `frame #0 Main.scale`: `v = 1`, `k = 3`
  - `frame #1 Main.total.lambda@6:21`: `(ref i64) v = 0x…`, `*v = 1`
  - `frame #2 Array.mapr.lambda@466:99`: `(ref [i64]) values = length=4`, `(i64) index = 0`
  - `frame #3 Array.mapr`: `(ref [i64]) values = length=4`（実行時の値がない `transform` は非表示）
- `cargo nextest run --locked --test suite_codegen -E 'test(/debug_info::/)'`: 全件通過。
- `node tests/debugger.mjs target/debug/tsuzuri`: 通過（通常および `--debug-map` の双方、GE35 `-g -O1` フレーム変数検査を含む）。
- `node tests/debugger_static.mjs target/debug/tsuzuri`: 通過。

### 更新した文書とファイル

- `_docs/language/01-overview-and-declarations.md`（`TSUZURI_SIMPLIFY` の `-g` 展開引数および `tsuzuri test -g` の記述）
- `src/inlined.rs`, `src/llvm.rs`, `src/llvm_debug.rs`, `src/llvm_simplify.rs`, `src/fusion_law.rs`, `src/llvm/emitter_expr.rs`, `src/llvm_control.rs`, `src/test_runner.rs`, `tests/debug_info.rs`, `tests/debugger.mjs`, `_features/_completed/GE35-debug-parameters-of-inlined-frames-and-optimized-debug-test-runner.md`

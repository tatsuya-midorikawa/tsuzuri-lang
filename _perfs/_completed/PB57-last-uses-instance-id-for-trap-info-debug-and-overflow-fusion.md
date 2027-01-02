# PB57: `LastUses` キーの展開インスタンス ID 拡張による `--trap-info`・`--coverage`・`--overflow-report`・`-g` での簡約・融合・インプレース更新の有効化

| 項目 | 内容 |
| --- | --- |
| ID | PB57 |
| 分類 | ビルド条件・フロントエンド最適化（`tsuzuri run` 既定 `--trap-info`、テスト既定 `--overflow-report`、`--coverage`、および `-g` における最適化無効化の解消） |
| 優先度 | P1（`tsuzuri run` の既定命令数比幾何平均 2.27 → 1.96、`-g` の 2.33 → 1.96 を解消し、`PB58` の `tsuzuri test` 高速化の前提基盤となる） |
| 規模 | L |
| 依存 | – |
| 後続 | [PW35](PW35-wave35-build-mode-optimization-parity-and-thinlto-cgu-placement.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-B01、FP-B02、FP-B04、FP-C25）・[PR70](PR70-typed-ir-simplifier-inlining-and-case-of-known-constructor.md)・[PR64](PR64-in-place-owned-parameter-result-abi.md) |
| 親 | [PW35](PW35-wave35-build-mode-optimization-parity-and-thinlto-cgu-placement.md) |
| 担当提案 ID | FP-B01, FP-B02, FP-B04, FP-C25 |
| 状態 | done（2026-12-31。`--coverage` のカバレッジ計測対象関数の融合だけ未達。「実装と検証」を参照） |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（トラップ報告位置・カバレッジ位置・オーバーフロー報告位置・DWARF デバッグ表示精度を現行どおり維持した内部表現とパスの拡張） |
| 主な影響ファイル | `src/inlined.rs`（新規）, `src/llvm_simplify.rs`, `src/fusion_law.rs`, `src/llvm_traps.rs`, `src/llvm_overflow.rs`, `src/llvm_debug.rs`, `src/llvm_inplace.rs`, `src/llvm_forward.rs`, `src/llvm.rs`, `src/driver.rs`, `tests/trap_locations.rs`, `tests/overflow_report.mjs`, `tests/coverage.rs` |

## 実装者向け早見

- PR70 D8 で保留されていた「インライン展開後の AST ノードに呼び出し元のトラップ位置を引き継ぐと、`Span` のみをキーとする `LastUses` が衝突してムーブがディープコピーへ劣化する」問題を、`LastUses` のキーを **`(Span, InlinedInstanceId)` の組**へ拡張することで根本解決します（FP-C25、FP-B01）。
- この基盤の上で、`--trap-info`（`tsuzuri run` 既定、FP-B01）、`--overflow-report`（`tsuzuri test` 既定）および `--coverage`（FP-B04）、さらに DWARF `inlinedAt` と引数ポインタ `dbg.declare` を備えた `-g` ビルド（FP-B02）のすべてで、簡約パス・ループ融合・インプレース更新規約を有効化します。

## 目的

1. 同一関数が複数箇所へインライン展開された際、あるいは呼び出し元のトラップ位置を引き継いだ際に `LastUses` の最終使用ムーブ判定が衝突・退化しないようにする。
2. `tsuzuri run`（`--trap-info`）で標準ライブラリパイプラインが単一ループへ融合されるようにする（例: `reduce/pipeline-fold` の命令数比 `3.05〜3.07 → 同等`、`weighted/filter-map-sum` の `6.37〜6.44 → 同等`）。
3. `--overflow-report`・`--coverage`・`-g` 指定時も `-O1`〜`-O3` で簡約・融合・インプレース更新が動作するようにする（例: `-g` での `state-builder/state-ce` 命令数比 `12.69〜12.71 → 同等`、`state/rec` `6.39 → 同等`）。

## 現状と計測

- `src/llvm_simplify.rs:445-447` と `src/fusion_law.rs:406-408` は `--trap-info` 下で `inherits_trap_span` 関数を展開せず、`src/llvm.rs:3239-3247` と `src/driver.rs:5261-5280` は `-g`・`--coverage`・`--overflow-report` で簡約と融合を無効化している。
- 結果として `--trap-info` では 2 倍以上のバリアント数が 59 → 76 件、`-g` では 78 件に増えている。

## 変えてはいけない意味

- `--trap-info`・`--overflow-report` で報告されるトラップのファイル名・行・列番号・トラップ種別が現行出力から 1 文字も変化しないこと。
- `--coverage` の行・分岐カバレッジ集計位置が変わらないこと。
- `-g` ビルドで LLDB／GDB 上のブレークポイント停止行・バックトレース・引数／ローカル変数表示（`tests/debug_info.mjs`・`tests/debugger.mjs`）を損なわないこと。

## 進め方

### Phase 1: `(Span, InlinedInstanceId)` キー化と `--trap-info` での簡約・融合解禁（FP-C25、FP-B01）
- 型付き AST の展開ノードに一意の展開インスタンス ID と継承トラップ位置を保持させ、`src/last_use.rs` のルックアップキーを `(Span, InstanceId)` 相当に拡張する。実装では、展開インスタンス ID を `Span.source` の仮想ソース番号として持たせ（決定事項 D1）、`src/last_use.rs` の `Span` キーをそのまま `(Span, InstanceId)` として機能させた。
- `llvm_simplify.rs` と `fusion_law.rs` で `--trap-info` 時も `inherits_trap_span` 関数の展開と融合を有効化し、展開内トラップが呼び出し元 `Span` を報告することを検証する。

### Phase 2: `--overflow-report`・`--coverage` での簡約・融合解禁（FP-B04）
- 展開後の算術演算およびカバレッジサイトが元のソース位置を保持したまま簡約・融合を通過するようにし、`tests/overflow_report.mjs` とカバレッジスイートで位置一致を検証する。

### Phase 3: `-g` での DWARF `inlinedAt` 付与とインプレース更新 `dbg.declare` 対応（FP-B02）
- 簡約・融合でインライン展開された式に DWARF `inlinedAt` スコープチェインを出力し、`llvm_inplace.rs` で昇格ポインタ引数に対する `dbg.declare` を出力して `-g -O3` で両最適化を有効化する。

## テスト計画

- `cargo nextest run --locked --test suite_codegen --test suite_ownership`
- `node tests/overflow_report.mjs target/debug/tsuzuri`
- `node tests/debug_info.mjs target/debug/tsuzuri`
- `node tests/debugger_static.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `--trap-info` での `reduce/pipeline-fold`・`weighted/filter-map-sum`・`find/map-exists` の命令数比が既定 `-O3` と同水準になり、トラップ位置テストが全件一致する。
- [x] `--overflow-report` でオーバーフロー報告位置と報告の順序を変えずに融合が有効になる。
- [ ] `--coverage` でカバレッジ結果を変えずに融合が有効になる。カバレッジが実行回数を数えない関数（依存パッケージと標準ライブラリの関数）では簡約と融合が有効になった。実行回数を数える関数（ルートパッケージの関数とラムダ）は書き換えていないので、未達とする（決定事項 D2）。
- [x] `-g -O3` で `hof/compose5`・`state-builder/state-ce`・`state/rec` の命令数比が既定 `-O3` と同水準になり、`debug_info.mjs` が通過する。命令数比は達成した。`debug_info.mjs` は、実装の時点ではベースにある失敗（「検証結果」を参照）で停止したが、GE34 の修正後に最後まで通過した（2026-12-31）。

## 決定事項

- **D1（展開インスタンス ID の持ち方）**: `LastUses` のキー型を `(Span, InlinedInstanceId)` へ変える代わりに、展開インスタンスの番号を `Span::source` の仮想ソース番号（`usize::MAX / 2 + 1` 以上）として持たせた。`src/last_use.rs`・解放計画・借用検査の結果表は `Span`（`source`・`start`・`end`）をキーにしているので、キーの型と参照箇所を変えずに、複製ごとに別のキーになる。インスタンスから、書かれた位置・トラップが報告する位置・書かれた関数・`inlinedAt` のフレームを求める表は、`src/inlined.rs` の `Inlined`（`CheckedModule::inlined`）に置いた。簡約後のモジュールの `Span::source` をファイルの番号として読むコードは、`Inlined::written` で元の位置へ戻す必要がある。
- **D2（`--coverage` の範囲）**: カバレッジのカウンタは簡約前のモジュールの領域から計画される（`coverage::counted`）。計測対象の関数を展開・融合するには、領域とカウンタの対応を型付き AST のノードとして持つ変更が要り、このチケットの規模を超える。そこで、実行回数を数える関数は書き換えず、ほかの関数へ展開もしない（`simplify::Options::keeps`）。実行回数を数えない関数（依存パッケージと標準ライブラリ）は簡約・融合する。カウンタのノード化は [PB61](PB61-coverage-counters-as-typed-ast-nodes-for-simplified-and-fused-bodies.md) で扱う。
- **D3（PS01 の条件）**: ループの中の追記を容量付きバッファへ置き換える処理（`src/llvm_accumulate.rs`）は、簡約と同じ条件で実行する。`--trap-info`・`-g`・`--overflow-report` の `-O1`〜`-O3` ビルドでも置き換える。
- **D4（`-g` の範囲）**: `-g -O1`〜`-g -O3` で簡約・融合・インプレース更新規約を有効にした。`-g -O0` と、既定（`-O0`）の `tsuzuri test -g` のランナーは変えていない。最適化なしのデバッグビルドで、停止行・フレーム・変数の表示を書かれたコードのままに保つためである。`-O1`〜`-O3` を指定した `tsuzuri test -g` のランナーでは、インプレース更新規約だけが有効になる。
- **D5（折り返しの報告と融合）**: `--overflow-report` のビルドでは、プロデューサとコンシューマの両方が報告対象の演算を含むパイプラインを融合しない。融合は段ごとの実行を要素ごとの実行へ変えるので、地点が初めて溢れる順序（native の報告の行の順序）が変わるためである。報告対象の演算が 1 つの段だけにあるパイプラインは融合する。
- **D6（バックトレース）**: 簡約が展開した関数は、LLVM がインライン展開した関数と同じく、`-O1` 以上の `--trap-info` のバックトレースに独立したフレームとして現れない。トラップの種別と位置（ファイル・行・列）は変わらない。`-g` では `inlinedAt` のフレームとしてデバッガに表示される。
- **D7（展開されたフレームの引数）**: `-g -O1`〜`-g -O3` では、簡約が実引数で置き換えた仮引数に対応する値がないので、展開されたラムダと標準ライブラリ関数のフレームに、その仮引数は表示されない。停止行、フレームの並び、展開されずに残る関数の引数、展開された本体の `let` の変数は表示される。`-g -O0` では、これまでどおりすべての引数が表示される。この範囲を `docs/language/01-overview-and-declarations.md` に記載し、置き換えた仮引数にも値を記録する変更は [GE35](../../_features/_completed/GE35-debug-parameters-of-inlined-frames-and-optimized-debug-test-runner.md) で扱う。

## 実装と検証（2026-12-31）

### 実装

- **Phase 1**: `src/inlined.rs`（新規）に展開インスタンス表 `Inlined` を追加し、簡約（`src/llvm_simplify.rs`）と融合（`src/fusion_law.rs`）が関数の本体を複製するたびにインスタンスを割り当てるようにした。エミッタは `written`・`trap_position`・`origin`・`frames` で、書かれた位置・トラップが報告する位置・書かれた関数・複製の入れ子を求める。`traps::Mark::own` は、呼び出し元の位置を継承する関数の本体へ展開された利用者のコールバックが、自身の位置を報告するための印である。`--trap-info` で `inherits_position` の関数を展開しない制限（簡約・融合の両方）を削除した。
- **Phase 2**: `src/driver.rs` の `finish.simplify` から `--overflow-report` の条件を削除した。折り返しの報告は、演算が書かれた関数（`Inlined::origin`）が報告の対象かどうかをノードごとに判定し、融合が追加するカウンタの演算（`Inlined::made`）は対象外にする。簡約前の演算子の位置は `Inlined::operands` が保持する。`--coverage` は決定事項 D2 のとおり、実行回数を数えない関数だけを対象にした。
- **Phase 3**: `-g` の条件を削除し、展開された式に、書かれた関数の `DISubprogram`（展開用に関数ごとに 1 つ）をスコープ、置き換えた呼び出しの位置を `inlinedAt` に持つ `DILocation` を付けた（`src/llvm_debug.rs`）。インプレース更新規約は `-g -O1` 以上で有効にし、格納場所で受ける仮引数を 8 バイトのポインタスロットと `llvm.dbg.declare(..., !DIExpression(DW_OP_deref))` で記述する（`src/llvm_inplace.rs`・`src/llvm.rs`）。
- **PS01**: `src/llvm_accumulate.rs` は簡約と同じ条件で実行される（決定事項 D3）。
- **文書**: `docs/language/01`・`02`・`05`・`07`、`docs/architecture/01`・`02`・`04`・`05`、`README.md`、`tsuzuri --help` の `TSUZURI_SIMPLIFY` の説明を更新した。

### 追加したテスト

- `tests/trap_locations.rs` の `inlined_and_fused_code_reports_the_traps_of_an_unoptimized_build`: 融合・展開・コールバック・標準ライブラリ内のトラップ 8 件について、native の `-O0`・`-O1`・`-O3`（簡約あり・なし）の報告と、wasm32 の `-O0`・`-O1`・`-O3` のサイドテーブルが一致することを確かめる。
- `tests/overflow_report.mjs` の PB57 のブロック: native と wasm32 の `-O0`・`-O1`・`-O3`（簡約あり・なし）で、計算結果・報告の地点・報告の順序が一致することを確かめる。
- `tests/coverage.rs` の `coverage_counts_pipelines_and_small_functions_that_the_passes_leave_alone`: `-O0`・`-O1`・`-O3` の LCOV の出力（関数と行の実行回数）が一致することを確かめる。
- `tests/debug_info.rs` の `pb57_optimized_debug_builds_describe_inlined_frames_and_in_place_parameters`: `-g -O1` と `-g -O3` の IR で、すべての命令の位置が `inlinedAt` をたどるとその関数の `DISubprogram` に着くこと、変数が最も内側のフレームに宣言されること、ラムダの複製が標準ライブラリの関数を経て利用者の関数の行へ着くこと、インプレース更新規約の仮引数が `DW_OP_deref` で宣言されることを確かめる。`-g -O0` には `inlinedAt` がないことも確かめる。
- 単体テスト: `src/inlined.rs` の 4 件、`src/llvm_simplify.rs` の `a_copy_of_a_standard_function_traps_at_its_call`・`two_copies_of_a_body_have_spans_of_their_own`、`src/llvm/tests.rs` の `pb57_instrumented_builds_fuse_what_a_plain_build_fuses`。

### 検証結果

開発ビルド（`cargo build --locked`）のコンパイラで実行した。macOS arm64、並走負荷あり。

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 差分なし |
| `cargo clippy --workspace --lib --bins -- -D warnings` | 警告なし |
| `cargo nextest run --locked --test suite_codegen --test suite_ownership --test suite_types --test suite_stdlib` | 2,050 件中 2,049 件通過。失敗 1 件は、このレーンのベースにある既知の失敗（`suite_types effects_trap::vec_capacity_requires_non_negative_proof`）。この実行のあとに `fusion_law.rs` の引数を構造体へまとめる変更（動作は同じ）を加えたので、`suite_codegen` の融合・トラップ位置・簡約・折り返し・インプレース更新のテスト 43 件を再実行し、全件通過した |
| `cargo nextest run --locked --test suite_tooling coverage::` | 15 件通過 |
| `cargo test --locked --lib -- inlined:: pb57_ a_copy_of_a_standard_function_traps_at_its_call two_copies_of_a_body_have_spans_of_their_own` | 7 件通過 |
| `node tests/overflow_report.mjs target/debug/tsuzuri` | 通過（native と wasm32 の `-O0`・`-O1`・`-O3`、18 構成） |
| `node tests/debugger_static.mjs target/debug/tsuzuri` | 通過 |
| `node tests/codegen_units.mjs target/debug/tsuzuri` | 36 件通過 |
| `node tests/size.mjs target/debug/tsuzuri` | 通過 |
| `node tests/compact_strings.mjs target/debug/tsuzuri` | 通過 |
| `node tests/control.mjs target/debug/tsuzuri` | 755 件通過（native と WASM の `-O0`・`-O3`） |
| `node tests/e2e.mjs target/debug/tsuzuri` | 通過 |
| `node tests/allocator.mjs target/debug/tsuzuri` | このレーンのベースにある既知の失敗（`zero-counting-O3`）で停止。この手順を除いた残りの手順は未確認 |
| `node tests/debug_info.mjs target/debug/tsuzuri`（`TSUZURI_CLANG`・`TSUZURI_LLVM_LINK`・`TSUZURI_DWARFDUMP` に Homebrew の LLVM 23 を指定） | ベースにある失敗で停止（下記）。この手順を除いた残りの手順は未確認 |

`tests/debug_info.mjs` は、このレーンのベースと `main` のどちらでも、GD59 の wasm32 の手順で失敗する。`IO.puts (str (half 84))` だけをトップレベルに持つ `Main.tz` を `--target wasm32` でビルドすると `E2004`（WebAssembly のモジュールにエントリポイントがない）になる。E40（2026-12-29）で `IO.puts` が `unit` を返す `io def` になり、`llvm::io_entry`（結果の型が `IO.IO` のエントリ）に当たらなくなったためで、PB57 の変更とは関係がない。[GE34](../../_features/_completed/GE34-wasm-entry-point-for-top-level-direct-io-code.md) で扱う。

### 計測（命令数比。`benchmarks/run-styles.mjs --samples 3 --opt O3 --profiles trapinfo,debug --no-frees`、開発ビルドのコンパイラ、Apple clang 21、macOS arm64、並走負荷あり）

比は、各グループの手続き型の参照実装に対する命令数の比である。「変更前」はこのレーンのベース（Round 1 の 11 チケットを含む）、「変更後」は PB57 である。

| バリアント | 変更前 既定 | 変更前 `--trap-info` | 変更前 `-g` | 変更後 既定 | 変更後 `--trap-info` | 変更後 `-g` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `reduce/pipeline-fold` | 0.86 | 1.56 | 1.55 | 0.86 | 0.86 | 0.86 |
| `weighted/filter-map-sum` | 0.99 | 4.44 | 4.28 | 1.04 | 1.00 | 1.00 |
| `find/map-exists` | 0.85 | 2.95 | 2.89 | 0.86 | 0.85 | 0.86 |
| `hof/compose5` | 1.00 | 1.00 | 12.07 | 1.00 | 1.00 | 1.00 |
| `state-builder/state-ce` | 1.14 | 1.14 | 16.29 | 1.14 | 1.14 | 1.14 |
| `state/rec` | 1.01 | 1.00 | 3.91 | 1.01 | 1.00 | 1.00 |

`--trap-info` と `-g` の比は、6 件とも既定の `-O3` と同じ水準になった。

PS01 の置き換え（`for` の追記と `Array.foldr` の追記を持つプログラムで、容量付きバッファへ置き換えた箇所の数）は次のとおりである。

| ビルド | 変更前（`for`／`foldr`） | 変更後（`for`／`foldr`） |
| --- | --- | --- |
| `-O3` | 1／1 | 1／1 |
| `-O3 --trap-info` | 1／0 | 1／1 |
| `-O3 -g` | 0／0 | 1／1 |
| `-O3 --overflow-report` | 0／0 | 1／1 |
| `-O1 --trap-info` | 1／0 | 1／1 |
| `-O0`・`-Os` | 0／0 | 0／0 |

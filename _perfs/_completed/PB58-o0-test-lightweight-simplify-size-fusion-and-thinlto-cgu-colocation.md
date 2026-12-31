# PB58: `-O0`・`tsuzuri test` 向け軽量簡約・基本融合パス、`-Os`／`-Oz` サイズ制限付き融合、および自動 ThinLTO の特殊化・ラムダ同一 CGU 配置

| 項目 | 内容 |
| --- | --- |
| ID | PB58 |
| 分類 | ビルド速度・コード生成単位分割（`-O0`／`test`／`-Os`／自動 ThinLTO における関数型コードの性能差解消） |
| 優先度 | P1（`-O0` 時間比幾何平均 4.13・最大 61 倍の悪化と、192 KiB 超の自動 ThinLTO で `callback/param-wrapped` が 9.4 倍・`lists/fold-back` が 14.4 倍に遅くなる CGU 境界問題を解消する） |
| 規模 | M |
| 依存 | ([PB57](PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md)) |
| 後続 | [PW35](PW35-wave35-build-mode-optimization-parity-and-thinlto-cgu-placement.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-B03、FP-B05、FP-B06、FP-B07、FP-G13）・[PR70](PR70-typed-ir-simplifier-inlining-and-case-of-known-constructor.md)・[PB43](PB43-embedded-ir-runtime-reachability-pruning-and-auto-thinlto-release.md) |
| 親 | [PW35](PW35-wave35-build-mode-optimization-parity-and-thinlto-cgu-placement.md) |
| 担当提案 ID | FP-B03, FP-B05, FP-B07, FP-G13（および FP-B06 の WASM 上限ヒープ連携） |
| 状態 | done（2026-12-31。`-O0` の軽量簡約の既定化だけは承認待ち。決定事項 D5） |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 要承認（Phase 1 の自動 ThinLTO CGU 配置改善は承認不要。Phase 2 の `-O0` 軽量簡約と `tsuzuri test` 既定構成は D-75 に従い `-O0` ビルド時間増加率の実測値を提示して承認後に既定化する） |
| 主な影響ファイル | `src/driver.rs`, `src/driver/units.rs`, `src/llvm_split.rs`, `src/llvm_simplify.rs`, `src/fusion_law.rs`, `src/test_runner.rs`, `tests/codegen_units.mjs`, `tests/size.mjs` |

## 実装者向け早見

- **Phase 1（承認不要、FP-B07・FP-B05）**:
  - 自動 ThinLTO（IR 192 KiB 以上）の CGU 分割で、`@tz.specialized.N`・ラムダ本体・呼び出しアダプタを唯一の呼び出し元と同一 CGU に配置し、CGU 境界越えのインライン不成立で残っていた間接呼び出し（`callback/param-wrapped`: `--lto full` `0.85` vs 既定 `9.38〜9.41`、`lists/fold-back`: `4.67` vs `14.29〜14.54`）を解消します。併せて `--lto full` で逆に遅くなるケース（`table/let-capture` 等）の IR 差分を特定します。
  - `-Os`・`-Oz` でサイズ増加上限を絞った簡約とループ融合（中間配列確保・解放とクロージャ記述子を消去するためコードサイズも縮小）を有効化して計測します。
- **Phase 2（要承認、FP-B03・FP-G13）**:
  - `-O0` でラムダ即時適用・既知関数直接呼び出し・`Iter` アダプタ `next` 展開のみを行う軽量簡約と直結パイプライン融合を計測し、`PB57`（`--overflow-report` 対応）完了後に `tsuzuri test` での有効化をビルド時間実測値とともに判断します。

## 目的

1. 192 KiB を超える実アプリケーション（自動 ThinLTO）でも、単一モジュール（`--lto full`）と同等のクロージャ展開・融合性能を得る。
2. `-O0` および `tsuzuri test` における `Iter` 連鎖（現状最大 61 倍、`PR71` の 3.0 倍以下目標が未達）やコンピュテーション式の実行時間をビルド時間予算内で短縮する。
3. `-Os`・`-Oz` でバイナリサイズを悪化させずにパイプライン融合を有効にする。

## 変えてはいけない意味

- CGU 分割の決定性と並列ビルド時間（`benchmarks/run-build.mjs` の `syn200 -O3 --lto thin`）を悪化させないこと。
- `-Os`・`-Oz` で `examples/hello` および `deflate`/`regex`/`dijkstra` のバイナリサイズを増やさないこと。

## 進め方

### Phase 1: 自動 ThinLTO の同一 CGU 配置と `-Os`／`-Oz` 融合（FP-B07、FP-B05）
- `src/llvm_split.rs`／`src/driver/units.rs` のパーティショナで、単一呼び出し元を持つ `@tz.specialized.*`・生成ラムダ・`@tz.apply.*` を呼び出し元バケットへ共配置する。
- `-Os`・`-Oz` で小上限の簡約とループ融合を有効化し、`benchmarks/size.mjs` でサイズ減少または非悪化を確認する。

### Phase 2: `-O0`・`tsuzuri test` 軽量簡約・融合の試作と計測（FP-B03、FP-G13、要承認）
- `llvm_simplify.rs` に軽量モード（ラムダ即時適用・規則 F・`Iter` の `next` 展開のみ）を追加し、`benchmarks/run-build.mjs`（`-O0`）のビルド時間増分と `reduce/iter-chain`（目標 3.0 倍以下）の命令数・時間を計測して承認判断を仰ぐ。

## テスト計画

- `node tests/codegen_units.mjs target/debug/tsuzuri`
- `node tests/size.mjs target/debug/tsuzuri`
- `cargo nextest run --locked --test suite_codegen --test suite_tooling`

## 受け入れ条件

- [x] `--lto thin`（および既定の自動 ThinLTO）における `callback/param-wrapped`・`lists/fold-back`・`list-map/map-fold`・`upper/iter-chars` の命令数比が `--lto full` と同水準になり、`syn200` の並列 ThinLTO ビルド時間が悪化しない。命令数比は「計測」の表のとおりで、4 つとも `--lto full` との差が 0.1 以内か、`--lto full` より小さい。`syn200` のビルドは、5 回の中央値で 2.13 秒から 1.97 秒になった（コンパイラの命令数は +0.5%）。
- [x] `-Os`・`-Oz` でパイプライン融合が働き、成果物サイズが増加しない。`hello`・`deflate`・`regex`・`dijkstra` と関数型スタイルの版で、native と WebAssembly の成果物のバイト数は簡約なしのビルドと同じである。`benchmarks/styles` の 18 プログラムにも、大きくなったものはない。大きくなる場合が残る形は D4 に記録した。
- [ ] （一部未達）Phase 2 の `-O0` 軽量モードで `reduce/iter-chain` が手続き型の 3.0 倍以下になり、`-O0` ビルド時間の実測値が記録されている。`reduce/iter-chain` は 17.72 倍から 6.66 倍になったが、3.0 倍以下には届いていない（原因は D5）。ビルド時間の実測値は「計測」に記録した。

## 決定事項

- **D1（同一 CGU 配置の対象）**: チケットは `@tz.specialized.*`・生成ラムダ・`@tz.apply.*` の共配置を挙げていたが、これらは PB07 の時点で、使う関数がすべて 1 つの unit にあるときにその unit へ入る（`src/llvm_split.rs` の `place`）。命令数の差の原因は、名前が安定している補助関数だった。型の名前で付く `tz.builtin.List.foldr.<型>`・`tz.builtin.List.mapr.<型>` は名前のハッシュで `g.*` へ、標準ライブラリの `tz.fn.String.decode_at` は標準ライブラリの unit へ入り、ThinLTO のリンク前の unit ごとの最適化では、呼び出し元と一緒に最適化されない。そこで、対象を「`internal`・`private` で IR のテキストが 4,096 バイト以下の、モジュールを持たない補助関数と標準ライブラリのモジュールの関数」に決めた（`SplitOptions::follow_users`、`FOLLOW_MAX_BYTES`）。
- **D2（利用者のモジュールの関数は対象外）**: 利用者のモジュールの関数まで使う側へ寄せると、`Main` だけが呼ぶモジュール（`syn200` の全モジュール）が `Main` の unit へ集まり、unit の並列コンパイルとモジュール単位の unit キャッシュが働かなくなる。利用者のモジュールをまたぐ呼び出しは、これまでどおり ThinLTO のリンク時の取り込みに任せる。
- **D3（4,096 バイトの上限）**: ThinLTO が取り込む関数の大きさ（100 命令）に近い IR のテキスト量である。上限を超える補助関数は名前の unit に残るので、1 モジュールのプログラムでも、ランタイムの大きい関数はそのモジュールの unit と並列にコンパイルされる。
- **D4（`-Os`・`-Oz` は融合が成立した関数だけに適用する）**: ノード増加予算を `max(base, 256)` へ下げるだけでは、融合できるパイプラインがない関数でも、ラムダ式が呼び出しごとに複製されて `deflate`・`regex`・`dijkstra` の wasm32 の成果物が 0.4〜1.3 KB 増えた。展開の規則を個別に減らす案（複数回使う関数を展開しない、トリガー (4)・(5) を無効にする）でも、30〜300 バイト増える組み合わせが残った。そこで、簡約と融合を実行したあと、融合が 1 件以上成立した関数だけに書き換え後の本体を使い、ほかの関数は簡約前の本体へ戻す（`src/llvm.rs` の `keep_fused`）。追記を容量付きバッファへ置き換える処理（PS01）は、縮小の処理のぶんコードが増えるので、`-Os`・`-Oz` では実行しない。さらに、プロデューサの要素の式やコンシューマの本体を複製する融合も `-Os`・`-Oz` では実行しない（`src/fusion_law.rs` の `one_copy`）。レビューで、トラップしうるプロデューサと早期終了を組み合わせた関数が 12 個ある wasm32 のプログラムが、出口ごとに複製される残りの要素のループで `-Os` で 7.9% 大きくなると分かったためである。共通の関数を渡す `Array.map` を多数の関数で使うプログラムでは、融合しなければ 1 つの特殊化を共有できるので、融合で大きくなる場合が残る（`Array.map grade |> Array.sum` を 24 個並べた wasm32 のプログラムで、`-Os` は 2.8% 大きくなり、`-Oz` は 5.2% 小さくなる）。
- **D5（`-O0` の軽量簡約は明示したときだけ実行する。既定化は要承認）**: `TSUZURI_SIMPLIFY=light` を追加し、`-g` なしの `-O0` のビルドと `tsuzuri test` で、PS01 を除くすべての規則と融合を実行する。最初の案は、ラムダの即時適用と関数値を受ける呼び出しだけを展開するものだった。この案では、`Iter` のアダプタの `next` を分解するトリガー (4)・(5) が働かず、反復子の連鎖がほとんど短縮されないので、規則を制限しない形にした。それでも `reduce/iter-chain` は手続き型の 6.7 倍で、目標の 3.0 倍に届かない。展開後のループに、反復子のレコードのフィールドに格納されたクロージャの間接呼び出しが 1 要素あたり 2〜3 回残るためである（`-O3` では LLVM の SROA とインライン展開が除く）。レコードに格納された関数値の特殊化は PS06 の範囲なので、このチケットでは実装していない。既定（`on`）の `-O0` は変えていない。D-75 が、既定化の前にビルド時間の増加率を示して承認を得ると定めているためである。判断に使う実測値は「計測」の節にあり、既定化は [PB60](../PB60-o0-light-simplify-by-default-for-builds-and-test-runner.md) で扱う。
- **D6（水準の渡し方）**: ビルドの水準（`simplify::Effort`: `Full`・`Size`・`Light`）は、ドライバとテストランナーが `SimplifyEffortScope`（スレッドローカル。`NoUnrollHints` と同じ形）で設定し、`lower_std_builders` が `Effort::current()` で読む。`lower_std_builders` のシグネチャと `Instrumentation` のフィールドは変えていない。
- **D7（FP-B06 は対象外）**: 上限付きヒープの WebAssembly で可変長ビルダの融合を有効にする案（FP-B06）は、FP-D15 の「1 パス目で要素数を数えて正確な大きさで 1 回だけ確保する」方式が前提で、このチケットには手順も受け入れ条件もない。実装していない。
- **D8（`--lto full` が `--lto thin` より遅いケース）**: `callback/param-direct` と `table/let-capture` では、単一モジュールの `-O3` が、インライナがクロージャの間接呼び出しを直接呼び出しに変える前に IPSCCP の関数特殊化を実行するので、汎用のループに間接呼び出しが残る。ThinLTO は、リンク前に簡約した本体をリンク後の IPSCCP が特殊化する。CGU の配置では解決しないので、同じ書き方を扱う [PS06](../PS06-wrapped-dynamic-record-and-stdlib-function-value-specialization.md) に計測値を追記した。

## 実装と検証（2026-12-31）

### 実装

- **ThinLTO の配置**: `src/llvm_split.rs` の `SplitOptions` に `follow_users`（標準ライブラリのモジュール名の一覧）を追加した。生成された関数（ラムダ・特殊化）と同じ規則で、使う関数がすべて 1 つの unit にあるときにその unit へ入れる（`plan` の `helpers`、`place` の `followers`）。使う関数がランタイムか標準ライブラリの関数で、その関数自身が元の unit に残るときは動かさない。生成された関数の名前の付け替えは、補助関数を参照する辺を除いたグラフで計算するので、付け替え後の名前は変わらない。`src/driver/units.rs` は ThinLTO の分割の設定を `ThinSplit`（バケット数と標準ライブラリのモジュール名）にまとめ、2 か所にあった `SplitOptions` の組み立てを `split_options` に集約した。ThinLTO 以外の分割（`-O0` の codegen unit、高速バックエンド）の配置は変わらない。
- **`-Os`・`-Oz`**: `src/llvm_simplify.rs` に水準 `Effort` と `EffortScope` を追加した。`src/llvm.rs` の反復を `fusion_rounds` に切り出し、`fusion_law::run` が融合した関数の番号を返すようにして、`keep_fused` がその関数の本体と追加された関数だけを採用する。
- **`-O0`**: `TSUZURI_SIMPLIFY` に `light` を追加した。`-O1` 以上では `on` と同じ動作をする。`-g` のビルドと `tsuzuri test -g` のランナーでは実行しない。
- **文書**: `docs/language/01`・`02`・`05`、`docs/architecture/01`・`02`・`04`、`README.md`、`tsuzuri --help` を更新した。

### 追加したテスト

- `src/llvm_split.rs` の `small_helpers_follow_their_only_users_in_a_thin_split`: 型の名前で付く補助関数、その補助関数だけが呼ぶランタイムの関数、標準ライブラリの関数とそのラムダが、唯一の利用者の unit へ入ること、利用者が 2 つの unit にある補助関数・利用者のモジュールの関数・4,096 バイトを超える補助関数は動かないこと、オプションなしの分割は変わらないこと、結果が決定的であることを確かめる。
- `tests/codegen_units.mjs` の `PB58 --lto thin defines helpers beside their only users`: `List.map |> List.fold` を持つ 2 モジュールのプログラムを `--lto thin` でビルドし、`tz.builtin.List.mapr.*` と `tz.builtin.List.foldr.*` が `Main.total` と同じ unit に定義されること、出力が `--lto full` と同じこと、2 回のビルドで unit のテキストが同じことを確かめる。
- `src/llvm_simplify.rs` の `the_effort_of_a_build_bounds_the_rules`: 水準ごとのノード増加予算と、すべての水準で `match` の形を理由にした展開（トリガー (4)・(5)）が働くことを確かめる。`mode_parses_on_and_off` に `light` を追加した。
- `src/llvm/tests.rs` の `pb57_instrumented_builds_fuse_what_a_plain_build_fuses`: `Size` と `Light` のスコープでもパイプラインが融合され、スコープを抜けると水準が `Full` に戻ることを確かめる。
- `tests/size.mjs` の `-Os and -Oz fuse a pipeline as -O3 does, and -O0 does with TSUZURI_SIMPLIFY=light (PB58)`: native と wasm32 の `--emit llvm` で、融合の有無が水準と `TSUZURI_SIMPLIFY` の値のとおりになること、実行ファイルの出力が全構成で同じこと、不正な値が `E2000` になることを確かめる。
- 同じ節で、要素の式の複製が必要なパイプライン（トラップしうるプロデューサと早期終了、2 か所の読み出し）は、`-O3` では融合され、`-Os`・`-Oz` では `TSUZURI_SIMPLIFY=off` と同じ IR になることを確かめる。また、`Alloc.since` で確保回数が 0 であることを検査するテストが、`tsuzuri test -O0` の `on` では失敗し、`light` では成功することを確かめる。
- `tests/overflow_report.mjs`: `light` の `-O0` と `-Os` を追加し、native と wasm32 で計算結果・報告の地点・報告の順序が変わらないことを確かめる。
- `tests/trap_locations.rs` の `inlined_and_fused_code_reports_the_traps_of_an_unoptimized_build`: native の `-Os`・`-Oz`・`light` の `-O0` と wasm32 の `-Os` を追加し、トラップの種別と位置が `-O0` と同じことを確かめる。

### 検証結果

- `cargo fmt --all -- --check`・`cargo clippy --locked --workspace --all-targets -- -D warnings`: 警告なし
- `node tests/size.mjs`・`node tests/codegen_units.mjs`・`node tests/overflow_report.mjs`: 全件成功
- `cargo nextest run --locked --workspace`: 5,550 件すべて合格（PB58 と `fix(std)` を含む統合ブランチで実行。スキップ指定の 4 件を除く）

### 計測

開発ビルドのコンパイラ、Apple clang 21、macOS arm64、並走負荷あり。命令数は負荷の影響を受けにくい。時間は参考値である。

**ThinLTO（命令数比。`-O3`、`benchmarks/run-styles.mjs`）**

| 書き方 | `--lto thin` 変更前 | `--lto thin` 変更後 | `--lto full` |
| --- | --- | --- | --- |
| `callback/param-wrapped` | 0.84 | 0.83 | 0.82 |
| `lists/fold-back` | 13.13 | 3.20 | 3.37 |
| `list-map/map-fold` | 2.87 | 1.46 | 1.46 |
| `upper/iter-chars` | 4.32 | 3.01 | 3.11 |

既定の自動分割（`-O3`）では、`lists/fold-back` が 13.21 から 3.15、`upper/iter-chars` が 4.39 から 3.06 になった。`callback/param-wrapped` は、起票時には 9.38〜9.41 だったが、PS05（多引数の直接エントリ）が 0.83 に下げていたので、この変更の前後で差がない。

**ThinLTO のビルド時間（`syn200 -O3 --lto thin`、5 回の中央値）**

| 値 | 変更前 | 変更後 |
| --- | --- | --- |
| 実時間 | 2.13 秒 | 1.97 秒 |
| コンパイラの命令数 | 16.72G | 16.81G |
| IR の出力 | 473 ms | 453 ms |
| Clang | 1,132 ms | 1,050 ms |

**`-Os`・`-Oz` の大きさ（`TSUZURI_SIMPLIFY=off` との差）**

- `hello`・`functional`（native・wasm32・`--wasm-host wasi`）、`deflate`・`regex`・`dijkstra`・`deflate_fp`・`regex_fp`・`dijkstra_fp`（native・`--wasm-host wasi`）、`computations`（native）の `-Os`・`-Oz` で差は 0 バイトである。wasm32 の `hello` は `-Oz` で 194 バイトのままである。`computations` は、トップレベルの `IO.puts` が WebAssembly で `E2004` になるので計測できない。
- `benchmarks/styles` の 18 プログラム（native）: 11 個は小さくなり、7 個は差がない。コードのバイト数が最も減ったのは `reduce`（`-Os` で 18,076 から 16,540、`-Oz` で 18,620 から 17,020）と `arrays`（18,972 から 17,756、19,516 から 18,172）である。

**`-O0` の実行（`TSUZURI_SIMPLIFY=on` → `light`。命令数、`benchmarks/run-styles.mjs --opt O0`）**

| `reduce` の書き方 | `on` の命令数比 | `light` の命令数比 |
| --- | --- | --- |
| `fold` | 1.92 | 1.08 |
| `pipeline-sum` | 5.53 | 1.07 |
| `pipeline-fold` | 6.10 | 1.07 |
| `let-callbacks` | 7.42 | 1.07 |
| `compose` | 8.45 | 2.30 |
| `range-fold` | 8.17 | 2.38 |
| `iter-slice-fold` | 7.36 | 3.99 |
| `iter-slice-chain` | 12.23 | 7.27 |
| `iter-chain` | 17.72 | 6.66 |

- 全 74 グループの、手続き型の基準を除く 180 個の書き方で、命令数比の幾何平均は 4.08 から 1.99、中央値は 3.94 から 1.69 になった。比が 3 倍を超える書き方は 104 個から 54 個に減った。
- 基準を含む 255 個の書き方のうち、命令数が 10% 以上減ったものは 105 個、5% を超えて増えたものは 6 個である。増えたものは `list-scaling/pattern`（+40%）、`hof-cps/imp`（+20%）、`state-inline/fold-with`（+13%）、`state/fold`（+10%）、`histogram/imp-write`（+9%）、`wide/record-literal`（+8%）で、展開で増えた束縛が、`-O0` ではスタックへの保存と読み出しとして残る。

**`-O0` のビルド（`on` → `light`、3 回の中央値）**

| プロジェクト | コンパイラと Clang の命令数 | 実時間 | IR の大きさ |
| --- | --- | --- | --- |
| `deflate` | +2.4% | 0.28 → 0.29 秒 | 2.26 → 2.27 MB |
| `regex_fp` | −5.5% | 0.54 → 0.55 秒 | 3.73 → 3.35 MB |
| `dijkstra_fp` | −2.0% | 0.39 → 0.40 秒 | 2.56 → 2.40 MB |
| `syn200` | +4.3% | 1.02 → 1.19 秒 | 5.52 → 4.22 MB |
| `tsuzuri test`（`shop`） | 差なし | 1.24 → 1.18 秒 | – |

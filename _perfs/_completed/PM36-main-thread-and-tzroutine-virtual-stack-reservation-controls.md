# PM36: メインスレッドおよび再帰 `tzroutine` の仮想スタック予約サイズ拡大とマニフェスト・CLI 上限設定

| 項目 | 内容 |
| --- | --- |
| ID | PM36 |
| 分類 | メモリ・ランタイム（深い非末尾再帰におけるスタックオーバーフロー回避と仮想スタック予約サイズ設定） |
| 優先度 | P1（TRMC やアキュムレータ変換の対象外となる一般の深い再帰がメインスレッド 8 MiB・`tzroutine` 1 MiB で早期トラップする制限を解消する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-A04 の 3、FP-L11）・[PM13](PM13-tzroutine-static-stack-sizing-and-tiered-pools.md)・[E14](../../_features/_completed/E14-trap-boundary.md) |
| 親 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-A04（スタック予約部）, FP-L11 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 要承認（既定の仮想アドレス予約サイズおよび `Tsuzuri.toml`／CLI オプションの追加を伴うため、浅い再帰プログラムでのピーク RSS 非増加を実測提示した上で承認を得る。`ci:full` 対象）。2026-12-31 に委任を受けて決定した（決定事項 D6） |
| 主な影響ファイル | `src/driver.rs`, `src/main.rs`, `src/package.rs`, `src/driver/project.rs`, `src/runtime/tzroutine.c`, `src/runtime/stack.c`, `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`, `tests/stack_overflow.mjs`, `tests/tzroutine_runtime.c`, `tests/windows.mjs`, `vsc/src/core.ts`, `docs/language/06-numerics-recursion-abi.md`, `README.md` |

## 実装者向け早見

- ループ化できない一般の非末尾再帰（複数再帰や複雑な後処理を伴う木走査など）が、メインスレッドの OS 既定スタック（macOS は `ulimit -s` の 8176 KiB、Windows は 1 MiB）と、再帰呼び出しを含む `tzroutine` の既定スタック（1 MiB。`src/runtime/tzroutine.c` の `TZR_DEFAULT_STACK`）で早期にスタックオーバーフローを起こす制限を緩和します（FP-A04 の 3、FP-L11）。
- OS のデマンドページング（仮想アドレス予約のみを拡大し、実際にアクセスされたページのみが物理 RSS になる性質）を活用し、マニフェスト（`Tsuzuri.toml`）および CLI オプションから上限を制御できるようにします。

起票時の記述のうち、コードと合わなかった次の点を実装時に直しました。

- `tzroutine` の既定スタックの大きさは `src/llvm_tzroutine_stack.rs:14-17` ではなく、`src/runtime/tzroutine.c` の `TZR_DEFAULT_STACK` が決めます。`src/llvm_tzroutine_stack.rs` は静的な上限からクラス（48 KiB・128 KiB・既定）を選ぶだけなので、変更はコメントだけです。
- `apps` の 11 種目（`benchmarks/apps`）は `export` 関数だけのライブラリで、ベンチマークのハーネスは C のホストへリンクします。メインスレッドの予約は `tsuzuri build` の実行ファイルにだけ適用されるので、計測では `def main` を足した実行ファイルを使いました。
- 関連の E14 のリンク先は `E14-trap-boundary.md` です（`E14-trap-boundary-and-stack-guard.md` は存在しません）。
- 「一度アクセスした物理ページはスレッド／`tzroutine` 終了まで保持される」は、メインスレッドではプロセスの終了まで、`tzroutine` では終了したスタックが全体の空きリストへ移るまで（POSIX。上端の 16 KiB を除くページが `madvise` で返される既存の動作）です。

## 目的

1. 深い再帰を使わない通常のプログラムや非再帰 `tzroutine`（PM13 の 48 KiB／128 KiB ティア）の物理 RSS を一切増やさずに、再帰処理の完走可能深さを引き上げる。
2. 利用者がワークロードに応じてスタック予約上限を明示設定できるようにし、一度アクセスした物理ページはスレッド／`tzroutine` 終了まで保持される特性を仕様書に明記する。

## 現状と計測

- `lists-owned/map-rec` は 100,000 要素では完走するが 1,000,000 要素では 8 MiB スタック上限に達してトラップする。再帰を含む `tzroutine` は既定 1 MiB のためさらに浅い段数でトラップする。

## 変えてはいけない意味

- ガードページによる安全なスタックオーバーフロートラップ検出（E14、`tests/stack_overflow.mjs`、SIGSEGV 暴走ではなく言語トラップとして捕捉・終了する保証）を全 5 ホスト＋WASM で維持すること。
- 非再帰 `tzroutine` の C10K〜C100K 省メモリ階層プール（PM13）の仮想・物理メモリ使用量を悪化させないこと。

## 進め方

### Phase 1: リンカ／ランタイムの仮想スタック予約制御と `tzroutine` 再帰ティア拡張
- ネイティブリンカ引数（macOS `-Wl,-stack_size`、Windows `/STACK`、Linux `setrlimit`）および `src/runtime/tzroutine.c` の再帰ティア予約サイズ（`TZR_DEFAULT_STACK`）を設定可能にする。
- `examples/hello` および `apps` 11 種目のピーク RSS が変化しないことと、1,000,000 段の非末尾再帰が完走することを実測する。

### Phase 2: CLI／マニフェスト設定と仕様書・CLI ドキュメント更新（要承認）
- CLI／`Tsuzuri.toml` のスタックサイズ指定と `docs/language/06-numerics-recursion-abi.md`・`tsuzuri-docs` を更新する。

## テスト計画

- `node tests/stack.mjs target/debug/tsuzuri`
- `node tests/stack_overflow.mjs target/debug/tsuzuri`
- `node tests/tzroutine_runtime.mjs target/debug/tsuzuri`
- `sh scripts/check-runtime-includes.sh`

## 受け入れ条件

- [x] 浅いスタックしか使わない既存プログラム（`hello`・`apps`・非再帰 `tzroutine`）のピーク RSS が増加しない。（予約 8 MiB と 256 MiB のビルドの差は 0 か ±1 ページ（16,384 B）で、符号は実行ファイルごとに決まり、予約サイズに比例しない。「実装と検証」の表を参照）
- [ ] 無限再帰に対して全ホストで従来どおり安全なスタックオーバーフロートラップが報告される（`stack_overflow.mjs` 通過）。（macOS arm64 では `stack_overflow: 38 cases` が通過した。Linux（`linux-x64`・`linux-arm64`）と Windows（`win32-x64`・`win32-arm64`）はこの計測機で実行できず、未確認のためチェックしていない。`ci:full` を付けたトレイン CI の `stack_overflow.mjs`・`tzroutine_runtime.mjs`・`windows.mjs` の通過で確認する）
- [x] 深い再帰が拡張後の予約スタック内で完走し、設定方法と物理ページ保持特性がドキュメントに明記されている。

## 決定事項

- **D1（メインスレッドの既定の予約: 256 MiB）**: `driver::DEFAULT_STACK_SIZE` を 256 MiB とする。実測したフレームは `depth`（`n * 3 + n` 形の非末尾再帰）が 32 B（`-O0`・`-O3`）、`map_rec` が 48 B（`-O3`）と 128 B（`-O0`）、`sum_rec` が 96 B（`-O0`）である。最も大きい 128 B で深さ 1,000,000 が 122 MiB を使うので、その 2 倍を既定にした。64 MiB では `-O0` の `map_rec` 1,000,000 要素が完走しない。上限の 512 MiB は、Apple のリンカが arm64 の実行ファイルに受け付ける最大値である（`ld: -stack_size must be <= 512MB on arm64 platforms`）。止まらない再帰は予約を使い切ってから報告されるので、既定では約 256 MiB の物理メモリを使ったあとにトラップする（実測 0.06 s、最大 RSS 270 MB）。使えるメモリが予約より小さい環境では、報告の前に OS がプロセスを終了させることがあり、その環境では `--stack-size` を小さくする。この注意を仕様書に書いた。
- **D2（オプション名と範囲）**: `--stack-size SIZE`（メインスレッド。1 MiB 以上 512 MiB 以下）と `--tzroutine-stack-size SIZE`（静的な上限が求まらない `tzroutine`。1 MiB 以上 1 GiB 以下。上限は `TSUZURI_TZROUTINE_STACK_KIB` と同じ）とする。値は 64 KiB の倍数（すべてのホストでページの整数倍）に限る。`build` と `run` のネイティブの実行ファイル（`--emit exe`・`app`）にだけ指定でき、ほかのコマンド・WASM・実行ファイル以外の出力・範囲外の値・重複は `E2000` である。`--backend fast` でも使える。WASM のスタックは既存の `--wasm-stack-size` のままで、変更していない。
- **D3（マニフェスト）**: ルートパッケージの `Tsuzuri.toml` に `[stack]` セクション（キーは `main` と `tzroutine`）を追加した。コマンドラインの指定が優先され、依存パッケージの `[stack]` は読み込まれない。書式の誤りと範囲外の値は、新しい診断種別 `invalid_stack_size`（`E0002`）で、マニフェストを読む時点で報告される。未知のキーと重複したキーは既存の `unknown_manifest_key`・`duplicate_manifest_key` を使う。
- **D4（ホストごとの方法）**: macOS はリンカへ `-Wl,-stack_size,<16 進>` を渡す（同梱ツールチェーンは D9）。Windows は、Clang の MSVC ドライバでリンクする target（MSVC の target で、Clang が同梱ランチャではないとき）へ `-Xlinker /STACK:<バイト数>`、それ以外の target（MinGW）へ `-Wl,--stack,<バイト数>` を渡す。書き方はビルドするホストではなく target のリンカで決める（`driver::msvc_driver_for`。Linux・macOS から MSVC の target へクロスリンクすると `lld-link` が起動され、`--stack` は `lld-link: error: could not open '268435456'` になる）。Linux の ELF にはスタックの大きさを記録する場所がないので、`src/runtime/stack.c`（スタック枯渇を報告するプログラムにだけリンクされる）がコンストラクタで `RLIMIT_STACK` のソフトリミットを `-DTZ_STACK_RESERVE` の値まで引き上げる（Zig の起動コードと同じ方法）。Linux の性質は次のとおりで、仕様書に書いた。
  - ソフトリミットを下げない。ハードリミットを超えない。`ulimit -s unlimited` は変更しない。
  - 引き上げたソフトリミットは子プロセスに引き継がれる。
  - カーネルは mmap の配置を exec 時のリミットで決めるので、引き上げた範囲の途中に別のマッピングがあるとスタックの拡張が拒否される。exec 時のリミットの大きさまでは必ず拡張できる。拒否による `SEGV_MAPERR` は、スタックポインタとフォールトアドレスがどちらも登録下端からスタックの上端までにあり、フォールトアドレスがスタックポインタのフレームの中にあるとき、`trap: stack overflow` として報告する（`stack.c` の `refused_growth`。スタックポインタがこの範囲にないスレッドのフォールトは対象外）。カーネルの `mmap_base` の式から見積もると、exec 時のソフトリミットが 8 MiB のプロセスが 256 MiB まで拡張できない確率は、x86-64（スタックのランダム化が 16 GiB、mmap のランダム化が 28 ビット以上）で 100 万回に数回以下、arm64 のカーネルの既定の設定（どちらのランダム化も 1 GiB）で約 3%（64 MiB まで拡張できない確率は約 0.1%）である。Ubuntu のように mmap のランダム化を 32〜33 ビットにした設定では、arm64 でも無視できる。この値は実測していない。
  - スタック枯渇の報告機構を持たないプログラム（直接の呼び出しで再帰せず、大きいローカルの値も `tzroutine` も持たない）では、リミットを変更しない。
  - 不採用にした方法: 起動時に自分を再び exec する方法（exec が 1 回増え、`/proc` を読めない環境で動かない）と、プログラムを大きいスタックの別スレッドで走らせる方法（プログラムがプロセスのメインスレッドで走るという前提を変える）。
- **D5（`tzroutine` の既定: 1 MiB から 8 MiB）**: `TZR_DEFAULT_STACK` を 8 MiB（Linux のスレッドの既定と同じ大きさ）にした。静的な上限が求まる `tzroutine` の 48 KiB・128 KiB（PM13）は変更していない。`--tzroutine-stack-size` を指定したビルドだけが `-DTZR_DEFAULT_STACK=<バイト数>u` を受け取るので、指定のないビルドのランタイムのオブジェクトとキャッシュは 1 種類のままである。実行時の `TSUZURI_TZROUTINE_STACK_KIB` は従来どおり全クラスを上書きする。Linux では、単独のスタックの mapping に `madvise(MADV_NOHUGEPAGE)` を付けた（transparent huge pages が `always` の環境で、2 MiB 以上の mapping の最初のアクセスが 2 MiB の huge page を 1 つ取らないようにするため）。再帰する `tzroutine` の最大 RSS は変わらないが、スタックどうしのアドレスが離れるので、ページテーブルの分だけ `peak memory footprint` が増える（同時に生きる 2,000 個で 36.1 MB → 43.3 MB、1 個あたり約 3.5 KiB。「実装と検証」の表を参照）。8 倍の深さと引き換えにこの増加を受け入れ、`--tzroutine-stack-size 1MiB` で以前の大きさに戻せることを仕様書に書いた。Objective-C のイメージでスケジューラのスレッドが使うスタック（`TZR_G0_STACK`。区間の autorelease pool の pop が `dealloc` を実行する）は、`TZR_DEFAULT_STACK` から独立した 1 MiB の定数にして、変更前の大きさを保った（このチケットの目的は再帰する `tzroutine` のスタックで、スケジューラのスレッドのスタックを 8 倍にする根拠となる計測はない）。
- **D6（要承認の判断。2026-12-31、委任で決定）**: 既定の予約サイズの拡大（メインスレッド 256 MiB、再帰する `tzroutine` 8 MiB）と、`--stack-size`・`--tzroutine-stack-size`・`[stack]` の追加を採用する。根拠は、`hello`・`apps` 11 種目・非再帰 `tzroutine` の最大 RSS が増えないこと（予約 8 MiB と 256 MiB の差は 0 か ±16,384 B で、予約サイズに比例しない）と、1,000,000 段の非末尾再帰が完走することの実測である。
- **D7（対象外）**: `tsuzuri test`・`tsuzuri bench` が作る実行ファイルは `src/test_runner.rs` が別にリンクし、`stack.c` も持たないので、メインスレッドの予約は従来どおり OS の既定である（`tzroutine` の既定は 8 MiB になる）。`[stack]` と 2 つのオプションも `test` には適用されない。
- **D8（既定の変更に合わせたテスト）**: 既定の 1 MiB・8 MiB を前提に、決まった深さでスタック枯渇を期待していたテストを変更した。`tests/tzroutine.mjs` の GB04 (C) は深さ 5 を 200 に、`tests/windows.mjs` の W28（固定された fiber のスタック枯渇）は深さ 200,000 を 2,000,000 に、`tests/tzroutine_runtime.c` は 3.5 MiB のフレームが既定で完走し 9 MiB が枯渇する形にした。`tests/stack_overflow.mjs` の大きいフレームの 2 件と PS02 の `wrapped`（1,000,000 回の自己呼び出しのループ化）、`tests/stack.mjs`（PM09 の末尾呼び出しの保証）と `tests/codegen_units.mjs` の C17（CGU をまたぐ深さ 10,000,000 の末尾呼び出し）のネイティブのビルドには `--stack-size 8MiB` を付け、以前と同じスタックで検証する。`tsuzuri run`・`tsuzuri build` の実行ファイルを決まった深さで走らせて「スタックが増えない」ことを確かめるほかのテストは、256 MiB に収まる深さでは末尾呼び出しの欠落を検出できなくなる。対象の洗い出しと `--stack-size` の指定は [GE22](../../_features/_completed/GE22-stack-reservation-for-test-and-bench-and-constant-stack-test-depths.md) で扱う（`tsuzuri test` のテストは OS の既定のスタックで走るので影響を受けない）。
- **D9（同梱ツールチェーンの macOS のリンク）**: 同梱ランチャ `tsuzuri-clang` が arm64 macOS の最終リンクに使う LLD の Mach-O ポートは、`-stack_size` を受け取っても未実装の警告を出すだけで、`LC_MAIN` の `stacksize` を 0 のままにする（1,000,000 段の再帰は `trap: stack overflow` になる）。ランチャ（`scripts/toolchain/clang.rs`）が `-stack_size` を LLD の引数から取り除き、リンクが成功したあとに `set_macho_stack_size` で出力ファイルの `stacksize` と、アドホック署名の CodeDirectory のうちこのフィールドを含むページの SHA-256 を書き換える。`codesign` で署名し直す方法は、macOS 以外のホストからのクロスリンクで使えないので採らなかった。オペランドのない `-stack_size` と 16 進でないオペランドは、従来どおり `zig cc` のリンクへフォールバックして `zig cc` が報告する。この修正より前にビルドしたランチャと修正後のコンパイラを組み合わせると、警告が出力されて予約は適用されない（配布物はコンパイラとランチャを同じソースからビルドするので、この組み合わせにはならない）。

## 実装と検証（2026-12-31）

### 計測環境・コンパイラ

- **計測機**: Apple M3（8 コア: 4P+4E、`arm64`、24 GiB）、macOS 27.2.1、Apple clang 21.0.0（clang-2100.5.3.3）。ページの大きさは 16 KiB
- **変更前**: 本体チェックアウトの開発ビルド（2026-12-30 23:36 作成、SHA-256 `2511e1548c9e58f1…`。PS01 と PM36 を含まない。`fa2d6bd57`〜`a18bc0655` の時点のソースで、対応するコミットは特定していない）
- **変更後**: `origin/main` `bc6d547fc` に PS01 とこのチケットの変更を加えた開発ビルド。計測は実装途中のビルドで行った。計測のあとの変更は、`stack.c` のフォールトの判定、診断メッセージ、ドライバの整理、テストだけで、macOS のリンカ引数と `tzroutine.c` の macOS 向けのコードは変わっていない。「検証結果」は最終の開発ビルド（SHA-256 `b772b8249ec0b504…`）で実行した
- **条件**: `build -O3`（表に書いた場合を除く）、`/usr/bin/time -l` の `maximum resident set size`（最大 RSS）と `peak memory footprint`。独立した試行の中央値で、試行数は表ごとに書いた。ほかのレーンのビルドが同時に動いており、負荷平均は 33〜82 だった
- **計測できなかったホスト**: Linux（`linux-x64`・`linux-arm64`）と Windows（`win32-x64`・`win32-arm64`）の実行は、この計測機ではできなかった（コンテナも仮想マシンもない）。Linux 向けの `stack.c` と `tzroutine.c` は、`zig cc` で `x86_64`・`aarch64` の `linux-gnu`・`linux-musl` へ `-Wall -Wextra -Werror` でコンパイルできることだけを確かめた。Windows 向けは `tzroutine.c` を含む `tests/tzroutine_runtime.c` のコンパイルだけを確かめた。実行時の動作（`setrlimit` の引き上げ、拒否された拡張の報告、`MADV_NOHUGEPAGE`、`/STACK`・`--stack`）は `ci:full` の CI で確認する

### 浅いプログラムの最大 RSS

変更前後の比較（3 試行の中央値、単位は B）。`apps` は `benchmarks/apps/Main.tz` に、種目と大きさを引数で選ぶ `def main` を足した実行ファイルで、大きさは `benchmarks/apps/reference.mjs` の通常値である。

| プログラム | 変更前（OS の既定 8176 KiB） | 変更後（予約 256 MiB） |
| --- | ---: | ---: |
| `examples/hello` | 1,605,632 | 1,622,016 |
| `tokenize` 200,000 | 4,145,152 | 4,128,768 |
| `format_join` 100,000 | 3,866,624 | 3,850,240 |
| `csv_aggregate` 100,000 | 2,703,360 | 2,703,360 |
| `map_count` 200,000 | 1,966,080 | 1,933,312 |
| `record_sort` 200,000 | 8,273,920 | 8,241,152 |
| `tree_transform` 256 | 1,884,160 | 1,851,392 |
| `binary_trees` 2,000 | 1,818,624 | 1,818,624 |
| `closure_pipeline` 1,000,000 | 9,846,784 | 9,830,400 |
| `filter_pipeline` 1,000,000 | 1,802,240 | 1,785,856 |
| `graph_bfs` 100,000 | 13,860,864 | 13,860,864 |
| `spectral_norm` 500 | 1,835,008 | 1,818,624 |

変更前後のコンパイラは PS01 などほかの変更も含むので、予約サイズだけの影響は、変更後のコンパイラで `--stack-size 8MiB` と既定（256 MiB）を比べて確かめた（9 試行の中央値）。

| プログラム | 予約 8 MiB | 予約 256 MiB | 差 |
| --- | ---: | ---: | ---: |
| `tokenize` | 4,145,152 | 4,145,152 | 0 |
| `format_join` | 3,866,624 | 3,866,624 | 0 |
| `csv_aggregate` | 2,686,976 | 2,703,360 | +16,384 |
| `map_count` | 1,949,696 | 1,949,696 | 0 |
| `record_sort` | 8,257,536 | 8,257,536 | 0 |
| `tree_transform` | 1,867,776 | 1,851,392 | −16,384 |
| `binary_trees` | 1,818,624 | 1,818,624 | 0 |
| `closure_pipeline` | 9,814,016 | 9,830,400 | +16,384 |
| `filter_pipeline` | 1,785,856 | 1,769,472 | −16,384 |
| `graph_bfs` | 13,844,480 | 13,860,864 | +16,384 |
| `spectral_norm` | 1,818,624 | 1,818,624 | 0 |

`examples/hello` は、予約 1 MiB・8 MiB で 1,605,632 B、256 MiB・512 MiB で 1,622,016 B だった（5 試行、試行間のばらつきなし）。この 1 ページ（16,384 B）の差が予約サイズによるものかを、次の 2 つの対照で確かめた。

- `examples/hello` の定数だけを変えた 8 個のプログラム: 予約 8 MiB でも 256 MiB でも、1,605,632 B が 3 個、1,622,016 B が 5 個で、平均は同じ 1,615,872 B だった（どのプログラムが大きい側になるかは、予約ごとに違う）。
- 文字列定数 1 バイトだけが違う空の C プログラム 8 個（`clang -Wl,-stack_size`）: 予約 8 MiB でも 256 MiB でも、1,622,016 B が 4 個、1,638,400 B が 4 個だった。空の C プログラム 1 個で予約を 1 MiB〜512 MiB に変えると、1,605,632 B（1・16・128・512 MiB）と 1,622,016 B（8・32・64・256 MiB）が単調でない並びで現れた。

`vmmap` で見ると、スタックの領域の常駐量は予約 128 MiB でも 256 MiB でも 32 KiB で、差の 16 KiB は libmalloc の `Malloc Metadata`（208 KiB と 224 KiB）にあった。差は実行ファイルの内容ごとに決まる配置によるもので、予約サイズには比例しない。

### `tzroutine` の最大 RSS と `peak memory footprint`

2,000 個の `tzroutine` を同時に生かし、チャンネルで待たせてから 1 回ずつ計算させるプログラムを使った（5 試行の中央値、単位は B）。「非再帰」は静的な上限が求まり `tsuzuri_tz_spawn_sized`（48 KiB）で起動される。「再帰」は深さ 16 未満の非末尾再帰を呼び、`tsuzuri_tz_go`（既定クラス）で起動される。

| プログラム | 既定クラスの大きさ | 最大 RSS | `peak memory footprint` |
| --- | --- | ---: | ---: |
| 非再帰 | 変更前（1 MiB） | 35,586,048 | 35,062,240 |
| 非再帰 | 変更後の既定（8 MiB） | 35,569,664 | 35,045,856 |
| 非再帰 | `--tzroutine-stack-size 1MiB` | 35,569,664 | 35,045,856 |
| 非再帰 | `--tzroutine-stack-size 64MiB` | 35,569,664 | 35,045,856 |
| 再帰 | 変更前（1 MiB） | 35,520,512 | 36,112,424 |
| 再帰 | `--tzroutine-stack-size 1MiB` | 35,536,896 | 36,112,400 |
| 再帰 | `--tzroutine-stack-size 2MiB` | 35,553,280 | 37,162,488 |
| 再帰 | `--tzroutine-stack-size 4MiB` | 35,536,896 | 39,197,104 |
| 再帰 | 変更後の既定（8 MiB） | 35,536,896 | 43,315,488 |
| 再帰 | `--tzroutine-stack-size 16MiB` | 35,586,048 | 51,552,256 |
| 再帰 | `--tzroutine-stack-size 64MiB` | 35,569,664 | 67,845,424 |

- 非再帰の `tzroutine`（PM13 の階層プール）は、既定クラスの大きさを変えても最大 RSS も `peak memory footprint` も変わらない。
- 再帰する `tzroutine` の最大 RSS は変わらない。`peak memory footprint` は、macOS の集計がページテーブルを含むため、スタックどうしのアドレスが離れるほど増える（arm64 の 16 KiB のページテーブル 1 枚が 32 MiB を受け持つ。8 MiB では 1 個あたり +3.5 KiB、64 MiB では +15.5 KiB）。ページの大きさが 4 KiB のホストでは、ページテーブル 1 枚が 2 MiB を受け持つので、2 MiB 以上のどの大きさでも 1 個あたり約 +1.75 KiB と見積もった（実測していない）。

### 深い非末尾再帰の完走

深さまたは要素数 1,000,000。`depth` は `n == 0` まで `depth (n - 1) * 3 + n` を呼ぶ関数、`map_rec`・`sum_rec` は [fp-perf-100x-improvement-plan-probes.md](../../_reports/fp-perf-100x-improvement-plan-probes.md) の `lists-owned` と同じ形の、永続リストを非末尾再帰でたどる関数である。出力は独立に計算した値（`sum_rec` と `map_rec` の合計は 1,499,999,500,000）と一致した。

| プログラム | 最適化 | 変更前 | 変更後 | 変更後の最大 RSS |
| --- | --- | --- | --- | ---: |
| `depth` 1,000,000 | `-O0` | `trap: stack overflow` | 完走 | 33.7 MB |
| `depth` 1,000,000 | `-O3` | `trap: stack overflow` | 完走 | 33.7 MB |
| `map_rec` 1,000,000 要素 | `-O0` | `trap: stack overflow` | 完走 | 154.1 MB |
| `map_rec` 1,000,000 要素 | `-O3` | `trap: stack overflow` | 完走 | 74.1 MB |
| `sum_rec` 1,000,000 要素 | `-O0` | `trap: stack overflow` | 完走 | 113.8 MB |
| `sum_rec` 1,000,000 要素 | `-O3` | 完走（LLVM がループにする） | 完走 | 17.8 MB |
| `depth` 100,000,000（止まらない再帰の代わり） | `-O0`・`-O3` | `trap: stack overflow` | `trap: stack overflow`（0.06〜0.07 s） | 270.3 MB |

`--stack-size 8MiB` のビルドは、`depth` の深さ 261,000 が完走し、1,000,000 が `trap: stack overflow` になる（変更前の OS の既定と同じ深さ）。`tzroutine` の中の再帰は、深さ 80,000 が既定の 8 MiB で完走し、`--tzroutine-stack-size 1MiB` では `trap: stack overflow` になる（`tests/stack_overflow.mjs` に追加）。

### 検証結果

検証は最終の開発ビルドで、macOS arm64 で実行した。重いコマンドは `node scripts/slot.mjs --` を通した。

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 差分なし |
| `cargo clippy --workspace --lib --bins -- -D warnings` | 警告 0 |
| `cargo nextest run --locked --lib --bins`（`stack_size`・`native_stack`・`manifest`・`tzlib`・`stack_link`・`parses_stack`・`explain`・`section` を名前に含むテスト） | 48 件実行、48 件成功 |
| `cargo nextest run --locked --test suite_tooling packages::` | 71 件実行、71 件成功 |
| `cargo nextest run --locked --test suite_concurrency`（`tzroutine::` のうち、メッセージを変えたクラス選択のテストを含む 2 件） | 2 件実行、2 件成功 |
| `node tests/stack_overflow.mjs target/debug/tsuzuri` | `stack_overflow: 38 cases` |
| `TSUZURI_OBJDUMP=<llvm-objdump> node tests/stack.mjs target/debug/tsuzuri` | 成功（ネイティブの `-O0`・`-O3`・`--backend fast` が `--stack-size 8MiB` で深さ 10,000,000 を完走） |
| `node tests/tzroutine_runtime.mjs target/debug/tsuzuri` | `tzroutine runtime: 1276 runs passed` |
| `node tests/tzroutine.mjs target/debug/tsuzuri` | `tzroutine: 289 runs passed` |
| `node tests/features.mjs target/debug/tsuzuri tzroutine` | `features: 16 cases passed` |
| `node tests/handoff_tools.mjs target/debug/tsuzuri` | 成功（`stack.c` のコンパイル回数とランタイムキャッシュの検査を含む） |
| `node tests/macos_report.mjs target/debug/tsuzuri` | `macos_report: 59 cases, 47 processes checked against unified logging` |
| `sh scripts/check-runtime-includes.sh` | `runtime includes are tracked: 74 files` |
| `node scripts/check-cli-docs.mjs --bin target/debug/tsuzuri` | `check-cli-docs: 4 checks, 0 failed` |
| `vsc`: `tsc --noEmit`、`eslint src`、`node --test out/test/core.test.js` | 型エラー 0、警告 0、27 件成功 |
| `zig cc -Wall -Wextra -Werror` でのコンパイル（`stack.c`: `x86_64`・`aarch64` の `linux-gnu`・`linux-musl`、`-DTZ_STACK_RESERVE` あり・なし。`tests/tzroutine_runtime.c`: `x86_64`・`aarch64` の `linux-gnu`・`windows-gnu` と `x86_64-linux-musl`） | 警告 0 |

- `node scripts/gen-docs.mjs --check` は、親ブランチで `gen-docs.mjs` を実行するまで失敗する（`docs/language.md`・`docs/architecture.md` と、診断種別の表の `invalid_stack_size`）。
- `tests/windows.mjs` と、`tests/stack_overflow.mjs`・`tests/tzroutine_runtime.c` の Linux・Windows 向けの経路は、この計測機で実行していない。`ci:full` の CI で確認する。

### セルフレビュー後の修正の検証結果

統合ブランチのセルフレビューで見つかった 5 件（D9 の同梱ツールチェーン、D4 のクロスリンクと `refused_growth` の条件、D5 の `TZR_G0_STACK`、D8 の 2 件のテスト）を修正し、修正後の開発ビルド（SHA-256 `adfe21bd2fdd0d1f…`）で、macOS arm64 で次を実行した。同梱ツールチェーンの検証には、修正後の `scripts/toolchain/clang.rs` を `scripts/toolchain/bundle.mjs` と同じ `rustc --edition=2024 -O` でビルドしたランチャと、作成済みの同梱ツールチェーン（`vsc/toolchain`）の `zig`・`clang`・`wasm-ld`（`TSUZURI_ZIG`・`TSUZURI_LLVM_CLANG`・`TSUZURI_LLD` で指定）を使った。

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 差分なし |
| `cargo clippy --workspace --lib --bins -- -D warnings` | 警告 0 |
| `cargo nextest run --locked --lib --bins`（`stack_link`・`codeview`・`stack_size`・`native_stack`・`stack_reserve` を名前に含むテスト） | 5 件実行、5 件成功 |
| `cargo nextest run --locked --test suite_codegen`（`targets::` のテスト。ランチャの `-stack_size` の扱いと `set_macho_stack_size` のテストを含む） | 22 件実行、22 件成功 |
| `rustc --edition=2024 -O scripts/toolchain/clang.rs` | 警告 0 |
| `sh scripts/check-runtime-includes.sh` | `runtime includes are tracked: 74 files` |
| `node tests/stack_overflow.mjs target/debug/tsuzuri` | `stack_overflow: 40 cases` |
| `TSUZURI_OBJDUMP=<llvm-objdump> node tests/stack.mjs target/debug/tsuzuri` | 成功 |
| `node tests/tzroutine.mjs target/debug/tsuzuri` | `tzroutine: 289 runs passed` |
| `node tests/tzroutine_runtime.mjs target/debug/tsuzuri` | `tzroutine runtime: 1276 runs passed` |
| `node tests/codegen_units.mjs target/debug/tsuzuri` | `codegen units: 36 cases passed` |
| `TSUZURI_BUNDLED_CLANG=<修正後のランチャ> node tests/macos_link_inputs.mjs target/debug/tsuzuri`（Apple のリンカと同梱ツールチェーンの両方で、ビルドの標準エラーが空であること、`otool -l` の `stacksize 268435456`、`codesign -v`、1,000,000 段の再帰の完走を確かめる） | `macOS link inputs: Phase 1 & Phase 2 passed across clang, bundled` |
| 同じ `TSUZURI_BUNDLED_CLANG` での `macos_report`・`objc_pools`・`main_thread`・`objc_blocks`・`objc_out_params`・`objc_weak`・`weak_import`・`objc_send`・`objc_classes`・`objc_export_classes`・`objc_exceptions`（いずれも `tests/*.mjs`） | 11 スイートすべて成功（`macos_report: 63 cases, 51 processes checked against unified logging`、`objc_pools: ok (135 checks)`、`main_thread: 66 checks passed` など） |
| `TSUZURI_CLANG=<Homebrew の LLVM の clang> tsuzuri build <プロジェクト> --target x86_64-pc-windows-msvc --no-cache` | 修正前に出力されていた `lld-link: warning: ignoring unknown argument '--stack'` と `lld-link: error: could not open '268435456'` が出力されない（この計測機には Windows SDK がないので、`libcmt.lib` が見つからずリンクは完了しない） |

- Linux の `refused_growth` とハードリミットの経路のテストは追加していない。この計測機には Linux を実行する手段（コンテナ、Linux の仮想マシン）がなく、テストを実行して確かめられないためである。

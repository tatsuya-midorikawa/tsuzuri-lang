# GE22: `tsuzuri test`・`tsuzuri bench` の実行ファイルへのメインスレッドのスタック予約の適用と、定数スタックを検査するテストのスタックサイズの固定

| 項目 | 内容 |
| --- | --- |
| ID | GE22 |
| 分類 | 不具合・テスト基盤（`tsuzuri run` と `tsuzuri test` でメインスレッドのスタックのサイズが異なる。既定の予約を 256 MiB にした後、末尾呼び出しの欠落を検出できないテストがある） |
| 優先度 | P2（同じ関数が `tsuzuri run` では完了し、`tsuzuri test` ではスタックオーバーフローになる。また、深さ 1,000,000 で「スタックが増えない」ことを確かめる既存のテストは、256 MiB の予約に収まるため、末尾呼び出しが通常の呼び出しへ戻るデグレを検出できない） |
| 規模 | M |
| 依存 | [PM36](../_perfs/_completed/PM36-main-thread-and-tzroutine-virtual-stack-reservation-controls.md) |
| 後続 | [PW45](../_perfs/PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 親 | [PW45](../_perfs/PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 関連 | [PM09](../_perfs/_completed/PM09-stack-and-tail-calls.md)・[PS02](../_perfs/_completed/PS02-trmc-associative-accumulator-and-borrowed-list-view-tail-loops.md)・[PS25](../_perfs/PS25-order-preserving-constant-stack-loops-for-wrapped-self-calls.md)・[GB28](_completed/GB28-main-stack-overflow-without-report.md)・[GE23](GE23-linux-main-stack-reservation-child-limits-indirect-recursion-and-refused-growth.md) |
| 状態 | todo |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PM36 の実装報告の起票候補 1・2 と、PM36 の決定事項 D7・D8。PM36 が統合時に対応した 2 件は対象から除いた） |
| 承認 | Phase 1 は不要（テストのビルドオプションの追加）。Phase 2 は要承認（`tsuzuri test`・`tsuzuri bench` の実行ファイルの既定のスタックサイズと、受け付けるオプションが変わる） |
| 主な影響ファイル | `src/test_runner.rs`, `src/driver.rs`, `src/main.rs`, `tests/local_recursion.rs`, `tests/computations.mjs`, `tests/drop_plan.rs`, `tests/tail_recursion.rs`, `tests/test_runner.rs`, `_docs/language/06-numerics-recursion-abi.md` |

## 実装者向け早見

- PM36 は、`tsuzuri build`・`tsuzuri run` が作るネイティブの実行ファイルのメインスレッドの予約を、既定で 256 MiB にしました。この変更の後に 2 つの問題が残っています。
  1. **`tsuzuri test`・`tsuzuri bench` には予約が適用されない**: テストの実行ファイルは `src/test_runner.rs` が別にリンクするため、OS の既定のスタックで実行されます。`Tsuzuri.toml` の `[stack]` と `--stack-size` も適用されません（PM36 の決定事項 D7）。
  2. **定数スタックを確かめるテストの検出力が下がった**: `tsuzuri run`・`tsuzuri build` の実行ファイルを決まった深さで実行して「スタックが増えない」ことを確かめるテストは、256 MiB に収まる深さでは、末尾呼び出しの欠落（および再帰的な解放によるスタックの消費）を検出できません（PM36 の決定事項 D8）。
- Phase 1 でテストのスタックサイズを固定してから、Phase 2 で `test`・`bench` の予約を変更します。順序を逆にすると、`tsuzuri test` の形で定数スタックを確かめているテストも検出力を失います。

## 目的

1. 定数スタックを確かめるテストが、既定のスタックサイズの変更に依存せず、末尾呼び出しの欠落を検出できるようにする。
2. `tsuzuri run` で完了する深さの再帰が、`tsuzuri test`・`tsuzuri bench` でも同じ設定で完了するようにする。

## 現状と計測

### `tsuzuri test`・`tsuzuri bench` の実行ファイル

- 再現: 深さ 1,000,000 の非末尾再帰を呼ぶ `test "..." =` を書くと、`tsuzuri test` ではスタックオーバーフローになる。同じ関数を `main` から呼んで `tsuzuri run` で実行すると完了する。
- PM36 の決定事項 D7: 「`tsuzuri test`・`tsuzuri bench` が作る実行ファイルは `src/test_runner.rs` が別にリンクし、`stack.c` も持たないので、メインスレッドの予約は従来どおり OS の既定である（`tzroutine` の既定は 8 MiB になる）。`[stack]` と 2 つのオプションも `test` には適用されない。」
- 仕様書（`_docs/language/06-numerics-recursion-abi.md`）は、この動作を「`tsuzuri test` と `tsuzuri bench` が作る実行ファイルのメインスレッドには、この予約は適用されず、OS の既定のスタックが使われます」と記載している。
- `--stack-size`・`--tzroutine-stack-size` は `build` と `run` のネイティブの実行ファイルにだけ指定でき、ほかのコマンドでは `E2000` になる（PM36 の決定事項 D2）。
- PM36 が実測したフレームのサイズ（決定事項 D1）: `depth`（`n * 3 + n` の形の非末尾再帰）が 32 B（`-O0`・`-O3`）、`map_rec` が 48 B（`-O3`）と 128 B（`-O0`）、`sum_rec` が 96 B（`-O0`）である。128 B のフレームは、深さ 1,000,000 で 122 MiB を使う。
- 止まらない再帰は、予約を使い切ってから報告される。既定の 256 MiB では実測 0.06 秒、最大 RSS 270 MB である（決定事項 D1）。`run_tests_linked`（`src/test_runner.rs`）のテスト 1 件のタイムアウトは 30 秒である。

### 定数スタックを確かめるテスト

- PM36 が `--stack-size 8MiB` を付けたネイティブのビルドは、次の 4 か所である（決定事項 D8）。このチケットでは変更しない。
  - `tests/stack_overflow.mjs` の大きいフレームの 2 件（`large_rec`・`large_chain`）と、PS02 の `wrapped`（1,000,000 回の自己呼び出し）
  - `tests/stack.mjs`（PM09 の末尾呼び出しの保証。`nativeStack`）
  - `tests/codegen_units.mjs` の C17（CGU をまたぐ深さ 10,000,000 の末尾呼び出し）
- 検出力が下がったまま残っていることを確認できた箇所は、次の 3 つである。ほかのテストの洗い出しは実施していない。

  | ファイル | テスト | 内容 |
  | --- | --- | --- |
  | `tests/local_recursion.rs` | `deep_local_tail_recursion_does_not_grow_the_stack` | `tsuzuri run -O0`、深さ 1,000,000。IR の検査は残っている |
  | `tests/computations.mjs` | PR65 のブロック（「1e6 rounds of `return!` run in constant stack」） | 1,000,000 ラウンド |
  | `tests/drop_plan.rs` | `pr85_heavy_drop_and_clone_outline_to_per_type_helpers`（「deep recursive union field (1,000,000 nodes) without stack overflow」の検査） | 1,000,000 ノードの再帰的な共用体の解放 |

- `tsuzuri test` の形のテスト（`tests/tail_recursion.rs` の `ps02_suffix_views_and_wrapped_self_calls_run_1m_rounds_in_constant_stack` など）は、OS の既定のスタックで実行されるため、現時点では影響を受けない。Phase 2 で `test` の予約を変更すると、同じ問題が発生する。

## 変えてはいけない意味

- スタックオーバーフローは、どのコマンドで作った実行ファイルでも `trap: stack overflow` として報告される（GB28）。報告なしで終了する経路を追加しない。
- 浅いスタックだけを使うテストの最大 RSS を増やさない（PM36 の受け入れ条件 1 と同じ条件）。
- WebAssembly のスタック（`--wasm-stack-size`）は変更しない。
- `tsuzuri test` の 1 件あたりのタイムアウト（30 秒）と、`tsuzuri bench` の計測値の意味を変えない。
- 定数スタックを確かめる既存のテストを削除しない。深さを減らして通過させない。

## 進め方

### Phase 1: テストのスタックサイズの固定（承認不要）
- 「constant stack」「does not grow the stack」「without stack overflow」と、深さ 100,000 以上の定数を `tests/` で検索し、ネイティブの実行ファイルを `tsuzuri run`・`tsuzuri build` で作って定数スタックを確かめているテストを一覧にする。PM36 が対応した 4 か所は、一覧に「対応済み」と記録するだけでよい。
- 一覧のテストのビルドに `--stack-size 8MiB` を指定する（`tests/stack.mjs` の `nativeStack` と同じ指定）。Linux では、`tests/stack_overflow.mjs` の `executeWith8MiBStack` と同じ方法で、実行時のソフトリミットも 8 MiB にする。
- 各テストに、同じ深さの非末尾再帰が同じスタックサイズでスタックオーバーフローになることを確かめる対照の検査を、テストの種類ごとに 1 件追加する。

### Phase 2: `test`・`bench` への予約の適用（要承認）
- `src/test_runner.rs` のリンクに、`build`・`run` と同じ予約（既定 256 MiB、`[stack]` の `main`）を適用する。`tsuzuri test`・`tsuzuri bench` が `--stack-size` を受け付けるかどうかを決める。
- `tsuzuri test` の形で定数スタックを確かめているテストには、Phase 1 と同じ 8 MiB を指定する手段（`--stack-size 8MiB`、またはテスト用のプロジェクトの `[stack]`）を使う。
- 仕様書の記述と、`tsuzuri-docs` のテストとスタックのページを更新する。

## テスト計画

- `cargo nextest run --locked --test suite_frontend --test suite_codegen --test suite_tooling`
- `node tests/computations.mjs target/debug/tsuzuri`
- `node tests/stack.mjs target/debug/tsuzuri`
- `node tests/stack_overflow.mjs target/debug/tsuzuri`
- `node scripts/gen-docs.mjs --check`
- `node scripts/check-cli-docs.mjs`

## 受け入れ条件

- [ ] 洗い出したテストの一覧（ファイル、テスト名、深さ、指定したスタックサイズ）を、このチケットに記録する。
- [ ] 一覧のテストが 8 MiB のスタックで実行され、同じ深さの非末尾再帰が同じスタックサイズで `trap: stack overflow` になることを、対照の検査が確認する。
- [ ] Phase 2: 深さ 1,000,000 の非末尾再帰（`-O0` でフレーム 128 B 以下）を呼ぶ `test "..." =` が、`tsuzuri test` で通過する。
- [ ] Phase 2: `Tsuzuri.toml` の `[stack]` の `main = "8MiB"` を持つプロジェクトで、同じテストが `tsuzuri test` で `trap: stack overflow` を報告する。
- [ ] Phase 2: 止まらない再帰を呼ぶテストが、`tsuzuri test` で `trap: stack overflow` を報告して失敗し、ほかのテストの結果が出力される。
- [ ] Phase 2: `tests/tail_recursion.rs` の `ps02_suffix_views_and_wrapped_self_calls_run_1m_rounds_in_constant_stack` など、`tsuzuri test` の形で定数スタックを確かめるテストが、8 MiB のスタックで実行される。
- [ ] `_docs/language/06-numerics-recursion-abi.md` の `tsuzuri test`・`tsuzuri bench` の記述が実装と一致し、`node scripts/gen-docs.mjs --check` と `node scripts/check-cli-docs.mjs` が通過する。

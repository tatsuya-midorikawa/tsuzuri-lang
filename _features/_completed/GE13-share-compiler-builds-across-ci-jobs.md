# GE13: CI のコンパイル結果をホスト単位で共有し、最長ジョブを分割して PR の待ち時間を短縮する

| 項目 | 内容 |
| --- | --- |
| ID | GE13 |
| 分類 | CI ワークフロー・テスト基盤・開発プロセス高速化 |
| 優先度 | P1 |
| 規模 | M |
| 依存 | – |
| 後続 | – |
| 関連 | [G49](G49-vscode-ci-toolchain-cache-and-fastpath.md), [G65](G65-main-runs-wait-and-targets-darwin-groups.md), [G70](G70-batch-train-workflow-and-ci-sharding.md), [G74](G74-features-suites-not-run-in-ci.md), [PB25](../../_perfs/_completed/PB25-compiler-binary-pgo-and-bolt.md), [PB37](../../_perfs/_completed/PB37-default-fast-backend-bundle-and-adaptive-thinlto-buckets.md) |
| 状態 | done |
| 起票 | 2026-12-27（「PR 時の CI が非常に遅い」という利用者の指摘に基づく調査と起票、HEAD `bbc135fcc`） |
| 承認 | 承認済み（2026-12-27、利用者が短縮案 5 件の実施と `main` へのマージを依頼）。CI の構成だけを変え、コンパイラ・標準ライブラリ・言語仕様は変えない |
| 改善する劣位 | `ci:full` を付けた PR #389 の CI は、`ci.yml` 35.6 分、`targets.yml` 94.8 分、`windows.yml` 58.4 分、`vscode.yml` 78.5 分だった。5 ホストの合計で release コンパイラが 21 回・274 分ビルドされ、既定 feature の `fast-backend` を明示した Rust テストが 4 ホストで重複していた |
| 手本にする既存実装 | `.github/workflows/ci.yml` の `build-tests`（G70 の成果物の共有）、`.github/workflows/vscode.yml` の `vsc-compiler-*` キャッシュ（G49 の完全一致キー） |
| 主な影響ファイル | `.github/workflows/ci.yml`, `.github/workflows/targets.yml`, `.github/workflows/targets-host.yml`（新規）, `.github/workflows/windows.yml`, `.github/workflows/windows-host.yml`（新規）, `.github/workflows/vscode.yml`, `.github/actions/release-compiler/action.yml`（新規）, `scripts/toolchain/release-compiler.mjs`（新規）, `tests/features.mjs`, `tests/platforms.mjs` |
| 計測対象 | `gh run view <run> --json jobs` によるワークフローごとの所要時間と、release コンパイラのビルド回数 |

## 実装者向け早見

- 範囲: CI のジョブ構成と、コンパイル結果の受け渡し。テスト・検査は 1 件も減らさない。
- 最初に読む: `.github/instructions/ci.instructions.md`、`.github/workflows/targets-host.yml` の先頭のコメント、`.github/actions/release-compiler/action.yml`。

## 目的

PR の待ち時間を決めている最長ジョブを短くし、同じホストで同じ入力から行うコンパイルを 1 回にする。

## 着手条件と停止条件

### 着手条件
- PR #389 の 4 ワークフロー（`ci.yml` 52053712911、`targets.yml` 52053712900、`windows.yml` 52053713087、`vscode.yml` 52053712893）のジョブ・ステップごとの時間を取得済みであること。

### 停止条件
- 移行前に実行していたコマンドのうち、別のジョブが同じ入力で実行していないものを削ってはならない。
- 公開する配布物のコンパイラを PGO なしにしてはならない。

## 現状と計測

PR #389 の測定値です。

| ワークフロー | 所要時間 | 最長の経路 |
| --- | --- | --- |
| `ci.yml` | 35.6 分 | `build-tests` 567 秒 → `suites (3/4)` 1,568 秒。後者のうち `matrix` スイートだけで 860 秒 |
| `targets.yml` | 94.8 分 | darwin-arm64 の `tests-1` 5,686 秒（コンパイル 1,284 秒、実行 4,310 秒） |
| `windows.yml` | 58.4 分 | win32-x64 の `fast` 3,504 秒（うち重複する Rust テスト 1,737 秒） |
| `vscode.yml` | 78.5 分 | PGO 付きの release ビルドを含む Windows と macOS のジョブ |

- 直近 15 回の成功した PR の `ci.yml` は、中央値 31.8 分（最短 22.4 分、最長 64.7 分）だった。
- 4 ワークフローの合計 1,511 ジョブ分のうち、Rust のコンパイルは約 454 分（30%）だった。
- `fast-backend` は PB37 から既定の feature なので、`--features fast-backend` を付けたビルド・clippy・Rust テストは、付けないものと同じ入力になる。

### 移行後の測定

PR #391（`ci.yml` 52125433100、`targets.yml` 52125433151、`windows.yml` 52125433135、`vscode.yml` 52125433005）と、その前の試行の測定値です。

| ワークフロー | 移行前 | 移行後 | ジョブ時間の合計（移行前 → 移行後） |
| --- | --- | --- | --- |
| `ci.yml` | 35.6 分 | 19.0 分 | 153 → 142 分 |
| `targets.yml` | 94.8 分 | 62.8 分（試行） | 765 → 580 分 |
| `windows.yml` | 58.4 分 | 52.1 分（試行） | 366 → 328 分 |
| `vscode.yml` | 78.5 分 | 60.9 分 | 227 → 174 分 |

- PR での `targets.yml` は 135.0 分、`windows.yml` は 67.0 分かかった。同じ時間帯に別の PR が `ci:full` の CI を実行し、ランナーの空きを待ったためである。ジョブ自体の長さは試行と同程度なので、表には待ちのない試行の値を使った。複数の PR が同時に全ホストの CI を実行すると、待ち時間の短縮効果は小さくなる。
- release コンパイラのビルドは、キャッシュが一致しない場合に 21 回から 10 回に減った（`targets.yml` 3、`windows.yml` 2、`vscode.yml` 5）。
- `matrix` スイートは今回 574 秒だった。過去の最長の 875 秒かかると、`ci.yml` は 21 分前後になる。
- 残る最長の経路は、`windows.yml` が win32-x64 の Rust テストの 3 スライス（2,985〜3,120 秒）、`vscode.yml` が win32-x64 のパッケージ（3,652 秒）である。

### クレート分割の測定

ルートクレートを複数のクレートへ分割する案は、CI のランナーと同じ 4 ジョブで測って見送った（Apple M3、`CARGO_BUILD_JOBS=4`、`CARGO_INCREMENTAL=0`、`cargo test --no-run --workspace`）。

| 構成 | 所要時間 | CPU 時間 |
| --- | --- | --- |
| 現状 | 273.6 秒 | 1,052 秒 |
| デバッグ情報なし（`debug=0`） | 268.8 秒 | 1,030 秒 |

- CPU 使用率は現状で 96%（1,052 / (273.6 × 4)）である。並列度を上げても、下限の 263 秒までの約 4% しか縮まない。
- `src/` のモジュールのうち 50 個（407,611 行）が、互いに依存する 1 つの強連結成分になっている。分割するには、この循環を先に切る必要がある。
- 無駄になっているのは、ルートクレートを通常のビルドと `cfg(test)` の 2 回コンパイルする点である。2 回目を別のジョブに分けたときの時間も、同じ条件で測った。

| ビルドする対象 | 所要時間 | CPU 時間 |
| --- | --- | --- |
| dev コンパイラ（`cargo build --bin tsuzuri`） | 133.9 秒 | 419 秒 |
| 単体テスト（`--lib`） | 134.2 秒 | 400 秒 |
| 統合テストと実行ファイル（`--bins --test '*'`） | 194.0 秒 | 657 秒 |

- `build-tests` の対象を 3 行目だけにすると、273.6 秒が 194.0 秒になる（29% 短い）。
- 分けた後の `build-tests` に残る並列化の余地は、194.0 秒と 657 / 4 = 164 秒の差の 30 秒である。クレート分割でこの全部を得ても、`ci.yml` 全体では 4% 程度の短縮にとどまる。

このため、ソースは分割せず、2 回のコンパイルを並行する 2 つのジョブへ分けた。

## 変えてはいけない意味

- 実行するテスト・検査の集合。
- `vsc-v*` タグと `main` の配布物が PGO 付きであること。
- Windows の配布物が `+crt-static` で、`windows.yml` のゲートが既定の C ランタイムでビルドされること。

## 仕様

### 前提とする他チケットのインターフェース
- G49 の `TSUZURI_PREBUILT_TOOLCHAIN_BINS`（`scripts/toolchain/bundle.mjs`）。

### 後続に提供するインターフェース
- `.github/actions/release-compiler`（入力 `target`・`rustflags`）: `target/release-compiler` に `tsuzuri`・`tz-fast-cc`・`tsuzuri-clang` を、`target/release` に前の 2 つを置く。全入力をキーに含むキャッシュが完全に一致すれば復元し、なければビルドして保存する。
- `node scripts/toolchain/release-compiler.mjs <source> <destination>`: 成果物の 3 つのファイルを確かめ、実行権限を戻して配置し、`--version` を実行する。1 つでも無ければ失敗する。
- `node tests/features.mjs [compiler] [--shard K/N] --exclude suite,...`: シャードに分けた後で、指定したスイートを除く。未知の名前、重複した指定、スイート名の列挙との併用はエラーにする。

## 設計

1. **`ci.yml`**: `matrix` スイートを `suites (matrix)` へ移し、単体テスト（`--lib`）のコンパイルと実行を `rust (unit)` へ移す。`build-tests` は統合テスト（`--bins --test '*'`）と dev コンパイラだけをビルドする。
2. **`targets.yml`・`windows.yml`**: ホストごとに `targets-host.yml`・`windows-host.yml` を 1 回呼び出す。matrix のジョブを `needs` に指定すると全要素の完了を待つので、ホストを 1 つの matrix に入れると Linux が macOS のビルドを待つ。
   - `compiler` ジョブが release コンパイラを 1 回ビルドし、同じホストの他のジョブへ成果物で渡す。win32-arm64 で使うのは `gate` だけなので、`gate` の中でビルドする。
   - `targets-host.yml` の `rust-tests` がテストバイナリを 1 回コンパイルし、darwin-arm64 と linux-x64 の 2 つのスライスが共有する。
   - 重複していた `fast` の Rust テストと clippy は、同じホストの全体の実行に含まれるので削る。
3. **`vscode.yml`**: PR では、`main` の PGO キャッシュに一致しないとき、PGO なしの release コンパイラを使う。macOS と Linux ではキャッシュのキーが `targets.yml` と同じになる。`main`・タグ・手動実行は PGO 付きのままにする。

## 実装手順

1. **変更**: `tests/features.mjs`、`.github/workflows/ci.yml`。**確認**: `node tests/platforms.mjs`。
2. **変更**: `.github/actions/`、`.github/workflows/targets-host.yml`・`windows-host.yml` と呼び出し元。**確認**: `actionlint`、移行前後の `run:` の行の照合。
3. **変更**: `.github/workflows/vscode.yml`。**確認**: `node tests/platforms.mjs`。
4. **変更**: `scripts/check-pr-ready.mjs`、`scripts/repo-kb/train.mjs`、文書。**確認**: `node scripts/check-pr-ready.mjs`。

## テスト計画

- `tests/platforms.mjs`: release コンパイラのキーが全入力を含み `restore-keys` を持たないこと、`-host.yml` が別の release ビルドを行わないこと、PR が PGO のキャッシュを保存しないこと、`--exclude` で外したスイートを別のジョブが実行しなければ失敗すること、`placeReleaseCompiler` が不足したファイルを拒否し実行権限を戻すこと。
- PR の前の試行（`workflow_dispatch`、キャッシュなし、ほかの CI と重ならない状態）: `targets.yml`（52117717310）は 62.8 分、`windows.yml`（52117991340）は 52.1 分で、全ジョブが通った。
- `cargo nextest list` の照合: `fast` から削った 1,141 件は、`--workspace` の 5,282 件にすべて含まれ、テストバイナリも同じファイルだった。`ci.yml` で分けた `--lib` の 1,106 件と `--bins --test '*'` の 4,176 件は、重複なしで 5,282 件に一致した。
- `ci:full` を付けた PR で、5 ホストの全ジョブが通ること。

## ドキュメント

- 言語仕様とコンパイラの動作は変わらないので、`docs/language.md` と `tsuzuri-docs` の更新は不要。
- `AGENTS.md`、`README.md`、`.github/instructions/ci.instructions.md`、`docs/architecture/02-build-cache-and-platform.md`、`vsc/Development.md`、`vsc/Publishing.md` を更新する。

## 受け入れ条件

- [x] 移行前に実行していたテスト・検査が、すべて移行後のいずれかのジョブで実行されること（`run:` の行の照合と、`cargo nextest list` の照合）。
- [x] release コンパイラのビルドが、同じ入力についてホストごとに 1 回であること（Windows の配布物は `+crt-static` で入力が違うので、x64 と Arm64 で 1 回ずつ増える）。
- [x] `tests/platforms.mjs` が「テスト計画」の契約を検査し、`node scripts/check-pr-ready.mjs` が警告なしで通ること。
- [x] `ci:full` を付けた PR で、5 ホストの全ジョブが通ること。

## 落とし穴

- `actions/download-artifact` は実行権限を保持しない。`release-compiler.mjs` が戻す。
- composite action の `run` には、呼び出し元の `defaults.run.working-directory` が適用されない。`vscode.yml` から呼び出しても、リポジトリのルートで実行される。
- 環境変数 `RUSTFLAGS` は、空でも `.cargo/config.toml` の `rustflags` を上書きする。`.cargo/` を追加するときは、`.github/actions/release-compiler/action.yml` の `RUSTFLAGS` を見直す。

## 対象外

- Windows の Rust テストのバイナリをスライス間で共有すること。
- macOS のランナー数（アカウントで同時に 5 つ）を増やすこと。

## 決定事項

- **D1**: クレートの分割は行わず、2 回のコンパイルを別のジョブに分ける。理由は「クレート分割の測定」に記録した。
- **D2**: PR の配布物は公開しないので、PGO を省く。PGO はコンパイラの速度だけを変え、受理する入力と出力は変えない（[PB25](../../_perfs/_completed/PB25-compiler-binary-pgo-and-bolt.md) のバイト単位の一致の記録）。

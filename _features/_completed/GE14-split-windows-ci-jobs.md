# GE14: Windows の CI の最長ジョブを、単体テスト・同梱ツールチェーンの検査・検査の後半に分けて短縮する

| 項目 | 内容 |
| --- | --- |
| ID | GE14 |
| 分類 | CI ワークフロー・テスト基盤・開発プロセス高速化 |
| 優先度 | P1 |
| 規模 | M |
| 依存 | GE13 |
| 後続 | – |
| 関連 | [GE13](GE13-share-compiler-builds-across-ci-jobs.md), [GE15](GE15-windows-send-file-waits-for-the-reader.md), [G49](G49-vscode-ci-toolchain-cache-and-fastpath.md) |
| 状態 | done |
| 起票 | 2026-12-28（GE13 の「移行後の測定」に残った最長の経路の解決。HEAD `dc923934a`） |
| 承認 | 承認済み（2026-12-28、利用者が残っている課題の解決と `main` へのマージを依頼）。CI の構成だけを変え、コンパイラ・標準ライブラリ・言語仕様は変えない |
| 改善する劣位 | GE13 の後も、`windows.yml` は win32-x64 の Rust テストの 3 スライス（2,985〜3,120 秒）、`vscode.yml` は PR で win32-x64 のパッケージ（3,652 秒）が全体の時間を決めていた |
| 手本にする既存実装 | `.github/workflows/ci.yml` の `rust (unit)`（GE13）、`.github/workflows/windows-host.yml` の `compiler`（GE13） |
| 主な影響ファイル | `.github/workflows/windows.yml`, `.github/workflows/windows-host.yml`, `.github/workflows/vscode.yml`, `.github/actions/windows-llvm/action.yml`（新規）, `.github/actions/windows-bundle-checks/action.yml`（新規）, `.github/actions/windows-msvc/action.yml`, `scripts/repo-kb/train.mjs`, `tests/platforms.mjs`, `tests/repo_kb.mjs` |
| 計測対象 | `gh run view <run> --json jobs` によるワークフローごとの所要時間 |

## 実装者向け早見

- 範囲: Windows の CI のジョブ構成。テスト・検査は 1 件も減らさない。
- 最初に読む: `.github/workflows/windows-host.yml` の先頭のコメント。

## 目的

`windows.yml` と、PR の `vscode.yml` の所要時間を決めている win32-x64 のジョブを短くする。

## 着手条件と停止条件

### 着手条件
- 対象のジョブのステップごとの時間と、テストごとの時間を取得済みであること。

### 停止条件
- 移行前に実行していたテスト・検査のうち、移行後に実行しないものが 1 件でもある場合は、変更を中止する。

## 現状と計測

| ジョブ | 時間 | 内訳 |
| --- | --- | --- |
| win32-x64 の Rust テストの 3 スライス | 36〜53 分 | テストバイナリのビルド 12.5〜16 分、実行 23〜35 分 |
| win32-arm64 の Rust テストの 2 スライス | 39〜44 分 | – |
| win32-arm64 の `gate` | 44 分 | release コンパイラのビルド 約 17 分を含む |
| win32-x64 の VS Code のパッケージ（PR） | 61 分 | release コンパイラ 1,082 秒、同梱 MinGW の Net 508 秒、MSVC の Net 374 秒、GUI 143 秒、OS API 75 秒、`fast-backend` の clippy 85 秒 |

- 単体テスト（`--lib`）は、ルートクレートを `cfg(test)` でもう 1 回コンパイルする。win32-x64 では約 7 分で、全スライスがこのコンパイルを待っていた。
- `--features fast-backend` の clippy は、PB37 から既定の feature なので、`ci.yml` と `windows.yml` の clippy と同じ入力だった。
- Net の 2 つのステップの大半は `Net.send_file` の待ちで、[GE15](GE15-windows-send-file-waits-for-the-reader.md) で直した。

### 採用しなかった案

| 案 | 測定 |
| --- | --- |
| テストのビルドを `opt-level = 2` にする | macOS でビルドが 239 秒から 415 秒に延び、テストの CPU 時間は 1,042 秒から 994 秒にしか減らなかった。win32-x64 の統合テストのビルドも 614 秒から 818 秒に延びた |
| テストの `TEMP` を D: に置く | win32-x64 の同じ 659 件が 956 秒から 950 秒になっただけで、測定の誤差の範囲だった |
| Windows のテストバイナリを 1 回だけビルドしてスライスで共有する | `windows-11-arm` の作業ディレクトリが C: の場合と D: の場合があり、テストはコンパイル時のパスを持つので、別のランナーでは動かないことがある |

### 移行後の測定

`windows.yml` は、移行前が `main` の 52193093243、移行後が試行の 52212010170 の値である。

| 対象 | 移行前 | 移行後 |
| --- | --- | --- |
| `windows.yml` の所要時間 | 51.6 分 | 34.8 分 |
| `windows.yml` のジョブ時間の合計 | 309 分 | 332 分 |
| win32-x64 の Rust テストの最長のジョブ | 51.5 分 | 34.7 分（スライス 1/4） |
| win32-arm64 の Rust テストの最長のジョブ | 41.7 分 | 33.5 分（スライス 2/2） |
| win32-x64 の `net_api::e26_send_file_sends_ranges_without_allocating`（GE15） | 217 秒 | 13.6 秒 |
| 同梱 MinGW の `tests/net.mjs` の `portable`（win32-x64、GE15） | 約 276 秒 | 36 秒 |

- Rust テストは、両方のホストで移行前と同じだった（win32-x64 5,272 件、win32-arm64 5,251 件）。ログのテスト名を 1 件ずつ照合した。
- `vscode.yml` の win32-x64 のパッケージは、移したステップと重複した clippy を除くと、PR で 3,652 秒から 2,467 秒になる計算である。
- ジョブ時間の合計が増えたのは、`vscode.yml` から移した `bundle`（2 ホストで 18 分）と、ジョブを分けて増えた準備とビルドの時間のためである。

## 変えてはいけない意味

- 実行するテスト・検査の集合。
- 公開する配布物（`vsc-v*` タグと手動実行）が、公開の前に Windows の Net・GUI・OS API の検査を通ること。

## 仕様

### 後続に提供するインターフェース
- `.github/actions/windows-llvm`（入力 `installer`・`checksum`・`export`、出力 `prefix`）: 固定した LLVM の installer をキャッシュから復元するか取得し、インストールする。`export` が `true` のときだけ `LLVM_PREFIX` を設定する。
- `.github/actions/windows-bundle-checks`（入力 `toolchain`・`msvc`）: 同梱ツールチェーンでビルドしたプログラムの Net・GUI・OS API を検査する。
- `windows-host.yml` の入力 `tests`: `unit` と、統合テストの全スライス `K/N` の JSON の配列。

## 設計

1. **Rust テスト**: 単体テストを `tests (unit)` に分け、統合テスト（`--bins --test '*'`）を win32-x64 は 4 つ、win32-arm64 は 2 つのスライスにする。
2. **検査の後半**: `gate` の数値の変換以降のステップを `suites` へ移す。win32-arm64 の release コンパイラも `compiler` ジョブでビルドし、`gate`・`suites`・`bundle` が共有する。
3. **同梱ツールチェーンの検査**: `vscode.yml` の Windows のステップを `windows.yml` の `bundle` ジョブへ移す。`vsc-v*` タグと手動実行は `vscode.yml` だけを起動し、その配布物が公開されうるので、`vscode.yml` でも同じ検査を実行する。
4. **重複**: `vscode.yml` の `--features fast-backend` の clippy を削る。

## 実装手順

1. **変更**: `.github/actions/windows-llvm/`・`.github/actions/windows-bundle-checks/`、3 つのワークフロー。**確認**: `actionlint`、`node tests/platforms.mjs`。
2. **変更**: `scripts/repo-kb/train.mjs`。**確認**: `node --test tests/repo_kb.mjs`。
3. **確認**: `gh workflow run windows.yml --ref <branch>` で、テストの件数を移行前と照合する。

## テスト計画

- `tests/platforms.mjs`: `windows-host.yml` が単体テストと統合テストの両方のコマンドを持ち、両方のホストが `unit` と全スライス `1/N`〜`N/N` を指定していること。
- `tests/repo_kb.mjs`: 新しい 2 つの action の変更に、必要な `ci:*` ラベルが付くこと。
- 試行と PR で、`cargo nextest` が報告する件数の合計が移行前と一致すること。

## ドキュメント

- 言語仕様とコンパイラの動作は変わらない。
- `README.md`、`.github/instructions/ci.instructions.md`（`.agents/` の写しも）、`docs/architecture/02-build-cache-and-platform.md`、`vsc/Publishing.md` を更新する。

## 受け入れ条件

- [x] Rust テストの件数の合計が、両方のホストで移行前と一致すること。
- [x] `vscode.yml` から移したステップが、同じコマンドで `windows.yml` の `bundle` で実行されること。
- [x] `ci:full` を付けた PR で、5 ホストの全ジョブが通ること。

## 落とし穴

- `LLVM_PREFIX` を設定すると、テストは「すべてのツールがある」と解釈し、スキップするはずの検査を失敗にする。`tests/codegen_units.mjs` の object の検査は Windows では動かないので、`gate`・`suites`・`tests`・`fast` では設定しない（`export: 'false'`）。試行では、共通化でこの変数が設定され、win32-arm64 の `suites` が失敗した。
- `vscode.yml` だけを起動するラベル `ci:vscode` の PR では、Windows の Net・GUI・OS API の検査は動かない。`src/runtime/` と `scripts/toolchain/` の変更には `ci:full` を付ける。
- 展開した直後の同梱ツールチェーンでの最初のビルドは、Windows で 43〜138 秒かかる。検査のステップの時間を比べるときは、最初のステップに含まれるこの時間を除く。

## 対象外

- macOS のランナー数（アカウントで同時に 5 つ）を増やすこと。
- 展開した直後の最初のビルドの短縮。

## 決定事項

- **D1**: PR の `vscode.yml` は、`windows.yml` と同じコンパイラで行う検査を持たない。`ci:full` の PR では両方が動くので、検査の集合は変わらない。

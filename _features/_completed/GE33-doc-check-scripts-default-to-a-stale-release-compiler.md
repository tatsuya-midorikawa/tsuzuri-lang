# GE33: `TSUZURI_BIN` を指定しない文書検査スクリプト（`gen-docs.mjs` など 5 本）が、古い `target/release/tsuzuri` を使って原因の分かりにくい失敗になる

| 項目 | 内容 |
| --- | --- |
| ID | GE33 |
| 分類 | 開発ツール（検査スクリプトの既定のコンパイラ。README と AGENTS.md の T2 の手順どおりに実行すると、ソースより古い release バイナリが使われる場合がある） |
| 優先度 | P3（コンパイラと生成物は正しい。開発者とエージェントが、自分の変更と関係のない 950 件以上のエラーの調査に時間を使う） |
| 規模 | S |
| 依存 | ([GE32](GE32-mcp-check-perf-and-stack-escape-arguments-and-workflow-guide.md)) |
| 後続 | [PW46](../../_perfs/_completed/PW46-wave46-mcp-perf-warnings-doc-script-compiler-selection-and-local-test-compat.md) |
| 親 | [PW46](../../_perfs/_completed/PW46-wave46-mcp-perf-warnings-doc-script-compiler-selection-and-local-test-compat.md) |
| 関連 | [GE20](GE20-quadratic-accumulation-warnings-and-fp-perf-guides.md)（作業中に検出したチケット）・[AGENTS.md](../../AGENTS.md)（Verification の T2） |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。GE20 の実装報告の起票候補 3） |
| 承認 | 不要（開発用スクリプトの既定値と、失敗時のメッセージの変更。`TSUZURI_BIN` と `--bin` を指定した実行の動作は変えない） |
| 主な影響ファイル | `scripts/gen-docs.mjs`, `scripts/check-cli-docs.mjs`, `scripts/check-docs.mjs`, `scripts/check-guide.mjs`, `scripts/conformance.mjs`, `tests/gen_docs.mjs`, `tests/check_cli_docs.mjs`, `README.md`, `AGENTS.md` |

## 実装者向け早見

- `scripts/gen-docs.mjs`・`check-cli-docs.mjs`・`check-docs.mjs`・`check-guide.mjs`・`conformance.mjs` の 5 本は、`TSUZURI_BIN`（または `--bin`）を指定しないと `target/release/tsuzuri` を使います。
- README と AGENTS.md の T2 は、`cargo build` で作った dev バイナリ（`target/debug/tsuzuri`）で Node スイートを実行する手順です。同じ行にある `node scripts/gen-docs.mjs --check` と `node scripts/check-cli-docs.mjs` には `TSUZURI_BIN` の記載がありません。
- 何日も前にビルドした release バイナリが残っている作業ツリーでは、現在の `std/` をそのバイナリで処理することになり、`std/` のファイルに対する `E0002` が大量に報告されます。メッセージからは、コンパイラが古いことが分かりません。
- `scripts/check-pr-ready.mjs` と `docs.yml` は `TSUZURI_BIN` に dev バイナリを渡すので、この問題は起こりません。直接実行したときだけ起こります。

## 目的

1. T2 の手順どおりに検査スクリプトを直接実行したときに、ソースと合わないコンパイラが黙って使われないようにする。
2. コンパイラが古いことが原因の失敗を、メッセージから判断できるようにする。

## 現状と計測

- 再現（GE20 の実装報告）: レーンの作業ツリーで `node scripts/gen-docs.mjs --check` を `TSUZURI_BIN` なしで実行すると、12 月 28 日にビルドした release バイナリが使われ、「tsuzuri doc std failed: std/BufIo.tz:121:5: error[E0002] …（950 件以上）」で終了する。`TSUZURI_BIN=target/debug/tsuzuri node scripts/gen-docs.mjs --check` は、同じ作業ツリーで最後まで実行され、生成物のずれ（stale 3 件。統合時に再生成する分）だけを報告した。
- 既定値の定義:
  - `scripts/gen-docs.mjs` の `main`: `bin: process.env.TSUZURI_BIN ?? join(root, 'target/release/tsuzuri')`。バイナリがないときは「gen-docs: compiler not found: …」で終了コード 2 になる。
  - `scripts/check-cli-docs.mjs` の `main`: `process.env.TSUZURI_BIN ?? join(root, 'target/release/tsuzuri')`。
  - `scripts/check-docs.mjs`・`scripts/check-guide.mjs`・`scripts/conformance.mjs`: 同じ式で `target/release/tsuzuri` を既定にする。
- `TSUZURI_BIN` を渡している呼び出し元:
  - `scripts/check-pr-ready.mjs`: `TSUZURI_BIN` が未設定のときは `target/debug/tsuzuri` を渡す。
  - `.github/workflows/docs.yml`: `TSUZURI_BIN: target/debug/tsuzuri` を設定する。
- 手順書の記載:
  - README の T2 の行: 「下表の該当 E2E スイート（`cargo build` で生成した `target/debug/tsuzuri` を使用）、`node scripts/gen-docs.mjs --check`、`node scripts/check-cli-docs.mjs`」。
  - AGENTS.md: 「The dev profile is `opt-level = 1` (`Cargo.toml`), so the Rust tests and the dev binary are fast enough: build `--release` for a performance claim or a suite that needs it, not before every suite.」
  - README の「AI 向けガイド」の行は、`TSUZURI_BIN=target/debug/tsuzuri node scripts/check-guide.mjs` と `TSUZURI_BIN` を明記している。
- 5 本のスクリプトに共通の、コンパイラのパスを決める関数はない。各スクリプトが同じ式を持つ。

## 変えてはいけない意味

- `TSUZURI_BIN` または `--bin`（位置引数でコンパイラを受け取るスクリプトは位置引数）を指定した実行の動作を変えない。CI（`docs.yml`、`ci.yml`）と `check-pr-ready.mjs` が使うコンパイラを変えない。
- 生成ブロックの内容と、`--check` の判定（stale の件数）を変えない。
- 検査スクリプトが、コンパイラを自動でビルドしない（`cargo` を起動しない）。ビルドは開発者と `check-pr-ready.mjs` の役割のままにする。

## 進め方

### Phase 1: 既定のコンパイラの決定を 1 つの関数にまとめる
- 5 本が持つ同じ式を、共通のモジュールの 1 つの関数に置き換える（各スクリプトの式は同じ変更で削除する）。
- `TSUZURI_BIN` も `--bin` もないときの既定を決める。候補は次の 2 つである。
  - `target/debug/tsuzuri` と `target/release/tsuzuri` のうち、更新時刻が新しい方を使い、使ったパスを 1 行で出力する。
  - 既定を持たず、「`TSUZURI_BIN` を指定してください」と表示して終了コード 2 にする。
- どちらの案でも、README と AGENTS.md の T2 の行に、検査スクリプトが使うコンパイラの決まり方を 1 文で記載する。

### Phase 2: 古いコンパイラの検出
- 選んだコンパイラの更新時刻が、`src/`・`crates/`・`std/` の最新の更新時刻より古い場合に、コンパイラのパスと更新日時を含む警告を 1 行出力する（`TSUZURI_BIN` を指定した場合も出力する。終了コードは変えない）。
- `tsuzuri doc std` などのコンパイラの実行が失敗したときのメッセージに、使ったコンパイラのパスを含める。

## テスト計画

- `node tests/gen_docs.mjs`
- `node tests/check_cli_docs.mjs`
- `node tests/check_pr_ready.mjs`
- `node scripts/gen-docs.mjs --check`・`node scripts/check-cli-docs.mjs`（`TSUZURI_BIN` を指定した場合と指定しない場合）
- `node scripts/check-pr-ready.mjs`

## 受け入れ条件

- [x] `target/release/tsuzuri` が `target/debug/tsuzuri` より古い作業ツリーで、`TSUZURI_BIN` を指定せずに `node scripts/gen-docs.mjs --check` を実行すると、古い release バイナリで `std/` を処理した結果のエラーにならない（新しい方のバイナリが使われるか、`TSUZURI_BIN` を指定するよう求めるメッセージで終了する）。
- [x] 5 本のスクリプトが、同じ 1 つの関数で既定のコンパイラを決める。`rg "target/release/tsuzuri" scripts/gen-docs.mjs scripts/check-cli-docs.mjs scripts/check-docs.mjs scripts/check-guide.mjs scripts/conformance.mjs` が、既定値の式を返さない。
- [x] コンパイラがソースより古いときの警告と、コンパイラの実行が失敗したときのメッセージに、コンパイラのパスが含まれることを、`tests/gen_docs.mjs` のテストが検査する（一時ディレクトリに置いた、更新時刻の古いスタブのコンパイラを使う）。
- [x] `TSUZURI_BIN` または `--bin` を指定した実行の出力と終了コードが、古いコンパイラの警告の 1 行を除いて、変更の前後で一致する。
- [x] README と AGENTS.md の T2 の記載が、スクリプトの動作と一致する。`node scripts/check-pr-ready.mjs` が通過する。

## 実装と検証（2027-01-02）

### 実装内容
- **Phase 1 (`scripts/compiler-bin.mjs` と 5 本のスクリプト共通化)**:
  - `scripts/compiler-bin.mjs` を新設し、`resolveCompilerBin`・`warnIfCompilerStale`・`newestSourceMtime` を実装した。
  - `explicit`（`--bin`・位置引数）または `TSUZURI_BIN` が指定されたときは、そのまま使用して自動選択ログを出力しない。どちらも未指定のときは `target/debug/tsuzuri` と `target/release/tsuzuri`（Windows は `.exe`）のうち存在し更新時刻（`mtimeMs`）が新しい方を選び、選択したパスを標準エラーへ 1 行出力する。両方とも存在しない場合は両パスを含むメッセージを出して終了コード 2 で終了し、`cargo` は起動しない。
  - `scripts/gen-docs.mjs`・`scripts/check-cli-docs.mjs`・`scripts/check-docs.mjs`・`scripts/check-guide.mjs`・`scripts/conformance.mjs` の 5 本すべてから `target/release/tsuzuri` の固定式を削除し、`resolveCompilerBin` へ統一した。
- **Phase 2（古いコンパイラの警告と失敗メッセージへのパス付与）**:
  - 選んだコンパイラの `mtimeMs` が `Cargo.toml` および `src/`・`crates/`・`std/` 配下のソース（`Cargo.toml`, `.rs`, `.c`, `.h`, `.ll`, `.tz`, `.tc`, `.tt`, `.part`）の最新 `mtimeMs` より古い場合、コンパイラのパスとタイムスタンプを含む警告を標準エラーへ 1 行出力する（終了コードは変更しない）。
  - 5 本のスクリプト内のコンパイラ実行エラーメッセージすべてに、実行したコンパイラのパスを含めた。
- **文書・テスト**:
  - `README.md` と `AGENTS.md` の T2 の行に、文書・適合性検査スクリプトのコンパイラ決定規則と古いバイナリ警告の動作を追記した。
  - `tests/gen_docs.mjs` に `resolveCompilerBin` の選択・不在エラー・古いバイナリ警告の単体テストと、古いタイムスタンプのスタブコンパイラを使った `gen-docs.mjs` の警告・失敗メッセージ・成功終了コード維持テストを追加した。`tests/check_cli_docs.mjs` でも失敗メッセージにコンパイラパスが含まれることを検証した。

### 検証コマンドと結果
- `grep -n "target/release/tsuzuri" scripts/gen-docs.mjs scripts/check-cli-docs.mjs scripts/check-docs.mjs scripts/check-guide.mjs scripts/conformance.mjs`: 0 件
- `node tests/gen_docs.mjs`: 24 passed, 0 failed
- `node tests/check_cli_docs.mjs`: 12 passed, 0 failed
- `node tests/check_pr_ready.mjs`: 10 passed, 0 failed
- `TSUZURI_BIN=target/debug/tsuzuri node scripts/check-cli-docs.mjs`: `4 checks, 0 failed`（自動選択ログなし）
- `node scripts/check-cli-docs.mjs`（`TSUZURI_BIN` 省略、`target/release/tsuzuri` より新しい `target/debug/tsuzuri` が存在する環境）: `check-cli-docs: using compiler .../target/debug/tsuzuri` が出力され、`4 checks, 0 failed`
- `node scripts/check-guide.mjs`・`node scripts/conformance.mjs --list --area OWN`・`node scripts/check-docs.mjs _docs/stability.md`: すべて通過

### 変更したファイル
- `scripts/compiler-bin.mjs`（新規）
- `scripts/gen-docs.mjs`
- `scripts/check-cli-docs.mjs`
- `scripts/check-docs.mjs`
- `scripts/check-guide.mjs`
- `scripts/conformance.mjs`
- `tests/gen_docs.mjs`
- `tests/check_cli_docs.mjs`
- `README.md`
- `AGENTS.md`
- `_features/_completed/GE33-doc-check-scripts-default-to-a-stale-release-compiler.md`（移動・更新）
- `_features/_completed/GE36-local-node-suites-fail-on-node-26-and-old-python.md`（`GE33` への相対リンクを完了後の場所へ更新）

### 文書更新
- 開発ツールおよびリポジトリ内検証手順（`README.md`・`AGENTS.md`）の変更であり、利用者向け言語仕様および `tsuzuri-docs` の更新は不要である。

---
name: compiler-release
description: "Build, verify, and publish a release of the latest compiled Tsuzuri compiler and self-contained CLI toolchain archives on GitHub Releases. Use for コンパイラの GitHub Releases 作成・公開・リリース、vYYYY.MM.DD+stable.N タグ作成、5 環境（darwin-arm64 / linux-arm64 / linux-x64 / win32-arm64 / win32-x64）の PGO 付き自己完結ツールチェーン配布物（.tar.gz / .zip / .sha256 / SHA256SUMS）の検証と公開。Covers automatic build-date versioning, tagged 5-host PGO CI artifacts, SHA-256 and manifest verification, release notes generation, gh release create, partial-upload recovery, and post-release verification."
argument-hint: "[prepare-only] [version]"
---

# Tsuzuri コンパイラの GitHub Releases 作成・公開

対象リポジトリは `tatsuya-midorikawa/tsuzuri-lang` である。公開先は [GitHub Releases](https://github.com/tatsuya-midorikawa/tsuzuri-lang/releases) であり、5 環境向けの PGO 適用済み自己完結ツールチェーンアーカイブと SHA-256 チェックサム一式を配布する。

## 実行範囲と禁止事項

- **GitHub Releases への公開は、利用者が明確に公開・リリース作成を依頼した場合だけ実行する。** バージョン更新のみ、準備のみ、手順説明、スキル作成・変更の依頼では公開しない。`gh auth status` が認証済みであることは公開の許可ではない。
- `prepare-only` 指定時は GitHub Releases の作成・編集、リリースタグ `v*` の push、PR のマージを実行しない。CI ビルドの事前確認まで明示的に依頼された場合のみ、ブランチを対象にした `workflow_dispatch`（または PR の `ci:vscode` ラベル）を使用し、公開の許可が出るまで `v*` タグは作成しない。
- **ビルド日ベースの自動バージョニング（`YYYY.MM.DD+stable.N`、リリースタグ `vYYYY.MM.DD+stable.N`）を行う。** 先頭ゼロなしの 10 進数で `N` は 1 始まりとする（例: 2026-12-31 の初回は `2026.12.31+stable.1`・タグ `v2026.12.31+stable.1`、同日 2 回目は `2026.12.31+stable.2`）。バージョン引数が省略された場合は同梱チェッカーの `next-version` で自動採番する。VS Code 拡張との同梱版不整合を防ぐため、`vsc/package.json`・`vsc/package-lock.json`・`vsc/CHANGELOG.md` も同じ日付と連番の `YYYY.MMDD.N` へ同時更新する。有効な `YYYY.MM.DD+stable.N`（または `vYYYY.MM.DD+stable.N`）が明示指定された場合は検証したうえでその版を使用する。中断したリリースの再開時は既存のリリースブランチ・PR・タグ・Draft Release を調べ、進行中の同一バージョンを再開して再インクリメントしない。pre-release は別の明示的な依頼がある場合のみ対象とする。
- 対応プラットフォームは `darwin-arm64`、`linux-arm64`、`linux-x64`、`win32-arm64`、`win32-x64` の 5 環境のみである。Intel Mac（`darwin-x64`）や 32-bit 環境の配布物は作成しない。
- **配布するアーカイブは必ずタグ CI で最新ソースから PGO 付きでビルドした成果物だけを使用する。** 開発機ローカルで作成したアーカイブは配布しない（macOS の Homebrew LLVM がビルド機の OS バージョンを最小要件 `minos` に記録するため）。また `target/vsc-prebuilt` などのキャッシュ済みバイナリもタグリリースには使用しない（`v[1-9]*` タグの CI はキャッシュをスキップして 5 環境すべてを PGO 付き、Windows は `+crt-static` 付きでソースからビルドする）。
- GitHub Release に添付するアセットは、5 環境の自己完結ツールチェーンアーカイブ（POSIX 3 環境は `.tar.gz`、Windows 2 環境は `.zip`）、各アーカイブの `.sha256` 5 ファイル、および一括照合用の `SHA256SUMS` の **計 11 ファイル** とする。VSIX パッケージ（`tsuzuri-<HOST>` artifact）をコンパイラの GitHub Release に混ぜない。
- 公開済みリリースやアセットの上書き（`gh release upload --clobber`）、既存タグの削除や付け替え（`git tag -f`・`git push --force`）、ブランチ保護の管理者バイパスを実行しない。既に push した `v<COMPILER_VERSION>` タグの CI が公開前に失敗した場合は、タグを付け替えず原因を修正したうえで `next-version` により次の連番 `YYYY.MM.DD+stable.(N+1)` を採番し、新しいタグを作成する。
- **スキルを更新するときは `.claude/skills/compiler-release/`・`.agents/skills/compiler-release/`・`.github/skills/compiler-release/` の 3 箇所を常にバイト単位で同一内容に保つ。**
- アクセストークンや秘密情報をチャット、コマンド引数、ファイル、Git、ログへ出力しない。
- CI（`.github/workflows/vscode.yml`）は `permissions: contents: read` で動作し、自動公開は行われない。公開操作は、11 個の検証済みアセットと既存タグを明示する `gh release create --verify-tag` の段階だけで実行する。

## 最初に読むもの

[作業規約](../../../AGENTS.md)、[CI とツールチェーン配布の規約](../../../.github/instructions/ci.instructions.md)、[安定性と互換性の方針](../../../_docs/stability.md)、[CLI 配布物の構成](../../../vsc/Publishing.md)、[Tsuzuri IDE ワークフロー](../../../.github/workflows/vscode.yml) を確認する。手順やワークフロー定義が変更されていた場合は、過去の run ID や古い成果物を流用せず、現在の契約と照合する。

以下のコマンドはすべてリポジトリのルートから実行する。`COMPILER_VERSION`、`TAG`、`SOURCE_SHA`、`RUN_ID`、`HOST` などは、そのリリースについて検証した値へ置換する。シェルの変数はツール呼び出しをまたいで保持されないため、呼び出しごとに設定するかリテラルを使用する。重いローカル処理は `node scripts/slot.mjs --` で実行する。

## 1. 事前確認と自動バージョニング

1. `git status --short --branch` で作業ツリーの状態を確認する。利用者の既存変更を巻き戻したり、無関係な変更をコミットしたりしない。リリース元が不明な場合や未コミット変更と衝突する場合は作業を止めて利用者に確認する。
2. `main` ブランチの最新 CI（`gh run list --branch main --workflow ci.yml --limit 1`）を基準として確認する。`Cargo.toml` の `version`、`vsc/package.json` の `version`、既存の `v*` タグ、および `gh release list --limit 20` の公開状態を確認する。
3. 既存のリリースブランチ・PR・`v*` タグ・Draft Release の有無を調べ、次の 3 状態を区別する。
   - **新規リリース（バージョン未指定）**: 同梱チェッカーで未使用の次期コンパイラ版（`YYYY.MM.DD+stable.N`）を自動算出する。
   - **同一コミットの同日公開（`vscode-publish` 完了直後など）**: `origin/main` 先頭の `Cargo.toml` が既に当日の対象版 `YYYY.MM.DD+stable.N` に更新済みであり、かつ `v<COMPILER_VERSION>` の GitHub Release が未作成である場合は、`check-version` で整合を確認したうえで再インクリメントせずに第 3 節へ進むことができる。
   - **中断した公開の再開**: タグ CI 実行中または Draft Release 作成済みの同一版がある場合は、再インクリメントせず該当ステップから再開する。

```sh
node .claude/skills/compiler-release/scripts/verify-compiler-release.mjs next-version
```

`next-version` はローカルと `origin` の `v*` タグ（`vYYYY.MM.DD+stable.N` および `vsc-vYYYY.MMDD.N`）、現行 `Cargo.toml`・`vsc/package.json`、GitHub Releases 一覧を読み取り専用で照会し、未使用の `compilerVersion`、`tag`、`extensionVersion`、`date` を JSON で返す。

4. **公開まで実行する場合だけ**、`gh auth status` で GitHub CLI の認証状態を確認する。未認証の場合は利用者自身による `gh auth login` の実行を依頼し、チャット上でトークンを受け取らない。`prepare-only` やバージョン更新のみの依頼では公開認証を要求しない。

## 2. バージョン更新とローカル検証

対象版への更新コミットがまだ `origin/main` に存在しない場合は、以下の手順でバージョン更新 PR を作成して検証する。

1. `git fetch origin main` を実行し、`origin/main` から専用ブランチ `release/compiler-<COMPILER_VERSION>` を作成する。`main` へ直接コミット・push しない。
2. 前回のリリースタグからの差分（`git log <PREV_TAG>..HEAD -- src/ crates/ std/ _docs/language/ benchmarks/algorithm/`）を確認する。GitHub Pages 紹介ページ（`_pages/`）の既存の見出しや本文全体は書き換えず、手動編集は次の 2 ケースのピンポイント修正に限定する（バージョン・ベンチマーク数値・標準ライブラリ数・AI コスト値は次項の `set-version` / `sync-pages` で自動反映される）。
   - 構文・標準ライブラリ API・公式コーディングルールが大幅に変更され、掲載中のサンプルコードが現行仕様に合わなくなった場合: 該当サンプルコード（およびそのコード行を直接説明している箇所のみ）を更新し、`./target/debug/tsuzuri check` と `./target/debug/tsuzuri fmt --check` で検証する。
   - `benchmarks/algorithm/` に新しいアルゴリズムベンチマークスイートが追加された場合: `PAGES_ALGORITHM_SUITES` および `_pages/` のアルゴリズム比較タブ・抜粋コード・1 行概要に該当スイートのみを追加する（外部ライブラリは追加しない）。
3. 同梱チェッカーでワークスペース 4 クレートの `Cargo.toml`・`Cargo.lock`、`vsc/package.json`・`vsc/package-lock.json`・`vsc/CHANGELOG.md`、現行版を記載するドキュメント（`README.md`・`_docs/language/01-overview-and-declarations.md`・`_docs/language.md`・`_docs/stability.md`）、KG ゴールデンマニフェスト（`tests/golden/kg/shop/manifest.json`）、および GitHub Pages 紹介ページ（`_pages/spec-data.js`・`_pages/index.html` のバージョン・ダウンロード URL・ライブ言語仕様メトリクス・アルゴリズムベンチマーク比較値 `benchmarks/results.md`・Knowledge Graph AI コスト計測値 `_docs/ai-cost.md`・5 言語翻訳整合）を一括同期して検証する。

```sh
node .claude/skills/compiler-release/scripts/verify-compiler-release.mjs set-version "${COMPILER_VERSION:?}"
node .claude/skills/compiler-release/scripts/verify-compiler-release.mjs check-version "$COMPILER_VERSION"
node .claude/skills/compiler-release/scripts/verify-compiler-release.mjs check-pages "$COMPILER_VERSION"
```

4. `git diff --stat` と `git diff` でバージョン記載箇所と `_pages/` の仕様データが意図どおり更新されていることを確認する。別リポジトリ `tsuzuri-docs` の現行版の記載も同じコンパイラ版へ更新し、変更ページを `TSUZURI_BIN=<path/to/tsuzuri> TSUZURI_REPO=<path/to/tsuzuri-lang> node scripts/check-docs.mjs <changed pages>` で検証する（過去の履歴の版は書き換えない）。
5. 作業規約の T2 検証および PR 前ゲートを実行する。`Cargo.toml` とドキュメントを更新するため、以下をすべて通過させる。

```sh
node scripts/slot.mjs -- cargo clippy --locked --workspace --all-targets -- -D warnings
node scripts/slot.mjs -- cargo nextest run --locked --workspace
node scripts/slot.mjs -- cargo build --locked
node tests/e2e.mjs target/debug/tsuzuri
TSUZURI_BIN="$PWD/target/debug/tsuzuri" node scripts/gen-docs.mjs --check
TSUZURI_BIN="$PWD/target/debug/tsuzuri" node scripts/check-cli-docs.mjs
node tests/platforms.mjs
node scripts/check-pr-ready.mjs
```

6. 変更を `release/compiler-<COMPILER_VERSION>` ブランチにコミットする。PR レビュー反復中のコミットには `[skip ci]` を使用し、レビュー収束後のトリガーコミット・PR タイトル・PR 本文には **`[skip ci]` を残さない**（`main` のマージコミットやタグ対象コミットに `[skip ci]` が含まれると GitHub Actions の push / tag ワークフローがスキップされる。G54）。
7. `prepare-only` の場合はこの節（PR 作成前のローカル検証完了、または明示依頼があった場合のブランチ検証まで）で停止する。公開まで進める場合は PR の CI 通過後に通常の squash マージ（`gh pr merge <number> --squash`）で `main` に反映し、`git fetch origin main` でマージコミットの 40 桁 SHA（`SOURCE_SHA`）を取得する。OS・ツールチェーン・バンドル処理のコード変更を含むリリースでは、不変の `v*` タグを作成する前に PR の `ci:vscode`（または `ci:full`）で 5 環境ビルドが通ることを先に確認する。

## 3. リリースタグの作成と 5 環境の PGO 付き CI ビルド

1. タグ `v<COMPILER_VERSION>` がローカルと `origin` の双方にまだ存在しないことを確認する。また、`SOURCE_SHA` で `check-version` が通り、コミットメッセージに `[skip ci]` や `[ci skip]` が含まれていないことを確認する。

```sh
COMPILER_VERSION="${COMPILER_VERSION:?}"
TAG="v$COMPILER_VERSION"
SOURCE_SHA="$(git rev-parse origin/main)"
git log -1 --format=%B "$SOURCE_SHA"
git checkout --detach "$SOURCE_SHA"
node .claude/skills/compiler-release/scripts/verify-compiler-release.mjs check-version "$COMPILER_VERSION"
```

2. 注釈付きタグ `v<COMPILER_VERSION>` を `SOURCE_SHA` に作成して `origin` へ push する。

```sh
git tag -a "v${COMPILER_VERSION:?}" "${SOURCE_SHA:?}" -m "Tsuzuri compiler $COMPILER_VERSION"
git push origin "refs/tags/v$COMPILER_VERSION"
```

3. `v<COMPILER_VERSION>` タグの push により起動した `.github/workflows/vscode.yml` の run を特定する。`event == "push"` かつ `headSha == SOURCE_SHA` であることを照合し、別ブランチや PR の実行結果と混同しない。

```sh
gh run list --workflow vscode.yml --branch "v${COMPILER_VERSION:?}" --json databaseId,event,headSha,status,conclusion
gh run watch "${RUN_ID:?}" --exit-status
```

4. **5 環境すべてのジョブが `success`** であり、`Standalone archive smoke` および Windows の `Windows bundle checks, for a release` を通過したことを確認する。失敗したジョブが 1 つでもある場合は公開を中止し、`gh run view "$RUN_ID" --log-failed` で原因を調査する。

## 4. CI 成果物の取得・ダイジェスト照合・一括検証

取得対象の artifact 名は **`tsuzuri-cli-<HOST>` の 5 つ** である（VSIX 用の `tsuzuri-<HOST>` ではない）。

1. 対象 `RUN_ID` の artifact 一覧から `tsuzuri-cli-darwin-arm64`、`tsuzuri-cli-linux-arm64`、`tsuzuri-cli-linux-x64`、`tsuzuri-cli-win32-arm64`、`tsuzuri-cli-win32-x64` の 5 件の `id`・`name`・`digest`（`sha256:...`）・`expired` を取得する。

```sh
gh api "repos/tatsuya-midorikawa/tsuzuri-lang/actions/runs/${RUN_ID:?}/artifacts" \
  --jq '.artifacts[] | select(.name | startswith("tsuzuri-cli-")) | {id, name, size_in_bytes, digest, expired}'
```

2. 一時保存先 `target/scratch/compiler-release-<COMPILER_VERSION>/zips/` と配布用ディレクトリ `target/dist/compiler-<COMPILER_VERSION>/` を空の状態で用意し、各 artifact ZIP を `gh api .../actions/artifacts/<ARTIFACT_ID>/zip` のリダイレクトで保存する（バイナリを標準出力やチャットへ流さない）。
3. **展開前に必ず各 artifact ZIP 全体の SHA-256 を GitHub API の `digest` と照合し、内部エントリが平坦な 2 ファイル（アーカイブ本体と `.sha256`）だけで危険なパスを含まないことを検証する。**

```sh
node .claude/skills/compiler-release/scripts/verify-compiler-release.mjs artifact-zip \
  "$ZIP_FILE" "$ARTIFACT_DIGEST" "$EXPECTED_ARCHIVE_NAME"
```

4. 検証を通過した 5 つの artifact ZIP を `target/dist/compiler-<COMPILER_VERSION>/` へ既存ファイルの上書きなしで展開し、`bundle-dir --write-sha256sums --execute-host` で 5 環境すべてのアーカイブ内部（全収録ファイルの SHA-256 と `manifest.json` の `id` 再計算、コンパイラ版の一致、必須ツールと実行権限、`codelldb.vsix` 非混入、事前ビルド済みランタイムオブジェクトへのステージングパス非混入、ライセンス一式、および実行ホスト一致時の `tsuzuri --version` / `tsuzuri toolchain info` 起動確認）を検証して `SHA256SUMS` を生成する。

```sh
node .claude/skills/compiler-release/scripts/verify-compiler-release.mjs bundle-dir \
  --write-sha256sums --execute-host \
  "${COMPILER_VERSION:?}" "target/dist/compiler-$COMPILER_VERSION"
```

5. 作業マシンが対応 5 環境のいずれかであり Node.js が利用可能な場合は、そのホスト向けの配布アーカイブに対して隔離環境での再配置スモークテスト（`--discover`）も追加実行する。

```sh
node scripts/slot.mjs -- node scripts/toolchain/smoke.mjs \
  "target/dist/compiler-${COMPILER_VERSION:?}/tsuzuri-$COMPILER_VERSION-<LOCAL_HOST>.<EXT>" --discover
```

6. 検証済みの配布ディレクトリから GitHub Release ノート（`target/scratch/compiler-release-<COMPILER_VERSION>/RELEASE_NOTES.md`）を生成する。前回のリリースタグがある場合は `--prev-tag <PREV_TAG>`、整理済みの変更点要約ファイルがある場合は `--summary-file <FILE>` を渡す。

```sh
node .claude/skills/compiler-release/scripts/verify-compiler-release.mjs notes \
  "${COMPILER_VERSION:?}" \
  --dist "target/dist/compiler-$COMPILER_VERSION" \
  --commit "${SOURCE_SHA:?}" \
  --out "target/scratch/compiler-release-$COMPILER_VERSION/RELEASE_NOTES.md"
```

## 5. GitHub Releases への公開と部分アップロード復旧

1. 利用者からの公開指示、5 環境すべての CI 成功、`bundle-dir` の検証結果、および `gh auth status` を最終確認する。
2. **`--verify-tag` を付けて既存タグの存在を強制し、11 個のアセットパスをすべて明示して** GitHub Release を作成・公開する。ワイルドカード（`*`）による暗黙指定や、タグ未作成時に軽量タグを自動生成する `--verify-tag` なしの実行は行わない。

```sh
DIST_DIR="target/dist/compiler-${COMPILER_VERSION:?}"
NOTES_FILE="target/scratch/compiler-release-$COMPILER_VERSION/RELEASE_NOTES.md"

gh release create "v$COMPILER_VERSION" \
  --verify-tag \
  --title "Tsuzuri $COMPILER_VERSION" \
  --notes-file "$NOTES_FILE" \
  "$DIST_DIR/tsuzuri-$COMPILER_VERSION-darwin-arm64.tar.gz" \
  "$DIST_DIR/tsuzuri-$COMPILER_VERSION-darwin-arm64.tar.gz.sha256" \
  "$DIST_DIR/tsuzuri-$COMPILER_VERSION-linux-arm64.tar.gz" \
  "$DIST_DIR/tsuzuri-$COMPILER_VERSION-linux-arm64.tar.gz.sha256" \
  "$DIST_DIR/tsuzuri-$COMPILER_VERSION-linux-x64.tar.gz" \
  "$DIST_DIR/tsuzuri-$COMPILER_VERSION-linux-x64.tar.gz.sha256" \
  "$DIST_DIR/tsuzuri-$COMPILER_VERSION-win32-arm64.zip" \
  "$DIST_DIR/tsuzuri-$COMPILER_VERSION-win32-arm64.zip.sha256" \
  "$DIST_DIR/tsuzuri-$COMPILER_VERSION-win32-x64.zip" \
  "$DIST_DIR/tsuzuri-$COMPILER_VERSION-win32-x64.zip.sha256" \
  "$DIST_DIR/SHA256SUMS"
```

3. **途中失敗時の復旧手順**: `gh release create` はアセット添付時にまず Draft Release を作成し、各ファイルを順次アップロードした最後に公開状態へ切り替える。大容量ファイルのアップロード途中で通信エラーが発生した場合は、既存アセットを `--clobber` で上書きしたりタグを削除したりせず、`gh release view "v$COMPILER_VERSION" --json isDraft,assets` でアップロード完了済みのファイル名と `digest` を確認する。未アップロードのファイルだけを `gh release upload "v$COMPILER_VERSION" <不足ファイル...>` で追加し、11 ファイルすべてが揃ったことを確認してから `gh release edit "v$COMPILER_VERSION" --draft=false --latest` で公開状態へ切り替える。

## 6. 公開完了の検証とクリーンアップ

`gh release create` の終了コード 0 だけで完了とみなさず、公開 API 上の Release メタデータと全 11 アセットのアップロード状態・ファイルサイズ・SHA-256 `digest` をローカルの検証済みファイルと照合する。

```sh
node .claude/skills/compiler-release/scripts/verify-compiler-release.mjs github-release \
  "${COMPILER_VERSION:?}" \
  --dist "target/dist/compiler-$COMPILER_VERSION"
```

- このコマンドは `gh release view` の JSON を検査し、`tagName == "v" + COMPILER_VERSION`、`isDraft == false`、`isPrerelease == false`、11 アセットすべての存在（欠落・重複・対象外ホストや VSIX の混入がないこと）、`uploaded` 状態、およびローカル配布物とのサイズ・SHA-256 ダイジェスト一致を検証する。
- 検証が通過したら、`target/scratch/compiler-release-<COMPILER_VERSION>/` 配下の一時 ZIP と作業ファイルを削除し、`target/dist/compiler-<COMPILER_VERSION>/` の検証済みアーカイブとチェックサムは保持する。
- 最終報告には、公開されたコンパイラバージョン、リリースタグ、GitHub Release の URL、ソースコミット SHA、CI run ID、および 5 環境すべてのアーカイブ名と SHA-256 を簡潔に記載する。

## スキルの保守

検証スクリプト・対象ホスト定義・手順書を更新した場合は、`.claude/`・`.agents/`・`.github/` の 3 ミラーを同一内容に同期したうえで、ネットワークや公開権限を必要としない単体テストとミラー整合検査を実行する。

```sh
node .claude/skills/compiler-release/scripts/verify-compiler-release.mjs check-mirrors
node --test .claude/skills/compiler-release/scripts/verify-compiler-release.test.mjs
```

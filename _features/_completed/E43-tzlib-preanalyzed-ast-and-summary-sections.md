# E43: `.tzlib` format 2 による符号化済み AST・構文関数要約セクション同梱と初回縮小解析

| 項目 | 内容 |
| --- | --- |
| ID | E43 |
| 分類 | 機能（`.tzlib` コンテナ拡張・初回ビルドフロントエンド高速化） |
| 優先度 | P2（`.tzlib` のメリットである全言語機能・コンパイラ更新耐性・単一ファイル配布を維持したまま、初回ビルドの構文解析と未参照関数解析を短縮する） |
| 規模 | M |
| 依存 | [E28](E28-tzlib-portable-package-archive.md)・[E29](E29-tzlib-distribution-registry-and-mvs.md)・[E31](E31-manifest-target-sources-and-check-target.md) |
| 後続 | E44・E45 |
| 関連 | [G17](G17-incremental-compilation.md)・[PB20](../../_perfs/_completed/PB20-dependency-package-analysis-and-object-cache.md)・[PB36](../../_perfs/_completed/PB36-cli-frozen-stdlib-summary-and-body-skipping.md) |
| 状態 | done（2026-12-31。記録は「実装と検証（2026-12-31）」） |
| 起票 | 2026-12-31（HEAD `33fd3f3c` / `tsuzuri 2026.12.30+stable.2`） |
| 承認 | 承認済み（2026-12-31 利用者指示により確定） |
| 主な影響ファイル | `src/tzlib.rs`, `src/package_summary.rs`, `src/lib.rs`, `src/driver/project.rs`, `tests/package_summary.rs`, `tests/packages.rs`, `docs/language/01-overview-and-declarations.md`, `docs/architecture/02-build-cache-and-platform.md` |

## 実装者向け早見

- `.tzlib` に `format_version = 2` を導入し、必須の LF 正規化ソース層（format 1 と同一構造）の直後に、コンパイラ更新時に安全に読み飛ばせる任意セクション群（`tag = 1`: 符号化済み AST パック、`tag = 2`: 構文レベル関数到達要約 `TzlibSummary`）を追加する。
- ホスト非依存の完全決定性を守るため、`compiler_identity()`（inode や更新時刻）は絶対に含めず、`FRONTEND_FORMAT` と `TZLIB_SUMMARY_FORMAT` の定数番号のみを `codec_version` として格納する。
- `Archive::decode` は format 1 と format 2 の両方を受理し、`content_sha256` は従来どおりソースファイル群のみから算出する。

## 目的

`.tzlib` 依存を持つプロジェクトの初回（コールドキャッシュ）ビルドおよび `--no-cache` 実行で、`lexer`・`parser` を省略して符号化済み AST から直接 `Program` を復元し、さらに未参照トップレベル関数を初回から縮小解析で除外することで、コンパイラ更新耐性と単一ファイル配布を維持したまま初回コンパイル時間を短縮する。

## 変えてはいけない意味

- `Archive::encode(&files)` は format 1 出力（222 バイト基準テスト）を維持する。
- `tsuzuri build --emit tzlib`（`Archive::encode_packaged`）の出力バイト列は macOS・Linux・Windows のどのホストでも 1 バイト単位で同一であり、LF/CRLF 入力から同一バイト列が生成される。
- `content_sha256` と `Tsuzuri.lock` の内容は format 1 と 1 バイトも変わらない。
- 未知の `tag` や `codec_version` 不一致のセクションが存在してもエラーにせず読み飛ばし、ソース層から完全解析へフォールバックする。
- `[capabilities]` 有効時・`--warn` 有効時・ライブラリ出力時・複数系列同居時は縮小解析を使わず完全解析を行う。

## 仕様

1. **`.tzlib` format 2 レイアウト（`src/tzlib.rs`）**:
   - Header (`magic = b"TZLIB\0\0\x01"`, `format_version = 2`, `content_sha256`, `entry_count`) + TOC + Payload の直後に、`section_count: u32 LE (0..=16)` と `tag` 厳密昇順のセクション列 `(tag: u32 LE, codec_version: u32 LE, byte_len: u64 LE, data: [u8; byte_len])` を配置し、末尾 32 バイトを `archive_sha256` とする。
   - `SECTION_AST (tag = 1, codec_version = FRONTEND_FORMAT)`: 各 `.tz`/`.tt`/`.tc` ファイル（パス昇順）の `@cfg` フィルタ前 `Program` を `syntax_codec::encode(&program, 0, Mode::Full)` で符号化して格納する。
   - `SECTION_SUMMARY (tag = 2, codec_version = TZLIB_SUMMARY_FORMAT)`: `@cfg` フィルタ前の AST と正規化テキストからホスト非依存・決定論的に構築する構文レベル関数参照要約 `TzlibSummary` を格納する。`export`・`const def`・`@requires`/`@ensures`・`@cpu`・エフェクト属性・アクティブパターン・同名重複宣言、および `program_build_flags` や全体要約に影響しうる語彙（`tzroutine`/`spawn`/`MainThread`/`AutoreleasePool`/`Weak`/`Block`/`Anchor`/`Net`/`Domain`/`FnPtr`/`Gpu`）を含む関数は非除去とする。
2. **利用側の高速パス（`src/lib.rs`, `src/driver/project.rs`, `src/package_summary.rs`）**:
   - `SourceInput` に `pub preparsed: Option<&'a [u8]>` を追加し、`.tzlib` ソースの読み込み時に `archive.preparsed.get(rel_path)` を渡す。
   - `parse_input` は `input.preparsed` がある場合、ディスクキャッシュミスや `--no-cache` でも `syntax_codec::decode` で直接 `Program` を復元する（デコード失敗時は通常のテキストパースへフォールバックする）。
   - 初回コールド解析（プロジェクト要約 `s-*.tzs` 未存在かつ `AnalysisReduction::Check` または `AnalysisReduction::Build`、単一系列）では、`.tzlib` の `TzlibSummary` と全ソースの単語集合から到達閉包を解き、未到達の除去可能関数を除外する（エラーが依存側に出た場合や候補検索エラーの場合は完全解析へフォールバックする）。
3. **既存テストへの影響**:
   - `src/tzlib.rs` の format 1 222 バイト単体テストはそのまま維持する。
   - `tests/packages.rs` で `--emit tzlib` の CLI 出力を `reference_tzlib`（format 1）と比較している 4 箇所（L3162/3212, L8312, L8833, L9061）は format 2 の決定論的出力（`Archive::encode_packaged`）と一致すること、かつ format 1 の `reference_tzlib` も引き続きデコードできることを検証する形へ更新する。

## テスト計画

- `cargo fmt --all -- --check`
- `node scripts/slot.mjs -- cargo clippy --workspace --lib --bins -- -D warnings`
- `node scripts/slot.mjs -- cargo test --locked --lib tzlib::`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_tooling -E 'test(package_summary::) | test(packages::tzlib)'`

## 受け入れ条件

- [x] `Archive::decode` が format 1 と format 2 の両方を受理し、未知 `tag` や不一致 `codec_version` の任意セクションを安全に読み飛ばしてソース層へフォールバックする単体テストが通過する。
- [x] `tsuzuri build --emit tzlib` が LF/CRLF および他ターゲット専用ソースを含むパッケージに対してホスト非依存で 1 バイト単位に同一の format 2 `.tzlib` を出力する。
- [x] 初回コールド `check` および `build` で `.tzlib` の `preparsed` と `TzlibSummary` による縮小解析が動作し、完全解析と診断・生成実行ファイル出力が一致する統合テストが通過する。
- [x] `docs/language/01-overview-and-declarations.md` と `docs/architecture/02-build-cache-and-platform.md` が更新されている。

## 実装と検証（2026-12-31）

- **実装内容**:
  - `src/tzlib.rs`: format 1 出力の `Archive::encode`（222 バイト基準テスト）を維持しつつ、`tzlib::package` 向けに format 2 出力の `Archive::encode_packaged` を追加し、`Archive::decode` で format 1・format 2 の両形式と任意セクション表（`section_count` 0..=16、`tag` 厳密昇順、`byte_len` 境界検査、未知 `tag`・不一致 `codec_version` の安全な読み飛ばしとソース層フォールバック）を実装した。任意セクションは `SECTION_AST`（`tag = 1`、`codec_version = FRONTEND_FORMAT`）と `SECTION_SUMMARY`（`tag = 2`、`codec_version = TZLIB_SUMMARY_FORMAT`）の 2 種とし、`compiler_identity()` を一切含めずホスト非依存の完全決定性を維持した。
  - `src/package_summary.rs`: `@cfg` フィルタ前 AST と LF 正規化テキストから決定論的に構築・符号化する `TzlibSummary`（`TZLIB_SUMMARY_FORMAT = 1`）と、`.tzlib` 本文を再走査せずに到達閉包を解く `plan_tzlib` および `TzlibPlan::accept` / `accept_errors` を追加した。`export`・`const def`・コントラクト・`@cpu`・エフェクト属性・アクティブパターン・`@cfg` 付き関数・同名重複宣言・未使用 `private` 関数、および `program_build_flags`・`DeviceBackends`・`WholeEffectSummaries` に影響する語彙を含む関数は非除去とした。
  - `src/lib.rs`・`src/frontend_cache.rs`・`src/driver/project.rs`: `SourceInput::preparsed` を追加し、`.tzlib` format 2 の `preparsed` と `summary` を `Project::archive_preparsed`・`Project::archive_summaries` へ保持した（オーバーレイされたファイルは除外）。`parse_input` は `FrontendCache` ミス時および `--no-cache` / `None` 時にも `syntax_codec::decode` で直接 `Program` を復元し、デコード失敗時は通常のテキストパースへフォールバックする。プロジェクト要約 `s-*.tzs` 未存在の初回コールド解析（`AnalysisReduction::Check` / `Build`、単一系列、`[capabilities]`・`--warn`・知識グラフ生成が無効）では `run_tzlib_reduced` で未到達関数を `package_summary::elide` して解析・ビルドし、依存側警告・エラーや候補検索エラー・上限接近時は完全解析へフォールバックする。
  - テストとドキュメント: `src/tzlib.rs` に format 2 ラウンドトリップ・LF/CRLF 一致・未知 `tag`／不一致 `codec_version` フォールバック・ビット反転／不正境界拒否の単体テストを追加した。`tests/packages.rs` の `--emit tzlib` 出力比較 4 箇所を format 2 検証＋format 1 互換デコード検証へ更新した。`tests/package_summary.rs` に初回コールド `check`・`build`・エラー受理／候補検索フォールバック・format 1 フォールバックの統合テストを追加した。`docs/language/01-overview-and-declarations.md` と `docs/architecture/02-build-cache-and-platform.md` を更新した。
- **実行した検証コマンドと結果**:
  - `cargo fmt --all -- --check`: 通過
  - `node scripts/slot.mjs -- cargo clippy --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）
  - `node scripts/slot.mjs -- cargo clippy --workspace --all-targets -- -D warnings`: 通過（警告 0 件）
  - `node scripts/slot.mjs -- cargo test --locked --lib tzlib::`: 12 passed; 0 failed
  - `node scripts/slot.mjs -- cargo test --locked --lib package_summary::`: 15 passed; 0 failed
  - `node scripts/slot.mjs -- cargo test --locked --lib frontend_cache::`: 16 passed; 0 failed
  - `PATH="/opt/homebrew/opt/lld@22/bin:$PATH" node scripts/slot.mjs -- cargo test --locked --test suite_tooling -- package_summary:: packages::tzlib packages::sources packages::a_package_with_sources`: 54 passed; 0 failed（注: 環境に `cargo-nextest` 未導入のため `cargo test --locked --test suite_tooling -- ...` で同一フィルタ対象 54 件を全件実行）
  - `PATH="/opt/homebrew/opt/lld@22/bin:$PATH" node scripts/slot.mjs -- cargo test --locked --test suite_tooling -- packages::check_doc_audit_and_api_diff_take_a_tzlib packages::vendored_tzlib packages::incompatible_versions_of_a_package_coexist_as_vendored_tzlib_files`: 3 passed; 0 failed
- **更新したドキュメント**:
  - `docs/language/01-overview-and-declarations.md`
  - `docs/architecture/02-build-cache-and-platform.md`
- **主な変更ファイル**:
  - `src/tzlib.rs`, `src/package_summary.rs`, `src/frontend_cache.rs`, `src/lib.rs`, `src/driver/project.rs`, `src/cache.rs`, `src/driver/tests.rs`, `src/check_incremental.rs`, `src/copies.rs`, `src/hints.rs`, `src/kg/mod.rs`, `src/kg/std_kg.rs`, `src/lsp.rs`, `src/polymorph/tests.rs`, `src/repl.rs`, `src/semantic.rs`, `src/warnings.rs`, `tests/cfg_attribute.rs`, `tests/package_summary.rs`, `tests/packages.rs`, `docs/language/01-overview-and-declarations.md`, `docs/architecture/02-build-cache-and-platform.md`, `_features/_completed/E43-tzlib-preanalyzed-ast-and-summary-sections.md`

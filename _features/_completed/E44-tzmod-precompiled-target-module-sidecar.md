# E44: ターゲット別事前コンパイル済みモジュール `.tzmod` の出力と自動 unit シード高速化

| 項目 | 内容 |
| --- | --- |
| ID | E44 |
| 分類 | 機能（事前コンパイル済みライブラリサイドカー `.tzmod`・バックエンド unit シード高速化） |
| 優先度 | P2（`.tzlib` の単一ファイル・コンパイラ更新耐性を維持したまま、ターゲット別の事前コンパイル済みオブジェクト／ThinLTO bitcode により初回ビルドのバックエンド時間を短縮する） |
| 規模 | L |
| 依存 | [E28](E28-tzlib-portable-package-archive.md)・[E29](E29-tzlib-distribution-registry-and-mvs.md)・[E43](E43-tzlib-preanalyzed-ast-and-summary-sections.md) |
| 後続 | E45 |
| 関連 | [PB07](../../_perfs/_completed/PB07-incremental-codegen.md)・[PB13](../../_perfs/_completed/PB13-thinlto-release-builds.md)・[PB49](../../_perfs/_completed/PB49-thinlto-dedicated-large-module-units.md) |
| 状態 | done |
| 起票 | 2026-12-31（HEAD `b38cb280` / `tsuzuri 2026.12.30+stable.2`） |
| 承認 | 承認済み（2026-12-31 利用者指示により `.tzmod` 拡張子および Phase 2 構成を確定） |
| 主な影響ファイル | `src/tzmod.rs`, `src/lib.rs`, `src/llvm_split.rs`, `src/driver.rs`, `src/driver/units.rs`, `src/driver/project.rs`, `src/package.rs`, `src/main.rs`, `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`, `src/explain/codes/E1017.md`, `src/explain/codes/E2007.md`, `README.md`, `tests/packages.rs`, `tests/packages.mjs`, `docs/language/01-overview-and-declarations.md`, `docs/language/07-diagnostics.md`, `docs/architecture/02-build-cache-and-platform.md` |

## 実装者向け早見

- 新モジュール `src/tzmod.rs` を作成し、8 バイトマジック `b"TZMOD\0\0\x01"`・`format_version = 1`・`content_sha256`・`api_sha256`・`unit_key_prefix`・ターゲット情報・`package_owned` 付き unit TOC・末尾 `archive_sha256` の自己検証コンテナを実装する。
- `tsuzuri build <dir_or_tzlib> --emit tzmod [-o <out>.tzmod] [--target <triple>] [-O0..-O3|-Os|-Oz] [--cpu <cpu>] [--backend llvm|fast] [--lto full|thin]` で、パッケージの全単相関数を `llvm_split` で分割し、選択バックエンドでコンパイルした unit バイト列を `.tzmod` に書き出す。
- 利用側がローカル `.tzlib` 依存を持つ場合、明示キー `tzmod = "vendor/foo.tzmod"` または同ディレクトリの `<stem>-<target_cache_key>.tzmod` / `<stem>.tzmod` を読み込み、`compile_split_units` で `unit_key_prefix` と `unit_key` が一致する unit を Clang / Fast backend を起動せず直接再利用する。

## 目的

`.tzlib` に加えてターゲット別の事前コンパイル済みサイドカー `.tzmod` を配布・自動検出できるようにし、キャッシュが空の環境や `--no-cache` 実行時でも一致するターゲット・コンパイラの事前コンパイル済みオブジェクト／ThinLTO bitcode を即座に利用して初回ビルドを高速化する。不一致時は `.tzlib` ソースからの通常コンパイルへ透過的にフォールバックする。

## 変えてはいけない意味

- `.tzmod` を使用しない既存プロジェクトの生成 IR・unit 分割・キャッシュキー・診断を 1 バイトも変えない。
- `.tzlib` 依存に `.tzmod` サイドカーがある場合、ターゲットまたは `unit_key_prefix` が現在のビルドと異なるときはエラーにせず `.tzlib` ソースからのコンパイルへフォールバックする。
- 共有ランタイム `g.*` バケットは `package_owned = 0` とし、後続の `E45` で複数 `.tzmod` を同時にリンクしても `tz.rt.*` の多重定義が起きない構造を保つ。

## 仕様

1. **`.tzmod` コンテナ形式（`src/tzmod.rs`）**:
   - `MAGIC = b"TZMOD\0\0\x01"`, `FORMAT_VERSION = 1`, `EXTENSION = "tzmod"`, `MAX_ARCHIVE_BYTES = 128 << 20`（128 MiB）。
   - ヘッダ: `magic (8B)`, `format_version (u32 LE = 1)`, `content_sha256 ([u8; 32])`, `api_sha256 ([u8; 32])`（E44 時点では `[0; 32]`）, `unit_key_prefix ([u8; 32])`, `target_len (u32 LE)` + `target (UTF-8)`, `backend_kind (u8: 0=FastObject, 1=ClangObject, 2=ClangThinLtoBitcode)`, `opt_level (u8)`, `program_flags (u16 LE)`, `runtime_symbol_count (u32 LE)` + 各 `(len u32, UTF-8)`（厳密昇順）, `unit_count (u32 LE)`。
   - 目次（TOC、`unit_name` 厳密昇順）: `(name_len u32, name UTF-8, package_owned u8, unit_key [u8; 32], offset u64, length u64)`。
   - 本文: TOC 順に隙間なく連結されたコンパイル済み unit バイト列。
   - 末尾 32 バイト: `archive_sha256`（先頭 0..EOF-32 の SHA-256）。
   - 診断: 上限超過は `E1017`（`tzmod_too_large`）、形式違反は `E2007`（`tzmod_invalid`）、ハッシュ不一致は `E2007`（`tzmod_checksum_mismatch`）。
2. **CLI `tsuzuri build --emit tzmod`（`src/driver.rs`, `src/main.rs`, `README.md`）**:
   - `Emit::Tzmod` を追加し、`Main.tz` 不要でパッケージまたは `.tzlib` を検査する（`[native]`・ディレクトリ `path` 依存・`git` 依存は `.tzlib` と同じく拒否）。
   - `-o` 省略時は `<package_name>.tzmod`、`-o` 指定時は `.tzmod` 拡張子必須（違反は `E2000` `output_extension_invalid`）。
   - `--target`・`-O0`〜`-O3`・`-Os`・`-Oz`・`--cpu`・`--backend`・`--lto` を受理し、実行ファイル専用の `-g`・`--strip`・`--profile-*`・`--bolt-use`・`--subsystem`・リンク入力群は `E2000` で拒否する。
   - パッケージ自身の全単相関数を到達ルートとして IR を生成し、`llvm_split` でパッケージ自身のモジュールを専用 `m.<module>` unit として分割する（`package_owned = 1`）。`g.*` ランタイムバケットは `package_owned = 0` とし、パッケージ所有 unit が外部参照する `tz.rt.*` / ランタイム補助シンボル一覧を `runtime_symbols` に記録する。
3. **`.tzlib` 依存での `.tzmod` 自動検出・明示指定と unit シード（`src/package.rs`, `src/driver/project.rs`, `src/llvm_split.rs`, `src/driver/units.rs`）**:
   - `Tsuzuri.toml` のローカル `path` 依存（`.tzlib` 指定時）に任意キー `tzmod = "vendor/foo.tzmod"` を許可する（相対パス規則は `path` と同一、非 `.tzlib` 依存への指定や `.tzmod` 以外の拡張子は `E0002`）。
   - `tzmod` 未指定時は `.tzlib` と同じディレクトリで `<stem>-<target_cache_key>.tzmod`、次に `<stem>.tzmod` が通常ファイル（非シンボリックリンク）として存在すれば候補として読み込む。
   - 明示 `tzmod` 指定時の破損・不在・`content_sha256` 不一致は `E2007` で報告する。自動検出ファイルでも破損・改ざん・`content_sha256` 不一致は `E2007` で報告する。`target` または `unit_key_prefix` 不一致はエラーにせずスキップして `.tzlib` ソースからコンパイルする。
   - `llvm_split::SplitOptions` に `dedicated_modules: Option<&BTreeSet<String>>`（または同等の専用モジュール集合）を追加し、ロード済み `.tzmod` を持つパッケージのモジュールを ThinLTO 時も `b.*` バケットへ混ぜず `m.<module>` unit に保ち、`compile_split_units` で `unit_key_prefix` と `unit_key` が一致する unit を Clang / Fast backend 起動なしにそのまま使用する。
4. **診断・ドキュメント**:
   - `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs` に `since "2026.12.30+stable.2"` ブロックを追加し、`(code, id)` 昇順で `TzmodTooLarge` (`tzmod_too_large`, `E1017`)、`TzmodChecksumMismatch` (`tzmod_checksum_mismatch`, `E2007`)、`TzmodInvalid` (`tzmod_invalid`, `E2007`) を登録する。
   - `src/explain/codes/E1017.md`・`E2007.md`、`README.md`、`docs/language/01-overview-and-declarations.md`、`docs/language/07-diagnostics.md`、`docs/architecture/02-build-cache-and-platform.md` を更新する。

## テスト計画

- `cargo fmt --all -- --check`
- `node scripts/slot.mjs -- cargo clippy --workspace --all-targets -- -D warnings`
- `node scripts/slot.mjs -- cargo test --locked --lib tzmod::`
- `node scripts/slot.mjs -- cargo test --locked --test suite_tooling -- packages::`
- `node scripts/slot.mjs -- cargo test --locked --test suite_frontend -- diagnostic_kinds::`
- `node scripts/slot.mjs -- node tests/packages.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `src/tzmod.rs` の単体テストでエンコード／デコード、全ビット反転・切り詰め拒否、上限超過 `E1017`、TOC 昇順・連続性検証が通過する。
- [x] `tsuzuri build <pkg> --emit tzmod`（`-O0` および `-O3 --lto thin`）が有効な `.tzmod` を生成し、`.tzlib` 依存のビルドで明示 `tzmod` 指定および隣配置自動検出の双方から事前コンパイル済み unit が再利用され、実行結果が一致する。
- [x] `.tzmod` の `unit_key_prefix` やターゲットが異なる場合はエラーにならず `.tzlib` ソースからのビルドへ自動フォールバックし、破損・`content_sha256` 不一致は `E2007` で拒否される。
- [x] `diagnostic_kinds::` テストおよび `README.md`・分割章ドキュメントが整合している。

## 実装と検証（2026-12-31）

### 実装した内容

- **`src/tzmod.rs`・`src/lib.rs`**: 8 バイトマジック `b"TZMOD\0\0\x01"`・`FORMAT_VERSION = 1`・上限 128 MiB（`E1017` `tzmod_too_large`）・`BackendKind`（`FastObject` / `ClangObject` / `ClangThinLtoBitcode`）・`TzmodHeader` / `TzmodUnit` / `TzmodArchive` の `encode` / `decode` / `read` を実装し、全ビット反転・切り詰め・TOC 昇順・`checked_add` 連続性・`package_owned <= 1` 検証の単体テスト 7 件を追加した。
- **`src/driver.rs`・`src/main.rs`・`src/tzlib.rs`**: `Emit::Tzmod` と `driver::build_tzmod` を実装し、`tzlib::package_content_digest` を共通化して `[native]`・ディレクトリ `path` 依存・`git` 依存を拒否したうえで、依存パッケージと同じ名前空間レイアウトで再解析して全単相関数を `llvm_split` で分割・コンパイルし、一時ファイル＋`rename` で `.tzmod` を出力するようにした。`-o` 拡張子検査および実行ファイル専用オプション拒否（`E2000`）と `--help` 更新を行った。
- **`src/package.rs`・`src/driver/project.rs`・`src/llvm_split.rs`・`src/driver/units.rs`・`src/cache.rs`**: `Tsuzuri.toml` の `.tzlib` ローカル `path` 依存へ任意キー `tzmod = "..."` を追加し、未指定時は同ディレクトリの `<stem>-<target_cache_key>.tzmod`・`<stem>.tzmod`（非シンボリックリンクの通常ファイル）を自動検出して `content_sha256` 照合・出力保護・ターゲット不一致フォールバックを実装した。`llvm_split::SplitOptions::dedicated_modules` と `external_runtime_symbols`、および `compile_split_units` の `UnitSeeds` を追加し、`--no-cache` でも一致する unit を Clang / Fast backend 起動なしで再利用するようにした。
- **診断・ドキュメント・テスト**: `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs` へ `since "2026.12.30+stable.2"` ブロック（`TzmodTooLarge`, `TzmodChecksumMismatch`, `TzmodInvalid`）を追加し、`src/explain/codes/E1017.md`・`E2007.md`、`README.md`、`docs/language/01-overview-and-declarations.md`、`docs/language/07-diagnostics.md`、`docs/architecture/02-build-cache-and-platform.md`、`tests/packages.rs`、`tests/packages.mjs`、`tests/bindings.mjs` を更新した。

### 実行した検証

- `cargo fmt --all -- --check`: 通過
- `node scripts/slot.mjs -- cargo clippy --workspace --all-targets -- -D warnings`: 通過（警告 0 件）
- `node scripts/slot.mjs -- cargo test --locked --lib tzmod::`: 7 件通過、0 件失敗
- `node scripts/slot.mjs -- cargo test --locked --lib driver::units::tests::tzmod`: 1 件通過、0 件失敗
- `node scripts/slot.mjs -- cargo test --locked --lib llvm::split::tests::dedicated_modules`: 1 件通過、0 件失敗
- `node scripts/slot.mjs -- cargo test --locked --bin tsuzuri emit_tzmod`: 1 件通過、0 件失敗
- `PATH="/opt/homebrew/opt/lld@22/bin:$PATH" node scripts/slot.mjs -- cargo test --locked --test suite_frontend -- diagnostic_kinds::`: 7 件通過、0 件失敗
- `PATH="/opt/homebrew/opt/lld@22/bin:$PATH" node scripts/slot.mjs -- cargo test --locked --test suite_tooling -- packages::`: 73 件通過、0 件失敗
- `node scripts/slot.mjs -- cargo build --locked && PATH="/opt/homebrew/opt/lld@22/bin:$PATH" node scripts/slot.mjs -- node tests/packages.mjs target/debug/tsuzuri`: 通過（E44 `.tzmod` 節を含む全 E2E 通過）

### 変更したファイル

`src/tzmod.rs`, `src/lib.rs`, `src/cache.rs`, `src/tzlib.rs`, `src/package.rs`, `src/llvm.rs`, `src/llvm_split.rs`, `src/driver.rs`, `src/driver/project.rs`, `src/driver/units.rs`, `src/driver/tests.rs`, `src/capabilities.rs`, `src/test_runner.rs`, `src/main.rs`, `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`, `src/explain/codes/E1017.md`, `src/explain/codes/E2007.md`, `README.md`, `docs/language/01-overview-and-declarations.md`, `docs/language/07-diagnostics.md`, `docs/architecture/02-build-cache-and-platform.md`, `tests/packages.rs`, `tests/packages.mjs`, `tests/bindings.mjs`, `_features/_completed/E44-tzmod-precompiled-target-module-sidecar.md`

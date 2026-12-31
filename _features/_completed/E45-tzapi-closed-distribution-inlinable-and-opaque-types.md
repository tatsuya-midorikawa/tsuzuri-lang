# E45: `@inlinable`・`@opaque` フィールド秘匿とクローズド配布パッケージ `.tzapi`（`.tzmod` 必須リンク・権限監査）

| 項目 | 内容 |
| --- | --- |
| ID | E45 |
| 分類 | 機能（`@inlinable`・`@opaque` 属性、クローズド配布インターフェース `.tzapi`、`.tzmod` 必須リンク） |
| 優先度 | P2（ソースコードを秘匿したプロプライエタリライブラリ配布を、Tsuzuri の型・所有権・`[capabilities]` 検査および LSP・`doc`・`api-diff`・`audit` と統合して提供する） |
| 規模 | XL |
| 依存 | [E28](E28-tzlib-portable-package-archive.md)・[E29](E29-tzlib-distribution-registry-and-mvs.md)・[E44](E44-tzmod-precompiled-target-module-sidecar.md) |
| 後続 | – |
| 関連 | [E15](E15-trust-boundary-and-capabilities.md)・[E39](E39-api-diff-effective-ownership-contracts.md)・[A63](A63-must-consume-linear-resource-attributes.md)・[PB56](../../_perfs/_completed/PB56-disk-persisted-root-incremental-check-and-kg-reuse.md) |
| 状態 | done |
| 起票 | 2026-12-31（HEAD `e554e11f` / `tsuzuri 2026.12.30+stable.2`） |
| 承認 | 承認済み（2026-12-31 利用者指示により `@inlinable` 露出制御・`@opaque` フィールド秘匿・`.tzapi` + `.tzmod` 構成を確定） |
| 主な影響ファイル | `src/tzapi.rs`, `src/tzmod.rs`, `src/syntax.rs`, `src/parser.rs`, `src/syntax_codec.rs`, `src/formatter.rs`, `src/frontend_cache.rs`, `src/check.rs`, `src/ownership.rs`, `src/capabilities.rs`, `src/api_diff.rs`, `src/docgen.rs`, `src/llvm.rs`, `src/driver.rs`, `src/driver/project.rs`, `src/package.rs`, `src/fetch.rs`, `src/main.rs`, `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`, `vsc/syntaxes/tsuzuri.tmLanguage.json`, `vsc/src/test/grammar.test.ts`, `tests/golden/kg/shop/manifest.json`, `tests/packages.rs`, `tests/formatter.rs`, `tests/api_diff.rs`, `README.md`, `docs/language/01-overview-and-declarations.md`, `docs/language/03-types-and-memory.md`, `docs/language/07-diagnostics.md`, `docs/architecture/02-build-cache-and-platform.md` |

## 実装者向け早見

- 公開境界での本体露出許可属性 `@inlinable`（既存のコード生成ヒント `@inline` とは独立、`@inline(never)` 併用不可、本体からの `private` 宣言および `@opaque` 内部操作の参照を禁止）と、公開型の内部表現秘匿属性 `@opaque`（単相公開 `record`/`union` に限定、他パッケージからの構築・フィールドアクセス・パターン分解を禁止）を導入する。
- 新モジュール `src/tzapi.rs`（8 バイトマジック `b"TZAPI\0\0\x01"`, `EXTENSION = "tzapi"`）および `tsuzuri build <dir> --emit tzapi [-o <out>.tzapi] [--target <triple>]` を追加し、実装本体と `private` 宣言・`@opaque` フィールド定義を除去した公開スタブソースと、検証済みメタデータ（`SavedDeclOwnership`・`EffectiveOwnershipSummary`・エフェクト要約・`CapabilitySet`・未信頼 `extern` フラグ・`@opaque` 匿名 ABI フィールドレイアウト・`Drop` シンボル・`api_sha256`）を格納する。
- `.tzapi` 単体で `check`・`doc`・`audit`・`api-diff`・`lsp`・`mcp` が完結し、`build`・`run`・`test`・`bench` では `api_sha256` とターゲット・`unit_key_prefix` が一致する `.tzmod` を必須検証し、`Backend::Llvm` で `declare hidden fastcc` 呼び出し＋`package_owned == 1` unit リンクを行う。

## 目的

実装ソースを秘匿したまま Tsuzuri の型検査・所有権検査・`[capabilities]` 静的権限検査・`tsuzuri audit`・LSP・`tsuzuri doc`・`tsuzuri api-diff` と統合できるクローズド配布形式 `.tzapi` ＋ `.tzmod` を提供する。また、明示的に `@inlinable` を付与したジェネリック関数・`const def`・`.tc` ビルダ・ホットパス単相関数のみ本体を公開できるようにし、公開データ型の内部構造は `@opaque` によりパッケージ境界外から秘匿する。

## 変えてはいけない意味

- 既存の `@inline` / `@inline(always)` / `@inline(never)` の意味は変えず、`@inline` を付けただけでは `.tzapi` へソース本体を露出させない。
- `.tzapi`・`@inlinable`・`@opaque` を使用しない既存プロジェクトの構文・型・所有権・生成 LLVM IR を変えない（`FRONTEND_FORMAT` バンプに伴う `pins_encoding_format` と `tests/golden/kg/shop/manifest.json` の `declarations` ハッシュのみ更新する）。
- `.tzapi` 依存に対しても `[capabilities]` 権限検査（`E1036`）と `tsuzuri audit`（`W1010`）が抜け穴なく機能する。
- 複数の `.tzapi` + `.tzmod` を同一アプリケーションで同時リンクしても `tz.rt.*` ランタイムシンボルの多重定義が起きない。

## 仕様

1. **`@inlinable` 属性**:
   - トップレベルの公開 `def`（`pure`/`io`/`const` 含む）および `.tc` の `computation` 宣言直前に引数なしで記述する。引数付きや他宣言への付与、`@inline(never)` との併用は `E0002`（`invalid_inlinable_attribute`）とする。
   - `private` 宣言への付与および `@inlinable` 宣言のシグネチャ・コントラクト・本体からの同一パッケージ内 `private` 宣言（または自パッケージの `@opaque` 型内部フィールド操作・構築・パターン分解）への参照は `E1004`（`inlinable_references_private`）で拒否する。
2. **`@opaque` 属性**:
   - 公開かつ型パラメータ・リージョンパラメータを持たない非 `@c_layout` / 非 `@packed` / 非 `@soa` の `record` または `union` に引数なしで記述する。違反は `E0002`（`invalid_opaque_attribute`）または `E1004` で拒否する。
   - 宣言元パッケージ内のモジュールからは通常どおり構築・フィールドアクセス・更新・パターン分解できるが、別パッケージからはすべて `E1004`（`opaque_type_internals_private`）で拒否する。
3. **AST・フォーマッタ・`api-diff`・VS Code 文法同期**:
   - `src/syntax.rs` / `src/parser.rs` / `src/syntax_codec.rs`（`FRONTEND_FORMAT` +1、`pins_encoding_format` と `tests/golden/kg/shop/manifest.json` 更新）/ `src/formatter.rs` / `src/api_diff.rs` / `vsc/syntaxes/tsuzuri.tmLanguage.json` / `vsc/src/test/grammar.test.ts` を更新する。
4. **`.tzapi` コンテナ（`src/tzapi.rs`）と `tsuzuri build --emit tzapi`**:
   - マジック `b"TZAPI\0\0\x01"`, `FORMAT_VERSION = 1`, `EXTENSION = "tzapi"`, `MAX_ARCHIVE_BYTES = 64 << 20`。
   - 公開ジェネリック関数・公開 `const def`・公開 `computation` に `@inlinable` が付いていない場合は `E1011`（`tzapi_requires_inlinable`）で拒否する。
   - `private` 関数・`private` 定数・`test`・`bench`・エントリ式を除去し、`@inlinable` 宣言は本体を保持、非 `@inlinable` 単相公開関数は解決済み型シグネチャ・コントラクト・`///` コメントのみの公開スタブ、`@opaque` 型はフィールド・バリアントを空にした公開スタブとして `files` へ格納する。
   - バイナリメタデータとして `target_key`（`"any"` または `TargetProfile::cache_key()`）、各非 `@inlinable` 単相公開関数の `PrecompiledFnMeta`（`SavedDeclOwnership`・`EffectiveOwnershipSummary`・エフェクト要約・`CapabilitySet`・`has_untrusted_extern`・エミットシンボル名）、各 `@opaque` 型の `OpaqueTypeLayout`（匿名平坦化 ABI フィールド型と `drop_symbol`）、`package_build_flags` を格納し、決定論的 `api_sha256` と末尾 `archive_sha256` を記録する。
   - `--emit tzmod` 実行時にも、`.tzapi` 出力可能パッケージであれば同じ `api_sha256` を算出して `.tzmod` ヘッダへ記録し、非 `Copy` `@opaque` 型には `hidden` の `@tz.opaque.drop.<Module>.<Type>` ラッパ関数を出力する。
5. **`.tzapi` 依存の読み込み・検査・`.tzmod` 必須リンク**:
   - `Tsuzuri.toml` の `[dependencies]` で `{ path = "vendor/foo.tzapi" }`（任意 `tzmod = "..."`、省略時は同ディレクトリの `<stem>-<target_cache_key>.tzmod` / `<stem>.tzmod` を探索）および URL `{ tzapi = "https://.../foo.tzapi", sha256 = "<64 hex>" }`（任意 `tzmod = "https://.../foo.tzmod", tzmod_sha256 = "<64 hex>"`、`Tsuzuri.lock` format 3 対応）を受理する。`check`・`doc`・`audit`・`api-diff` は単体 `<pkg.tzapi>` 入力も受理する。
   - `check`・`doc`・`audit`・`api-diff`・`lsp`・`mcp` は `.tzmod` なしで `.tzapi` 単体で完結し、`PrecompiledFnMeta` から所有権・エフェクト・`[capabilities]`（`E1036`）・`audit`（`W1010`）を検査する。
   - `build`・`run`・`test`・`bench` で `.tzapi` 依存を含む場合は `Backend::Llvm` を使用し（名前空間衝突による `instance_segment` 付与は `E1011` で明示拒否）、`.tzmod` の存在（欠落は `E2007` `tzmod_missing`）・`api_sha256`・ターゲット・`unit_key_prefix` 一致（不一致は `E2007` `tzmod_incompatible`）を検証し、`PrecompiledFnMeta` 関数を `declare hidden fastcc` 外部宣言として出力して `.tzmod` の `package_owned == 1` unit 群をリンク入力へ追加する。
6. **診断 kind・ドキュメント**:
   - `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs` の `since "2026.12.30+stable.2"` ブロックへ新規 kind を `(code, id)` 昇順で登録し、`src/explain/codes/*.md`、`README.md`、`docs/language/01-overview-and-declarations.md`、`docs/language/03-types-and-memory.md`、`docs/language/07-diagnostics.md`、`docs/architecture/02-build-cache-and-platform.md` を更新する。

## テスト計画

- `cargo fmt --all -- --check`
- `node scripts/slot.mjs -- cargo clippy --workspace --all-targets -- -D warnings`
- `node scripts/slot.mjs -- cargo test --locked --lib tzapi::`
- `node scripts/slot.mjs -- cargo test --locked --lib syntax_codec::`
- `PATH="/opt/homebrew/opt/lld@22/bin:$PATH" node scripts/slot.mjs -- cargo test --locked --test suite_frontend -- formatter:: diagnostic_kinds::`
- `PATH="/opt/homebrew/opt/lld@22/bin:$PATH" node scripts/slot.mjs -- cargo test --locked --test suite_tooling -- packages:: api_diff:: kg`
- `cd vsc && npm test`（文法テスト通過確認）

## 受け入れ条件

- [x] `@inlinable` の構文・`private` 参照禁止・`@inline(never)` 併用禁止・フォーマッタ・`api-diff` 検査が通過する。
- [x] `@opaque` の構文・パッケージ内アクセス許可・他パッケージからの構築／フィールドアクセス／パターン分解拒否・`api-diff` 検査が通過する。
- [x] `tsuzuri build --emit tzapi` が非 `@inlinable` 公開ジェネリック／`const def`／`.tc` ビルダを拒否し、`private` 実装や `@opaque` フィールド名を含まない `.tzapi` を出力する。
- [x] `.tzapi` 単体で `check`・`doc`・`audit`・`api-diff`・`[capabilities]` 検査（`E1036` / `W1010`）が動作する。
- [x] `.tzapi` + `.tzmod` を依存とするアプリケーションの `build`・`run`（`-O0`・`-O3`、単相 API・`@inlinable` ジェネリック・`@opaque` 非 `Copy` 型の生成／利用／`Drop`・複数 `.tzapi` 同時リンク）が成功し、`.tzmod` 欠落・不一致が `E2007` で拒否される。
- [x] `vsc/syntaxes/tsuzuri.tmLanguage.json` と `vsc/src/test/grammar.test.ts`、`tests/golden/kg/shop/manifest.json`、`README.md`・分割章ドキュメントが整合している。

## 実装と検証（2026-12-31）

- **属性と静的検査**: `src/syntax.rs`・`src/parser.rs` に `@inlinable`（トップレベル公開 `def`・`.tc` ビルダ操作）および `@opaque`（単相公開非レイアウト指定 `record`／`union`）を追加し、`src/check.rs`・`src/check/names_lookup.rs`・`src/check/checker_expr.rs`・`src/control.rs` で `E0002`・`E1004` の構文・可視性・境界制約を実装した。あわせて `src/syntax_codec.rs`（`FRONTEND_FORMAT = 69`・`pins_encoding_format` 更新）・`src/formatter.rs`・`src/docgen.rs`・`src/api_diff.rs`・`vsc/syntaxes/tsuzuri.tmLanguage.json`・`tests/golden/kg/shop/manifest.json` を同期した。
- **`.tzapi` コンテナとメタデータ**: `src/tzapi.rs` を新設し、`tsuzuri build --emit tzapi` を実装した。非公開実装・テスト・ベンチマーク・エントリ式・非 `@inlinable` 公開単相関数本体・`@opaque` フィールド／バリアントを除去した公開スタブ、および `PrecompiledFnMeta`（`SavedDeclOwnership`・`EffectiveOwnershipSummary`・エフェクト要約・`CapabilitySet`・未検証 `extern` フラグ）・`OpaqueTypeLayout`（匿名平坦化 ABI 型・`tz.opaque.drop.<Module>.<Type>`）を決定論的 `api_sha256` とともに格納する。利用側の `ownership`・`effects`・`capabilities` が `.tzmod` なしでこのメタデータを読み込む。
- **`.tzmod` 結合・LLVM 透過ルーティング・URL 配布**: `build_tzmod` が `.tzapi` 適合パッケージに対して同一の `api_sha256` を記録し、`TzapiAbiScope` 下で本体依存 ABI 書き換えを無効化するとともに、推移参照される非ランタイム補助関数を `weak_odr hidden` の `p.<hex16>` unit（`package_owned = 1`）へ抽出して `-O3 --lto full` での GlobalDCE 削除と複数 `.tzmod` 同時リンク時の重複シンボルを回避する。利用側ビルドは `Backend::Llvm` へ透過的にルーティングし、`.tzmod` の存在・`api_sha256`・ターゲット・最適化レベル・`unit_key_prefix` を厳密検証したうえで、ランタイム定義を `hidden` 昇格・prune 保護してリンクする。`src/package.rs`・`src/fetch.rs`・`src/driver/project.rs` でローカル `path` および URL `{ tzapi, sha256, tzmod, tzmod_sha256 }`（`Tsuzuri.lock` format 3）を受理する。
- **検証結果**:
  - `cargo fmt --all -- --check`: 通過
  - `cargo clippy --workspace --all-targets -- -D warnings`: 通過（警告 0）
  - `cargo test --locked --lib tzapi::`: 5 passed, 0 failed
  - `cargo test --locked --lib syntax_codec::`: 29 passed, 0 failed
  - `cargo test --locked --test suite_frontend -- formatter:: diagnostic_kinds::`: 59 passed, 0 failed
  - `cargo test --locked --test suite_tooling -- packages:: api_diff:: kg`: 293 passed, 0 failed（2 ignored）
  - `cd vsc && npm run check-types && npm run lint && npm run test:unit`: 59 passed, 0 failed
  - `cargo build --locked && node tests/packages.mjs target/debug/tsuzuri`: 全 9 セクション通過
  - `node scripts/check-cli-docs.mjs --bin target/debug/tsuzuri`: 4 checks, 0 failed

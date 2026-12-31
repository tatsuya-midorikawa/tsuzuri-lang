# E42: Git SHA-256 オブジェクト形式リポジトリ（64 桁コミット ID）の依存取得・公開対応

| 項目 | 内容 |
| --- | --- |
| ID | E42 |
| 分類 | 機能（パッケージ依存取得・レジストリ・`tsuzuri publish`） |
| 優先度 | P1（GitHub 上の SHA-256 形式リポジトリを `Tsuzuri.toml` の git 依存として参照・取得できない問題を解消する） |
| 規模 | S |
| 依存 | – |
| 後続 | – |
| 関連 | [E04](E04-packages.md)・[E10](E10-package-registry.md)・[E29](E29-tzlib-distribution-registry-and-mvs.md) |
| 状態 | done |
| 起票 | 2026-12-31（HEAD `33fd3f3c` / `tsuzuri 2026.12.30+stable.2`） |
| 承認 | 承認済み（2026-12-31 利用者指示により確定） |
| 主な影響ファイル | `src/package.rs`, `src/fetch.rs`, `tests/packages.rs`, `docs/language/01-overview-and-declarations.md` |

## 実装者向け早見

- `src/package.rs` の `valid_rev` が 40 桁小文字 16 進（SHA-1）のみを受理しているため、SHA-256 オブジェクト形式の Git リポジトリ（64 桁コミット ID）が `E0002` で拒否される。
- `src/fetch.rs` の `Repository::init` が `--object-format` なしで `git init --bare --quiet` を実行しているため、SHA-256 リポジトリからの `git fetch` が失敗する。
- `valid_rev` を 40 桁または 64 桁対応にし、`Repository::init` で `rev` の桁数に応じて `--object-format=sha256` を渡す（`[registry]` の `rev` 省略時は SHA-1 試行後に `mismatched algorithms` で SHA-256 再試行する）。

## 目的

Git 2.29 以降で導入された SHA-256 オブジェクト形式リポジトリ（64 桁コミット ID）を、`Tsuzuri.toml` の `[dependencies]`・`[registry]`、`Tsuzuri.lock`、レジストリ `index/<name>.json`、`tsuzuri fetch`、および `tsuzuri publish --git --rev` の全経路で SHA-1 リポジトリと同様に利用できるようにする。

## 変えてはいけない意味

- 既存の SHA-1（40 桁）リポジトリに対する `git init`・`git fetch`・`Tsuzuri.lock` の出力バイト列（`format` 1/2/3）を 1 バイトも変えない。
- 短縮コミット ID・ブランチ・タグ・大文字 16 進・40 桁と 64 桁以外の長さは引き続き `E0002` で拒否する。
- 最小 Git バージョン要件（Git 2.32 以降）とセキュリティ隔離（空 hooks・資格情報無効・bare 取得）を維持する。

## 仕様

1. **`valid_rev` と診断文言（`src/package.rs`）**:
   - `valid_rev(rev)` は `lowercase_hex(rev, 40) || lowercase_hex(rev, 64)` を返す。
   - `GIT_FORM` を `"git dependencies are written as { git = \"https://...\", rev = \"<40 or 64 lowercase hex>\" }"` に更新する。
   - `GIT_REV_RULE` を `"rev must be a full 40- or 64-character lowercase hex commit id; branches and tags are not supported"` に更新する。
2. **一時 bare リポジトリのオブジェクト形式選択（`src/fetch.rs`）**:
   - `ObjectFormat::{Sha1, Sha256}` と `ObjectFormat::of_rev(rev)`（`rev.len() == 64` なら `Sha256`、それ以外は `Sha1`）を追加する。
   - `Repository::init(&self, format: ObjectFormat)` は `Sha256` のときだけ `"--object-format=sha256"` を `git init --bare --quiet` へ追加する。
   - `download` は `ObjectFormat::of_rev(rev)` を使う。
   - `Index::open` は `registry.rev` が `Some(rev)` のときは `ObjectFormat::of_rev(rev)` で 1 回だけ初期化する。`registry.rev` が `None`（`"HEAD"`）のときは `Sha1` で試行し、`fetch` が `"mismatched algorithms"` を含むエラーで失敗した場合のみ新しい一時ディレクトリに `Sha256` で一時 bare リポジトリを再作成して再試行する。
3. **ドキュメント（`docs/language/01-overview-and-declarations.md`）**:
   - git 依存および `[registry]` の `rev` 仕様を「40 桁（SHA-1）または 64 桁（SHA-256）の小文字 16 進」に更新する。

## テスト計画

- `cargo fmt --all -- --check`
- `node scripts/slot.mjs -- cargo clippy --workspace --lib --bins -- -D warnings`
- `node scripts/slot.mjs -- cargo test --locked --lib package::`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_tooling -E 'test(packages::)'`

## 受け入れ条件

- [x] `valid_rev` が 40 桁と 64 桁の小文字 16 進を受理し、7/39/41/63/65 桁・大文字・ブランチ・タグを拒否する単体テストが通過する。
- [x] `git init --object-format=sha256` で作成したローカル `file:///` リポジトリに対して、`tsuzuri fetch`・`tsuzuri build`・`tsuzuri publish --git ... --rev <64桁>`・`Tsuzuri.lock` 再読み込みが成功する統合テストが通過する。
- [x] SHA-256 形式のレジストリ index リポジトリに対して、`[registry]` の `rev` 指定ありおよび `rev` 省略（`HEAD`）の両方で `tsuzuri fetch` が成功する統合テストが通過する。
- [x] `docs/language/01-overview-and-declarations.md` の `rev` 仕様が更新されている。

## 実装と検証（2026-12-31）

- 実装内容:
  - `src/package.rs`: `valid_rev` を 40 桁または 64 桁の小文字 16 進受理へ拡張し、`GIT_FORM` と `GIT_REV_RULE` の文言を更新した。単体テスト `valid_rev_accepts_sha1_and_sha256_lowercase_hex_only` を追加した。
  - `src/fetch.rs`: `ObjectFormat::{Sha1, Sha256}` と `ObjectFormat::of_rev` を追加し、`Repository::init` が `Sha256` のときのみ `--object-format=sha256` を渡すようにした。`download` は `ObjectFormat::of_rev(rev)` を使い、`Index::open` は `registry.rev` 指定時は 1 回で初期化し、`None`（`HEAD`）時は SHA-1 試行後に `mismatched algorithms` で失敗したときのみ新しい一時ディレクトリで SHA-256 へ再試行する。
  - `tests/packages.rs`: `Scratch::repository_sha256` と統合テスト `sha256_git_repositories_support_fetch_build_publish_and_registry` を追加し、`manifest_accepts_git_dependencies`（64 桁受理）と `manifest_rejects_invalid_git_dependencies`（65 桁拒否）を更新した。
  - `docs/language/01-overview-and-declarations.md`: git 依存と `[registry]` の `rev` 仕様を 40 桁（SHA-1）または 64 桁（SHA-256）の小文字 16 進へ更新した。
- 実行した検証コマンドと結果:
  - `cargo fmt --all -- --check`: 通過
  - `node scripts/slot.mjs -- cargo clippy --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）
  - `node scripts/slot.mjs -- cargo clippy --locked --test suite_tooling -- -D warnings`: 通過（警告 0 件）
  - `node scripts/slot.mjs -- cargo test --locked --lib package::`: 21 passed; 0 failed
  - `node scripts/slot.mjs -- cargo test --locked --lib fetch::`: 3 passed; 0 failed
  - `node scripts/slot.mjs -- cargo test --locked --test suite_tooling packages::`: 72 passed; 0 failed（環境に `cargo-nextest` 未導入のため同等の `cargo test` で実行）
- チケットから外れた判断:
  - 既存の `tests/packages.rs` の `manifest_rejects_invalid_git_dependencies` が `"a".repeat(64)` を拒否ケースとして検査していたため、64 桁受理仕様に合わせて拒否ケースを 65 桁へ更新し、64 桁受理ケースを `manifest_accepts_git_dependencies` へ追加した。
- 更新した文書:
  - `docs/language/01-overview-and-declarations.md`
- 変更したファイル一覧:
  - `src/package.rs`
  - `src/fetch.rs`
  - `tests/packages.rs`
  - `docs/language/01-overview-and-declarations.md`
  - `_features/_completed/E42-git-sha256-object-format-dependencies.md`

# PB55: 単発 CLI `tsuzuri check` の無変更時・前段入力キー短絡キャッシュ

| 項目 | 内容 |
| --- | --- |
| ID | PB55 |
| 分類 | 性能（開発速度・単発 CLI `check` 応答時間とピーク RSS） |
| 優先度 | P1（無変更時の単発 CLI `tsuzuri check` を 20 モジュール 78.1 ms / 47.2 MiB から 5〜8 ms / 10〜12 MiB へ短縮し、Blood の 7.8 ms / 12.8 MiB に並べる） |
| 規模 | S |
| 依存 | – |
| 後続 | [PB56](PB56-disk-persisted-root-incremental-check-and-kg-reuse.md), [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 関連 | [PB17](_completed/PB17-pre-analysis-build-cache-short-circuit.md)・[PB38](_completed/PB38-warm-build-canonicalize-hoisting-and-output-stat-memo.md)・[G17](../_features/_completed/G17-incremental-compilation.md) |
| 親 | [PW29](PW29-wave29-blood-benchmark-performance-and-incremental-check.md) |
| 状態 | done |
| 起票 | 2026-12-25（Blood `v0.0.22` 横断ベンチマーク比較・`build20` 20 モジュール計測・HEAD `15d56e32` / `2026.12.22+stable.1` / Apple M1 Max から起票） |
| 承認 | 不要（診断テキスト/JSON・終了コード・KG 鮮度整合を変えない内部キャッシュ） |
| 主な影響ファイル | `src/main.rs`, `src/driver.rs`, `src/cache.rs`, `tests/cache.mjs` |

## 目的

常駐サーバー（`tsuzuri serve`）を使わない単発 CLI の `tsuzuri check` に対し、[PB17](_completed/PB17-pre-analysis-build-cache-short-circuit.md)・[PB38](_completed/PB38-warm-build-canonicalize-hoisting-and-output-stat-memo.md) と同等の前段入力キー短絡キャッシュを導入し、無変更時の `check` を数ミリ秒で返す。

## 現状

合成 20 モジュール（400 関数 DAG、`build20`、Apple M1 Max、非デーモン CLI）の比較:

| 項目 | Tsuzuri | Blood `0.0.22` |
| --- | ---: | ---: |
| クリーン `check` | **78.1 ms / 47.2 MiB** | 341.9 ms / 115.4 MiB |
| 無変更ウォーム `check` | **~78 ms / ~47 MiB** | **7.8 ms / 12.8 MiB** |

原因:

- `src/main.rs:5000` が `let can_use_input_cache = matches!(arguments.action, Action::Build | Action::Run) && ...;` と制限しており、[PB17](_completed/PB17-pre-analysis-build-cache-short-circuit.md) が `tsuzuri check` を対象外にしていた。
- `Action::Check`（既定で KG 有効、`src/main.rs:4804`）で `kg::build::target_for`（`src/kg/build.rs:188`）が `Plan::Fresh` を返して KG 書き出しを省いても、`kg::build::analyze`（`src/kg/build.rs:1018-1021`）は毎回全ルートモジュールの型検査・単相化・借用検査を最初から実行する。

## 進め方

1. `<cache>/inputs/` に `clang`/`lld` のツール識別を一切伴わない軽量な `check` 用メモレコードを追加する（`TSUZURI_CACHE_DIR=""` 時は無効）。
2. キーには次を漏れなく含める（`Arguments::input_frontend_settings` の網羅的分解を再利用）:
   - `frontend_cache::compiler_identity()`（`src/frontend_cache.rs:58-104`、`stat` 1 回）
   - `AnalysisKind`（`program` / `tests`）、`project.orphan_as_dependency`
   - `project.cache_target`（`[sources]` / `@cfg`）
   - `InputFrontendSettings`（`contract_mode`・各種 `--warn-*`・`is_script`）、`project.capabilities`
   - `project.sources` と `project.manifests` の並列 SHA-256（`source_digests_parallel`）
   - `--contracts prove` と `--report *` は対象外にする（または stdout もキー付きで保持）。
3. エラーなしの実行結果のみ保存する（`warnings_text`, `warnings_json`, `has_warnings`, `kg_fresh: Option<[PublishedFileMemo; 2]>`）。
4. ヒット時は `--no-kg` または `kg_matches_fresh(&kg_dir)`＋`kg::build::protect`（[PB38](_completed/PB38-warm-build-canonicalize-hoisting-and-output-stat-memo.md) の `.tsuzuri-kg` / `manifest.json` 2 ファイル検証）を確認し、警告を要求形式（テキスト / `--json`）で再生して `--deny-warnings` 判定後に即終了する。`target/tz/kg/` が削除・改変されていた場合はミス扱いとして KG を再生成する。

## 受け入れ条件

- [x] `build20` の無変更ウォーム `tsuzuri check`（`--no-kg` および既定 KG 有効）が 10 ms 未満・RSS 15 MiB 未満で完了する。
- [x] 警告ありプロジェクトでの `--json` / テキスト警告再生、`--deny-warnings` の終了コード、`--warn-*`・`--target`・`[capabilities]` 変更、`target/tz/kg/` 削除時の再構築、`TSUZURI_CACHE_DIR=""` が `tests/cache.mjs` で全件一致する。
- [x] エラーのある `check` はキャッシュされず、2 回目も同一診断を返す。

## 実装と検証（2026-12-28）

### 実装内容
- `src/cache.rs`: `CHECK_MEMO_FORMAT = 1`・`CheckMemoRecord`・`input_check_key`・`load_check_memo`・`store_check_memo` を追加。`<cache>/inputs/c-<key>.json` に `clang`/`lld` ツール識別・バイナリ全体 SHA-256 なしの軽量メモを保存（`frontend_cache::compiler_identity()` 1 stat + `AnalysisKind`・`orphan_as_dependency`・`cache_target`・`InputFrontendSettings`・`capabilities`・`root`・`sources`/`manifests` 並列 SHA-256）。
- `src/driver.rs` / `src/driver/project.rs`: `AnalysisKind::name` を `pub(crate)` 化し、`PreAnalysisCheckHit`・`PreAnalysisCheckLookup`・`lookup_pre_analysis_check_cache`・`record_pre_analysis_check_cache` を追加（`kg_memo_matches_fresh` を `PreAnalysisHit` と共有）。
- `src/main.rs`: `Action::Check`（`--contracts prove`・`--report *` 除外）で解析前に `lookup_pre_analysis_check_cache` を照会。ヒット時は `--no-kg` または `kg::build::protect`＋`kg_matches_fresh`（未記録時は `target_for`）で KG 鮮度を確認し、テキスト/`--json` 警告を再生して `--deny-warnings` 判定後に即終了。ミス時（KG 削除・改変含む）はエラーなし完了後にメモを保存（`--deny-warnings` で警告終了する際も KG 完了後に記録）。
- `tests/cache.mjs`: PB55 の E2E 検証（テキスト/JSON 警告再生・`--deny-warnings`・`--warn unwrap`・`--target`・`[capabilities]`・`target/tz/kg/` 削除/改変再構築・`TSUZURI_CACHE_DIR=""`・clang 未起動・エラー非キャッシュ）を追加。

### 検証コマンドと結果
- `cargo fmt --all -- --check`: PASS
- `node scripts/slot.mjs -- cargo clippy --workspace --lib --bins -- -D warnings`: PASS（警告 0）
- `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --lib cache:: | cat`: PASS（47/47）
- `node tests/cache.mjs target/debug/tsuzuri`: PASS
- `build20`（20 モジュール・400 関数 DAG、`target/debug/tsuzuri`）実測:
  - クリーン `check`（KG 有効）: 109.68 ms
  - ウォーム `check`（既定 KG 有効）: 中央値 5.41 ms（最小 5.15 ms）・最大 RSS 8.53 MiB（目標 < 10 ms / < 15 MiB 達成）
  - ウォーム `check`（`--no-kg`）: 中央値 4.95 ms（最小 4.70 ms）・最大 RSS 8.23 MiB

### 更新した文書・変更ファイル
- 文書更新: なし（内部キャッシュのためユーザー向け仕様変更なし）
- 変更ファイル: `src/cache.rs`, `src/driver.rs`, `src/driver/project.rs`, `src/main.rs`, `tests/cache.mjs`, `_perfs/_completed/PB55-pre-analysis-warm-check-short-circuit.md`

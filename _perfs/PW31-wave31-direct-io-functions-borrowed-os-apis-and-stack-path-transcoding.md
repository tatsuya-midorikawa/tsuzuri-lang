# PW31: Wave 31: 直接実行 `io def`・標準 OS/IO API の共有借用化・OS パス変換スタック小バッファ化（4 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW31 |
| 分類 | Wave（実装単位の親チケット。`IO<Result<T, E>>` 2 層ネストと `own string` / `own [ubyte]` 伝染の解消、および OS パス変換の一時ヒープ確保除去） |
| 優先度 | P1（[PW30](_completed/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) 完了後に、① OS パス文字列変換のスタック小バッファ化と Windows 直接 UTF-16 `WCHAR` 変換、② `pure def` と対称なゼロサンク直接実行 `io def` と `io (...)` 関数型・呼び出し境界検査、③ 標準 OS/IO API の直接実行 `io def` 化と読み取り引数の共有借用統一、④ `doc`・`api-diff`・`kg`・`find`・LSP・VS Code 対応を実装する） |
| 規模 | L（子チケット 4 件：M 2 件・L 2 件） |
| 依存 | [PW30](_completed/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md), [PM35](PM35-os-path-stack-small-buffer-and-win32-direct-utf16.md), [A64](../_features/A64-direct-style-io-def-and-io-effect-boundaries.md), [E40](../_features/E40-stdlib-direct-io-def-and-shared-borrow-os-apis.md), [E41](../_features/E41-tooling-doc-api-diff-kg-lsp-for-io-def.md) |
| 後続 | – |
| 関連 | [PW29](_completed/PW29-wave29-blood-benchmark-performance-and-incremental-check.md)・[PW30](_completed/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md)・[A19](../_features/_completed/A19-pure-functions.md)・[A20](../_features/_completed/A20-effect-attributes.md)・[E08](../_features/_completed/E08-os-api.md)・[PM23](_completed/PM23-single-buffer-whole-file-read.md) |
| 子チケット | PM35・A64・E40・E41 |
| 状態 | todo |
| 起票 | 2026-12-29（Rust・Blood・Tsuzuri のエラーハンドリング／I/O シグネチャ設計およびメモリ効率監査に基づき起票） |
| 承認 | 承認済み・一部要詳細確認（[GUIDE D-81](../_features/GUIDE.md#d-81-wave-31直接実行-io-def標準-osio-api-の共有借用化os-パス変換スタック小バッファ化の起票pw31pm35a64e40e41) に一覧登録。`PM35` は内部ランタイム最適化のため承認不要。方針として案1・案3＝解決策B・ランタイム改善の導入は利用者が決定済み、各チケットの個別仕様詳細 D1〜D3 を実装前に確認） |
| 主な影響ファイル | `src/runtime/os.c`, `src/runtime/os-windows.h`, `src/runtime/os-wasi.c`, `src/syntax.rs`, `src/parser.rs`, `src/syntax_codec.rs`, `src/formatter.rs`, `src/check.rs`, `src/check/checker_expr.rs`, `src/computation.rs`, `src/effects.rs`, `src/polymorph.rs`, `src/docgen.rs`, `src/api_diff.rs`, `src/kg_capture.rs`, `src/find.rs`, `src/lsp.rs`, `std/Os.tz`, `std/File.tz`, `std/Dir.tz`, `std/Env.tz`, `std/Process.tz`, `std/Time.tz`, `std/Random.tz`, `std/Net.tz`, `std/IO.tc`, `tests/std_argument_order.rs`, `vsc/syntaxes/tsuzuri.tmLanguage.json` |

## 実装者向け早見

- このチケットは **Wave 31（PW31）の親チケット**です。[PW29](_completed/PW29-wave29-blood-benchmark-performance-and-incremental-check.md) および [PW30](_completed/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) が `main` にマージされた後に着手します（`PM35` は `PW29` の `PM32` 完了後に先行着手可能です）。
- 型構文の記号糖衣（`T?` / `T ! E`）や暗黙エラー型推論（`Result<T, _>`）は導入せず、**① 直接実行エフェクト関数 `io def`（サンク確保 0 回・直接 `call` ABI）、② 標準 OS/IO API の `io def` 化と読み取り引数の共有借用（`string` / `[ubyte]` / `[string]`）統一、③ C ランタイムでのパス文字列変換のスタック小バッファ化** の 3 施策のみで、シグネチャの簡潔化と実行時ヒープ確保削減を同時に達成します。
- 共有合成ホットスポット（`docs/language.md`・`docs/architecture.md`・`_features/README.md`・`_perfs/README.md`）は並列レーン内では編集せず、章ファイル（`docs/language/*.md`・`docs/architecture/*.md`）の編集と `_completed/` への移動を各コミットで行い、統合ブランチの最終コミットで `node scripts/gen-docs.mjs` と `node scripts/repo-kb.mjs build` を 1 回実行します（G70）。

## 目的

1. **シグネチャと本体の 2 層ネスト解消（`IO<Result<T, E>>` → `Result<T, E>`）**:
   - `pure def` と対称な直接実行 `io def`（[A64](../_features/A64-direct-style-io-def-and-io-effect-boundaries.md)）により、クロージャレコード `IO<T>` の構築・間接呼び出し・キャプチャ環境確保をゼロにし、`ref`・`ref mut`・`Drop` 型（`ref Context`）・`@no_alloc` をそのまま利用可能にする。
   - 未実行のファーストクラス遅延アクションが必要な箇所だけ `IO { ... }` で明示的にクロージャ化するゼロコスト設計へ整理する。
2. **引数側の `own string` / `own [ubyte]` 伝染の解消**:
   - `File`・`Dir`・`Env`・`Process`・`Net`・標準入出力 `IO` を `io def` へ統一し、読み取り専用のパス名・環境変数名・プロセス引数・書き込みバイト列・出力値をすべて共有借用引数へ移行する（[E40](../_features/E40-stdlib-direct-io-def-and-shared-borrow-os-apis.md)）。これにより呼び出し側での `own` 伝染、不要な `strdup`、および大容量書き込みバッファの複製を排除する。
3. **OS パス境界での一時ヒープ確保ゼロ化**:
   - POSIX / WASI の 512 B スタック UTF-8 バッファ変換と Windows の 260 `wchar_t` スタック直接 UTF-16 変換（[PM35](PM35-os-path-stack-small-buffer-and-win32-direct-utf16.md)）により、通常長のファイルパス操作における `Os.encode` と `tz_os_name` / `tz_os_wide_ex` の一時ヒープ確保（2〜3 回／回）を 0 回にする。
4. **ツールチェーン全体の `io def` 対応**:
   - `doc`・`api-diff`・`kg`・`find`・LSP・VS Code ハイライトで `io def` と `io (...)` 関数型を一貫して表示・差分検証できるようにする（[E41](../_features/E41-tooling-doc-api-diff-kg-lsp-for-io-def.md)）。

## 着手条件と停止条件

### 着手条件

- [PW29](_completed/PW29-wave29-blood-benchmark-performance-and-incremental-check.md) と [PW30](_completed/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) の関連先行チケット（`PM32`・`A63`・`E39`）が `main` にマージ済みであること。
- `A64`・`E40`・`E41` の個別仕様決定事項（[GUIDE D-81](../_features/GUIDE.md#d-81-wave-31直接実行-io-def標準-osio-api-の共有借用化os-パス変換スタック小バッファ化の起票pw31pm35a64e40e41)）が確認されていること（`PM35` は承認不要）。

### 停止条件

- **S1**: `io def` を使用しない純粋計算・コレクション処理の生成 LLVM IR、実行速度、または単相化予算（`honors_the_exact_specialization_limit`）や 2 MiB スタック深度上限テストに悪化が生じた場合。
- **S2**: `PM35` のスタックバッファ追加により `tzroutine` の最小スタッククラス（Class 0: 48 KiB、PM13 の OS 呼び出しフレーム上限 4,096 B）を超えるフレームが生じた場合。

## 子チケット一覧

| ID | 領域 | 内容 | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- |
| [PM35](PM35-os-path-stack-small-buffer-and-win32-direct-utf16.md) | 1. OS ランタイム高速化 | OS パス変換の 512 B スタック小バッファ化と Windows 直接 UTF-16 `WCHAR` 変換による一時ヒープ確保の除去 | P1 | M | 不要 |
| [A64](../_features/A64-direct-style-io-def-and-io-effect-boundaries.md) | 2. コア言語・型と効果 | `pure def` と対称な直接実行 `io def` 宣言・`io (...)` 関数型・呼び出し境界検査と暗黙 `Result`/`Maybe` 期待型伝播の整合 | P1 | L | 要承認（D1〜D3） |
| [E40](../_features/E40-stdlib-direct-io-def-and-shared-borrow-os-apis.md) | 3. 標準ライブラリ | 標準 OS / 入出力 API の直接実行 `io def` 統一・読み取り引数の共有借用化・`tsuzuri fix` 移行支援 | P1 | L | 要承認（D1〜D3） |
| [E41](../_features/E41-tooling-doc-api-diff-kg-lsp-for-io-def.md) | 4. 開発ツール連携 | `doc`・`api-diff`・`kg`・`find`・LSP・VS Code 拡張での `io def` / `io (...)` 表示と互換性差分検査 | P1 | M | 要承認（D1） |

## 仕様

### レーン構成（2 段ファンアウト並列実装）

第 1 段でファイル非重複の `PM35`（C ランタイム）と `A64`（コンパイラフロントエンド・エフェクト検査）を並列に進め、第 2 段で `E40`（`std/` モジュール移行）と `E41`（CLI ツール・LSP・VS Code 拡張）を並列に進められる。

| 段階・レーン | 子チケット | 前提チケット | 主に変えるファイル |
| --- | --- | --- | --- |
| 第 1 段・レーン A（OS ランタイム） | [PM35](PM35-os-path-stack-small-buffer-and-win32-direct-utf16.md) | (`PM32`) | `src/runtime/os.c`, `src/runtime/os-windows.h`, `src/runtime/os-wasi.c`, `std/Os.tz` |
| 第 1 段・レーン B（コア言語） | [A64](../_features/A64-direct-style-io-def-and-io-effect-boundaries.md) | (`A63`) | `src/syntax.rs`, `src/parser.rs`, `src/syntax_codec.rs`, `src/formatter.rs`, `src/check.rs`, `src/check/checker_expr.rs`, `src/computation.rs`, `src/effects.rs` |
| 第 2 段・レーン A（標準ライブラリ） | [E40](../_features/E40-stdlib-direct-io-def-and-shared-borrow-os-apis.md) | `A64`, `PM35` | `std/File.tz`, `std/Dir.tz`, `std/Env.tz`, `std/Process.tz`, `std/Time.tz`, `std/Random.tz`, `std/Net.tz`, `std/IO.tc`, `tests/std_argument_order.rs` |
| 第 2 段・レーン B（開発ツール） | [E41](../_features/E41-tooling-doc-api-diff-kg-lsp-for-io-def.md) | `A64`, (`E39`) | `src/docgen.rs`, `src/api_diff.rs`, `src/kg_capture.rs`, `src/find.rs`, `src/lsp.rs`, `vsc/syntaxes/tsuzuri.tmLanguage.json` |

## 決定事項

- **D1（スコープの限定）**: 型構文糖衣（`T?` / `T ! E`）および暗黙エラー共用体拡大・`_` 推論は本 Wave には含めず、ゼロコスト性が保証された直接実行 `io def`（案3＝解決策B）、標準 OS/IO API の共有借用引数化（案1）、および `os.c` パス変換のスタック小バッファ化のみを実装する。
- **D2（遅延アクションとの役割分担）**: ファーストクラスの遅延アクション型 `IO<'a>` と `IO { ... }` コンピュテーション式ビルダーは `std/IO.tc` に維持し、未実行アクションを値として保持・合成したい箇所でのみ明示的に `IO { ... }` を使うモデルとする。

## 受け入れ条件

- [ ] 子チケット 4 件（`PM35`・`A64`・`E40`・`E41`）がすべての受け入れ条件を満たして完了し、`_completed/` へ移動されている。
- [ ] 通常長（UTF-8 で 511 B 以下、Windows で 247 UTF-16 コード単位以下）のファイルパスに対する `File.read_all` / `File.stat` 等で、パス文字列変換に伴う一時ヒープ確保が `--allocator counting` 実測で 0 回になっている。
- [ ] 全 5 ネイティブターゲットおよび WebAssembly（既定・`--wasm-host wasi`・`--wasm-feature jspi`・`--wasm-feature net`）、`-O0` / `-O3`、ASan、`node scripts/check-pr-ready.mjs` がすべて通過している。
- [ ] `docs/language.md`、`docs/architecture.md`、`docs/stability.md`、`README.md`、および `tsuzuri-docs` が同期更新されている。

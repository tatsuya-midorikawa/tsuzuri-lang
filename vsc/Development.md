# Tsuzuri IDE の開発

この文書は、Tsuzuri の VS Code 拡張機能を開発・検証する開発者向けです。
利用者向けの使い方は [README.md](README.md)、パッケージ作成と Marketplace への公開手順は [Publishing.md](Publishing.md) を参照してください。

Tsuzuri の編集・ビルド・実行・テスト・ソースデバッグ・AI エージェント連携（MCP / Language Model Tools）を VS Code へ統合します。
OS／CPU 別 VSIX にコンパイラとビルド用ツールチェーンを同梱し、利用者による Rust・Clang・Zig・OS SDK の追加インストールは不要です。

## 導入

1. VS Code 1.103 以降を用意します。
2. 拡張ホストの OS／CPU に合った `tsuzuri-<YYYY.MMDD.N>-<target>.vsix`（例: `tsuzuri-2026.1229.1-darwin-arm64.vsix`）を、拡張機能ビューの **Install from VSIX...** からインストールします。
3. Tsuzuri のプロジェクトフォルダを開いて信頼し、`.tz`・`.tt`・`.tc` を開きます。

新規プロジェクトは **Tsuzuri: New Project** で空フォルダを選び、名前空間を入力します。コンパイラの `tsuzuri new <folder> --namespace <name>` が、`namespace` を記述した `Tsuzuri.toml`、同じ名前空間を宣言する `Main.tz`、`.gitignore`、`AGENTS.md`、`llms.txt` を作成します。既存ファイルは上書きされません。
通常のプロジェクトに `tasks.json` や `launch.json` の作成は不要です。実行ファイルは `.tsuzuri/` 以下へ生成されます。
デバッグ対応環境では、初回 F5 時に同梱の公式 CodeLLDB VSIX がオフラインで自動インストールされます。
既に CodeLLDB が入っている場合はそのまま利用され、ダウングレードは行われません。

## 配布対象

| target | 編集・診断・整形・ビルド・実行・テスト | ソースデバッグ |
| --- | --- | --- |
| darwin-arm64 | 有効 | CodeLLDB |
| linux-x64 | 有効 | CodeLLDB |
| linux-arm64 | 有効 | CodeLLDB |
| win32-x64 | 有効 | CodeLLDB |
| win32-arm64 | 有効 | 未対応。ほかの機能には影響しません |

対応するのは上の 5 環境だけです。Intel Mac、x86 32-bit、その他の OS／CPU は対象外です。
macOS は Apple Silicon 上のネイティブ arm64 だけです。Rosetta の x64 版 VS Code や Node.js は使わず、ツールチェーンの Clang も `-dumpmachine` が `arm64-apple-*` または `aarch64-apple-*` を返すものを使います。作成と再検証の両方で確認します。
拡張機能は起動時に拡張ホストの OS／CPU を検査し、対象外では対応ホスト一覧を含むエラーで停止します。LSP、MCP、ビルド、実行、テストは開始せず、開発用の `compilerPath`／`toolchainPath` を指定しても対象環境は増えません。
Windows ARM64 ではデバッグ用依存を要求せず、デバッグボタンも表示しません。
Linux は glibc ベースの VS Code 対応環境を対象とし、Alpine/musl の拡張ホストは対象外です。生成される Linux プログラムは同梱 musl を使います。
Remote SSH／WSL／Dev Containers では拡張機能をリモート側へ導入し、その拡張ホストに合う VSIX を選択します。Web 版 VS Code／仮想ワークスペースは対象外です。

**検証状況:** macOS ARM64 では実際の VS Code 上の編集からデバッグ・AI ツール呼び出しまで確認済みです。
他の OS／CPU の実機試験はこの作業環境では実行していません。[5 環境の CI](../.github/workflows/vscode.yml) が各ホストでツールチェーン、拡張機能、インストール済み VSIX を検証します。配布・起動の対応範囲と、Windows ARM64 のソースデバッグ未対応は区別します。
OS の最小版は VS Code、同梱 LLVM バイナリ、CodeLLDB の要件をすべて満たす必要があります。別 OS での動作保証をクロスコンパイルだけで主張しません。

## 編集機能

- シンタックスハイライト（全 `@` 属性、30 種の SIMD／マスク型、数値接尾辞、入れ子コメント、文字列補間、`io` / `pure` / `own` 修飾子）。
- 未保存バッファのエラー・警告、UTF-16 位置変換、関連位置、外部ファイル変更の再診断。
- 型・ドキュメントコメント（`///`）・推論エフェクト・コントラクト・診断 `explain` 案内のホバー、定義ジャンプ、アウトライン、パンくずリスト。
- 言語サーバによるローカル変数・レコードフィールド・モジュールメンバ・名前空間モジュールの補完、参照検索、名前変更（`F2`）、ワークスペースシンボル検索、シグネチャヘルプ、セマンティックトークン、暗黙複製の inlay hint。
- 言語サーバでメモリ検証したクイックフィックスと `source.fixAll.tsuzuri` 一括修正。
- 静的フォールバック補完（予約語・文脈キーワード・型・`std/` の `io def` / `pure def` / `const def` / クラスメソッドを含む標準ライブラリ関数）とスニペット。
- 公式フォーマッタによる整形、括弧補完、コメント切り替え、インデント、折りたたみ。
- 複数ワークスペース、プロジェクト別言語サーバ、再起動コマンド。
- **Tsuzuri: Open Documentation** から利用できる同梱日本語ハンドブック。

推論型・借用の inlay hint と、型別名・`class`・メソッド・`export` 関数の名前変更はまだ提供していません。
整形は未保存テキストを専用一時領域へ渡し、公式フォーマッタの AST 保存検査に成功した編集だけを返します。ディスク上のソースは直接上書きされません。

## AI エージェント連携（`vsc/src/ai.ts`）

- **常駐 MCP セッションプール（`McpPool` / `McpSession`）**: プロジェクトルートごとに読み取り専用の `tsuzuri mcp --root <root>` を 1 プロセス常駐させ（作業ディレクトリは `os.tmpdir()`、最大 8 ルート LRU）、標準ライブラリナレッジグラフと事前索引済み型検索テーブル（`StdFindIndex` / `ViewFindIndex`）をメモリ上に保持します。初回は `TSUZURI_CACHE_DIR` の `kg-std` キャッシュもバックグラウンドで温めます。
- **MCP Server Definition Provider**: `contributes.mcpServerDefinitionProviders`（ID: `tsuzuri.mcp`）と `vscode.lm.registerMcpServerDefinitionProvider` で、開いている各 Tsuzuri プロジェクトの `McpStdioServerDefinition` を自動提供します。
- **Language Model Tools**: `contributes.languageModelTools` と `vscode.lm.registerTool` で 9 種の読み取り専用ツール（`tsuzuri_guide`、`tsuzuri_check`、`tsuzuri_explain`、`tsuzuri_find`、`tsuzuri_symbol`、`tsuzuri_brief`、`tsuzuri_search`、`tsuzuri_callers`、`tsuzuri_fix_plan`）を登録し、常駐 `McpPool` へ直接ルーティングします。
- **ターミナル・CLI AI ツール連携**: 起動時（`onStartupFinished` を含む）に `<globalStorage>/bin` へ `tsuzuri` だけのシム（macOS / Linux はシンボリックリンク、Windows は `tsuzuri.cmd` と POSIX シェルラッパ）を生成し、`context.environmentVariableCollection` で統合ターミナルの `PATH` と `TSUZURI_CACHE_DIR` を自動設定します（同梱の `clang` や `lld` は `PATH` へ公開しません）。
- **設定支援コマンド**: `Tsuzuri: Configure AI Agents`（`tsuzuri.configureAi`）で、外部シェルの `PATH` と 4 種の CLI AI ツール（Claude Code `~/.claude.json`、GitHub Copilot CLI `~/.copilot/mcp-config.json`、Gemini CLI `~/.gemini/settings.json`、Codex CLI `~/.codex/config.toml`）への一括登録・解除（登録後は拡張機能更新時に起動時自動追従）、外部クライアント向け MCP JSON のコピー、`.vscode/mcp.json` の出力、`AGENTS.md`・`llms.txt` の最新化を行います。

## ビルド・実行・テスト

エディタ右上の実行・デバッグ・ビルドボタン、コマンドパレット、ステータスバーの **Tsuzuri** から操作します。
**Tasks: Run Build Task** にも Tsuzuri のタスクを提供します。ビルド・実行・テストの前に未保存ファイルが保存されます。
Run は統合ターミナルを使うため、`IO.gets` の標準入力も利用できます。

Test Explorer はコンパイラの `test --list --json` で検出し、検出時にテスト本体や LLVM は実行されません。
コンパイラが標準エラー出力なしで非ゼロ終了コードまたはシグナル終了した場合、エラーメッセージに対象ルートディレクトリと終了コード（または終了シグナル）が記載されます（G59）。
同名テストも index で区別し、個別実行、全件実行、失敗位置、所要時間、キャンセル、`Native (O0)`／`Native (O3)`／`Debug` プロファイル、保存後の再検出を扱います。
宣言編集で index が変わった古いテスト選択は拒否され、誤ったテストは実行されません。

**Tsuzuri: Build WebAssembly** は同梱 Clang／`wasm-ld` で WASM を生成します。
WASM のホスト実行・ブラウザデバッグ、CLI の `test --target wasm32` に必要な外部 Node.js は、この拡張機能の通常 native テスト／デバッグとは別です。

## デバッグ

F5 または **Tsuzuri: Debug Project** は `-O0 -g --trap-info` でビルドして CodeLLDB を起動します。
ブレークポイント、ステップ、呼び出しスタック、ローカル変数、Watch、Debug Console、統合ターミナルが利用できます。
同梱の LLDB フォーマッタ（`resources/lldb/tsuzuri_lldb.py`）が自動で読み込まれ、文字列、配列、リスト、ユニオン（`Maybe`・`Result`）、`Map`、`Set`、関数値が Tsuzuri の値として表示されます。テスト単体のソースデバッグも Testing ビューの **Debug** プロファイル（`testRunnerPath`）から利用できます。
macOS では、`tsuzuri --help` に `--debug-map` 行があるコンパイラなら、デバッグビルドとテストのデバッグビルドに `--debug-map` を付与し（PB26・PB31。`test` ランナー対応はその行に `test` の語があるかで判定）、`dsymutil` を実行しません。CodeLLDB は実行ファイルの debug map が指すビルドキャッシュの object から DWARF を読み込みます。`.dwarf` が生成されたとき（古いコンパイラ、またはキャッシュに object を保持できないビルド）だけ `target symbols add` で読み込みます。Watch／Debug Console での完全な Tsuzuri 式評価は未対応で、LLDB の C 式として評価されます。
Windows ARM64 はデバッグ開始時に非対応を説明し、通常の実行・テストは利用できます。
必要な場合だけ `launch.json` で `type: "tsuzuri"`、`request: "launch"`、`project`、`args`、`env`、`stopOnEntry` を指定します。

## 設定

| 設定 | 既定値 | 用途 |
| --- | --- | --- |
| `tsuzuri.projectPath` | 空 | workspace からの相対、または絶対プロジェクトディレクトリ。空なら `Main.tz`／`Tsuzuri.toml` を探索し、なければほかのプロジェクトを含まない最も上のディレクトリ |
| `tsuzuri.optimization` | 3 | build／run の最適化レベル。debug は常に O0 |
| `tsuzuri.denyWarnings` | false | 警告でも check／build／run を失敗させる |
| `tsuzuri.compilerPath` | 空 | 開発用コンパイラの絶対パス。通常は変更不要 |
| `tsuzuri.toolchainPath` | 空 | 開発用ツールチェーンの絶対パス。通常は同梱物を使用 |

通常は最も近い `Main.tz`／`Tsuzuri.toml` をプロジェクト root とします。親 root の下に独立プロジェクトを置く構成は、別 workspace folder に分けるか `projectPath` を明示してください。
`Main.tz`／`Tsuzuri.toml` が workspace folder まで見つからないファイルの root は、下に `Main.tz`／`Tsuzuri.toml` も、モジュール発見が失敗する条件（1024 個を超えるディレクトリ、深さ 16 以上のディレクトリ、4096 個を超えるソース、ソースまたはディレクトリの symlink（壊れた symlink を含む）、通常ファイルでないソース、`ENOENT`・`ENOTDIR` 以外の理由で一覧を読めないディレクトリ）も含まない最も上のディレクトリです（`vsc/src/core.ts` の `ProjectRoots`。`.` で始まる名前とナレッジグラフのディレクトリは数えません。ナレッジグラフのディレクトリはモジュール発見と同じく symlink を辿らずに調べて通常ファイルの `.tsuzuri-kg` を持つディレクトリです。一覧を読めなくても数えず、検索権限がないディレクトリは `.tsuzuri-kg` があってもナレッジグラフとみなしません）。大文字と小文字を区別しないボリューム（macOS・Windows の既定）では、`tsuzuri.toml` のように大小文字だけが異なる名前も印として数えます。
ファイルのディレクトリ自体がそれを含む場合（パッケージと同じフォルダ直下のファイル）は、そのディレクトリが残る root になります。`tsuzuri check` と同じくパッケージを含めて読みますが、言語サーバは selector `<root>/*.{tz,tt,tc}` で直下のファイルだけを受け持ち、直下でないファイルの診断とワークスペースシンボルを middleware で捨てます。1 つのファイルを 2 つの言語サーバが受け持つのは、`Main.tz`／`Tsuzuri.toml` を持つ root の下に別プロジェクトを置いたときだけです。
走査は幅優先で、調べたディレクトリごとの結果と一覧を読んだディレクトリごとの項目を cache します。workspace folder の下でファイルまたはディレクトリが作成・削除されると cache が破棄され、300 ms 後に root または残る root の種別が変わった言語サーバ、フォルダが消えるか移動された言語サーバ、開いている文書が使わず `Main.tz`／`Tsuzuri.toml` もソースも下に持たなくなった root（残る root を除く）の言語サーバが停止・再起動され、対応するテスト root と常駐 MCP セッションも同期されます。ただし、workspace folder からの相対パスに `.` で始まる部分があるもの（`.git` など）と `target/tz/kg/` 配下の作成・削除では決め直しません。消えたフォルダに開いたままの文書や、未保存変更がなくディスクから削除済みの保存済み文書には言語サーバもテスト root も作られません（G43）。
言語サーバと MCP サーバは一時ディレクトリ（`os.tmpdir()`）を作業ディレクトリにして起動されます。Windows では実行中プロセスの作業ディレクトリを削除・移動できないため、プロジェクト root を作業ディレクトリにしないことでパッケージフォルダの削除・移動を妨げません。
信頼していない workspace ではコード・コンパイラ・MCP サーバ・設定由来のプログラムを起動しません。テレメトリは追加していません。
プロセスは引数配列で起動され、ユーザのパスがシェルコードとして評価されることはありません。

## 拡張機能の開発

以下は拡張機能を作る開発者向けです。完成した VSIX の利用者には不要です。
Rust stable、Node.js 24、npm、LLVM 21 が必要です。macOS の再配置には `install_name_tool`／`codesign`、Linux には `patchelf`、Windows には Rust ビルド用 MSVC 環境を使います。

```sh
cd vsc
npm ci
LLVM_PREFIX=/absolute/path/to/llvm21 npm run toolchain
npm run test:unit
node ../tests/platforms.mjs
npm run test:toolchain
npm test
npm run vsix
npm run test:installed
```

Homebrew の LLVM と lld が別パッケージの場合は `TSUZURI_WASM_LD=/absolute/path/to/wasm-ld` も指定します。
`TSUZURI_PREBUILT_TOOLCHAIN_BINS` に、同じ入力からビルド済みの `tsuzuri` と `tsuzuri-clang`（Windows は `.exe`）を置いたディレクトリ（絶対パスまたはリポジトリからの相対パス）を指定すると、`npm run toolchain` は `cargo build --release` とランチャーの `rustc` を実行せず、その 2 つをコピーします。片方でも無ければエラーになります。CI では、入力ハッシュが完全に一致するキャッシュを復元したとき（`vscode.yml`）と、`.github/actions/release-compiler` が用意した PGO なしコンパイラを使うとき（PR の `vscode.yml`、`targets.yml`、`windows.yml` の job `bundle`）に指定します。手元リリース時は指定せず最新ソースからビルドします。
Windows は環境変数 `LLVM_PREFIX` に LLVM 21 のインストール先を指定します。ターゲットの CPU と Node／Rust／LLVM の CPU を一致させてください。
開発・パッケージ作成・再検証・IDE 統合テストのホストも上の 5 環境だけです。対象外では既存ツールチェーンや VSIX があっても処理の最初にエラーとなり、VS Code 取得やネイティブツール起動は行われません。
`npm test` は隔離された VS Code 1.103.2 を取得します。既存 VS Code を使う場合は `VSCODE_EXECUTABLE_PATH` を実行ファイルの絶対パスにします。
Linux の GUI なし環境では `xvfb-run -a npm test` を使います。

`npm run toolchain` は LLVM、再配置済み共有ライブラリ、Zig 0.16.0 の SDK／libc、コンパイラ、対応環境の CodeLLDB 1.12.3 を同梱します。
LLVM IR のオブジェクト化は Clang、C runtime のコンパイルと再配置可能（`-r`）・非 Mach-O リンクは SDK を内包する Zig、macOS の Mach-O 最終リンクは同梱 LLD（`-flavor darwin -fixup_chains`、Zig 同梱の `libSystem.tbd` に対してリンク）が担当します。意味を変更する fast-math は追加しません。
Windows ARM64 では Zig 0.16.0 がリンク中に異常終了するため、Zig の代わりに llvm-mingw 20251216（LLVM 21.1.8）の MinGW-w64 sysroot と compiler-rt を同梱し、C runtime とリンクも同梱 Clang と `ld.lld` が担当します。
ダウンロードは固定 SHA-256 で検証され、ライセンスが同梱されます。生成物は git 管理せず、npm の lockfile とビルドスクリプトを管理します。

`npm run vsix` は manifest と全ツールのハッシュを検証してから platform-specific VSIX を作り、アーカイブ内の全ツールのハッシュ・実行権限・必須ファイルを再検証します。
`npm run vsix:verify` もホストとツールチェーンの OS／CPU を照合します。`npm run test:unit` は起動時と開発用コンパイラ解決時の対象外ホスト拒否、5 環境の機能判定、Windows ARM64 だけのデバッグ無効化、AI／MCP セッションプールを検証します。`tests/platforms.mjs` は配布設定・CI マトリクス・この文書と公開手順の対応表を照合し、対象外での VSIX 作成・再検証と IDE 統合テスト拒否も検証します。CI は各ホストで両方を実行します。
`dist/tsuzuri-<YYYY.MMDD.N>-<target>.vsix` と SHA-256 ファイルが成果物です。`npm run vsix:verify` で再検証できます。
検証は native／WASM O0／O3、同梱物の別パス移動、システム Clang／SDK の遮断、IO、並列テスト、Unicode 診断、複数 root、実際の LLDB 停止と変数、常駐 MCP プールと Language Model Tools 呼び出しを含みます。
`test:installed` は空の拡張プロファイルへ VSIX をインストールし、開発フォルダではなく配布物コードで同じ IDE 試験を行います。macOS ARM64 では VS Code 1.103.2 と作業環境の VS Code で確認済みです。
秘密情報検査は拡張コードと同梱文書に対して実行し、大きなバイナリ群は manifest の全件ハッシュ検証で管理します。
CI は自動公開せず成果物を保存します。Marketplace の publisher 登録・署名・公開は別のリリース作業です。

## Marketplace の掲載文

[README.md](README.md) は Marketplace と拡張機能の詳細画面に表示される利用者向けの説明です。ビルド手順や検証状況はこの文書に書きます。
README のスクリーンショットは [images](images) に置きます。VSIX には含めず、`npm run vsix` が README 内の相対リンクを GitHub の `vsc/` 以下の URL へ書き換えます。
Marketplace は公開後も GitHub の既定ブランチから画像を読み込むため、画像を `main` へマージ・push してから公開してください。
`npm run resources` は同梱ハンドブック用に README と画像をコピーするため、オフラインでも同じ画面を表示できます。

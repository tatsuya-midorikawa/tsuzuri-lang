# Tsuzuri for Visual Studio Code

[Tsuzuri](https://github.com/tatsuya-midorikawa/tsuzuri-lang) は、関数型の式と所有権モデルを備え、LLVM でネイティブコードと WebAssembly を生成するプログラミング言語です。
この拡張機能をインストールするだけで、VS Code 上で Tsuzuri のコーディング、実行、テスト、デバッグ、AI エージェント連携を完結できます。

![ブレークポイントで停止し、ローカル変数と呼び出し履歴を表示している画面](images/debugging.png)

## 特長

- **追加インストール不要**: コンパイラ、LLVM、リンカ、C ランタイム、デバッガが同梱されているため、追加のツールやランタイムを導入する必要はありません。
- **書きながら即時検証**: 保存前から構文・型・所有権のエラーと警告が表示され、ホバーで型・エフェクト・コントラクト・ドキュメントを確認できます。
- **ボタンひとつで実行**: エディタ右上のボタンからビルド、実行、デバッグを開始できます。`tasks.json` や `launch.json` は不要です。
- **テスト統合**: `test` 宣言が Test Explorer に一覧表示され、全件実行・個別実行・1 件デバッグを切り替えられます。
- **ソースデバッグ**: ブレークポイント、ステップ実行、Tsuzuri 関数名の呼び出し履歴、専用フォーマッタによる値の表示を利用できます。
- **AI エージェント連携（Custom Instructions・MCP・Language Model Tools・CLI 連携）**: Tsuzuri のコーディング規約（Linux kernel coding style ベース）・関数型イディオム・全小文字短縮サフィックス規則をまとめた Custom Instructions、同梱コンパイラの読み取り専用 MCP サーバ（`tsuzuri mcp`）、9 種の VS Code Language Model Tools、および統合ターミナルへの `tsuzuri` CLI パスが自動登録され、常駐ナレッジグラフから型検索・診断・呼び出し元解析・言語ガイドを直接利用できます。外部ターミナルや CLI AI ツールへの一括設定も備えています。
- **オフライン言語仕様**: 日本語の言語仕様ハンドブックが同梱されています。

## はじめに

### 1. インストール

拡張機能ビュー（Windows / Linux は `Ctrl+Shift+X`、macOS は `Cmd+Shift+X`）で **Tsuzuri** を検索し、**Install** を選びます。
OS と CPU に合うパッケージが自動で選ばれます。対応環境は後述の「対応環境」を参照してください。

### 2. プロジェクトを作る

1. コマンドパレット（Windows / Linux は `Ctrl+Shift+P`、macOS は `Cmd+Shift+P`）で **Tsuzuri: New Project** を実行します。
2. 空のフォルダを選びます。
3. プロジェクトの名前空間（例: `Acme::MyApp`）を入力します。入れ子の名前空間は `::` で区切ります。既定値にはフォルダ名を PascalCase に変換した名前が入ります。次のファイルが作成され、そのフォルダが新しいウィンドウで開きます。

| ファイル | 内容 |
| --- | --- |
| `Main.tz` | 名前空間の宣言、プログラムのエントリポイント、テストの例 |
| `Tsuzuri.toml` | パッケージ名、バージョン、既定の名前空間（`namespace`） |
| `.gitignore` | ビルド成果物の `.tsuzuri/` とナレッジグラフの `target/` を Git 管理対象から除外 |
| `AGENTS.md`・`llms.txt` | AI エージェント向けのルールと索引（英語）。`tsuzuri guide`・`tsuzuri mcp`・ナレッジグラフの使い方を案内 |

これらのファイルは同梱コンパイラの `tsuzuri new` によって生成されます。

フォルダを信頼するかどうか確認されたら、信頼を選びます。信頼していないフォルダでは、コンパイラやプログラムは起動されません。
既存のフォルダでも、`Main.tz` または `Tsuzuri.toml` があれば Tsuzuri のプロジェクトとして認識されます。

### 3. Hello, World を表示する

`Main.tz` を開き、次の内容にします。

```tsuzuri
namespace MyApp

def main :: unit -> i32 = \() ->
    IO.puts "Hello, World!"
    0

test "adds numbers" = assert (1 + 2 == 3)
```

- `namespace MyApp` は、このモジュールが属する名前空間です。ファイルの先頭に書きます。作成した `Main.tz` には、入力した名前空間が入っています。
- `def main :: unit -> i32` はプログラムのエントリポイントです。`\() ->` の後に字下げした行が本体で、最後の `0` がプロセスの終了コード（0 は成功）です。
  コマンドライン引数を受け取る場合は `def main :: Array<string> -> i32 = \args ->` と書きます（スニペット `mainargs`）。
- `IO.puts "..."` は文字列と改行を標準出力へ直接書き込みます。I/O を呼び出す補助関数には `io def` を付けます（スニペット `iodef`）。
- `test "名前" = assert (条件)` はテスト宣言です。通常のビルドには含まれません。

エディタ右上の ▷（**Run Project**）を押します。ファイルが保存されてビルドされ、ターミナルに `Hello, World!` が表示されます。

![Run Project でビルドし、ターミナルに Hello, World! を表示した画面](images/hello-world.png)

## 使い方

### コードを書く

- 構文ハイライト、括弧の自動補完、コメントの切り替え、折りたたみ。
- 入力中の構文・型・所有権・エフェクトのエラーと警告（未保存バッファもリアルタイム検査）。
- 型、ドキュメントコメント（`///`）、推論エフェクト、コントラクト（`@requires` / `@ensures`）のホバー表示、定義への移動、アウトライン、パンくずリスト。
- Format Document（Windows / Linux は `Shift+Alt+F`、macOS は `Shift+Option+F`）による公式フォーマッタでの整形。
- キーワード、型、標準ライブラリ関数の補完（`io def` / `pure def` / `const def` / 型クラスメソッドを含む）。言語サーバによるローカル変数、レコードのフィールド、モジュールのメンバ（`.` の後）、名前空間のモジュール（`Sample::` の後）の補完（`namespace` と `using` を考慮）。
- 参照の検索と強調表示、名前の変更（`F2`。意味が変わる変更は拒否）、ワークスペースのシンボル検索、シグネチャヘルプ、セマンティックハイライト。
- コンパイラがメモリ上で検証した診断クイックフィックス（未使用変数の `_` 付与、`match` の不足ケース補完、誤記の置換、廃止記法 `E1040` の移行修正など。対象コードのエラー件数が減り、ほかのコードのエラーが増えないものだけを提示）。
- 文書の確実な（`certain`）修正案をまとめて適用する **Fix all auto-fixable problems**（`source.fixAll.tsuzuri`）。保存時に自動適用するには、設定へ `"editor.codeActionsOnSave": {"source.fixAll.tsuzuri": "explicit"}` を追加します。
- エラー箇所のホバーに診断の kind 名と `tsuzuri explain <kind>` コマンドを表示。
- ムーブ箇所、借用箇所、最初の定義などの関連位置を問題パネルとホバーに表示。
- `def`、`defrec`、`puredef`、`constdef`、`iodef`、`main`、`mainargs`、`namespace`、`using`、`test`、`bench`、`record`、`union`、`match`、`try`、`tryfinally`、`tzroutine`、`select`、`cfg`、`contract`、`class`、`doc` のスニペット。

![関数にカーソルを合わせ、型とドキュメントコメントを表示した画面](images/hover.png)

エラーは波線と問題パネルに表示されます。
入力中のエラーと警告は言語サーバが出力し（問題パネルの source は `tsuzuri`）、修正すると消えます。
開いていないファイルの削除・改名・移動（フォルダ単位の移動を含む）でプロジェクトから外れたファイルや、修正した `Tsuzuri.toml` の診断も消え、エディタを閉じた後のディスク変更（`git checkout` など）も反映されます。
プロジェクトを読み込めない間（`Tsuzuri.toml` の構文エラーなど）は、その理由だけが表示されます。プロジェクト外にある path 依存（`path = "../lib"`）の診断は、そのファイルを開くと表示されます。
保存後に Testing ビューの一覧を更新するテスト検出では問題パネルへ診断は出力されません。検出の失敗は Testing ビューのプロジェクト項目に表示されます。

![保存前の型エラーを波線と問題パネルに表示した画面](images/diagnostics.png)

`IO.` のようにモジュール名に続けて入力すると、標準ライブラリの関数が補完されます。

![IO. に続けて標準ライブラリの関数を補完している画面](images/completion.png)

### 実行とビルド

エディタ右上のボタン、コマンドパレット、ステータスバー左下の **Tsuzuri** から操作します。
実行前には未保存のファイルが自動で保存されます。

| 操作 | 方法 | 結果 |
| --- | --- | --- |
| 実行 | ▷ ボタン、**Tsuzuri: Run Project** | ビルドしてターミナルで実行。`IO.gets` による標準入力も利用可能 |
| ビルド | **Tsuzuri: Build Project**、**Tasks: Run Build Task** | `.tsuzuri/bin/Main`（Windows は `Main.exe`）を生成 |
| 検査 | **Tsuzuri: Check Project** | 実行ファイルを生成せずにエラーだけを検査 |
| WebAssembly | **Tsuzuri: Build WebAssembly** | `.tsuzuri/bin/Main.wasm` を生成 |

ビルドと実行は既定で `-O3` 最適化が有効です。設定 `tsuzuri.optimization` で変更できます。
WebAssembly を実行するブラウザや Node.js などのホストは別途用意してください。

実行・ビルド・検査・WebAssembly（**Tasks: Run Task** の Tsuzuri タスクも含む）はエラーと警告を問題パネルへ出さず、ターミナルに `<ファイル>:<行>:<桁>: warning[W1001]: ...` 形式で表示します。
ターミナル上の `<ファイル>:<行>:<桁>` をクリック（Windows / Linux は `Ctrl`+クリック、macOS は `Cmd`+クリック）すると、その位置が開きます。問題パネルには言語サーバの診断が入力に合わせて表示されます。
独自の `tasks.json` で problem matcher `$tsuzuri` を指定すると問題パネルにも出力できますが、そのマーカーは修正後も次回タスク実行まで残ります（VS Code の仕様です）。

![コマンドパレットに Tsuzuri のコマンドを表示した画面](images/commands.png)

### テスト

テストは `test "名前" = assert (条件)` と書きます。次の例では、`Order` は既定の共有借用で受け取られ、`main` が小計 `360` を出力します。

```tsuzuri
namespace MyApp

record Order { price: i64, quantity: i64 }

/// 注文の小計を計算します。
def subtotal :: Order -> i64 = \order ->
    let amount = order.price * order.quantity
    amount

def main :: unit -> i32 = \() ->
    let order = Order { price: 120, quantity: 3 }
    IO.puts (subtotal order)
    0

test "subtotal multiplies price by quantity" =
    assert (subtotal (Order { price: 120, quantity: 3 }) == 360)

test "empty order costs nothing" =
    assert (subtotal (Order { price: 120, quantity: 0 }) == 0)
```

アクティビティバーの Testing ビューにプロジェクト内のテストが自動で一覧表示されます。
すべてのテストをまとめて実行できるほか、行番号横の ▷ から 1 件ずつ実行できます。
結果には成否と所要時間が表示され、失敗したテストには該当位置へメッセージが表示されます。
既定では `-O0` でビルドされます。Testing ビューの実行ボタン横のメニューから `Native (O3)` プロファイルを選ぶと、最適化ビルドでテストを実行できます。
テストを 1 件選んで **Debug**（行番号横の ▷ を右クリックして **Debug Test**）を押すと、そのテストだけをデバッグ情報付きでビルドしてデバッガで実行します。テスト本体に置いたブレークポイントで停止し、終了すると成否が Testing ビューへ反映されます。

テスト実行、テストの Debug、**Debug Project** のビルドで出たエラーと警告は、問題パネルに source `Tsuzuri` で表示されます。言語サーバが同じ位置に同じコードで出している診断は重複表示されません。言語サーバが検査しない診断（ケーパビリティ違反の `E1036`、リンクエラーの `E2002`、テスト失敗の `E2006` などの `E2xxx`）がここに表示されます。
この表示は次にプロジェクトを変更するまで保持されます。対象となる変更は、プロジェクト内のファイル編集、ソース・`Tsuzuri.toml`・`Tsuzuri.lock` の作成と保存、プロジェクト配下のファイルまたはフォルダの削除・移動・改名、ワークスペースからのフォルダ削除です。結果がプロジェクト外の path 依存を指す場合は、プロジェクト外のソース変更やフォルダ削除でも消えます。実行途中にプロジェクトを変更したときは、その実行結果は表示されません。

![Testing ビューと行番号の横にテスト結果を表示した画面](images/testing.png)

### デバッグ

1. 行番号の左をクリックしてブレークポイントを置きます。
2. `F5` を押すか、エディタ右上のデバッグボタン（**Debug Project**）を押します。

デバッグ情報付きでビルドされ、ブレークポイントで停止します。変数、ウォッチ式、呼び出し履歴、ステップ実行を利用できます。
変数ビューには文字列、配列、リスト、タグ付きユニオン（`Maybe`・`Result` を含む）、`Map`、`Set`、関数値が Tsuzuri の値として表示されます（`"héllo"`、`Some(40)`、`length=3` と要素など）。この表示に使う LLDB フォーマッタはデバッグ開始時に自動で読み込まれます。
呼び出し履歴には `Main.subtotal` のような Tsuzuri の関数名が表示され、ステップ実行ではランタイムやコンパイラ生成の補助関数へ入りません。
冒頭の画面は、上の例で `subtotal` 内に停止し、引数 `order` とローカル変数 `amount` を表示した様子です。

初回のデバッグでは、同梱されているデバッガ拡張機能 [CodeLLDB](https://marketplace.visualstudio.com/items?itemName=vadimcn.vscode-lldb) がオフラインで自動インストールされます。既に CodeLLDB がインストールされている場合はそのまま利用されます。

通常は `launch.json` を作る必要はありません。プログラムへ引数や環境変数を渡す場合だけ、次のように指定します。

```json
{
    "version": "0.2.0",
    "configurations": [
        {
            "type": "tsuzuri",
            "request": "launch",
            "name": "Debug Tsuzuri",
            "args": ["input.txt"],
            "env": { "LOG_LEVEL": "debug" }
        }
    ]
}
```

`project` でプロジェクトフォルダ、`stopOnEntry` で開始直後の停止も指定できます。

### AI エージェント連携（Custom Instructions・MCP・Language Model Tools）

この拡張機能は、Tsuzuri 用の Custom Instructions、同梱コンパイラの読み取り専用 MCP サーバ（`tsuzuri mcp`）、および常駐ナレッジグラフセッションを VS Code へ直接統合します。

- **Custom Instructions の自動登録**: 拡張機能をインストールすると、VS Code Chat / GitHub Copilot 向けの Custom Instructions（`instructions/tsuzuri.instructions.md`、`applyTo: "**/*.tz,**/*.tt,**/*.tc"`）が自動で登録されます。`.tz`・`.tt`・`.tc` ファイルを扱うチャットでは、ワークスペースに設定ファイルを作成しなくても、Linux kernel coding style ベースの記述規約、関数型プログラミングと所有権のイディオム（関数呼び出し時の不要な `ref` / `ref mut` 省略を含む）、および正準の全小文字短縮サフィックス規則（削除予定の完全型名サフィックスの禁止）が自動で適用されます（設定 `tsuzuri.chatInstructions` で無効化できます）。
- **MCP サーバの自動登録**: Tsuzuri プロジェクトを開くと、VS Code の MCP プロバイダ（`Tsuzuri`）が自動で登録されます。VS Code Chat や GitHub Copilot Agent Mode から追加設定なしで `tsuzuri mcp` の全ツール（`tz_guide`、`tz_check`、`tz_find`、`tz_symbol`、`tz_brief`、`tz_search`、`tz_callers`、`tz_path`、`tz_impact`、`tz_fix_plan`、`tz_diagram`、`tz_explain`）を利用できます。
- **組み込み Language Model Tools（9 種）**: チャット入力欄で `#` を付けて呼び出せる 9 つの読み取り専用ツールが提供されます。プロジェクトごとに常駐する `tsuzuri mcp` セッションとメモリ共有された標準ライブラリナレッジグラフ・事前索引済み型検索テーブルを再利用するため、ナレッジグラフを事前構築した 30 モジュール構成（Apple Silicon）での 20 種混合クエリ比較では、都度 CLI プロセスを起動する場合（1106 ms）と比べて常駐 MCP セッション（5.7 ms）が 190 倍以上高速に応答します（VS Code の UI・モデル呼び出しのオーバーヘッドは別途かかります）。

| ツール参照名 | 役割 |
| --- | --- |
| `#tsuzuriGuide` | 同梱コンパイラと一致する言語ガイド・標準ライブラリ索引を取得 |
| `#tsuzuriCheck` | プロジェクトまたは指定ファイルを型・所有権検査し、診断と修正案を取得 |
| `#tsuzuriExplain` | 診断コード（`E1012` 等）や kind（`use_after_move` 等）の解説と修正例を取得 |
| `#tsuzuriFind` | 型シグネチャ（例: `ref [i64] -> i64`、`io (string -> Result<string, Os.Error>)`）で宣言を検索 |
| `#tsuzuriSymbol` | 宣言のシグネチャ、所有権規約（`own` / `ref` / `ref mut`）、エフェクト、呼び出し先、関連テストを表示 |
| `#tsuzuriBrief` | プロジェクト全体（L0）、モジュール（L1）、個別宣言（L2）の要約カードを取得 |
| `#tsuzuriSearch` | 名前・シグネチャ・ドキュメントコメントから宣言をテキスト検索 |
| `#tsuzuriCallers` | 関数の呼び出し元（`calls`）や型の利用箇所（`uses_type`）を探索 |
| `#tsuzuriFixPlan` | ファイルを書き換えずにコンパイラ検証済み自動修正の差分プランを計算 |

- **VS Code 統合ターミナルへの `PATH` 自動登録**: 拡張機能が起動すると、`tsuzuri` 専用のシムディレクトリ（`<globalStorage>/bin`）と `TSUZURI_CACHE_DIR` が VS Code の統合ターミナルへ自動で登録されます。VS Code 内のターミナルで起動した AI ツールからは、追加設定なしで `tsuzuri guide`・`tsuzuri check`・`tsuzuri test`・`tsuzuri run`・`tsuzuri kg`・`tsuzuri find` などの全コマンドを実行できます。
- **ターミナル・外部 AI クライアント設定と `AGENTS.md` 更新**: コマンドパレットで **Tsuzuri: Configure AI Agents** を実行すると、次の 5 つを選べます。
  1. **Setup Terminal & CLI AI Tools**: 外部シェル（macOS / Linux の `~/.zshrc`・`~/.bashrc`・`fish`、Windows のユーザ環境変数 `Path`）へ `tsuzuri` の `PATH` を追加し、Claude Code（`~/.claude.json`）・GitHub Copilot CLI（`~/.copilot/mcp-config.json`）・Gemini CLI（`~/.gemini/settings.json`）・Codex CLI（`~/.codex/config.toml`）へ `tsuzuri mcp` を一括登録します。一度実行すると、以後は拡張機能のバージョンが更新された際も起動時にバックグラウンドでパス設定が自動更新されます。
  2. **Remove Terminal & CLI AI Tools Setup**: 外部シェルの `PATH`、4 つの CLI AI ツールの MCP 設定、および統合ターミナルの環境変数から Tsuzuri の設定を削除します。
  3. **Copy MCP Server JSON**: Claude Code、Cursor、Windsurf などの外部 AI クライアントへそのまま貼り付けられる `mcpServers` JSON をクリップボードへコピーします。
  4. **Write `.vscode/mcp.json`**: ワークスペースの `.vscode/mcp.json` へ同梱 `tsuzuri mcp` の設定を追加・更新します。
  5. **Update `AGENTS.md` and `llms.txt`**: 既存プロジェクトの `AGENTS.md` と `llms.txt` を同梱コンパイラの最新仕様に合わせて再生成します。

### ドキュメントを読む

**Tsuzuri: Open Documentation** で、同梱の日本語言語仕様ハンドブックを VS Code 内に開きます。
言語リファレンス全文は [tsuzuri-docs](https://github.com/tatsuya-midorikawa/tsuzuri-docs/blob/main/docs/index.md) でも参照できます。

## コマンド

| コマンド | 内容 |
| --- | --- |
| Tsuzuri: New Project | 空のフォルダに新しいプロジェクトを作る |
| Tsuzuri: Run Project | ビルドしてターミナルで実行する |
| Tsuzuri: Debug Project | デバッグ用にビルドしてデバッガを起動する |
| Tsuzuri: Build Project | 実行ファイルを `.tsuzuri/bin/` に生成する |
| Tsuzuri: Check Project | ビルドせずにエラーを検査する |
| Tsuzuri: Test Project | プロジェクトのすべてのテストを実行する |
| Tsuzuri: Build WebAssembly | WebAssembly を `.tsuzuri/bin/` に生成する |
| Tsuzuri: Configure AI Agents | ターミナル・CLI AI ツールの `PATH` / MCP 一括設定と解除、MCP 設定コピー、`.vscode/mcp.json` 出力、`AGENTS.md` / `llms.txt` の最新化を行う |
| Tsuzuri: Open Documentation | 同梱の言語仕様ハンドブックを開く |
| Tsuzuri: Project Actions | 主な操作を一覧から選ぶ。ステータスバーの **Tsuzuri** と同じ |
| Tsuzuri: Show Toolchain | 使用中のコンパイラとツールチェーンを出力パネルに表示する |
| Tsuzuri: Restart Language Server | 言語サーバと常駐 AI / MCP セッションを再起動する |

## 設定

| 設定 | 既定値 | 内容 |
| --- | --- | --- |
| `tsuzuri.optimization` | `3` | ビルドと実行の最適化レベル（0〜3）。デバッグは常に 0 |
| `tsuzuri.denyWarnings` | `false` | 警告があれば検査、ビルド、実行を失敗させる |
| `tsuzuri.chatInstructions` | `true` | VS Code Chat へ同梱の Tsuzuri 用 Custom Instructions（コーディング規約・関数型イディオム・短縮サフィックス規則）を自動適用する |
| `tsuzuri.projectPath` | 空 | プロジェクトフォルダ。空なら開いたファイルから最も近い `Main.tz` または `Tsuzuri.toml` を探索し、見つからなければワークスペースフォルダまでで他のプロジェクトを含まない最上位フォルダを使用 |
| `tsuzuri.compilerPath` | 空 | 開発用。同梱以外のコンパイラを使う場合の絶対パス |
| `tsuzuri.toolchainPath` | 空 | 開発用。同梱以外のツールチェーンを使う場合の絶対パス |

1 つのフォルダに複数のプロジェクトを入れる場合は、プロジェクトごとにワークスペースフォルダを分けるか、`tsuzuri.projectPath` を指定してください。

`Main.tz` も `Tsuzuri.toml` もないフォルダの下にパッケージがある場合、パッケージ外のファイルは他のプロジェクトを含まない最上位フォルダをプロジェクトとして解析されます（`ws/scratch/Try.tz` なら `ws/scratch`）。コンパイラが一度に読めないフォルダ（1024 個を超えるディレクトリ、深さ 16 以上のディレクトリ、4096 個を超えるソース、ソースまたはディレクトリのシンボリックリンクや壊れたシンボリックリンクを含むものなど）も他のプロジェクトを含むものとして扱われます。
パッケージと同じフォルダの直下にあるファイル（`ws/Notes.tz`）は、`tsuzuri check` と同じくパッケージを含むフォルダとして読み込まれます。そのフォルダの言語サーバは直下のファイルだけを受け持ち、パッケージ内のファイルの診断やホバーは各パッケージの言語サーバが表示します。
ファイルやフォルダを作成または削除すると（`.` で始まるフォルダ内と `target/tz/kg/` 配下のナレッジグラフを除く）、プロジェクト境界が再計算され、変更されたプロジェクトの言語サーバが再起動されます。

## 対応環境

VS Code 1.103 以降が必要です。

| OS | CPU | 編集・実行・テスト・AI 連携 | デバッグ |
| --- | --- | --- | --- |
| macOS | Apple シリコン（ARM64） | 対応 | 対応 |
| Linux（glibc） | x64、ARM64 | 対応 | 対応 |
| Windows | x64 | 対応 | 対応 |
| Windows | ARM64 | 対応 | 未対応 |

- Intel Mac、32-bit x86、Alpine Linux などの musl ベース環境で動作する VS Code、Web 版 VS Code は対象外です。
- Apple Silicon 上でも、Rosetta で動作する x64 版 VS Code は対象外です。arm64 版を使用してください。ツールチェーンの作成と再検証も arm64 の Clang を要求します。
- 対象外の OS／CPU では、拡張機能は起動時に対応ホスト一覧を示すエラーで停止し、LSP・MCP・ビルド・実行・テストを開始しません。開発用コンパイラを設定しても同じです。
- Remote - SSH、WSL、Dev Containers では、リモート側へ拡張機能をインストールしてください。
- Linux で生成される実行ファイルは同梱の musl を使用します。
- VS Code を使わない環境（CI、サーバ、ほかのエディタ）では、同じツールチェーンを CLI 配布物（`tsuzuri-<version>-<host>.tar.gz`）として利用できます。導入手順は [CLI コマンドリファレンス](https://github.com/tatsuya-midorikawa/tsuzuri-docs/blob/main/docs/compiler/cli.md) を参照してください。

## 現在の制限

- 推論型や借用の inlay hint は未対応です（配列・リストの暗黙の複製を知らせる inlay hint だけを表示します）。型別名・`class`・メソッド・`export` された関数の名前変更（`F2`）は拒否されます。
- ウォッチ式とデバッグコンソールの式は LLDB の C 式として評価されます。Tsuzuri 構文での式評価には対応していません。標準ライブラリのソースはコンパイラへ埋め込まれているため、標準ライブラリ関数へステップインすると逆アセンブルが表示されます。

## セキュリティとプライバシー

- 信頼していないワークスペースでは、コード、コンパイラ、MCP サーバ、設定由来のプログラムを起動しません。
- この拡張機能は利用状況データ（テレメトリ）を送信しません。

## リンク

- [Tsuzuri のリポジトリ](https://github.com/tatsuya-midorikawa/tsuzuri-lang)
- [日本語ドキュメント（tsuzuri-docs）](https://github.com/tatsuya-midorikawa/tsuzuri-docs/blob/main/docs/index.md)
- [問題の報告](https://github.com/tatsuya-midorikawa/tsuzuri-lang/issues)
- [拡張機能の開発者向け情報](https://github.com/tatsuya-midorikawa/tsuzuri-lang/blob/main/vsc/Development.md)

## ライセンス

Apache License 2.0 です。同梱している LLVM、Zig、CodeLLDB などはそれぞれのライセンスに従います。各ライセンスはパッケージに含まれています。

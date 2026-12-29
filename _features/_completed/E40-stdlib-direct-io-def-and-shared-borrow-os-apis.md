# E40: 標準 OS / 入出力 API の直接実行 `io def` 統一・読み取り引数の共有借用化・自動移行修正

| 項目 | 内容 |
| --- | --- |
| ID | E40 |
| 分類 | 機能（標準ライブラリ `IO`・`File`・`Dir`・`Env`・`Process`・`Time`・`Random`・`Net`・自動修正 `fix`） |
| 優先度 | P1（標準 I/O・OS API の `IO<Result<T, Os.Error>>` を直接実行 `io def` の `Result<T, Os.Error>` へ統一し、パスや書き込みデータの `own` 要求を共有借用へ改めて不要な複製とサンク確保を排除する） |
| 規模 | L |
| 依存 | [A64](A64-direct-style-io-def-and-io-effect-boundaries.md), [PM35](../../_perfs/_completed/PM35-os-path-stack-small-buffer-and-win32-direct-utf16.md) |
| 後続 | [PW31](../../_perfs/_completed/PW31-wave31-direct-io-functions-borrowed-os-apis-and-stack-path-transcoding.md) |
| 関連 | [E08](_completed/E08-os-api.md)・[E24](_completed/E24-bufio-and-bytestream.md)・[E26](_completed/E26-net-zero-copy-sendfile.md)・[E27](_completed/E27-file-slice-io.md)・[KS06](_completed/KS06-std-io-and-builtin-renames.md) |
| 親 | [PW31](../../_perfs/_completed/PW31-wave31-direct-io-functions-borrowed-os-apis-and-stack-path-transcoding.md) |
| 状態 | done |
| 起票 | 2026-12-29（案1：OS/IO API の共有借用引数化 ＋ 案3：直接実行 `io def` 導入方針に基づき起票） |
| 承認 | 要承認: D1（標準 OS・ソケット・コンソール入出力 API の `io def` への移行と、既存の `read_into` / `write_slice` / `*_ctx` との統一）、D2（パス・環境変数名・プロセス引数・書き込みバイト列・`IO.puts` 出力値などの読み取り専用引数の共有借用への変更）、D3（旧 `do! IO.puts` / `let! x = File.read_all` 記述に対する `E1040` `migrated_direct_io_call` と `tsuzuri fix` 1 ラウンド自動書き換え） |
| 主な影響ファイル | `std/IO.tc`, `std/File.tz`, `std/Dir.tz`, `std/Env.tz`, `std/Process.tz`, `std/Time.tz`, `std/Random.tz`, `std/Net.tz`, `std/BufIo.tz`, `std/TensorIO.tz`, `src/check/checker_expr.rs`, `src/computation.rs`, `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`, `tests/std_argument_order.rs`, `docs/language/02-io-trap-debug-test.md` |

## 実装者向け早見

- **範囲**:
  1. **標準 OS API の直接実行 `io def` 化と共有借用引数化**: `File`・`Dir`・`Env`・`Process`・`Time`・`Random`（OS 乱数 3 関数）・`Net`・`TensorIO` の `IO<Result<T, E>>` 返却関数を `io def ... -> Result<T, E>` へ移行し、既に `Result<T, E>` を直接返していた `File.read_into`・`File.write_slice`・`Net.read_into`・`Net.write_slice`・`Net.write_vectored`・`Net.send_file`・`Net.*_ctx`・`BufIo` の下位ストリーム操作も `io def` として一貫したエフェクト境界下に統合する。
  2. **読み取り専用引数の `own` 撤廃（D-59 引数順維持）**: `File.read_all`・`reads`・`write_all`・`writes`・`append`・`rm`・`open`・`write`・`stat`・`lstat`、`Dir.ls`・`make`・`rm`・`walk`、`Env.var`、`Process.run`（`program`・`args`・`input`）、`Net.resolve`・`write`・`send_to`・`connect_unix`・`bind_unix` 等で、これまでサンク捕捉のためだけに `own string` / `own [ubyte]` / `own [string]` になっていた引数をすべて共有借用（シグネチャ表記 `string` / `[ubyte]` / `[string]`）へ改め、[PM35](../../_perfs/_completed/PM35-os-path-stack-small-buffer-and-win32-direct-utf16.md) のスタックバッファ経路へ直結する。
  3. **標準入出力 `IO.*` の `io def` 化と `IO<'a>` 遅延ビルダーの維持**: `IO.gets`・`print`・`puts`・`eprint`・`eputs` および `try_*` 5 関数を `io def`（出力関数は `Display<'a> => 'a -> unit` / `Result<unit, IO.Error>` で共有借用受け、`Capture<'a>` 不要）へ移行する。一方、`record IO<'a> { work: io (unit -> 'a) }` と `IO { ... }` ビルダー操作（`pure`・`map`・`bind`・`Return`・`Bind` 等）はファーストクラスの遅延アクション用にそのまま維持する。
  4. **`tsuzuri fix` による既存コードの機械的移行**: 移行後の `io def` 呼び出しに対して旧来の `do! IO.puts x` や非ビルダー文脈の `let! r = File.read_all p` が書かれた場合、`E1040`（`migrated_direct_io_call`）と `Applicability::Certain` の修正案を出し、`tsuzuri fix` 1 回で移行できるようにする。
- **最初に読む**: `std/IO.tc`、`std/File.tz`、`std/Dir.tz`、`std/Net.tz`、`tests/std_argument_order.rs`（`MODULES` 表の引数順序と免除分類）。

## 目的

1. 利用者コードの I/O 関数から `own string` の伝染と `IO<Result<T, E>>` の 2 層ネストを取り除き、`io def load :: string -> Result<Config, (Os.Error | Json.Error)>` のように簡潔かつゼロコピーで書けるようにする。
2. `File.write_all` や `IO.puts` で書き込み対象データや表示対象値の所有権を消費していた問題を解消し、数 MiB の配列や非 `Copy` / `Drop` 値をクローンなしにそのまま出力・保存できるようにする。
3. 「遅延 `IO<Result<...>>` を返す古い OS API」と「借用のために生の `Result<...>` を返す新しい OS API（`read_into` / `*_ctx`）」の二重体系を、すべて `io def ... -> Result<...>` の単一モデルへ統一する。

## 着手条件と停止条件

### 着手条件

- [A64](A64-direct-style-io-def-and-io-effect-boundaries.md)（`io def` と `io (...)` の言語基盤）および [PM35](../../_perfs/_completed/PM35-os-path-stack-small-buffer-and-win32-direct-utf16.md)（スタック小バッファパス変換）が完了していること。
- D1〜D3 が承認されていること。

### 停止条件

- `tests/std_argument_order.rs` の D-59 引数順規則（リソースハンドル `File.Handle`・`Net.TcpStream` 等は先頭、それ以外の対象は末尾）に違反するシグネチャ変更が生じた場合。引数順は変えず、`own` 修飾から共有借用への変更と戻り値 `IO<...>` の直接化のみを行う。

## 現状

1. `File.read_all :: own string -> IO<Result<[ubyte], Os.Error>>` や `File.write_all :: own string -> own [ubyte] -> IO<Result<unit, Os.Error>>` は、未実行サンク内にデータを保持するため全引数を `own` で受け取っている。そのため借用中のパスやバッファを渡すたびに呼び出し側で `strdup` や配列複製が必要になっている。
2. `IO.puts :: (Display<'a>, Capture<'a>) => own 'a -> IO<unit>` も `own 'a` と `Capture<'a>` を要求するため、非 `Copy` の文字列やレコードを表示するだけで値がムーブ消費され（後続で使うには事前に `Display.display (ref v)` を呼ぶ必要があり）、`Mutex` や `ref mut` を含む値は表示すらできないケースがある。
3. `File.with_open :: own string -> own Mode -> own (Handle -> IO<'a>) -> IO<Result<'a, Os.Error>>` や `Net.with_connection` などのスコープ付きヘルパもコールバックに `IO<'a>` サンクを要求している。

## 変えてはいけない意味

- 各 OS / ネットワーク / 標準入出力 API のエラー種別・`errno` 対応・文字コード検証・アトミックでない切り詰め書き込みの意味・`SIGPIPE` の扱い・WASI / `--wasm-feature net` のインポート条件を一切変えない。
- D-59（標準ライブラリの引数の順序）および D-70（簡潔な関数名）を維持する（`File.write_slice` は `File.write` が共有借用 `[ubyte]` を受け取るようになるため、`write_slice` を同義の互換関数として残すか整理方針を D2 に従わせる）。
- `Path` モジュールおよび `Random.pcg` / `Random.pcg64` 系（`pcg64_from_os` を除く）の `pure def` 契約を変えない。
- `Tsuzuri.toml` の `[capabilities]` 権限分類（`File`/`Dir` = `fs`、`Env` = `env`、`Process` = `process`、`Time` = `time`、`Random.bytes` 等 = `random`、`Net` = `net`、`IO.*` = `stdio`）を 1 つも変えない。

## 仕様

### 1. 主な移行後シグネチャ（D1・D2）

| モジュール | 移行前 | 移行後（`io def` + 共有借用） |
| --- | --- | --- |
| `IO` | `def puts :: (Display<'a>, Capture<'a>) => own 'a -> IO<unit>` | `io def puts :: Display<'a> => 'a -> unit`（`print`・`eprint`・`eputs`・`try_*` も同様に共有借用 `'a`） |
| `IO` | `def gets :: own unit -> IO<Maybe<string>>` | `io def gets :: own unit -> Maybe<string>`（`try_gets` は `Result<Maybe<string>, Error>`） |
| `File` | `def read_all :: own string -> IO<Result<[ubyte], Os.Error>>` | `io def read_all :: string -> Result<[ubyte], Os.Error>`（`reads`・`rm`・`stat`・`lstat` も借用 `string`） |
| `File` | `def write_all :: own string -> own [ubyte] -> IO<Result<unit, Os.Error>>` | `io def write_all :: string -> [ubyte] -> Result<unit, Os.Error>`（`writes`・`append` も両方借用 `string`） |
| `File` | `def open :: own string -> own Mode -> IO<Result<Handle, Os.Error>>` | `io def open :: string -> own Mode -> Result<Handle, Os.Error>` |
| `File` | `def write :: own Handle -> own [ubyte] -> IO<Result<unit, Os.Error>>` | `io def write :: own Handle -> [ubyte] -> Result<unit, Os.Error>`（`read`・`read_into`・`write_slice`・`flush`・`close` も `io def`） |
| `File` | `def with_open :: Capture<'a> => own string -> own Mode -> own (Handle -> IO<'a>) -> IO<Result<'a, Os.Error>>` | `io def with_open :: string -> own Mode -> io (Handle -> 'a) -> Result<'a, Os.Error>`（コールバックはスコープ内同期実行のため `Capture<'a>` 不要、外部のローカル借用もそのまま参照可能） |
| `Dir` | `ls`・`make`・`rm`・`walk :: own string -> IO<Result<..., Os.Error>>` | `io def ls`・`make`・`rm`・`walk :: string -> Result<..., Os.Error>` |
| `Env` | `var :: own string -> IO<Result<Maybe<string>, Os.Error>>`、`args`・`cwd`・`os`・`exe` | `io def var :: string -> Result<Maybe<string>, Os.Error>`、他 4 関数も `io def ... -> Result<..., Os.Error>` |
| `Process` | `run :: own string -> own [string] -> own [ubyte] -> IO<Result<Output, Os.Error>>` | `io def run :: string -> [string] -> [ubyte] -> Result<Output, Os.Error>` |
| `Time` / `Random` | `mono`・`unix`・`msleep`、`bytes`・`next_u64`・`pcg64_from_os` | `io def ... -> Result<..., Os.Error>` |
| `Net` | `resolve`・`connect`・`read`・`write`・`bind`・`accept`・`send_to`・`recv_from`・`with_*` 等 | すべて `io def ... -> Result<..., Os.Error>`（`host`・`path`・送信 `[ubyte]` は共有借用、`with_*` コールバックは `io (Handle -> 'a)`） |

### 2. ファーストクラス遅延 `IO<'a>` の維持

- `std/IO.tc` の `record IO<'a> { work: io (unit -> 'a) }` および `IO.pure`・`IO.bind`・`IO.map`・ビルダー操作（`Return`・`ReturnFrom`・`Bind`・`Zero`・`Delay`・`Combine`・`For`・`While`・`Using`）は維持する。
- 未実行のアクションを値として構築したい場合は `IO { File.read_all path }` のように明示 `IO { ... }` ブロックで包む。`IO { ... }` 内部では `io def` を直接呼ぶことができ、ブロック全体の型は `IO<Result<[ubyte], Os.Error>>` となる。

### 3. 移行診断 `E1040` と `tsuzuri fix`（D3）

- 既存のソース・テスト資産を安全かつ高速に移行できるよう、コンピュテーション式の束縛検査で次の移行診断を出す：
  - `do! expr` の右辺が `io def` 呼び出しによる `unit` 型であった場合、`E1003` / `E1018` ではなく `E1040`（新 kind `migrated_direct_io_call`、メッセージ `'do!' is no longer needed for direct 'io def' calls; call the function directly`）を報告し、`do! ` を除去（文脈により `do ` へ置換）する `Applicability::Certain` の修正案を付与する。
  - 非ビルダー戻り値（`def main :: unit -> i32`、`tzroutine { ... }`、戻り値 `unit` の `io def` 等）の本体で `let! pat = expr` の右辺が移行済み標準 `io def` の結果（`Result` / `Maybe` 等、かつて `IO<Result<...>>` だった呼び出し）であった場合も、同様に `let! ` を `let ` へ書き換える `Certain` 修正案を提供する（戻り値が `Result` / `Maybe` の関数内では `let!` がそのまま `Result` / `Maybe` のアンラップとして機能する）。

## 実装手順

1. **変更**: `std/IO.tc`、`src/computation.rs`、`src/check/checker_expr.rs`、`crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`
   - **内容**: `record IO<'a>` の内部サンク型を `io (unit -> 'a)` に更新し、`IO.*` コンソール関数を `io def`（共有借用受け）へ移行する。`E1040` `migrated_direct_io_call` と `tsuzuri fix` 書き換え規則を実装する。
   - **確認**: `cargo nextest run --locked --test io` を実行する。
2. **変更**: `std/File.tz`、`std/Dir.tz`、`std/Env.tz`、`std/Process.tz`、`std/Time.tz`、`std/Random.tz`、`std/Net.tz`、`std/BufIo.tz`、`std/TensorIO.tz`、`tests/std_argument_order.rs`
   - **内容**: 標準 OS / ネットワーク API を `io def` と共有借用引数へ統一し、パス受け渡しを `PM35` のスタックバッファ経路へ接続する。既存の `File.write_slice` / `Net.write_slice` は `File.write` / `Net.write` が共有借用スライス受けになるため薄い互換エイリアス（または同一実装委譲）として残す。
   - **確認**: `cargo nextest run --locked --test std_argument_order`、`cargo nextest run --locked --test os_api`、`cargo nextest run --locked --test net_api` を実行する。
3. **変更**: リポジトリ内の `examples/`、`tests/`、`docs/language/` のコード例
   - **内容**: `tsuzuri fix` とテスト実行を用いてリポジトリ内のサンプル・統合テスト・doc-test を新シグネチャへ更新し、旧記述に対する `E1040` + `tsuzuri fix` 単体テストを追加する。
   - **確認**: T2 テストスイート一式および `cargo nextest run --locked polymorph::tests::honors_the_exact_specialization_limit` を実行する。

## テスト計画

- `IO.puts` に非 `Copy` の `string`・`[i64]`・`Drop` を実装した利用者レコードを渡した直後に、元の変数をムーブせず再利用できることを検証する。
- `File.write_all` / `File.writes` にローカル配列・文字列を渡した直後に元のバッファを再利用できること、および `--allocator counting` でバッファ複製が発生していないことを検証する。
- `File.with_open` / `Net.with_connection` のコールバック内から外側のローカル可変変数や非 `Capture` 借用を参照できることを検証する。
- `tsuzuri fix` が旧形式の `do! IO.puts "hi"` / `let! r = File.reads "a.txt"` を 1 ラウンドで修正できることを検証する。
- native 5 環境・`wasm32`（既定・`--wasm-host wasi`・`--wasm-feature jspi`・`--wasm-feature net`）・`wasm64` の `-O0` / `-O3` で E2E スイートを通す。

## ドキュメント

- `docs/language/02-io-trap-debug-test.md` の全シグネチャ表とサンプルコード、`README.md` のクイックスタート例を更新し、`node scripts/gen-docs.mjs` を実行する。
- `tsuzuri-docs` の `docs/stdlib/sys/*` およびチュートリアル全ページの例を更新し、`check-docs.mjs` を通す。

## 落とし穴

- `def`（`io` なし）で書かれていた利用者やテストの補助関数で、内部で `File.read_into` や `Net.*_ctx`、`BufIo.fill` 等を呼んでいたものは、それらが `io def` になることで呼び出し側にも `io def` が要求されるようになる（`BufIo.Cursor` や `Vec<ubyte>` などインメモリストリームに対する `ByteRead` / `ByteWrite` まで不必要に `io` に縛らないよう、型クラスメソッドのエフェクト多相または `ByteStream` の扱いは `BufIo` のインメモリ利用を壊さない設計を確認してから進める）。

## 対象外

- `Path`・`Json`・`Cbor` などの純粋計算モジュールのシグネチャ変更。

## 決定事項

- **D1（要承認）**: 標準 OS・ソケット・コンソール入出力 API を遅延 `IO<...>` 返却から直接実行 `io def` へ統一する。
- **D2（要承認）**: パス・名前・プロセス引数・書き込みデータ・コンソール出力値の `own` 要求を廃止し、共有借用引数へ統一する（`File.write_slice` / `Net.write_slice` は既存コード互換のため残す）。
- **D3（要承認）**: 旧来の `do!` / `let!` 呼び出しに対して `E1040`（`migrated_direct_io_call`）と `tsuzuri fix` の `Certain` 自動書き換えを提供する。

## 受け入れ条件

- [x] `io def load :: string -> Result<Config, (Os.Error | Json.Error)>` が `strdup` なし・`IO` サンク確保なし・パス変換ヒープ確保なしでコンパイル・実行できる。
- [x] `tests/std_argument_order.rs`、全 Rust テスト、全 Node E2E スイート、`tsuzuri test --doc`、`node scripts/check-pr-ready.mjs` がすべて通過する。

## 実装結果

- `std/IO.tc` の `record IO<'a>` を `io (unit -> 'a)` に更新し、`IO.puts` / `print` / `eprint` / `eputs` / `gets` および `try_*` を直接実行 `io def` + 共有借用引数へ移行した。
- `std/File.tz`・`std/Dir.tz`・`std/Env.tz`・`std/Process.tz`・`std/Time.tz`・`std/Random.tz`・`std/Net.tz`・`std/BufIo.tz`・`std/TensorIO.tz` を `io def` + 共有借用引数へ統一し、PM35 スタックバッファパス変換へ直結した。
- 旧来の `do! IO.puts` / 非ビルダー文脈 `let!` に対する `E1040`（`migrated_direct_io_call`）および `tsuzuri fix` 1 ラウンド自動修正を追加し、全テスト・ドキュメント例を新シグネチャへ移行した。

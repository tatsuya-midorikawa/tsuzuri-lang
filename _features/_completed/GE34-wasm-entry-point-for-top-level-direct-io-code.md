# GE34: `IO.puts …` をトップレベルに書いたプログラムが WebAssembly で `E2004` になり、ライブラリ出力から `tsuzuri_main` が消えるデグレの修正

| 項目 | 内容 |
| --- | --- |
| ID | GE34 |
| 分類 | 不具合（E40 で入ったデグレ。トップレベルの I/O コードのエントリポイントの判定） |
| 優先度 | P1（以前のバージョンでビルドできた 1 行のプログラム `IO.puts "42"` が、`--target wasm32`・`wasm64` でビルドできない。`export def` を併用すると、エラーにならずに `tsuzuri_main` が消え、トップレベルのコードがどこからも実行されない。`tests/debug_info.mjs` が `main` で失敗したままになっている） |
| 規模 | S |
| 依存 | – |
| 後続 | – |
| 関連 | [E40](E40-stdlib-direct-io-def-and-shared-borrow-os-apis.md)（原因の変更）・[E08](E08-os-api.md)（`IO<i32>` の終了コード）・[GD59](GD59-debug-info-lost-with-trap-info-in-wrappers.md)（失敗しているテスト）・[GE24](../GE24-emit-llvm-with-wasm-host-wasi.md) |
| 状態 | done |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PB57 の検証で `tests/debug_info.mjs` が失敗した原因。`origin/main` の `bc6d547fc` にもある既存の不具合） |
| 承認 | 承認済み（2026-12-31。決定事項 D1 の案 A を利用者が承認した） |
| 主な影響ファイル | `src/pure_rules.rs`, `src/check.rs`, `src/llvm.rs`, `src/llvm_io.rs`, `src/driver.rs`, `tests/effects_io.rs`, `tests/os.mjs`, `tests/wasm64.mjs`, `docs/language/01-overview-and-declarations.md`, `docs/architecture/02-build-cache-and-platform.md` |

## 実装者向け早見

- E40（2026-12-29）は、`IO.puts` などの標準 I/O を、`IO<unit>` を返す関数から、呼び出した時点で実行されて `unit` などの値を返す `io def` へ変えました。トップレベルの `IO.puts "42"` の結果の型は、`IO<unit>` から `unit` に変わりました。
- WebAssembly のエントリポイントを作る条件は、`llvm::io_entry`（`src/llvm.rs`）が「トップレベルの結果の型が標準ライブラリの `IO.IO`」であることで判定しています。直接形式の I/O はこの条件に当てはまらないので、`tsuzuri_main` が作られません。
- ネイティブの実行ファイルは、`main` がトップレベルのコードを直接呼び出すので影響を受けません。影響を受けるのは、WebAssembly の出力と、`--emit object`・`shared` などのライブラリ出力です。
- 最初の作業は、決定事項 D1（どのトップレベルのコードに `tsuzuri_main` を作るか）の承認を得ることです。修正は、`io_entry` を使う 12 か所の判定を、承認された条件に合わせる変更です。

## 目的

1. トップレベルに直接形式の I/O を書いたプログラムを、E40 の前と同じように WebAssembly とライブラリ出力でビルドし、`tsuzuri_main` から実行できるようにする。
2. トップレベルのコードが実行されない成果物を、エラーなしで出力しない。

## 現状と計測

### 再現

```text
$ printf 'IO.puts "42"\n' > Main.tz
$ tsuzuri build . --target wasm32 -O0 -o a.wasm
Main.tz:1:1: error[E2004]: a WebAssembly module needs 'def main', top-level IO<T> entry-point code, or at least one 'export def' entry point
```

E40 の前（`2026.12.22+stable.1`）と、現在（`2026.12.30+stable.2`、`origin/main` の `bc6d547fc` と PB57 の統合後のブランチ）の結果は次のとおりである（macOS arm64、`-O0`）。

| トップレベルのコード | 出力 | E40 の前 | 現在 |
| --- | --- | --- | --- |
| `IO.puts "42"` | `--target wasm32` | `tsuzuri_main` を出力 | `E2004` |
| `IO.puts "42"` | `--target wasm32 --wasm-host wasi`、`--target wasm64` | `tsuzuri_main` を出力（WASI では `_start` も出力） | `E2004` |
| `let line = IO.gets ()` の次の行に `line` | `--target wasm32` | `tsuzuri_main` を出力 | `E2004` |
| `export def twice …` と `IO.puts (twice 21)` | `--target wasm32` | `tz_twice` と `tsuzuri_main` を出力 | `tz_twice` だけを出力。エラーなし |
| `IO.puts "42"` | `--emit object`（ネイティブ） | `tsuzuri_main` のシンボルあり | シンボルなし。エラーなし |
| `IO { IO.puts "42" }` | `--target wasm32` | `tsuzuri_main` を出力 | `tsuzuri_main` を出力 |
| `def main` | `--target wasm32` | `tsuzuri_main` を出力 | `tsuzuri_main` を出力 |
| `1 + 41`、`Debug.print 42` | `--target wasm32` | `E2004` | `E2004` |
| `IO.puts "42"` | ネイティブの実行ファイル | `42` を表示 | `42` を表示 |

最後から 2 行目の形は、E40 の前から `E2004` である。このデグレの対象ではない。

### 原因

- `io_entry` は、トップレベルの関数（`$entry`）の結果の型が `IO.IO` のレコードであるかどうかだけを調べる。E40 の後の `IO.puts` は `unit` を返すので、`false` になる。
- `src/driver.rs` の `Emit::Wasm` の検査は、`io_entry`・`main_entry`・`export def` のどれもないと `E2004` を報告する。`export def` があると検査を通過し、`tsuzuri_main` のないモジュールが出力される。
- `io_entry` を使う箇所（テストを除く 12 か所）: `src/driver.rs` の 3 か所（エントリの検査、WASI の `_start`、`--export=tsuzuri_main`）、`src/llvm.rs` の 7 か所（エクスポートの一覧、メインスレッドの検査、`tsuzuri_main` の出力、C ヘッダー、終了コードの判定、`validate_main`、ネイティブの `main`）、`src/llvm_concurrency.rs`（`IO` のサンクの呼び出しの解析）、`src/capabilities.rs`（自動表示の標準出力への書き込みの報告）。
- `$entry` の `CheckedFunction` は、`io def` かどうかを記録しない（`src/check.rs`）。直接形式の I/O を含むかどうかを判定する情報を追加する必要がある。

### 仕様と検査

- 仕様書（`docs/language/01-overview-and-declarations.md`）は、「`def main` または `IO<T>` のトップレベルエントリーポイントが存在する場合、バイナリ内に `tsuzuri_main() -> i32` というエクスポート関数が自動追加され」と記載している。E40 は、この文を変更していない。
- `tests/debug_info.mjs` の GD59 の手順は、`IO.puts (str (half 84))` だけをトップレベルに持つプログラムを `--target wasm32` でビルドするので、`E2004` で停止する。これより後の手順は、E40 の後に一度も実行されていない（未確認）。
- `tests/debug_info.mjs` と `tests/io.mjs` は、どの CI のワークフローでも実行されない。CI で実行される `tests/os.mjs` と `tests/wasm64.mjs` には、直接形式の I/O をトップレベルに持つプログラムを WebAssembly でビルドするケースがない。

## 決定事項

- **D1（`tsuzuri_main` を作る条件。案 A に決定）**: 次の案を比較し、案 A に決定した（2026-12-31）。どの案でも、結果の値は表示せず、破棄する（E40 の前の `IO<T>` と同じ）。戻り値は、`def main` と `IO<i32>` では終了コード、それ以外では 0 である。
  - **案 A（推奨）**: `IO<T>` の値で終わるコードに加えて、直接形式の I/O（`io def` の呼び出し）を含むトップレベルのコードに作る。E40 の前にビルドできたプログラムがすべてビルドできるようになり、`1 + 41` は引き続き `E2004` になる。
  - **案 B**: すべてのトップレベルのコードに作る。条件は単純になるが、`1 + 41` のように結果が表示されないプログラムも、エラーなしでビルドされる。
- **D2（`export def` との併用）**: D1 の条件に当てはまらないトップレベルのコードが `export def` と併用された場合の扱い（現在はエラーなしで無視される）は変えない。変える場合は、別のチケットにする。
- **D3（`io def` の呼び出しの判定は、`Effect::Io` ではなく関数の `io` の宣言から求める）**: Phase 2 の案は、エフェクト解析の `Effect::Io` を使うことだった。`Effect::Io` は標準入出力だけの効果で、`File`・`Env`・`Time` などの `io def` は `Effect::Os`、`Net` は `Effect::Net` になる。`Effect::Io` だけでは、E40 の前にビルドできた `File.rm "a"` などが `E2004` のまま残り、D1 を満たさない。そこで、`E1029` の検査と同じ情報（関数の型と `FunctionOrigin::purity`）から求める。
- **D4（ラムダ式・ビルダーブロック・tzroutine の本体も「含む」に数える）**: 本体が実行されるかどうかは調べない。使われないラムダ式だけが `io def` を呼び出すプログラムにも `tsuzuri_main` を作るが、動作への影響はない。逆に、通常の `def` の中で起動した tzroutine だけが `io def` を呼び出す場合は対象にならない（トップレベルのコードが呼び出していないため）。`Debug.print` と、`io` でない `extern def` だけを呼び出すコードも、E40 の前と同じく対象にならない。数えるのは呼び出しだけで、`io def` への参照（値として束縛しただけの `quiet` や、引数が足りない部分適用）は数えない。例外は、`io fn` のインスタンスに解決されたクラスメソッドへの参照である。この参照は型に `io` が現れず、後の呼び出しの型からも判定できないので、参照を呼び出しとみなす。特殊化は `if x != x` のような自己比較で実行されない分岐を削除するため、特殊化の前と後の本体を両方調べる。ただし、クラスメソッドの呼び出し先は特殊化の後に決まるので、削除された分岐だけに `io fn` のクラスメソッドの呼び出しがあるコードは対象にならない。

## 変えてはいけない意味

- `def main` と `IO<T>` の値で終わるコードの `tsuzuri_main` の動作（1 回だけ実行、`IO<i32>` の終了コード、値の解放）を変えない。
- ネイティブの実行ファイルの結果の表示と終了コードを変えない。
- 標準 I/O を使わないモジュールに、既定の WebAssembly のインポートを追加しない。
- トップレベルのコードを、ホストが `tsuzuri_main` を呼び出す前に自動で実行しない（仕様書の記載）。
- `tsuzuri audit` が報告する標準出力への書き込みを、減らさない。

## 進め方

### Phase 1: 回帰テスト
- `tests/os.mjs`（CI で実行される）に、上の表の「現在」が異なる 5 つの形を追加する。`wasm32` のモジュールは `tsuzuri_main()` を呼び出し、出力した文字列と戻り値 0 を検査する。`--wasm-host wasi` では `_start` を検査する。修正前のコンパイラで失敗することを確認する。

### Phase 2: 判定の修正（D1 の承認後）
- `$entry` が直接形式の I/O を含むかどうかを、既存のエフェクト解析（`src/effects.rs` の `Effect::Io`）から求める。型や関数の名前を文字列で判定しない。
- `io_entry` の 12 か所を確認し、「`tsuzuri_main` を作るかどうか」を判定する箇所と、「結果が `IO` のサンクかどうか」を判定する箇所（`src/llvm_io.rs` の `entry`、`src/llvm_concurrency.rs`）を、別の関数に分ける。
- `E2004` の文を、直接形式の I/O を含む内容へ変更する。

### Phase 3: 検査と文書
- `tests/debug_info.mjs` を最後まで実行する。GD59 より後の手順に別の失敗がある場合は、原因を調べて別のチケットにする。
- `docs/language/01-overview-and-declarations.md`、`docs/architecture/02-build-cache-and-platform.md` と、`tsuzuri-docs` の `E2004` と WebAssembly の出力のページを更新する。

## テスト計画

- `node tests/os.mjs target/debug/tsuzuri`
- `node tests/io.mjs target/debug/tsuzuri`
- `node tests/wasm64.mjs target/debug/tsuzuri`
- `node tests/debug_info.mjs target/debug/tsuzuri`（`llvm-dwarfdump` が必要）
- `cargo nextest run --locked --test suite_codegen --test suite_concurrency --test suite_stdlib --test suite_tooling`
- `node scripts/gen-docs.mjs --check`

## 受け入れ条件

- [x] `IO.puts "42"` だけの `Main.tz` が、`wasm32`・`wasm64`・`--wasm-host wasi` の `-O0`・`-O3` でビルドでき、`tsuzuri_main()`（WASI では `_start`）が `42` と改行を出力して 0 を返す。
- [x] `export def` と `IO.puts …` を併用したプログラムの WebAssembly と `--emit object` の成果物に、`tsuzuri_main` がある。`--emit header` の C ヘッダーに `int32_t tsuzuri_main(void);` がある。
- [x] 結果の型が `unit` 以外の直接形式の I/O（`let line = IO.gets ()` の次の行に `line`）で、値が 1 回だけ解放される（`--allocator counting` で確保と解放の回数が一致する）。
- [x] 上の回帰テストが、CI で実行されるスイートにあり、修正前のコンパイラで失敗する。
- [x] `tests/debug_info.mjs` が、`-O0` と `-O3` の両方で GD59 の手順を通過する。
- [x] 仕様書の `tsuzuri_main` の条件と `E2004` の文が、実装と一致する。

## 実装と検証（2026-12-31）

- **変更内容**:
  - `src/pure_rules.rs`: `entry_calls_io` を追加した。`$entry` を特殊化の前と後に走査し、`io` の呼び出し（`E1029` の検査と共通の `io_callee`）か、型に `io` が現れない `io fn` への参照があれば真を返す（D4）。クラスメソッドがインスタンスの `io fn` に解決される場合と、それを呼び出すジェネリック関数（`effect_polymorphic`）も対象になる。
  - `src/check.rs`: 結果を `CheckedModule::entry_calls_io` に記録する。`$entry` の `FunctionOrigin::purity` を `io` にする方法は、利用者のモジュールに `io` の関数があるとみなされ、増分検査のディスクスナップショットが使われなくなるので採用しなかった。常駐プロセスの経路（`src/check_incremental.rs`）でも、本体の差し替えの後に求め直す。
  - `src/llvm.rs`: `host_entry`（`tsuzuri_main` を定義するかどうか）を追加し、`src/llvm.rs` の 4 か所と `src/driver.rs` の 3 か所をこの関数に置き換えた。`io_entry`（結果が `IO` のアクションかどうか）は、アクションの実行・終了コード・ネイティブの自動表示・`src/llvm_concurrency.rs`・`src/capabilities.rs` に残した。`src/capabilities.rs` は、ネイティブ実行ファイルの自動表示を報告する箇所なので、変更すると `tsuzuri audit` の報告が減る。
  - `src/llvm_io.rs`: `entry` が、`IO` のアクションで終わらないコードでは、結果を解放して 0 を返す。
  - `src/llvm.rs` の `drop_undisplayed_result`: `entry_result` は、`Display` を持つ値で終わる `$entry` に、自動表示用の文字列への変換を追加する。ライブラリ出力では、この変換を値の解放に置き換える。置き換えないと、表示しない結果に対して利用者の `display` が実行され、その中のトラップで `tsuzuri_main` が停止する。対象の `$entry` は `FunctionOrigin::displays_result` で判別する。
  - `E2004` の文と、`tsuzuri explain` の `E2004`・`entry_point_missing` のページを変更した。
- **テスト**:
  - `tests/effects_io.rs` の `top_level_code_that_calls_an_io_def_has_a_host_entry`: `tsuzuri_main` を作る 14 の形と作らない 8 の形について、native と WebAssembly の IR、C ヘッダー、実行ファイルの IR を検査する。
  - `tests/os.mjs`: `IO.puts` だけ、`IO.gets` の結果で終わるコード、`i32` で終わるコード、`display` がトラップするレコードで終わるコード、`export def` との併用を、`wasm32`・`--wasm-host wasi`・`--emit object`（`--allocator counting`）の `-O0`・`-O3` で実行する。
  - `tests/wasm64.mjs`: `IO.puts "42"` を `-O0`・`-O3` で実行する。
  - どの追加ケースも、修正前のコンパイラでは失敗する。
- **検証結果（macOS arm64、Homebrew LLVM 23）**: `cargo nextest run --locked --workspace`（5,552 件通過、4 件はスキップ指定）、`cargo clippy --workspace --all-targets -- -D warnings`、`node tests/features.mjs`（4 シャードすべて）、`os`・`io`・`wasm64`・`debug_info`・`computations`・`tzroutine`・`tzroutine_wasm`・`host_bindings`・`trap_boundary`・`size`・`e2e`・`codegen_units` の各スイートが通過した。修正前のコンパイラでは、`debug_info` が GD59 の手順で失敗した。
- **グルーへの影響**: `export def` とトップレベルの標準入出力を併用したモジュールは、`tsuzuri_io` を import するようになる。`--emit bindings-js` のグルーは、この import を持つ `.wasm` を明示的な `Error` で拒否する（E40 の前と同じ）。仕様書と `tsuzuri-docs` に記載した。
- **`tests/debug_info.mjs`**: GD59 の手順と、それより後の手順がすべて通過した。別の失敗は見つからなかった。
- **文書**: `docs/language/01`・`02`・`06`、`docs/architecture/02`、`tsuzuri-docs` の `compiler/webassembly.md`・`compiler/diagnostics.md`・`modules/namespaces-and-modules.md`。

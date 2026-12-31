# GE34: `IO.puts …` をトップレベルに書いたプログラムが WebAssembly で `E2004` になり、ライブラリ出力から `tsuzuri_main` が消えるデグレの修正

| 項目 | 内容 |
| --- | --- |
| ID | GE34 |
| 分類 | 不具合（E40 で入ったデグレ。トップレベルの I/O コードのエントリポイントの判定） |
| 優先度 | P1（以前のバージョンでビルドできた 1 行のプログラム `IO.puts "42"` が、`--target wasm32`・`wasm64` でビルドできない。`export def` を併用すると、エラーにならずに `tsuzuri_main` が消え、トップレベルのコードがどこからも実行されない。`tests/debug_info.mjs` が `main` で失敗したままになっている） |
| 規模 | S |
| 依存 | – |
| 後続 | – |
| 関連 | [E40](_completed/E40-stdlib-direct-io-def-and-shared-borrow-os-apis.md)（原因の変更）・[E08](_completed/E08-os-api.md)（`IO<i32>` の終了コード）・[GD59](_completed/GD59-debug-info-lost-with-trap-info-in-wrappers.md)（失敗しているテスト）・[GE24](GE24-emit-llvm-with-wasm-host-wasi.md) |
| 状態 | todo |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PB57 の検証で `tests/debug_info.mjs` が失敗した原因。`origin/main` の `bc6d547fc` にもある既存の不具合） |
| 承認 | 要承認（決定事項 D1。`tsuzuri_main` を出力する条件は仕様書に記載があり、直接形式の I/O を条件に加えると仕様の文が変わる） |
| 主な影響ファイル | `src/llvm.rs`, `src/llvm_io.rs`, `src/driver.rs`, `src/llvm_concurrency.rs`, `src/capabilities.rs`, `src/check.rs`, `tests/os.mjs`, `tests/debug_info.mjs`, `tests/std_name_ledger.rs`, `docs/language/01-overview-and-declarations.md`, `docs/architecture/02-build-cache-and-platform.md` |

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

## 決定事項（案）

- **D1（`tsuzuri_main` を作る条件。要承認）**: 次の案から選ぶ。どの案でも、結果の値は表示せず、破棄する（E40 の前の `IO<T>` と同じ）。戻り値は、`def main` と `IO<i32>` では終了コード、それ以外では 0 である。
  - **案 A（推奨）**: `IO<T>` の値で終わるコードに加えて、直接形式の I/O（`io def` の呼び出し）を含むトップレベルのコードに作る。E40 の前にビルドできたプログラムがすべてビルドできるようになり、`1 + 41` は引き続き `E2004` になる。
  - **案 B**: すべてのトップレベルのコードに作る。条件は単純になるが、`1 + 41` のように結果が表示されないプログラムも、エラーなしでビルドされる。
- **D2（`export def` との併用）**: D1 の条件に当てはまらないトップレベルのコードが `export def` と併用された場合の扱い（現在はエラーなしで無視される）は変えない。変える場合は、別のチケットにする。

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

- [ ] `IO.puts "42"` だけの `Main.tz` が、`wasm32`・`wasm64`・`--wasm-host wasi` の `-O0`・`-O3` でビルドでき、`tsuzuri_main()`（WASI では `_start`）が `42` と改行を出力して 0 を返す。
- [ ] `export def` と `IO.puts …` を併用したプログラムの WebAssembly と `--emit object` の成果物に、`tsuzuri_main` がある。`--emit header` の C ヘッダーに `int32_t tsuzuri_main(void);` がある。
- [ ] 結果の型が `unit` 以外の直接形式の I/O（`let line = IO.gets ()` の次の行に `line`）で、値が 1 回だけ解放される（`--allocator counting` で確保と解放の回数が一致する）。
- [ ] 上の回帰テストが、CI で実行されるスイートにあり、修正前のコンパイラで失敗する。
- [ ] `tests/debug_info.mjs` が、`-O0` と `-O3` の両方で GD59 の手順を通過する。
- [ ] 仕様書の `tsuzuri_main` の条件と `E2004` の文が、実装と一致する。

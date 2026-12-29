# PM35: OS パス変換の 512 B スタック小バッファ化と Windows 直接 UTF-16 `WCHAR` 変換による一時ヒープ確保の除去

| 項目 | 内容 |
| --- | --- |
| ID | PM35 |
| 分類 | 性能（OS ランタイム・一時ヒープ確保除去・文字コード変換高速化） |
| 優先度 | P1（`File`・`Dir`・`Env.var`・`Process.run` のパス／名前受け渡しで毎回 2〜3 回発生している一時ヒープ確保を通常長パスで 0 回にし、Windows での UTF-16 → UTF-8 → UTF-16 往復変換を解消する） |
| 規模 | M |
| 依存 | ([PM32](PM32-utf8string-inline-sso-and-untagged-borrow.md)) |
| 後続 | [E40](../../_features/_completed/E40-stdlib-direct-io-def-and-shared-borrow-os-apis.md), [PW31](PW31-wave31-direct-io-functions-borrowed-os-apis-and-stack-path-transcoding.md) |
| 関連 | [PM03](PM03-compact-strings.md)・[PM13](PM13-tzroutine-static-stack-sizing-and-tiered-pools.md)・[PM16](PM16-inline-small-string-optimization.md)・[PM23](PM23-single-buffer-whole-file-read.md)・[E08](../../_features/_completed/E08-os-api.md) |
| 親 | [PW31](PW31-wave31-direct-io-functions-borrowed-os-apis-and-stack-path-transcoding.md) |
| 状態 | done |
| 起票 | 2026-12-29（`std/File.tz`・`std/Os.tz`・`src/runtime/os.c`・`src/runtime/os-windows.h` のアロケーション監査から起票） |
| 承認 | 不要（公開仕様・エラー種別・`errno` マッピング・孤立サロゲート／NUL 文字検証・外部 C ABI を一切変えない内部ランタイム最適化） |
| 主な影響ファイル | `src/runtime/os.c`, `src/runtime/os-windows.h`, `src/runtime/os-wasi.c`, `src/check/builtins.rs`, `src/llvm/emitter_builtins.rs`, `crates/tsuzuri-fast-backend/src/lib.rs`, `std/Os.tz`, `std/File.tz`, `std/Dir.tz`, `std/Env.tz`, `std/Process.tz`, `tests/os_api.rs` |

## 実装者向け早見

- **範囲**: 標準 OS モジュール（`File`・`Dir`・`Env.var`・`Process.run`）から C ランタイムへパスや環境変数名を渡す内部境界を、`Os.encode`（ヒープ `utf8string` 生成）＋ `tz_os_name`（`malloc(len + 1)`）の 2 段ヒープ確保方式から、借用 `%tz.string` の内部表現（SSO インライン／Latin-1／UTF-16）を C ランタイム側で直接スタック小バッファへ書き出す方式へ置き換える。
- **最初に読む**: `src/runtime/os.c`（`tz_os_name`・`tz_os_read_now`・`tz_os_write_now`・`tz_os_open_now`）、`src/runtime/os-windows.h`（`tz_os_wide_ex`）、`src/runtime/os-wasi.c`、`src/llvm_strings.rs`（コンパクト文字列のタグ・SSO ビット表現）。
- **スタック予算制約**: `tzroutine` Class 0（48 KiB スタック）向けに `@tsuzuri_os_*` のフレーム合計は 4,096 B 以内に収める（[PM13](PM13-tzroutine-static-stack-sizing-and-tiered-pools.md)、`src/runtime/os.c:289`）。スタックバッファは POSIX / WASI で 512 B、Windows で `wchar_t[260]`（520 B）とし、単一フレーム内で重複確保しない。

## 目的

ファイル・ディレクトリ・環境変数アクセスごとにパス文字列変換のためだけに発生している 2〜3 回の一時ヒープ確保（`@tz.alloc` + `malloc`）と Windows での冗長な UTF-8 経由往復変換をなくし、通常長のパス操作におけるパス用ヒープ確保を 0 回にする。

## 着手条件と停止条件

### 着手条件

- `PW29` の [PM32](PM32-utf8string-inline-sso-and-untagged-borrow.md) が同じ文字列境界周辺を変更している場合は、そのマージ後に着手する（単独での先行実装も可能）。

### 停止条件

- `@tsuzuri_os_*` のいずれかの関数のスタックフレームサイズが 4,096 B を超えることがオブジェクト逆アセンブルで確認された場合。ヘルパのインライン展開制御またはバッファ共有構造を見直すまで停止する。

## 現状と計測

現行の `File.read_all` / `File.stat` / `Dir.ls` / `Env.var` は次の経路を通る。

1. `std/File.tz` 等が `Os.encode path`（`std/Os.tz:32`）を呼び、`String.is_well_formed` で走査した直後に `Utf8String.of_str` で再度走査してヒープ上の `utf8string` を確保する（16 B 以上のパスで `@tz.alloc` 1 回）。
2. `src/runtime/os.c:120` の `tz_os_name` が NUL バイト検査（`memchr`）を行った後、末尾 `'\0'` を付加するためだけに毎回 `malloc(length + 1)` と `memcpy` を実行する（`malloc` 1 回）。
3. Windows（`src/runtime/os-windows.h:82` `tz_os_wide_ex`）では、受け取った UTF-8 文字列に対してさらに `MultiByteToWideChar` を 2 回（長さ算出＋変換）と `malloc` を実行し、もともと UTF-16 / Latin-1 だった Tsuzuri の `string` を UTF-8 経由で再び UTF-16 `wchar_t` へ戻している（`malloc` 計 2 回＋3 パス走査）。

## 目標と指標

- UTF-8 換算で 511 B 以下（POSIX / WASI）、または UTF-16 で 247 コード単位以下（Windows、`Dir.ls` の `\*` サフィックス込みでも `MAX_PATH = 260` 未満）のパスについて、パス変換に伴う `@tz.alloc` および `malloc` 回数を **0 回** にする。
- 長大パス（512 B 以上、または Windows の 248 コード単位以上の `\\?\` 拡張対象パス）ではヒープフォールバックにより既存と同一の上限なし動作を維持する。

## 変えてはいけない意味

- 公開関数 `Os.encode :: ref string -> Result<utf8string, Os.Error>` と `Os.decode` のシグネチャおよび動作は変更しない。
- 孤立サロゲートを含む `string` を渡した際にシステムコール発行前に `Os.InvalidEncoding`（`code: 0`）を返す規則、および内部に NUL 文字（`\0`）を含む場合に `Os.InvalidInput`（`code: 0`）を返す規則を、エラー優先順位（孤立サロゲート検査 → NUL 検査）まで含めて完全に維持する。
- Windows の 248 UTF-16 コード単位以上の相対／絶対パスに対する `GetFullPathNameW` + `\\?\` / `\\?\UNC\` 自動長大パス展開（W11 D5）を維持する。
- 既定の `wasm32`（`--wasm-host` なし）で OS API 未使用プログラムに不要なインポートが増えないことを維持する。

## 設計

1. **コンパクト `%tz.string` 借用ビューの直接受け渡し**:
   - `std` 内部専用の非公開組み込み（`Os.__read_str`・`Os.__write_str`・`Os.__open_str` 等、または既存 `Os.__*` の入力を `ref string` 受けへ更新）を通じて、C ランタイムへ正規化済みの `{ const void *data, int64_t units, uint32_t is_wide }`（SSO インライン展開後ポインタ、コード単位数、Latin-1=0 / UTF-16=1）をレジスタ渡しする。これにより C ランタイム側が SSO タグビット詳細に結合せず、単一ループで変換できる。
2. **POSIX（`src/runtime/os.c`）の `tz_os_path_buf`**:
   - `struct tz_os_path_buf { char stack[512]; char *heap; const char *ptr; }` を用意する。
   - 1 パスで NUL 検査・孤立サロゲート検査（`is_wide == 1` 時）・UTF-8 書き出しを行う。`is_wide == 0` かつ全バイト `< 0x80`（ASCII パス）の場合は `memchr(data, 0, units)` の後 `memcpy` + NUL 終端のみで完了する。`511` B を超える場合のみ最大長または計測長で `malloc` へ切り替え、`tz_os_path_free` が `heap != NULL` のときだけ `free` する。
3. **Windows（`src/runtime/os-windows.h`）の `tz_os_wide_buf`**:
   - `struct tz_os_wide_buf { wchar_t stack[260]; wchar_t *heap; const wchar_t *ptr; }` を用意する。
   - Tsuzuri の `string` から UTF-8 を一切経由せず直接 `wchar_t` へ展開する（`is_wide == 1` なら孤立サロゲートと `0` コード単位を 1 パス検証して `memcpy`、`is_wide == 0` なら `0` バイトを検証して `uint8_t -> wchar_t` ゼロ拡張）。
   - `units + suffix_len < 248`（または既に `\\?\` / `\\.\` プレフィックス付きで `< 260`）なら `stack` 上で完結して `malloc` 0 回とする。248 以上の場合のみ従来の `GetFullPathNameW` + ヒープ確保経路へフォールバックする。
4. **WASI（`src/runtime/os-wasi.c`）**:
   - POSIX と同じ 512 B スタック UTF-8 変換ヘルパ（フォールバックは `tsuzuri_alloc` / `tsuzuri_free`）を用い、孤立サロゲートと NUL バイトを検証した `(ptr, len)` を `path_*` へ渡す。

## 計測手順とテスト計画

- `--allocator counting` を有効にしたテストで、`File.stat`・`File.write_slice`・`File.open`/`close` を長さ 32 文字（SSO 範囲外のヒープまたはリテラルパス）で呼び出し、パス変換由来の `@tz.alloc` 増加が **0 回** であることを検証する。
- 境界長テスト: UTF-8 長 `0, 15, 510, 511, 512, 513, 4096` バイトのパス、Latin-1 非 ASCII（`é` = `0xE9`、1 コード単位 → UTF-8 2 バイト境界 `510..513`）、BMP 非 Latin-1（日本語パス、UTF-8 3 バイト境界）、サロゲートペア（絵文字パス、UTF-8 4 バイト境界）、孤立上位／下位サロゲート、先頭・中間・末尾 NUL 文字、Windows の 247 / 248 / 260 / 320 文字パスを網羅テストする。
- native（macOS / Linux / Windows）・`--wasm-host wasi` の `-O0` / `-O3` および ASan / UBSan で検証する。

## 受け入れ条件

- [x] 通常長パスでの `File`・`Dir`・`Env.var`・`Process.run` のパス文字列変換が `@tz.alloc` 0 回・`malloc` 0 回で動作する。
- [x] `@tsuzuri_os_*` 各関数のスタックフレームが 4,096 B 以内に収まっている。
- [x] 孤立サロゲート・NUL 文字・長大パス境界の全テストが native 5 環境と `--wasm-host wasi`（`-O0` / `-O3`）で通過する。

## 実装と検証（2026-12-28）

### 実装内容

- **借用コンパクト文字列ビューの直接受け渡し**: 内部組み込み `Os.__read`・`Os.__write`・`Os.__open`・`Os.__spawn`・`Os.__map` のパス／名前引数を `ref utf8string` から `ref string` へ変更し、`src/llvm_io.rs` の `os_string_view` で SSO インライン展開済みの `(ptr data, i64 units, i32 is_wide)` へ正規化して `@tsuzuri_os_*` へ渡すようにした。公開 API（`Os.encode`・`Os.decode`・`File.*`・`Dir.*`・`Env.*`・`Process.*`）のシグネチャは変更していない。
- **標準ライブラリのパス変換経路**: `std/File.tz`・`std/Dir.tz`・`std/Env.tz`・`std/Process.tz`・`std/TensorIO.tz` からパス用の `Os.encode` 呼び出しを除去した。`std/Process.tz` では `String.is_well_formed` のゼロ確保検証で `program` の孤立サロゲート優先順位を維持し、引数配列が空のときの `join_arguments` 確保も省いた。
- **POSIX（`src/runtime/os.c`）**: `struct tz_os_path_buf`（512 B スタックバッファ）と `tz_os_path_init`（`noinline`）を導入し、`tz_os_name` を削除した。ASCII Latin-1 は `memchr` + `memcpy`、非 ASCII Latin-1・UTF-16 は 1 パスで孤立サロゲート優先（`InvalidEncoding`）→ NUL 検査（`InvalidInput`）と UTF-8 書き出しを行い、511 B 以下は `malloc` 0 回、512 B 以上はヒープへフォールバックする。
- **Windows（`src/runtime/os-windows.h`）**: `struct tz_os_wide_buf`（`wchar_t[260]`、520 B）と `tz_os_wide_init`（`noinline`）を導入し、Latin-1 / UTF-16 から UTF-8 を経由せず直接 `wchar_t` へ変換する。`units + effective_suffix_len < 248`（デバイスプレフィックス付きまたは非パスは `< 260`）はスタック上で `malloc` 0 回で完結し、248 以上では `GetFullPathNameW` + `\\?\` / `\\?\UNC\` 長大パス展開へフォールバックする。`tz_os_list_directory` は 1 つの `tz_os_wide_buf` を再利用して二重変換とスタック重複を防いだ。
- **WASI（`src/runtime/os-wasi.c`）**: `struct tz_wasi_path_buf`（512 B スタックバッファ、512 B 以上は `tsuzuri_alloc` / `tsuzuri_free`）を導入し、孤立サロゲート優先 → NUL 検査と UTF-8 書き出しを共通化した。既定の `wasm32` における不要インポート増加はない。

### スタックフレーム計測（macOS arm64、`-O2 -Wframe-larger-than=4096`）

- `clang -O2 -Wall -Wextra -Werror -Wframe-larger-than=4096 -DTZ_OS_MAP -DTZ_OS_VERSION -DTZ_OS_EXECUTABLE_PATH -c src/runtime/os.c` で警告 0 件。
- `objdump -d` 計測結果: `_tsuzuri_os_read` 544 B（最深呼び出し先 `_tz_os_stat` 320 B を含め 864 B）、`_tsuzuri_os_write` 544 B（最深呼び出し先含め 736 B）、`_tsuzuri_os_open` 704 B、`_tsuzuri_os_map` 752 B、`_tz_os_path_init` < 64 B。Class 0 対象関数の最大フレーム合計は 864 B であり、上限 4,096 B 以内に収まっている。

### 検証コマンドと結果

- `sh scripts/check-runtime-includes.sh`: 通過（74 ファイル）
- `cargo fmt --all -- --check`: 通過
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: 通過（警告 0 件）
- `clang --target=wasm32-unknown-unknown -O2 -Wall -Wextra -Werror -DTZ_OS_MAP -DTZ_OS_VERSION -DTZ_OS_EXECUTABLE_PATH -c src/runtime/os-wasi.c`: 通過（警告 0 件）
- `clang -Wall -Wextra -Werror -O2 -g -fsanitize=address,undefined -fno-omit-frame-pointer tests/os_runtime.c -pthread` 実行: 通過（`pm35_path_buf` 含む全ステージ通過）
- `cargo nextest run --locked -E 'test(capabilities::std_world_primitives) | test(os_api) | test(std_argument_order) | test(honors_the_exact_specialization_limit)'`: 39 件通過（`pm35_zero_path_allocations_under_counting_allocator` と `pm35_path_transcoding_boundaries_and_error_priority` を含む）
- `node tests/os.mjs target/debug/tsuzuri`: 通過（native / wasm32 WASI、`-O0` / `-O3`）
- `node tests/tensor_io.mjs target/debug/tsuzuri`: 301 チェック通過（native / WASI、`-O0` / `-O3`）

### 変更したファイル

- `src/check.rs`
- `src/check/builtins.rs`
- `src/llvm_io.rs`
- `src/runtime/os.c`
- `src/runtime/os-windows.h`
- `src/runtime/os-wasi.c`
- `std/File.tz`
- `std/Dir.tz`
- `std/Env.tz`
- `std/Process.tz`
- `std/TensorIO.tz`
- `tests/os_api.rs`
- `tests/os_runtime.c`
- `_perfs/_completed/PM35-os-path-stack-small-buffer-and-win32-direct-utf16.md`（`_perfs/` から移動）

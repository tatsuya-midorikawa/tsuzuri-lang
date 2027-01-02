# GE23: Linux のメインスレッドのスタック予約: 拒否された拡張とハードリミットのテスト、子プロセスへ引き継がれるソフトリミット、間接呼び出しだけで再帰するプログラム、スタックの拡張が拒否される確率

| 項目 | 内容 |
| --- | --- |
| ID | GE23 |
| 分類 | 検査漏れ・不具合・既知の制限（Linux だけ、メインスレッドのスタック予約を起動時の `RLIMIT_STACK` の引き上げで実現しているために残る 3 つの差と、その経路を実行するテストの不足） |
| 優先度 | P2（macOS・Windows では既定で 256 MiB が予約されるプログラムが、Linux では 8 MiB のままになる場合がある。Linux の arm64 では、予約の範囲内の再帰が `trap: stack overflow` になる確率が約 3% と見積もられている。どちらも Linux で実行して確認していない。拡張の拒否とハードリミットの経路を実行するテストもない） |
| 規模 | M |
| 依存 | [PM36](../_perfs/_completed/PM36-main-thread-and-tzroutine-virtual-stack-reservation-controls.md), ([GE22](GE22-stack-reservation-for-test-and-bench-and-constant-stack-test-depths.md)) |
| 後続 | [PW45](../_perfs/PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 親 | [PW45](../_perfs/PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 関連 | [GB28](_completed/GB28-main-stack-overflow-without-report.md)・[E14](_completed/E14-trap-boundary.md)・[GE22](GE22-stack-reservation-for-test-and-bench-and-constant-stack-test-depths.md) |
| 状態 | todo |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PM36 の実装報告の起票候補 3〜5、PM36 の決定事項 D4、PM36 の統合時のレビューで残った指摘 2 件と修正時の起票候補） |
| 承認 | Phase 1 は不要（テストの追加と計測）。Phase 2・3 は要承認（子プロセスへ渡すリミットの変更は `Process` の動作を変える。拡張の拒否への対策は、PM36 が不採用にした方法（起動時の再 exec、別スレッドでの実行）の再検討を含む） |
| 主な影響ファイル | `src/runtime/stack.c`, `src/runtime/os.c`, `src/driver.rs`, `src/llvm_abi.rs`, `tests/stack_overflow.mjs`, `tests/windows.mjs`, `tests/platforms.mjs`, `.github/workflows/targets-host.yml`, `tests/os.mjs`, `_docs/language/06-numerics-recursion-abi.md` |

## 実装者向け早見

- Linux の ELF にはスタックのサイズを記録する場所がないため、PM36 は `src/runtime/stack.c` のコンストラクタで `RLIMIT_STACK` のソフトリミットを予約のサイズ（既定 256 MiB）まで引き上げます。macOS と Windows はリンカのオプションで予約します。この違いから、Linux だけに次の 3 つの差があります。
  1. **子プロセスへの引き継ぎ**: 引き上げたソフトリミットは、プログラムが起動する子プロセスに引き継がれます。
  2. **間接呼び出しだけで再帰するプログラム**: `stack.c` は、直接の呼び出しで再帰するプログラム・大きいローカルの値を持つプログラム・tzroutine を使うプログラムにだけリンクされます。クロージャ経由だけで再帰するプログラムでは、リミットが引き上げられません。
  3. **拡張の拒否**: カーネルは mmap の配置を exec 時のリミットで決めるため、引き上げた範囲の途中に別のマッピングがあると、スタックの拡張が拒否されます。
- PM36 の実装では、Linux の経路（`setrlimit` による引き上げ、`refused_growth` の報告）をコンパイルだけで確認しています（`zig cc -Wall -Wextra -Werror`）。最初の作業は、この 2 つの経路を実行するテストを `tests/stack_overflow.mjs` に追加し、Linux の x86-64 と arm64 で現状を計測することです。

## 目的

1. Linux の 2 つの経路（ハードリミットまでの引き上げと、拒否された拡張の報告）を、CI で実行するテストで保証する。
2. Linux で、プログラムが起動する子プロセスのスタックのリミットを、プログラム自身の予約の設定から切り離す。
3. `--stack-size`・`[stack]`・既定の予約が、Linux でもプログラムの再帰の形に関係なく適用されるようにする。
4. Linux の arm64 で、予約の範囲内の再帰がスタックの拡張の拒否で失敗する確率を計測し、対策の要否を決める。

## 現状と計測

### 予約の方法（PM36 の決定事項 D4）

- macOS はリンカへ `-Wl,-stack_size,<16 進>` を渡す。Windows は MSVC のリンカへ `-Xlinker /STACK:<バイト数>`、それ以外のリンカへ `-Wl,--stack,<バイト数>` を渡す。
- Linux は、`src/runtime/stack.c` のコンストラクタが `RLIMIT_STACK` のソフトリミットを `-DTZ_STACK_RESERVE` の値まで引き上げる。ソフトリミットを下げない。ハードリミットを超えない。`ulimit -s unlimited` は変更しない。
- `stack.c` をリンクする条件は、`src/driver.rs` の `stack_runtime` である。ネイティブの実行ファイルで、unix で、`llvm::has_recursion`・`llvm::large_stack_allocas` のどちらかが真であるか、tzroutine のランタイムを使う場合に真になる。`has_recursion`（`src/llvm_abi.rs`）は直接の呼び出しだけをたどり、クロージャとほかの間接呼び出しをたどらない。

### 子プロセスへ引き継がれるソフトリミット

- 引き上げたソフトリミットは子プロセスに引き継がれる（PM36 の決定事項 D4。仕様書にも記載がある）。
- 子プロセスの glibc は、既定のスレッドのスタックを 256 MiB（仮想メモリ）にする。
- 子プロセスは `src/runtime/os.c` の `tz_os_spawn_program` が `posix_spawn` で起動する。
- 実装報告が挙げた対策の候補は、子プロセスの起動前に元のリミットへ戻すことである。

### 間接呼び出しだけで再帰するプログラム

- 再現: クロージャ経由だけで再帰する深さ 1,000,000 のプログラムを Linux で実行する。`stack.c` がリンクされないため、予約は OS の既定（8 MiB）のままである。macOS と Windows では 256 MiB が予約される。
- PM36 の決定事項 D4 は、この性質を「スタック枯渇の報告機構を持たないプログラム（直接の呼び出しで再帰せず、大きいローカルの値も `tzroutine` も持たない）では、リミットを変更しない」と記録している。`--stack-size` と `[stack]` を明示した場合も、同じ条件でリミットは変更されない。仕様書（`_docs/language/06-numerics-recursion-abi.md` の Linux の項目）にも記載があるが、`--stack-size` を指定したときの診断はない。
- PM36 の統合時のレビューでの確認: `record Knot { f: Knot -> i64 -> i64 }` の値を作り、`k.f k (n - 1)` で深さ 1,000,000 まで再帰するプログラムを `--stack-size 512MiB` でビルドすると、実行ファイルに `sigaltstack` の参照がなく（`stack.c` がリンクされていない）、macOS では完了する。Linux で 8 MiB のままになることは、コードを読んで判断したもので、実行していない（未確認）。
- このプログラムがスタックを使い切ったときに `trap: stack overflow` が報告されるかどうかは、実装報告に記載がない。

### スタックの拡張が拒否される確率

- exec 時のリミットのサイズまでは、必ず拡張できる。拒否による `SEGV_MAPERR` は、`stack.c` の `refused_growth` の判定で `trap: stack overflow` として報告される。
- カーネルの `mmap_base` の式からの見積もり（PM36 の決定事項 D4）: exec 時のソフトリミットが 8 MiB のプロセスが 256 MiB まで拡張できない確率は、x86-64（スタックのランダム化が 16 GiB、mmap のランダム化が 28 ビット以上）で 100 万回に数回以下、arm64 のカーネルの既定の設定（`mmap_rnd_bits` が 18。どちらのランダム化も 1 GiB）で約 3% である。arm64 で 64 MiB まで拡張できない確率は約 0.1% である。Ubuntu のように mmap のランダム化を 32〜33 ビットにした設定では、arm64 でも無視できる。
- **この値は実測していない。**
- `refused_growth` は、`SIGSEGV` の `SEGV_MAPERR` のうち、フォルトのアドレスがスタックの範囲にあり、スタックポインタも同じ範囲（`sp >= low && sp < grows_from`）にあるものだけを報告する。スタックポインタの条件は、別のスレッドがメインスレッドのスタックの範囲の未割り当てのアドレスへアクセスした場合に、スタックオーバーフローと誤って報告しないためのものである（PM36 の統合時の修正）。
- PM36 が不採用にした方法: 起動時に自分を再び exec する方法（exec が 1 回増え、`/proc` を読めない環境で動作しない）と、プログラムを大きいスタックの別スレッドで実行する方法（プログラムがプロセスのメインスレッドで実行される前提を変える）。

### テストの不足

- 拒否された拡張の経路（`refused_growth`）と、ハードリミットが予約より小さい場合の経路（`tz_stack_main_low` がソフトリミットをハードリミットまで引き上げる）を実行するテストは、どのホストにもない。`refused_growth` のスタックポインタの条件も、Linux で一度も実行されていない。
- `tests/stack_overflow.mjs` を実行する CI のジョブは、`ci.yml`（`linux-x64`）の 1 つだけである。`targets-host.yml` と `windows-host.yml` は実行しないので、プルリクエストに `ci:full` を付けても、`linux-arm64`・macOS・Windows では実行されない。
- Windows には、メインスレッドの予約が有効になったことを確かめるテストがない。`tests/windows.mjs` のスタックオーバーフローのテストは深さ 100,000,000 で実行され、256 MiB の予約の有無によらずオーバーフローする。

### 未確認の項目

- PM36 の受け入れ条件 2（全ホストでスタックオーバーフローのトラップが報告される）は、Linux と Windows で未確認である。トレイン PR の `ci:full` の CI で確認できるのは、`linux-x64` の `stack_overflow.mjs`、各ホストの `tzroutine_runtime.mjs`、Windows の `windows.mjs` である。`linux-arm64` の `stack_overflow.mjs` は、このチケットの Phase 1 で CI に追加する。

## 変えてはいけない意味

- スタックオーバーフローは `trap: stack overflow` として報告される（GB28、E14）。拡張の拒否を、報告なしの `SIGSEGV` にしない。
- ソフトリミットを下げない。ハードリミットを超えない。`ulimit -s unlimited` を変更しない（PM36 の決定事項 D4）。
- プログラムは、プロセスのメインスレッドで実行される。この前提を変える方法を採用する場合は、メインスレッドに依存する API（GUI、シグナル、`tests/main_thread.mjs` が検査する動作）への影響を確認してから承認を取る。
- 直接の再帰・大きいローカルの値・tzroutine のどれも持たない小さいプログラムのビルド時間と起動時間を増やさない（`stack.c` をリンクしない理由は、ビルドを速く保つことである）。
- `Process` で起動した子プロセスの標準入出力・環境変数・終了コードの扱いと、`FD_CLOEXEC` の設定（GC98）を変えない。
- macOS と Windows の動作を変えない。

## 進め方

### Phase 1: テストの追加と Linux での計測（承認不要）
- `tests/stack_overflow.mjs` に、Linux だけで実行する次の 3 つのケースを追加する。
  - **ハードリミット**: `ulimit -H -s` で予約より小さいハードリミット（例: 16 MiB）を設定したシェルから、深さ 1,000,000 の非末尾再帰を実行する。ハードリミットの大きさでオーバーフローし、`trap: stack overflow` が報告される。
  - **拒否された拡張**: C の補助オブジェクトが、起動時に `mmap`（`MAP_FIXED_NOREPLACE`）でスタックの数 MiB 下に 1 ページを割り当ててから、深い再帰を実行する。報告なしの `SIGSEGV` ではなく、`trap: stack overflow` が報告される。
  - **別のスレッドのフォルト**: 別のスレッドが、メインスレッドのスタックの範囲にある未割り当てのアドレスを読む。`trap: stack overflow` は報告されず、`SIGSEGV` で終了する。
- `.github/workflows/targets-host.yml` に、`node tests/stack_overflow.mjs` の手順を追加し、`tests/platforms.mjs` の `REQUIRED_CI_SUITES` の `targets.yml` に登録する。
- `tests/windows.mjs` に、既定の 1 MiB では完了しない深さの非末尾再帰が、既定の予約（256 MiB）で完了することを確かめるケースを追加する。
- Linux の x86-64 と arm64 で、次の 3 つを計測して結果を記録する。
  - `Process` で `sh -c 'ulimit -s'` を起動し、子プロセスのソフトリミットを読む。
  - クロージャ経由だけで再帰する深さ 1,000,000 のプログラムを実行し、完了するか、`trap: stack overflow` が報告されるか、報告なしで終了するかを確認する。
  - 直接の非末尾再帰で深さ 1,000,000 のプログラム（`tests/stack_overflow.mjs` の `million` と同じ形）を、`vm.mmap_rnd_bits` が arm64 の既定の値（18）の環境で 10,000 回実行し、拡張の拒否で `trap: stack overflow` になった回数を数える。CI のランナーの `vm.mmap_rnd_bits` の値も記録する。

### Phase 2: 子プロセスと間接再帰（要承認）
- 子プロセスの起動時に、`stack.c` が引き上げる前のソフトリミットを子プロセスへ渡す。`posix_spawn` は子プロセスのリミットを指定できないため、Linux の起動経路の変更方法（`fork` と `exec` の間で `setrlimit` を呼ぶ、など）を Phase 1 の結果と合わせて決める。
- リミットを引き上げるコンストラクタを、スタックオーバーフローの報告機構と別のオブジェクトに分ける。間接呼び出しを持つプログラムと、`--stack-size`・`[stack]` を明示したプログラムには、コンストラクタをリンクする。間接呼び出しだけで再帰するプログラムの報告機構の要否は、Phase 1 の結果で決める。

### Phase 3: 拡張の拒否への対策（要承認）
- Phase 1 の回数が 0 でない場合に、対策を選ぶ。候補は、PM36 が不採用にした 2 つの方法と、起動時にスタックの下の範囲を `PROT_NONE` で予約してほかのマッピングが入らないようにする方法である。
- 対策を採用しない場合は、見積もりの値を実測値に置き換えて仕様書に記載する。

## テスト計画

- `node tests/stack_overflow.mjs target/debug/tsuzuri`
- `node tests/os.mjs target/debug/tsuzuri`
- `node tests/stack.mjs target/debug/tsuzuri`
- `node tests/tzroutine_runtime.mjs`
- `node tests/platforms.mjs`
- `sh scripts/check-runtime-includes.sh`
- `node scripts/gen-docs.mjs --check`
- プルリクエストに `ci:full` を付け、`linux-x64`・`linux-arm64`・`win32-x64`・`win32-arm64` のジョブで確認する（`src/runtime/` の変更）。

## 受け入れ条件

- [ ] `tests/stack_overflow.mjs` の Linux のケース（ハードリミット、拒否された拡張、別のスレッドのフォルト）が、`linux-x64` と `linux-arm64` で通過する。`src/runtime/stack.c` から `refused_growth` の条件を除くと 2 番目のケースが失敗し、スタックポインタの条件を除くと 3 番目のケースが失敗することを確認する。
- [ ] `tests/windows.mjs` の予約のケースが `win32-x64` と `win32-arm64` で通過し、`--stack-size 1MiB` を指定すると `trap: stack overflow` になる。
- [ ] Phase 1 の 3 つの計測の結果（カーネルのバージョン、`vm.mmap_rnd_bits` の値、子プロセスのソフトリミット、間接再帰のプログラムの結果、10,000 回のうち拡張が拒否された回数）を、このチケットに記録する。
- [ ] Linux で、既定の予約でビルドしたプログラムが `Process` で起動した `sh -c 'ulimit -s'` の出力が、そのプログラムを起動したシェルの `ulimit -s` と一致する。
- [ ] クロージャ経由だけで再帰する深さ 1,000,000 のプログラムが、Linux の x86-64 と arm64 で、macOS と同じ結果（完了）になる。
- [ ] 直接の再帰を持たないプログラムを `--stack-size 64MiB` でビルドすると、Linux でソフトリミットが 64 MiB まで引き上げられる（引き上げない場合は、ビルド時に診断を出力する）。
- [ ] 止まらない間接再帰のプログラムの終了のしかた（`trap: stack overflow` の報告の有無）を、macOS と Linux で確認し、仕様書に記載する。
- [ ] 拡張の拒否への対策を採用した場合: `vm.mmap_rnd_bits` が 18 の Linux arm64 で、深さ 1,000,000 のプログラムを 10,000 回実行して、拡張の拒否が 0 回である。採用しない場合: 実測の確率を `_docs/language/06-numerics-recursion-abi.md` に記載する。
- [ ] `tests/stack_overflow.mjs` が `linux-x64`・`linux-arm64`・macOS で通過し、`hello` と非再帰のプログラムの最大 RSS が増えない（PM36 の受け入れ条件 1 と同じ計測）。

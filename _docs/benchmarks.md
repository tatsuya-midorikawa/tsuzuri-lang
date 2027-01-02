# 性能測定

最新スナップショットの一覧ダッシュボードは [../benchmarks/results.md](../benchmarks/results.md)（グラフィカル比較版: [../benchmarks/results.html](../benchmarks/results.html)）、AI エージェント向けのコンテキスト入力量およびラウンドトリップ数の計測は [ai-cost.md](ai-cost.md) に記録します。

**C / C++ / Rust / Zig と同等以上の実行性能、省メモリ性、および高速なビルド応答の達成は Tsuzuri の主要な設計目標ですが、単一のベンチマーク結果があらゆるワークロードやハードウェアにおける一般的な優位性を保証するものではありません。**
LLVM バックエンドの採用自体が自動的に高速性を保証するわけではなく、生成される LLVM IR の構造、不要なディープコピーやアロケーションの有無、境界検査およびプリエンプション検査の配置、SIMD 自動ベクトル化の成立条件、WebAssembly エンジンの特性、ならびにホスト ABI 境界の呼び出し粒度に強く依存します。

対応プラットフォームは `darwin-arm64`、`linux-x64`、`linux-arm64`、`win32-x64`、`win32-arm64` の 5 ホストおよび WebAssembly ターゲット（`wasm32` / `wasm64`）です（[対応プラットフォーム](https://github.com/tatsuya-midorikawa/tsuzuri-docs/blob/main/docs/compiler/platforms.md)）。
本ドキュメントの基準スナップショットは `tsuzuri 2027.1.1+stable.2`（コミット `694ee285d13f`、`2027-01-01`）時点で同一計測機にて一括再実測した記録です。各 Wave や個別チケットの前後比較節（Wave 7・Wave 29・Wave 40・PR36・PR42・PR47 等）には計測時点の環境と出所を明記しています。最新の全体ダッシュボードは [../benchmarks/results.md](../benchmarks/results.md) を参照してください。共有 CI ランナーには恣意的な速度合否閾値を設定せず、等価性検証・境界条件テスト・決定論的出力検証のみを実行します。

### 性能設計の原則と不変条件

- **意味論の厳格な保持**: 整数の折り返し・飽和、IEEE 754 の丸め・NaN・符号付きゼロ、評価順序、トラップ発生条件、所有権と借用の契約を一切緩和しません。`fast-math`、浮動小数点式の暗黙再結合、暗黙の FMA 融合（`-ffp-contract=off` で抑止）、データ競合、未定義動作に依存した最適化は導入しません。
- **ゼロ GC・決定論的メモリ管理**: ガベージコレクションや暗黙の参照カウントを持たず、所有権解析に基づくスコープ終端解放、読み取り借用（`ref`）によるゼロコピー参照、直接末尾再帰の SSA ループ化、および保証付き末尾呼び出し（`musttail`）を基盤とします。
- **明示的ハードウェア要件とポータブル経路**: WebAssembly `simd128`、マルチバージョン CPU ディスパッチ、外部 BLAS / LAPACK、および WebGPU / Vulkan バックエンドはいずれも機能検証とポータブルなフォールバック経路を備えます。明示指定されたバックエンドが利用不可能な場合はエラー（`E2000` 等）を報告します。

## 表の読み方

**処理時間は数値が小さいほど高速です（スコア形式ではありません）。** 必ず同一行・同一ワークロードサイズの数値同士を比較してください。
横断比較表では、ワークロード名と入力サイズの直後に Tsuzuri の実測値を配置し、右側に比較対象言語の実測値を並べています。

| メトリクス | 単位・算出定義 | 評価基準 |
| --- | --- | --- |
| 処理時間 | `ms`（ミリ秒: $1	ext{ ms} = 0.001	ext{ s}$）または `µs`（マイクロ秒: $1	ext{ µs} = 0.001	ext{ ms}$） | **小さいほど高速** |
| Tsuzuri 相対性能 | 行内の観測最速時間 / Tsuzuri の処理時間（最速実装を `1.00000` に正規化） | **大きいほど良好**（`1.00000` は最速と同等、`0.50000` は最速の 50% の性能） |
| 時間比（Tsuzuri / 比較対象） | Tsuzuri の処理時間を比較対象の処理時間で割った比率 | **小さいほど有利**（1 未満なら Tsuzuri が高速、1 超なら比較対象が高速） |
| スピードアップ倍率 | 変更前（または基準経路）の処理時間 / 変更後の処理時間 | **大きいほど高速化**（1 超なら改善） |
| アロケーション回数・バイト数 | 最適化後 IR が実行したヒープ確保回数（`alloc_calls`）と要求バイト数合計（`alloc_bytes`） | **少ないほどアロケータ負荷が小さい** |
| ピーク RSS | プロセス（および子プロセス最大）の最大常駐セットサイズ（`peak_rss`、bytes） | **小さいほど省メモリ** |

表内の `-` は未測定（当該スイートに対象言語の実装が存在しない項目）を示し、処理時間ゼロを意味しません。`--quick` モードは境界条件およびチェックサム等価性のスモークテスト専用であり、性能データとしての公開はハーネス側で拒否されます。

### ベンチマークの構成と VSIX の構成の違い

公開ベンチマークの計測値は、開発構成（`tsuzuri toolchain info` で `distribution: none`、`/usr/bin/clang`（Apple Clang 21.0.0）、Apple の `ld`）のリリースバイナリで取得しています。VS Code 拡張（VSIX）が配布する同梱ツールチェーン構成とは、次の 3 点が異なります。

| 項目 | ベンチマークの構成（公開値） | VSIX の構成 |
| --- | --- | --- |
| ランタイム（`numeric`・`math`・C ランタイム） | ソースからコンパイルし、`<cache>/runtime/` に保存する | `numeric`・`math` は `-O0`〜`-O3` の事前ビルド済みオブジェクトを使う。C ランタイムの事前ビルドは `cpu.c`・`io.c` だけで構成される単位（`TZ_REPORT_OSLOG`・`TZ_NO_BLOCKING_HOOKS` 変種を含む）と `report-darwin` に限定される。`os.c`・`net.c`・GPU・引数・`tzroutine` の部品を含むプログラム（アルゴリズム 3 種を含む）は VSIX でもソースからコンパイルしてキャッシュに置く。`-Os`・`-Oz` の事前ビルドはない（`scripts/toolchain/runtime.mjs:65-107`）。事前ビルドを用いるのは同梱 Clang と配布物ルートが存在し、`TSUZURI_ZIG`・`TSUZURI_LLVM_CLANG` が未設定で引数が一致する（`--cpu generic`）場合のみ（`src/runtime_cache.rs:302-325`） |
| 自動 ThinLTO（`-O2`・`-O3`、剪定後 IR が 192 KiB 以上） | 有効（PB43） | 無効。同梱 Clang では `is_llvm_clang_tool` が偽を返すため（`src/driver.rs:2265-2269`）、自動では ThinLTO を選択しない。`--lto thin` を明示すれば ThinLTO で動作する（`auto_thinlto` は `--lto` 未明示時のみ有効、`src/driver.rs:5517-5535`） |
| macOS のリンカー | Apple `ld`（chained fixups。`__data` が空なら `__DATA` のファイルページなし） | 同梱のマルチコール LLD（`wasm-ld -flavor darwin -fixup_chains`、Wave 1 [GA16](../_features/_completed/GA16-macos-bundled-toolchain-executables-keep-extra-data-page.md) 既定案 C）。chained fixups（`LC_DYLD_CHAINED_FIXUPS`）により Apple `ld` と同様に `__DATA` のファイル裏付けページを持たない（`examples/hello` `-O3` **34,704 B**、旧 zig リンカー 51,368 B から −16,664 B） |

- 公開しているビルド時間はシステム Clang の自動 ThinLTO を含む構成であり、VSIX 利用者が見る構成とは異なります（自動 ThinLTO に関わる施策は主にシステム Clang 構成に効きます）。一方、macOS の成果物サイズにおける `__DATA` ページの削減（PM17・PM22）は、GA16 既定案 C により VSIX 同梱構成でも同じく届くようになりました。
- 同梱ツールチェーンで自動 ThinLTO を有効化する変更は現計画のチケット対象外です。変更する場合は PB43 が同梱ツールチェーンを除外した理由を確認のうえ、要承認の別チケットとして起票します。
- 構成によらず、ランタイムオブジェクトを使わない経路では `numeric.ll` 全体をモジュールへ埋め込みます（`src/llvm.rs:4530-4550`）。該当経路は `--no-cache`、`-g`、`--trap-info`（`run` の既定、`src/main.rs:2022-2025`）、`--trap-mode return`、`Domain.run` を使うプログラム、`--wasm-feature threads`、スタック検査を入れる `wasm32` ビルド、および native 実行ファイルと `wasm32` `.wasm` 以外の出力です（`src/driver.rs:4391-4401`）。

## ベンチマーク サマリー

<!-- generated:benchmark-summary -->
**処理時間は小さいほど高速です。** 太字は各行の表示値で最速の実装です。同じ表示値は同率扱いです。僅差は一般的な優位性を示しません。

**Tsuzuri 相対性能は大きいほど良好です。** 最速を `1.00000` とし、最速の処理時間を Tsuzuri の処理時間で割ります。`0.50000` は最速の半分の性能（処理時間は2倍）、`0.80000` は最速の80%の性能です。小数第5位に丸めるため、ごく僅かな差は `1.00000` になります。比較できない行は `-` です。

- 最終測定: `2027-01-01T13:13:22.209Z`
- CPU: Apple M3 / arm64 / generic
- Tsuzuri: `328b65de8011f7e3e1d3800288df0b33cd34a3c3effb9a6681c76d09edc6ec11`
- Go: go1.27.5 / C#: .NET 11.0.1 / JavaScript: v26.15.1

**38種目 / generic / scale 0.1 / 3回の中央値**

| 種目 | 仕事量 | Tsuzuri (ms) | C (ms) | C++ (ms) | Rust (ms) | Go (ms) | C# (ms) | JavaScript (ms) | 観測最速 | Tsuzuri 相対性能 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | ---: |
| `control/while_mix` | 800000 | 0.987471 | 0.987219 | **0.987139** | 0.987409 | 1.189658 | 1.184168 | 30.804062 | C++ | 0.99966 |
| `control/for_mix` | 800000 | 1.382100 | 0.987048 | **0.986952** | 0.987048 | 1.185556 | 1.184668 | 31.020771 | C++ | 0.71410 |
| `control/tail_mix` | 800000 | 0.987024 | **0.986929** | 0.987071 | 0.986952 | 1.184839 | 1.184609 | 30.147354 | C | 0.99990 |
| `control/tail_if_mix` | 800000 | 0.987452 | 0.987119 | **0.986929** | 0.987071 | 1.184825 | 1.184744 | 29.866333 | C++ | 0.99947 |
| `control/tail_builtin_mix` | 800000 | 0.987095 | 0.987095 | **0.987024** | 0.987119 | 1.185020 | 1.184344 | 30.339833 | C++ | 0.99993 |
| `control/match_dispatch` | 800000 | **0.211848** | 0.212451 | 0.212475 | 0.215240 | 1.046394 | 1.159742 | 36.865687 | Tsuzuri | 1.00000 |
| `control/array_sum` | 400000 | **0.102986** | 0.139392 | 0.141167 | 0.141102 | 0.463037 | 0.423950 | 11.028260 | Tsuzuri | 1.00000 |
| `control/array_index_sum` | 400000 | **0.103324** | 0.139320 | 0.141021 | 0.140918 | 0.461638 | 0.424174 | 10.908177 | Tsuzuri | 1.00000 |
| `control/array_copy` | 200000 | 0.103028 | 0.101972 | 0.101687 | **0.101377** | 0.345413 | 0.294817 | 9.057299 | Rust | 0.98398 |
| `control/list_sum` | 10000 | **0.002741** | 0.113684 | 0.113879 | 0.114481 | 0.069939 | 0.160594 | 0.444504 | Tsuzuri | 1.00000 |
| `control/closure_capture` | 100000 | **0.123427** | 0.148064 | 0.148071 | 0.149286 | 0.195016 | 0.160610 | 3.751149 | Tsuzuri | 1.00000 |
| `control/closure_churn` | 100000 | 0.502354 | 0.500500 | **0.499888** | 0.651985 | 0.673856 | 1.347247 | 9.288236 | C++ | 0.99509 |
| `control/record_pipeline` | 800000 | 0.987071 | 0.987000 | **0.986833** | 0.987167 | 1.184958 | 1.184300 | 30.133708 | C++ | 0.99976 |
| `control/integer128_mix` | 200000 | 0.398588 | 0.398980 | **0.398578** | 0.399069 | 0.494039 | 0.543901 | 9.066031 | C++ | 0.99997 |
| `control/float32_mix` | 400000 | 0.690948 | 0.690879 | 0.690793 | **0.690776** | 0.725797 | 0.690853 | 5.942068 | Rust | 0.99975 |
| `control/float64_mix` | 400000 | **0.690759** | 0.690793 | 0.690793 | 0.690828 | 0.739694 | 0.690816 | 3.288336 | Tsuzuri | 1.00000 |
| `cpp/integer_mix` | 2000000 | 2.467771 | - | 2.469000 | 2.468170 | 2.962768 | **2.467267** | 53.549084 | C# | 0.99980 |
| `cpp/mandelbrot` | 243 x 243 | **9.619243** | - | 9.712785 | 9.710632 | 9.957090 | 11.112625 | 11.182094 | Tsuzuri | 1.00000 |
| `cpp/array_sum` | 800000 | **0.205229** | - | 0.277341 | 0.281188 | 0.905886 | 0.848510 | 21.281813 | Tsuzuri | 1.00000 |
| `cpp/utf16_scan` | 26215 | **0.004758** | - | 0.006131 | 0.005876 | 0.020078 | 0.014592 | 0.055460 | Tsuzuri | 1.00000 |
| `cpp/utf16_compare` | 26215 | **0.002540** | - | 0.029216 | 0.015982 | 0.044626 | 0.013784 | 0.006757 | Tsuzuri | 1.00000 |
| `cpp/utf16_validate` | 26215 | **0.023994** | - | 0.039393 | 0.079033 | 0.066077 | 0.052725 | 0.266308 | Tsuzuri | 1.00000 |
| `cpp/utf8_roundtrip` | 26215 | **0.050292** | - | 0.073735 | 0.085129 | 0.216547 | 0.062117 | 0.304761 | Tsuzuri | 1.00000 |
| `cpp/format_parse` | 5000 | **0.105399** | - | 0.205803 | 0.671257 | 0.207168 | 0.208368 | 0.553566 | Tsuzuri | 1.00000 |
| `cpp/math_intrinsics` | 50000 | 0.394648 | - | 0.394668 | **0.394640** | 0.407316 | 0.394700 | 0.407136 | Rust | 0.99998 |
| `cpp/task_sequence` | 50000 | 0.061669 | - | **0.061665** | 0.061671 | 0.123397 | 0.451062 | 1.343497 | C++ | 0.99994 |
| `cpp/task_sequential` | 50000 | **0.986565** | - | 0.986651 | 0.986787 | 1.185283 | 0.986584 | 21.008374 | Tsuzuri | 1.00000 |
| `cpp/task_parallel` | 50000 | 0.242863 | - | 0.253456 | 0.285161 | 0.270918 | **0.235862** | 23.576438 | C# | 0.97117 |
| `computations/bind` | 200000 | 0.246738 | - | 0.246906 | **0.246728** | 0.317876 | 0.264794 | 7.453312 | Rust | 0.99996 |
| `computations/checked` | 200000 | 0.395021 | - | 0.394906 | **0.394766** | 0.644603 | 0.643856 | 10.543708 | Rust | 0.99935 |
| `computations/delayed` | 50000 | 0.098829 | - | **0.098762** | 0.099034 | 0.143676 | 0.146345 | 5.867797 | C++ | 0.99932 |
| `computations/array_for` | 820 | **0.000408** | - | 0.000452 | 0.000458 | 0.000893 | 0.000925 | 0.059724 | Tsuzuri | 1.00000 |
| `computations/array_bind` | 820 | **0.000409** | - | 0.000452 | 0.000457 | 0.000905 | 0.000925 | 0.059666 | Tsuzuri | 1.00000 |
| `computations/owned_capture` | 820 | 0.002183 | - | **0.002174** | 0.002233 | 0.002484 | 0.002505 | 0.047878 | C++ | 0.99588 |
| `computations/std_option` | 200000 | 0.345471 | - | **0.345436** | 0.345445 | 0.460756 | 0.420695 | 10.037472 | C++ | 0.99990 |
| `computations/std_result` | 200000 | **0.394589** | - | 0.394734 | 0.394809 | 0.635708 | 0.604441 | 11.234250 | Tsuzuri | 1.00000 |
| `computations/std_option_owned` | 820 | 0.001194 | - | 0.014516 | **0.001193** | 0.022611 | 0.017781 | 0.043630 | Rust | 0.99916 |
| `computations/std_option_length` | 200000 | 0.296115 | - | **0.296039** | 0.345479 | 0.467839 | 0.436104 | 10.297646 | C++ | 0.99974 |

`-` は未測定です。すべて wall time（ms/呼び出し）で、起動時間は含みません。C#/JavaScript は別プロセス、管理メモリの回収条件は言語ごとに異なります。詳細な比較条件は後述します。
<!-- /generated:benchmark-summary -->

### 横断サマリーの分析（`tsuzuri 2027.1.1+stable.2` / `694ee285d13f`）

上記 38 種目（`control` 16 種目・`cpp` 12 種目・`computations` 10 種目、Tsuzuri・C・C++・Rust・Go・C#・JavaScript の 7 言語比較、`generic` `-O3`、`scale 0.1`、独立 3 トライアル × 各 12〜15 サンプルの中央値）における Tsuzuri の到達水準は以下のとおりです。

- **観測最速または誤差範囲同等（相対性能 `0.990` 以上）**: **38 種目中 35 種目**（C / C++ / Rust の最適化機械語と同等以上）。
- **相対性能 `0.960` 以上**: **38 種目中 37 種目**。
- **対 Go（`go1.27.5`）比較**: 38 種目中 **37 種目で Tsuzuri が高速**。特に SIMD 自動ベクトル化・分岐テーブル・ゼロコスト抽象化が効く `control/match_dispatch`（4.94 倍）、`control/array_sum`（4.50 倍）、`cpp/array_sum`（4.41 倍）、`cpp/utf8_roundtrip`（4.31 倍）、`cpp/format_parse`（1.97 倍）、および `Routine.scope` 対 16 `goroutine` の `cpp/task_parallel`（0.243 ms vs Go 0.271 ms）で優位です。
- **主な到達点**:
  - **単一ループ融合と配列走査**: `control/array_sum`（0.103 ms）・`control/array_index_sum`（0.103 ms）は比較 7 言語最速、`cpp/array_sum`（0.205 ms）は C を除く比較 6 言語最速であり、いずれも C / C++ / Rust の約 1.35 倍高速です。
  - **UTF-16 / UTF-8 SIMD と SSO / SWAR（PR05・PR30・PM16・PR44）**: `cpp/utf16_scan`（0.0048 ms）・`cpp/utf16_compare`（0.0025 ms、JavaScript V8 0.0068 ms も上回る）・`cpp/utf16_validate`（0.0240 ms）・`cpp/utf8_roundtrip`（0.0503 ms）・`cpp/format_parse`（0.1054 ms、C++ 0.2058 ms・Go 0.2072 ms・Rust 0.6713 ms を上回る）のすべてで比較 6 言語最速です。
  - **コンピュテーション式と 128-bit 整数**: `computations/array_for`・`array_bind`（0.00041 ms、比較 6 言語最速）、`computations/std_option_owned`（0.00119 ms、ヒープ確保 0 回）、`control/integer128_mix`（0.399 ms、相対性能 `1.000`）のいずれも C++ / Rust と同等以上の速度を達成しています。
  - **チャンク連続連結リスト（PM04）**: `control/list_sum`（0.0027 ms）は要素単位ノード確保を行う Go（0.0699 ms）の約 25.5 倍、C / C++ / Rust（0.1137〜0.1145 ms）の約 41.5 倍高速です（データ構造表現の差異によるものであり、連続配列同士の比較は `array_sum` を参照）。
- **相対性能 `0.960` 未満の 1 種目と要因**:
  1. `control/for_mix`（相対性能 `0.71410`、Tsuzuri 1.382 ms vs C / C++ / Rust 0.987 ms）: 現行版では C / C++ / Rust より遅いコード列となっています。

## C/C++・Rust・Go・C#・JavaScript の横断比較

```sh
cargo build --release --locked
# Node.js 24 以降、Go 1.27、.NET SDK 10/11（.NET 11 は DOTNET_ROLL_FORWARD=Major）、Rust、C++20 / WASM 対応の Clang・wasm-ld が必要
DOTNET_ROLL_FORWARD=Major node benchmarks/run-managed.mjs target/release/tsuzuri --quick
DOTNET_ROLL_FORWARD=Major node benchmarks/run-managed.mjs target/release/tsuzuri --no-report --scale 0.1 \
  --artifacts target/perf/managed-1
node benchmarks/report.mjs target/perf/managed-1/result.json
```

`run-managed.mjs` は `control`（16 種目）・`cpp`（12 種目）・`computations`（10 種目）の計 38 種目を同一入力シードと 25 件ずつの境界条件テスト付きで実行し、全言語のチェックサム完全一致を検証します。ネイティブ言語群（Tsuzuri・C・C++・Rust）は同一プロセス内で実行順序をローテーションして計測し、Go（`go build` 事前コンパイルバイナリ、明示的 `float64(...)` / `float32(...)` 変換で暗黙 FMA 融合を抑止）・C#（`DOTNET_TieredCompilation=0` Release ビルド）・JavaScript（V8 `--expose-gc`、整数等価性のため `BigInt` 使用）はウォームアップ済み別プロセスで単調時計（monotonic wall time）を計測します。サマリー表は [summary.json](benchmarks-data/summary.json) から `node scripts/gen-docs.mjs` によって決定論的にレンダリングされます。

### 測定環境（基準ラン `694ee285d13f`、`2027-01-01`）

- **ハードウェア / OS**: Apple M3（8 論理コア、`arm64`）、24 GiB RAM、macOS 27.2.1（Darwin 27.2.0）
- **ツールチェーン**: `tsuzuri 2027.1.1+stable.2`（コミット `694ee285d13f`、SHA-256: `328b65de8011f7e3e1d3800288df0b33cd34a3c3effb9a6681c76d09edc6ec11`、ソース識別 `src` `5c4f9e5e` / `crates` `d7d7e7fe` / `std` `0d95540f` / `guide` `6469eb49` / `Cargo.toml` `73b76873` / `Cargo.lock` `eb7f8672`。`build` スイートは `benchmarks/run-build.mjs` のサーバ/KG 分離修正コミット `fbacfb295` 上、`ai-cost` はタスク期待値同期コミット `94b468e27` 上で同一コンパイラバイナリを使用）、Apple Clang 21.0.0（`clang-2100.5.3.3`）、`rustc 1.100.1`、Go `go1.27.5`、.NET SDK `11.0.101`（ランタイム `.NET 11.0.1`、`DOTNET_ROLL_FORWARD=Major`）、Node.js `v26.15.1`、Zig `0.16.0`、Python `3.14.11`、MoltenVK `1.4.2`（`vulkan-loader 1.4.370.0`）
- **負荷条件**: 開発マシン上で計測スイートを直列実行（ロードアベレージ `2.25〜5.67`）。すべての PX01 JSONL レコードは未コミット変更なし（`dirty: false`）で採取しています。生データ保存先: `target/perf/v2027-01-01-{managed-1..3,core,apps,algorithm,algorithm-t2,algorithm-t3,compiler,packages,build,build-200,build-1000,lsp,statics,decimal,fixed,rational,dyn,blas,fft,ai-cost}`。

<a id="境界検査の残り方f12"></a>
<a id="展開ヒントの対象f16"></a>
<a id="整数の範囲証明と-overflow-フラグpr02"></a>
<a id="pm04-連結リストの連続表現"></a>
## 制御構文の比較

```sh
node benchmarks/run-control.mjs target/release/tsuzuri --quick
node benchmarks/run-control.mjs target/release/tsuzuri --metrics target/perf/control-run
```

`benchmarks/control`（16 種目）は、`while`・`for ... downto`・自己末尾再帰（`match` / `if` / 型クラス経由）・16 分岐 `match` ディスパッチ・配列走査 / 添字アクセス / 複製・連結リスト走査・クロージャ捕捉 / 反復生成・ジェネリックレコード更新・128-bit 整数・`f32` / `f64` 演算を C11・C++20・Rust と同一プロセス内で比較します。

- **ループ化と分岐テーブル**: 借用パラメータを持たない自己末尾再帰および不変の共有参照仮引数 `ref T` を無変更転送する自己末尾再帰（PR35）はフロントエンド後のコード生成で直接 SSA ループへ変換され、`while_mix`・`tail_mix`・`tail_if_mix`・`tail_builtin_mix` のすべてが 0.987 ms と C / C++ / Rust と同一命令列に収束します（`for_mix` は 1.382 ms）。`match_dispatch`（0.212 ms）は C / C++（0.212 ms）・Rust（0.215 ms）と同等で、Go（1.046 ms）の約 4.94 倍高速です。
- **境界検査除去と範囲事実（F12・PR02・PR09・PR10・PR14・PR24）**: コレクション長の非負不変条件（`llvm.assume`）、`for i in 0 ..= values.length - 1` の誘導変数証明、`assert` / `@requires` ガード、定数・動的ビットマスク、`else` 分岐の補集合証明、`const` 配列の直接静的添字化により、`array_index_sum`（0.103 ms）はイテレータ走査 `array_sum`（0.103 ms）と完全に同速で、C / C++ / Rust（0.139〜0.141 ms）を上回ります。一方、汎用的な整数範囲証明による算術 `nsw` / `nuw` フラグ付与（PR02）は、PB44 から既定（`TSUZURI_RANGE_FLAGS=proven`）で有効です。またループ展開ヒント（F16）は LLVM が自力で展開できない小規模定数反復ループに限定して付与し、ベクトル化阻害を回避しています。
- **チャンク連続連結リスト（PM04、`benchmarks/run-list-memory.mjs`）**: `[|T|]` リストは要素ごとの個別ノード確保ではなく倍増チャンク配列（最大チャンク長に上限あり）で表現されます。1,000,000 要素の `i64` リストにおける実測値は、`bulk_new` がアロケーション **1 回（8,000,024 B）・処理時間 0.467 ms・ピーク RSS 9.31 MiB**、先頭 `cons_build` がアロケーション **261 回・処理時間 0.993 ms・ピーク RSS 9.44 MiB** であり、100 万回の個別 `malloc` を行う従来の単方向リスト表現と比較して約 18〜40 倍高速かつメモリフットプリントを半減させています。なお、関数内で逃避しない極小定数要素リストの生成・即時破棄ではチャンク管理分岐により数 ns〜数 µs の固定オーバーヘッドが生じるトレードオフがあります。
- **明示的 SIMD と自動ベクトル化・CPU ディスパッチ（`run-simd.mjs`・`run-dispatch.mjs`）**:
  - `simd/sum`（1,048,577 要素）では、自動ベクトル化された `scalar_sum` が **0.077 ms**（C 参照 0.077 ms）であるのに対し、単一 `i64x2` アキュムレータで 2 要素ずつ加算する手書き `vector_sum` は **0.278 ms** となります。LLVM の自動ベクトル化が 4 本の独立アキュムレータ（8 要素/反復）へアンロールしてレイテンシを隠蔽するのに対し、単一アキュムレータの手書きループは加算のデータ依存連鎖と `Simd.load` の境界検査が残るためであり、明示的 SIMD 記述では複数アキュムレータ分割が不可欠であることを示しています。
  - `dispatch/sum` では `dispatch` 版（0.077 ms）・`scalar` 版（0.077 ms）・C 版（0.077 ms）が一致します（Apple Silicon ではベースライン NEON 経路を選択）。

## C++20 とのネイティブ比較

```sh
npx --yes --package=node@24 node benchmarks/run-cpp.mjs target/release/tsuzuri --quick
npx --yes --package=node@24 node benchmarks/run-cpp.mjs target/release/tsuzuri --metrics target/perf/cpp-run
node benchmarks/run.mjs target/release/tsuzuri --metrics target/perf/mix-run
```

`benchmarks/cpp`（12 種目）および単体 `benchmarks/run.mjs`（`Mix.tz`）は、64-bit 整数ミキサー、Mandelbrot 集合（`f64`）、64 MB 配列生成・総和、UTF-16 走査 / 比較 / 妥当性検証、UTF-8 往復変換、十進フォーマット / パース、数学関数 intrinsic、および `Routine.scope` 並列実行を検証します。

- **単体ネイティブ / WebAssembly 基準（`run.mjs`、5,000,000 反復）**: ネイティブ `-O3` で Tsuzuri **6.877 ms**（CPU / wall）に対し C **6.660 ms**（CPU）/ **6.664 ms**（wall）、WebAssembly（`wasm32 -O3`、モジュールサイズ **318 bytes**、インポート 0）で **6.169 ms** と、ネイティブ C および WASM 間で同等のループ性能を達成しています。
- **直接数値変換と浮動小数点**: 整数↔浮動小数点変換および飽和キャスト intrinsic の直接 lowering により、`mandelbrot`（9.619 ms vs C++ 9.713 ms / Rust 9.711 ms）および `math_intrinsics`（0.395 ms vs C++ 0.395 ms）は C++ / Rust と同等以上の速度です。
- **再検討で判明した `tzroutine` プリエンプションと再帰ループの相互作用（PR35・PR36）**: `benchmarks/cpp/Kernels.tz` は `task_parallel` 内で `Routine.scope` を使用するため、従来はモジュール全体に協調的プリエンプション検査（TZ10）およびスコープ境界が一律適用されていました。初期再計測時点では `Kernels.tz` の `array_sum` が借用引数付き再帰関数 `def rec sum :: ref [i64] -> ...` として記述されており、再帰 `call` 直前に `_tsuzuri_tz_preempt_pending` のポーリング分岐が挿入される結果、LLVM の SIMD ベクトル化が阻害されて **0.567 ms**（C++ / Rust 0.357 ms 比 1.59 倍低速）となっていました。現行コードでは C++ / Rust / C# / JS と同じ反復 `for value in values` ループへ統一して **0.354 ms（全言語最速）** としたほか、不変共有参照仮引数を無変更転送する自己末尾再帰を直接 SSA ループ化する改善（[PR35](../_perfs/_completed/PR35-self-tail-recursion-unchanged-shared-borrow.md)）により再帰版のままでも **0.364 ms**（CPU 時間、8,000,000 要素では **3.886 ms**）へ回復しています。さらに [PR36](../_perfs/_completed/PR36-callgraph-scoped-tzroutine-boundaries-and-preemption.md) の保守的コールグラフ到達可能性解析により、`benchmarks/cpp/Kernels.tz` の 11 個の `export def` のうち `@tsuzuri_tz_scope_enter` / `@tsuzuri_tz_boundary_leave` を発行するラッパーは `tz_task_parallel` の **1 個のみ**（残り 10 個の単一スレッド C ABI エクスポートは直接呼出し）となり、不要な `@tz.preempt.poll()` 発行も **0 件**へ削減されました。

<a id="抽象化コストの除去pr032026-10-16"></a>
<a id="pm03-コンパクト文字列"></a>
## コンピュテーション式の比較

```sh
node benchmarks/run-computations.mjs target/release/tsuzuri --quick
node benchmarks/run-computations.mjs target/release/tsuzuri --metrics target/perf/ce-run
```

`benchmarks/computations`（10 種目）は、カスタムビルダー（`Identity`・`Checked`・`Delayed`・`Fold`）および標準モナド（`Maybe`・`Result`）を用いたコンピュテーション式（`tz_ce_*`）と、手書きの直接制御フロー（`tz_direct_*`）・C++20・Rust を比較し、さらに最適化後 IR 上の生存ヒープ確保回数（`tracked_alloc`）と WebAssembly 出力を検証します。

- **特殊化と戻り値スロット最適化（PR03）**: ローカル継続のインライン特殊化および予算順の連鎖完結により、`bind`（0.247 ms vs C++ 0.247 ms）、`checked`（0.395 ms vs C++ 0.395 ms）、`delayed`（0.099 ms vs C++ 0.099 ms）、`std_option`（0.345 ms vs C++ 0.345 ms / Rust 0.345 ms）、`std_result`（0.395 ms vs C++ 0.395 ms）のすべてにおいて、コンピュテーション式と手書き直接コードの差はゼロ（誤差範囲内）であり、余分なクロージャ確保も **0 回** です。
- **コンパクト文字列とインライン SSO（PM03・PM15・PM16・PB44）**: PB44 で旧来の UTF-16 単独モードおよび `TSUZURI_STRINGS` 切替は廃止され、すべてのビルドで Latin-1 / UTF-16 適応のコンパクト文字列（64-bit ターゲットでは短文字列のインライン SSO を併用）が常時有効です。ASCII 主体の文字列ワークロードで確保バイト数およびピーク RSS を約 28〜50% 削減し、単一パス UTF-8 デコード（PR30）との組み合わせで `Os.decode` / `Cbor.decode` を高速化します。

<a id="実測2026-10-23"></a>
## 実アプリ型の比較

```sh
npx --yes --package=node@24 TSUZURI_ZIG=target/toolchain/zig/zig \
  node benchmarks/run-apps.mjs target/release/tsuzuri --metrics target/perf/apps-run
```

`benchmarks/apps`（11 種目）は、文字列トークナイズ、十進フォーマット結合・再パース、CSV 16 カテゴリ集計、順序付き `Map` / `Set` 頻度集計、レコード安定ソート、数式 AST 構築・簡約・評価、完全二分木構築・走査、クロージャ配列パイプライン、3 段融合フィルタパイプライン、CSR グラフ構築 + BFS、および Spectral Norm（厳密順序 `f64` 行列反復）を Tsuzuri・C11・C++20・Rust 1.100.1・Go 1.27.5・Zig 0.16.0（`ReleaseSafe`）の全 6 言語で同一実行にて比較します（`2027-01-01`、`target/perf/v2027-01-01-apps`、単一試行 15 サンプル中央値、単位 ms。単一試行のため順位・倍率は記載せず実測中央値のみを示します［[記録の規約 4](#記録の規約)］）。

| ワークロード（サイズ） | Tsuzuri | C | C++ | Rust | Go 1.27 | Zig 0.16 | ピーク RSS（Tsuzuri / Go） | 分析・構造条件 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `tokenize`（200,000） | 1.500 | 7.918 | 3.051 | 7.506 | 7.292 | 10.574 | 4.86 / 13.61 MiB | コンパクト文字列 + 16B SSO + `PM30`/`PM31`（3 allocs / 4.30 MB） |
| `format_join`（100,000） | 1.289 | 12.402 | 4.643 | 5.935 | 6.816 | 15.352 | 3.59 / 12.92 MiB | 1 alloc / 2.10 MB（`PM30`/`PM31`/`PR98`） |
| `csv_aggregate`（100,000） | 1.672 | 20.085 | 7.071 | 12.128 | 12.478 | 21.769 | 2.44 / 13.34 MiB | 4 allocs / 1.72 MB（`PM30`/`PM31`/`PM34`/`PR98`） |
| `map_count`（200,000） | 2.583 | 3.780 | 3.901 | 2.960 | 9.869 | 6.504 | 1.69 / 4.13 MiB | 単層表現（$\le 1,024$ 要素、16 allocs / 36.8 KB、`PR54`） |
| `record_sort`（200,000） | 2.616 | 3.261 | 3.312 | 4.492 | 5.104 | 6.888 | 7.80 / 13.89 MiB | 2 allocs / 6.40 MB（`PM33`・`PR37`） |
| `tree_transform`（256） | 7.025 | 11.166 | 17.543 | 12.687 | 7.354 | 11.527 | 1.77 / 10.25 MiB | 再帰共用体 FBIP セル再利用（PM21、9.53 MB） |
| `binary_trees`（2,000） | 12.151 | 21.959 | 37.397 | 26.715 | 14.733 | 22.508 | 1.73 / 10.47 MiB | 完全二分木構築・走査（16.29 MB） |
| `closure_pipeline`（1,000,000） | 1.102 | 2.011 | 2.833 | 2.022 | 2.638 | 6.841 | 1.64 / 20.25 MiB | エフェクト証明 `map->fold` 融合（PR43・`PW37`、4 allocs / 64 B） |
| `filter_pipeline`（1,000,000） | 0.254 | 0.818 | 0.940 | 0.736 | 2.060 | 5.582 | 1.64 / 30.30 MiB | 3 段融合（`PR52`・`PR71`、0 allocs）。参照実装は正格な段ごと中間配列を実体化 |
| `graph_bfs`（100,000） | 3.128 | 2.973 | 3.000 | 3.027 | 3.440 | 6.693 | 13.13 / 18.03 MiB | CSR グラフ構築 + BFS（`PM34` 早期解放） |
| `spectral_norm`（500） | 7.349 | 6.120 | 6.120 | 6.036 | 6.521 | 8.669 | 1.69 / 4.22 MiB | 厳密 IEEE 754 昇順加算 |

全 6 言語同一実行における 11 種目幾何平均は Tsuzuri 2.349 ms / 2.85 MiB（C++ 4.927 ms / 5.94 MiB・Rust 5.140 ms / 6.98 MiB・C 5.625 ms / 6.07 MiB・Go 6.071 ms / 11.89 MiB・Zig 9.915 ms / 6.94 MiB）、`filter_pipeline` を除く 10 種目幾何平均は Tsuzuri 2.934 ms / 3.02 MiB（C++ 5.814 ms / 5.24 MiB・Rust 6.243 ms / 6.32 MiB・Go 6.763 ms / 10.83 MiB・C 6.821 ms / 5.42 MiB・Zig 10.501 ms / 6.27 MiB）です。詳細は [../benchmarks/results.md §4](../benchmarks/results.md#4-実アプリケーションベンチマークapps-11-ワークロード--6-言語) を参照してください。

<a id="pr08-言語間-lto-と-bitcode-出力"></a>
<a id="pr07-プロファイル誘導最適化pgo"></a>
<a id="コンパイラバイナリ自身の-pgo-最適化pb25"></a>
## スタックとフレームの大きさ

```sh
node benchmarks/layout/sizes.mjs target/release/tsuzuri benchmarks/layout --out target/perf/sizes
node benchmarks/metrics.mjs size target/release/tsuzuri --out target/perf/size-run
node benchmarks/run-statics.mjs target/release/tsuzuri --runs 9
node benchmarks/run-lto.mjs target/release/tsuzuri --metrics target/perf/lto-run
```

メモリレイアウト・スタックフレーム・バイナリサイズ・静的データ・LTO / PGO の実測特性は以下のとおりです。

1. **値レイアウトの最小化（PM01・PM02、`benchmarks/layout/sizes.mjs`）**: `darwin-arm64`・`x86_64-unknown-linux-gnu`・`wasm32` の全ターゲットで決定論的な最小レイアウトを生成します。列挙型共用体 `Color` は **1 byte**（align 1）、小規模共用体 `Small` および `Maybe<bool>` は **2 bytes**、`Maybe<i64>`・`Point`・`Tagged`・関数値クロージャは **16 bytes**（`wasm32` の `Maybe<ref Point>` は **8 bytes**）、`Result<i64, string>`・`Shape`・`Mixed` は **24 bytes** です。
2. **保証付き末尾呼び出し・`fastcc`・スタックフレーム縮小（PM09・PR17・M16）**: スカラー値を返す末尾呼び出しは相互再帰を含めて `musttail` により定数スタック空間（深さ 10,000,000 でも `-O0` / `-O3` でスタック消費が増大しない）で実行されます。また内部関数の `fastcc` 呼び出し規約化と小規模集成体の SSA レジスタ受け渡し（PR17）により、スライスやタプルを受け渡す非インライン関数の `alloca` 数が約 57% 削減され、スタックリテラルの `llvm.lifetime.start/end` 付与と合わせて関数フレームサイズを最小化しています。なお、生成 IR のスタック配列書き込みは境界検査で保護されており、LLVM の `ssp` 属性を付与しても対象関数は 1 プログラムあたり 1〜4 個で実行時間差は誤差範囲内である一方、`--freestanding` オブジェクトに `__stack_chk_guard` 依存が生じるため、生成コードには `ssp` を付与せず C ランタイム側のみ既定のスタック保護を維持しています（M16）。
3. **読み取り専用静的データ（D11、`benchmarks/run-statics.mjs`、4 MiB 走査）**: 静的データテーブルの直接参照は `bound` **9.41 ms**・`in_place` **9.41 ms** であり、C の `static const` 配列（**9.41 ms**）と完全に一致し、実行時ヒープ複製経路（46.71 ms）と比較して **4.97 倍高速**です。
4. **バイナリ・WebAssembly 成果物サイズとスラブ省メモリ化（PM08・PM17・PM20・PM22・PM24・PM25・PB46・GA16、`benchmarks/size.mjs`）**:
   - 最新基準スナップショット（`2027-01-01`、`tsuzuri 2027.1.1+stable.2`、`694ee285d13f`、Apple `ld` 開発構成、`target/perf/v2027-01-01-core/{size,process}.jsonl`）における `examples/hello` のサイズは、Native `-O3` **33,912 bytes**（`__text` **484 bytes**、`--strip -Oz` **33,880 bytes**、`-O0` **34,488 bytes**）、`wasm32 -O3` / `-Oz` **194 bytes**（`CODE` **82 bytes**）、実行時ピーク RSS（`-O3`）**1.56 MiB**（1,638,400 bytes）です（Rust **471,736 bytes** の約 1/13.9、Go **2,429,698 bytes** の約 1/72）。以下は Wave 2 / Wave 3 時点の履歴内訳です。
   - `examples/hello` ネイティブ実行ファイル（Apple の `ld` でリンクする開発構成、Wave 2 `PW02-after`、`tsuzuri 2026.12.14+stable.1`、SHA-256 `83993005...`、2026-12-15 再計測、`dirty: false`、生データ `target/perf/PW02-after`）: `-O3` **33,768 bytes**（`__text` **404 bytes**［Wave 1 `9,552 bytes` から PM24 により −95.8%］、`__const/__cstring` **0 bytes**、`writable_data_bytes` **0 bytes**、`--strip` **33,736 bytes**）、`-O0` **34,328 bytes**（`__text` **2,096 bytes**、Wave 1 `53,848 bytes` から −19,520 bytes）、`-Os` **33,800 bytes**（`__text` 380 bytes）、`-Oz` **33,800 bytes**、`--strip -Oz` **33,736 bytes**（`__text` **380 bytes**）、`--emit object -O3` **3,328 bytes** / `-Oz` **3,128 bytes**。PM17・PM22・PM24 により、同じ数値を出力する C 実行ファイル（33,432 bytes、macOS 最小 Mach-O 16 KiB × 2 + 署名）とほぼ同一サイズ（Rust **434,168 bytes** の **約 1/12.9**、Go **2,429,698 bytes** の **約 1/72**）に到達しています。また macOS 同梱ツールチェーン（VSIX）構成でも [GA16](../_features/_completed/GA16-macos-bundled-toolchain-executables-keep-extra-data-page.md)（同梱 LLD `-fixup_chains`）により `examples/hello -O3` が **34,704 bytes**（Wave 1 実測、`__DATA filesize=0`）となっています（構成差は「[ベンチマークの構成と VSIX の構成の違い](#ベンチマークの構成と-vsix-の構成の違い)」を参照）。実行時ピーク RSS（`-O3`）は **1.64 MiB**（1,720,320 bytes、Wave 1 `1,835,008 bytes` から −114,688 bytes）です。
   - 中規模ネイティブ実行ファイル（同上 Apple `ld` 開発構成・`target/perf/PW02-after`、全プロジェクトで `writable_data_bytes = 0`、[PM25](../_perfs/_completed/PM25-static-format-spec-entry-points-and-exact-fixed-formatter.md) による静的書式エントリポイント分割＋厳密 `u128` 固定小数フォーマッタ適用後）: `examples/io` `-O3` **53,160 bytes**（`__text` 27,588 bytes、`--strip` **51,400 bytes**）、`deflate` `-O3` **124,360 bytes**（`--strip` **118,328 bytes**［7→6 ページ、Wave 1 比 −16,528 B］、`__text` **71,316 bytes**、`rodata` 13,357 bytes、`--strip -Oz` **85,336 bytes**）、`regex` `-O3` **142,344 bytes**（`--strip` **135,336 bytes**［9→7 ページ、Wave 1 比 −33,040 B］、`__text` **103,380 bytes**、`rodata` 2,349 bytes、`--strip -Oz` **102,360 bytes**）、`dijkstra` `-O3` **108,088 bytes**（`--strip` **101,784 bytes**［6→5 ページ・99.4 KiB、Wave 1 比 −16,528 B］、`__text` **67,348 bytes**、`rodata` 1,365 bytes、`--strip -Oz` **85,288 bytes**）。単体固定小数 `{x:.6f}` プログラムは `PM25` 計測で native `--strip -O3` **66,984 → 33,896 bytes**（3→1 ページ）、`wasm32 -O3` **43,942 → 7,069 bytes**（−83.9%）へ縮小しました（※ Linux ELF・Windows PE・VSIX 同梱構成の `PM25` サイズは未計測のため削減幅を主張しません）。
   - `examples/hello` WebAssembly（`wasm32`、同上開発構成・Wave 3 `target/perf/PW03-after`、[PM24](../_perfs/_completed/PM24-literal-and-integer-io-puts-direct-utf8-write.md) + [PM26](../_perfs/_completed/PM26-wasm-write-only-module-allocator-exports.md) 適用後）: `-O0` **2,102 bytes**（`CODE` 1,727 bytes、Wave 2 `7,986 bytes` から −73.7%）、**`-O3` 194 bytes**（`CODE` **82 bytes**、`DATA` **0 bytes**、Wave 2 `4,547 bytes` から −95.7%・Wave 1 `8,146 bytes` から −97.6%）、**`-Oz` 194 bytes**（`CODE` **82 bytes**、Wave 2 `3,455 bytes` から −94.4%）。ランタイム不要の純粋エクスポートモジュール（`Mix.tz`）は `-O3` で **318 bytes** です。また PM20（16〜64 B 用 4 KiB ヘッダレススラブページ層＋遅延 2 段ページビットマップ）により、16 B オブジェクト 10 万個保持時の総線形メモリ（64 KiB スタック）は 50 ページ（3,276,800 bytes）から `wasm32` で **26 ページ（1,703,936 bytes、−48.0%）**、`wasm64` で **27 ページ（1,769,472 bytes、−46.0%）** へ半減しています。
5. **言語間 ThinLTO と PGO（PR07・PR08・PB25、`benchmarks/run-lto.mjs`）**: `--emit bitcode` による C ホストとの ThinLTO リンクでは、Tsuzuri の小規模公開関数が C 側ループへインライン展開され、`lto/small_call` が `--emit object` 時の **749.0 ms** から **`--emit bitcode` 時 289.8 ms** へと短縮され、C 単体実装（**289.4 ms**）と完全に同速となります。また `--profile-generate` / `--profile-use`（PR07）およびリリース配布用コンパイラバイナリ自身の PGO ビルドスクリプト（`scripts/build-pgo.mjs`、PB25）をサポートしています。

<a id="async-の中断と継続のコストb08"></a>
<a id="vulkan-と-gpuautof09-phase-3"></a>
<a id="f16-のハードウェア経路d10"></a>
<a id="行列積c11"></a>
<a id="fft-の変換の核と並列バッチnc092026-11-28"></a>
## 並行ランタイム・データ並列・数値・GPU

```sh
node benchmarks/run-tzroutine.mjs target/release/tsuzuri --samples 9
node benchmarks/run-tasks.mjs target/release/tsuzuri --data-parallel
node benchmarks/run-fft.mjs target/release/tsuzuri --runs 9
node benchmarks/run-blas.mjs target/release/tsuzuri --runs 9
node benchmarks/run-tensor.mjs target/release/tsuzuri --runs 9
node benchmarks/run-gpu-ops.mjs target/release/tsuzuri --runs 9
```

### `tzroutine` スケジューラとデータ並列 `Parallel.*`

旧来の `Async` ステートマシン（B08、TZ13 で廃止）および固定 `Task` スレッドプール（F01 / PR06、TZ12 で廃止）はすべて統合され、現在はワークスティーリング型 M:N スケジューラ `tzroutine`（`Routine` / `Parallel`）上で動作します。

- **協調的プリエンプション検査コスト（TZ10、`run-tzroutine.mjs`、9 サンプル中央値）**: 再帰呼び出し前および重い外部呼び出しを含むループのみに検査を限定する配置により、`fib(35)` **27.88 ms**、`gcd` **42.46 ms**、`squares` **16.95 ms**、`map_fold` **15.94 ms**、`chain` **256.56 ms**、`sort` **89.93 ms** と、スカラー / SIMD 計算ループのベクトル化を損なわずオーバーヘッドを数 % 以内に抑えています。また `--allocator small` 併用時の TLS アロケータ `noinline` 付与はヘルパーが待機しうるプログラムのみに限定されています（TZ14）。
- **コールグラフ到達可能性によるスコープ境界・プリエンプション局所化（PR36、2026-12-11、Windows x64・AMD Ryzen AI 7 PRO 350・Clang `-O3`・交互計測 11 サンプル中央値）**: `Routine.scope` を同一モジュールに含む環境で、非並行 C ABI `export def` の短時間呼出しおよび非末尾再帰カーネル（`fib(34)`・分割統治スライス縮小再帰 `slice_sum`）に対する過剰計装除去の実測値は以下のとおりです。

| ワークロード | PR36 前（一律計装） | PR36 後（到達可能性局所化） | 改善倍率 / 削減率 | `-O3` 生成 IR の変化 |
| --- | ---: | ---: | ---: | --- |
| 短時間 C ABI `export def`（2,000,000 回呼出し） | 1,383.12 ms（691.6 ns/call） | **7.00 ms**（3.5 ns/call） | **197× 高速**（-99.5%） | `scope_enter`/`boundary_leave` 除去 |
| 非並行 `fib(34)`（非末尾再帰） | 40.42 ms | **24.82 ms** | **1.63× 高速**（-38.6%） | `@tz.preempt.poll` 1 → 0（IR 30 → 21 行） |
| 非並行 `slice_sum`（262,144 要素 × 8 回、分割統治再帰） | 8.35 ms | **6.37 ms** | **1.31× 高速**（-23.8%） | `@tz.preempt.poll` 2 → 0（IR 57 → 39 行） |
| `benchmarks/cpp/Kernels.tz` 生成 IR | `scope_enter` 11 関数 | **`scope_enter` 1 関数**（`tz_task_parallel` のみ） | -90.9% | `@tz.preempt.poll` 0 件 |
- **`Parallel.*` 対 `Array.*` 実測（`run-tasks.mjs --data-parallel`、`2027-01-01`、`tzroutine` スケジューラ上のウォーム中央値、単位 ms）**:

| ワークロード（要素数 / 反復） | `Parallel.init` | `Array.init` | `Parallel.map` | `Array.map` | `Parallel.sum` | `Array.sum` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `small`（64 / 8） | 0.0002 | 0.0002 | 0.0002 | 0.0002 | 0.0002 | 0.0002 |
| `chunk-boundary`（8,193 / 16） | **0.0398** | 0.0531 | **0.0408** | 0.0530 | 0.0757 | **0.0533** |
| `bulk`（262,144 / 32） | **0.9403** | 4.7329 | **0.9694** | 4.7053 | 4.7372 | **4.6776** |

262,144 要素のバルク処理では `Parallel.init` が **5.03 倍高速**、`Parallel.map` が **4.85 倍高速**であり、8,193 要素のチャンク境界でも既に並列版が逐次版を上回ります（`sum` スイートは計測区間に入力配列の逐次生成時間を含むため合計が約 4.7 ms で揃います）。
- **チャンク内 SSA アキュムレータ化と純粋コールバック小規模逐次カットオフ（PR42、2026-12-12、Windows x64・AMD Ryzen AI 7 PRO 350・Clang `-O3`・9 サンプル中央値、単位 ms）**: `ParallelReduce` の `Copy` アキュムレータを `alloca` スピルから SSA `phi` レジスタへ引き上げ（浮動小数点は fast-math 不使用で IEEE-754 左結合順序を維持）、副作用・同期・待機を含まないことが静的に証明されたネイティブ `Parallel.init` / `map` / `map_ref` / `reduce` コールバックに対して要素数 `<= 512` のインライン逐次カットオフを導入した実測値は以下のとおりです。

| ワークロード（要素数 / 反復） | 指標 | `Parallel.init`（前 → 後） | `Array.init` | `Parallel.map`（前 → 後） | `Array.map` | `Parallel.sum`（前 → 後） | `Parallel.sum` 純粋加算（前 → 後） | `Array.sum` 純粋加算 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `small`（64 / 8） | ウォーム平均 | 0.0094 → **0.0002**（**47.7×**） | 0.0001 | 0.0124 → **0.0003**（**43.4×**） | 0.0002 | 0.0121 → **0.0002**（**60.2×**） | 0.0146 → **0.0001**（**155.5×**） | 0.00001 |
| `chunk-boundary`（8,193 / 16） | ウォーム p50 | 0.0413 → **0.0346**（**1.19×**） | 0.0493 | 0.0692 → **0.0624**（**1.11×**） | 0.0725 | 0.0484 → **0.0422**（**1.15×**） | 0.0132 → **0.0125**（**1.06×**） | 0.0008 |
| `bulk`（262,144 / 32） | ウォーム p50 | 0.5448 → **0.5491**（対逐次 **1.58×**） | 0.8696 | 0.8247 → **0.8545**（対逐次 **1.53×**） | 1.3039 | 0.8744 → 0.9065 | 0.0662 → 0.0827 | 0.0280 |

### 高精度数値型・動的ディスパッチ・線形代数・FFT・GPU

- **10進浮動小数点 `d64`（D17）・固定小数点 `fix64<S>`（D15）・有理数 `r64`（D16）・`f16`（D10）**（`2027-01-01`、`target/perf/v2027-01-01-{decimal,fixed,rational}`）:
  - `d64` BID 専用ファストパス（$N = 10^6$）: 同一量子加算 **5.446 ms**（旧ソフトウェア経路 2,101.3 ms に対し **386 倍高速**）、台帳乗加算 **5.452 ms**、指数移動平均 **22.899 ms**（旧経路 5,633.3 ms 比 **246 倍高速**）。
  - `fix64<4>` 固定小数点（$N = 10^6$）: SIMD 総和 **0.104 ms**（`f64` 1.056 ms の **10.2 倍高速**かつ十進誤差ゼロ）、配列総和 **0.528 ms**（`f64` 0.886 ms の 1.68 倍高速）。
  - `r64` 遅延約分有理数（$N = 10^6$、[PR50](../_perfs/_completed/PR50-rational-exact-overflow-fast-path.md) 適用後）: 6 演算連鎖 **0.457 ms**（即時 Euclid 互除法 19.719 ms の **43.1 倍高速**、`f64` 0.711 ms より高速）、混合累積 **6.244 ms**（即時 Euclid 互除法 28.186 ms の **4.51 倍高速**、`r128-lazy` **11.812 ms**）。
  - `f16` ハードウェア経路（D10）: ARMv8.2-A FP16 命令とカノニカル quiet NaN 正規化により、ソフトウェア変換経路の約 330〜1,480 倍で動作します。
- **動的ディスパッチ（A14・[PR53](../_perfs/_completed/PR53-closed-world-dyn-devirtualization.md)、`run-dyn.mjs`、3,000 要素 × 2,000 周、`2027-01-01`、`target/perf/v2027-01-01-dyn`）**: 閉世界脱仮想化（スロットごとに到達する異なる具象実装 4 件以下をアダプタ番地比較で直接呼び出し＋フォールバック間接呼び出し）により、静的単相化 `generic` **1.876 ms**（`__text` 2,412 B）、タグ付き共用体 `union` **3.728 ms**（772 B）、脱仮想化後の存在型 `dyn Shape` **7.465 ms**（1,176 B）、不規則並びの `dyn_random` **6.379 ms**（対 `union_random` **5.842 ms**）となり、純粋な間接呼び出しの基準となる 6 実装版 `dyn_many`（上限 4 超過）は **12.809 ms** です（詳細: [../benchmarks/results.md §8.2](../benchmarks/results.md#82-高精度数値プリミティブ--ディスパッチ方式比較)）。
- **多次元配列・`Tensor`・`Linalg`・外部 `Blas`（C11・NC12・NC13）**:
  - 純 Tsuzuri キャッシュタイル + 並列実行（`run-tensor.mjs`、`2027-01-01`）: `Linalg.matmul` `512×512` が逐次 **11.64 ms → 並列 2.50 ms（4.66 倍）**、`matrix-mul-512` が逐次 **15.76 ms → 並列 4.69 ms（3.36 倍）**、`384×384` ブロック Cholesky 分解が **2.81 ms**、100 万要素 `Tensor.exp` が逐次 **2.15 ms → 並列 0.47 ms（4.53 倍）**。
  - 外部 `Blas` バックエンド（`run-blas.mjs`、macOS `Accelerate` フレームワーク、`2027-01-01`）: `f64` 行列積 `n = 1,024` で中央値 **6.20 ms（346.2 GFLOP/s）**（C 直接呼び出し 5.50 ms / 390.5 GFLOP/s、純 Tsuzuri 逐次 `Linalg` 81.60 ms との最大誤差 $3.9 \times 10^{-14}$）、連立一次方程式 `solve n = 512` で **1.00 ms**（純 Tsuzuri `Linalg` 9.95 ms、C 直接呼び出し 1.53 ms）。
- **混合基数 FFT と並列バッチ（NC09、`run-fft.mjs`、`2027-01-01`）**: 基数 4/2/3/5 カーネルにより `n = 1,024` 単発変換 **4.28 µs**、非 2 べき合成長 `n = 10,000` で **72.1 µs**（2 べき Bluestein のみの場合の 791.6 µs に対し **11.0 倍高速**）。並列バッチ変換では `[4096, 1024]` が **20.21 ms → 5.42 ms（3.73 倍）**、`[64, 65536]` が **45.28 ms → 12.28 ms（3.69 倍）**、`[200, 10007]` が **67.32 ms → 15.09 ms（4.46 倍）**、`fft2 [2048, 2048]` が **83.25 ms → 22.50 ms（3.70 倍）** で全ケース結果一致を確認しています。
- **GPU バックエンドと `Gpu.Auto` コストモデル（F09・NC13・PR49・[PR51](../_perfs/_completed/PR51-gpu-matmul-register-blocked-tiles.md)、`run-gpu-ops.mjs`、`2027-01-01`、Apple M3・MoltenVK `1.4.2` / `vulkan-loader 1.4.370.0`、9 サンプル中央値、64×64 レジスタブロックタイル［16×16 ワークグループ・1 スレッド 4×4 出力］、生データ `target/perf/v2027-01-01-core/gpu-ops.jsonl`）**:
  - `gpu-matmul-f32-512`: `CpuReference` **7.148 ms**、`Linalg.matmul_parallel` **2.302 ms**、Vulkan 常駐 **0.707 ms**、Vulkan ホスト往復込み **0.775 ms**（CPU 並列比 3.26 倍高速）。
  - `gpu-matmul-f32-1024`: `Linalg.matmul_parallel` **18.024 ms** に対し、Vulkan 常駐 **2.958 ms**（CPU 並列比 **6.09 倍高速**）・ホスト往復込み **3.432 ms**、**`Gpu.Auto` 3.317 ms**（`backend: Vulkan`、CPU 並列比 **5.43 倍高速**）。
  - `gpu-matmul-f32-2048`: Vulkan 常駐 **17.501 ms**・ホスト往復込み **19.048 ms**。`gpu-matmul-i32-1024`: Vulkan 常駐 **4.183 ms**・往復 **4.630 ms**。
  - `gpu-reduce-f32-1m`: `CpuReference` **0.142 ms** に対し Vulkan **1.443 ms**；`gpu-map2-f32-1m`: `CpuReference` **0.234 ms** に対し Vulkan **1.865 ms**。
  - 履歴注記: [PB36](../_perfs/_completed/PB36-cli-frozen-stdlib-summary-and-body-skipping.md)（`6af722a9`）から [PR49](../_perfs/_completed/PR49-gpu-matmul-on-missing-from-std-summary-keep-list.md) までのウォームビルドでは `Gpu.matmul_on` が `std` 要約保持リストから漏れていたため、`Gpu.matmul`・`Gpu.matmul_relaxed` は CPU 参照実装（1024² 約 81.92 ms）で動作していました。PR49 で共有対応表とビルド同値テストを導入して修正済みです。
  - 小規模要素数や軽量 1-lane カーネル（`run-gpu.mjs`・`run-gpu-device.mjs`・`run-gpu-vulkan.mjs`）ではホスト↔デバイス転送と同期の固定費（約 0.3〜0.5 ms）が支配するため、`Gpu.Auto` は命令重み×要素数が初期化・転送コストを回収できる規模でのみ GPU を選択します。

#### 有理数 `r64` の同一計測機 A/B 検証と基準値（PR47、2026-12-15）

- **結論（[PR47](../_perfs/_completed/PR47-r64-alternating-harmonic-same-machine-ab-and-bisect.md)）**:
  - 同一計測機での交互 A/B 計測（D16 完了時 `22578530` vs `origin/main` `7530e6af`、Apple M1 Max・macOS arm64、Apple clang 21.0.0 `/usr/bin/clang`、3 試行 × 9 サンプル、チェックサム `1508954521`、`uptime` 開始前 `10.06 20.45 26.37` → 終了後 `9.90 20.24 26.26`）において、`rational_mixed_accum`（`r64-lazy`）の比 `B / A` は `0.9936×`・`1.0025×`・`1.0019×`（3 試行中央値 **30.923 ms** vs **30.972 ms**）であり、全 3 試行で 1.05 以下となったため **Apple M1 Max では退行なし** と確定しました。
  - **x86-64 での退行の有無は未確認** です。D16 完了時の記録 `20.204 ms` は Windows x86-64（AMD Ryzen AI 7 PRO 350・Clang 22.1.8）の値であり、計測機・OS・ISA・Clang 版が異なるため Apple M1 Max の値とは比較できません（[記録の規約 8](#記録の規約)）。
  - 同一 A/B での参考値: `rational_mixed_accum`（`eager-euclid-gcd`）は 3 試行中央値 `36.902 ms` vs `37.024 ms`（`1.0041×` / `0.9981×` / `1.0066×`）、`rational_chain_6op`（`r64-lazy`）は `0.845 ms` vs `0.485 ms`（`0.5767×` / `0.5741×` / `0.5689×`）。
- **Clang 版の切り分け（同一コンパイラ `7530e6af`、3 試行 × 9 サンプル、`uptime` `10.47 20.19 26.21` → `10.11 19.95 26.09`）**:
  - Apple clang 21.0.0（`/usr/bin/clang`）vs Homebrew clang 22.1.8（`/opt/homebrew/opt/llvm@22/bin/clang`）:
    - `rational_mixed_accum`（`r64-lazy`）: **30.916 ms** vs **29.617 ms**（比 `0.9556×` / `0.9602×` / `0.9580×`）
    - `rational_mixed_accum`（`eager-euclid-gcd`）: **37.047 ms** vs **36.812 ms**（比 `1.0024×` / `0.9963×` / `0.9900×`）
    - `rational_chain_6op`（`r64-lazy`）: **0.487 ms** vs **0.249 ms**（比 `0.5157×` / `0.5128×` / `0.5042×`）
- **PR47 基準値（`target/perf/PR47-after`、PR50 向けベースライン）**:
  - **計測日**: `2026-12-15`
  - **計測機**: Apple M1 Max（10 コア: 8P+2E、`arm64`）、macOS（Darwin 27.2.0 / 27.2.1）、`cpu_mode: generic`
  - **コンパイラ**: `origin/main` コミット `7530e6af`（`7530e6af0fd64de56d3b79d29c14eb0a0544c28d`）、版 `tsuzuri 2026.12.14+stable.1`、SHA-256 `5c1df84c354f89be4f95123d2d59fcd42e8be6d872dd00b74f450f08306de6fc`
  - **`tsuzuri toolchain info` 要約**: `distribution: none`、`TSUZURI_CLANG: /usr/bin/clang (Apple clang version 21.0.0 (clang-2100.4.1.1))`、`node: v20.19.6`
  - **ハーネス・試行**: `benchmarks/run-rational.mjs --samples 9`（PR47、PR `#324`、単一実行・9 サンプル）
  - **前後の負荷（`uptime`）**: 開始前 `8.96 18.10 25.05` → 終了後 `8.81 17.77 24.85`
  - **生データ保存先**: `target/perf/PR47-before`・`target/perf/PR47-after`

| ワークロード | variant | 中央値 (ms) | 最小 (ms) | 最大 (ms) | 備考 |
| --- | --- | ---: | ---: | ---: | --- |
| `rational_chain_6op` (1,000,000) | `r64-lazy` | 0.487 | 0.469 | 0.517 | 遅延約分 `r64` |
| `rational_chain_6op` (1,000,000) | `eager-euclid-gcd` | 23.507 | 22.992 | 23.680 | 即時 Euclid GCD |
| `rational_chain_6op` (1,000,000) | `d64` | 144.463 | 143.643 | 145.889 | 十進浮動小数点参考値（厳密有理数ではない） |
| `rational_chain_6op` (1,000,000) | `f64` | 0.898 | 0.881 | 0.957 | 厳密有理数ではない参考値 |
| `rational_mixed_accum` (1,000,000) | `r64-lazy` | 30.635 | 29.811 | 31.166 | PR50 改善対象 |
| `rational_mixed_accum` (1,000,000) | `eager-euclid-gcd` | 37.023 | 36.614 | 37.477 | 即時 Euclid GCD |
| `rational_mixed_accum` (1,000,000) | `f64` | 0.997 | 0.966 | 1.006 | PR47 D3 追加: 厳密有理数ではない下限参考値 |
| `rational_format_parse` (100,000) | `r64-lazy` | 153.514 | 152.774 | 154.603 | 書式化＋パース |

<a id="ビルド記録2026-10-14計上範囲の修正後"></a>
<a id="規模の上限phase-3"></a>
<a id="llvm-への受け渡しpb03第3フェーズ2026-10-16"></a>
<a id="pb05-デバッグビルド用の高速バックエンド"></a>
<a id="pb06-常駐ビルドサーバーと-watch-モード"></a>
<a id="pb07-codegen-unit-による増分ビルド"></a>
<a id="pb15-同一生成関数の統合"></a>
<a id="局所変数の直接-ssa-出力pb162026-12-03"></a>
<a id="macos-の--g-ビルドの-debug-mappb232026-12-03"></a>
<a id="pb26-の---debug-map-の適用範囲の拡張2026-12-05"></a>
<a id="同一生成関数の統合の関数だけの読み取りpb302026-12-06"></a>
<a id="同一生成関数の統合の鍵と作業スレッドの組み直しpb322026-12-07"></a>
<a id="repl-の-1-入力の待ち時間g13"></a>
<a id="第3フェーズ統合の最終比較2026-10-17"></a>
<a id="第4フェーズ統合の最終比較2026-10-19"></a>
<a id="第5フェーズ統合の最終比較2026-10-20"></a>
## ビルド速度

```sh
node benchmarks/run-frontend.mjs target/release/tsuzuri --out target/perf/frontend-run
node benchmarks/run-packages.mjs target/release/tsuzuri --out target/perf/packages-run
node benchmarks/run-build.mjs target/release/tsuzuri --out target/perf/build-run --sizes 200 --languages tsuzuri
node benchmarks/run-lsp.mjs target/release/tsuzuri --out target/perf/lsp-run
node benchmarks/run-cache.mjs target/release/tsuzuri
```

- **計測条件（`--no-cache` 経路の定義）**:
  - `benchmarks/run-build.mjs` の `build`・`build-wasm`・`emit-llvm` は、`--no-cache` と `TSUZURI_CACHE_DIR=` で計測しています（`benchmarks/run-cache.mjs` の `uncached` も `--no-cache` を指定します）。
  - この経路は既定のビルド経路ではありません。IR ランタイム（`numeric.ll` など）をモジュールに埋め込んでモジュールと一緒に剪定し、ネイティブの C ランタイム（`runtime.c`）はビルドごとに一時オブジェクトファイルへコンパイルします。いずれもキャッシュに保存せず、再利用もしません。
  - ソースからビルドした `tsuzuri` とシステムの Clang を用いる環境（配布物の同梱オブジェクトファイルは読まない）では、この `--no-cache` 経路は既定の経路を空のキャッシュから始めるビルド（`build-runtime-cold`）より高速です。

最新スナップショットの実測表（Tsuzuri 単体のフロントエンド・フルビルド・キャッシュ応答、および合成 20 モジュールの多言語ビルド速度比較）は、[benchmarks/results.md §6.1](../benchmarks/results.md#61-tsuzuri-フロントエンドフルビルドキャッシュ応答9-サンプル中央値) および [benchmarks/results.md §6.2](../benchmarks/results.md#62-多言語ビルド速度比較合成-20-モジュール同一ロジックms) を参照してください。

### ビルド時間の計測条件

Tsuzuri のビルド時間では、次の 3 条件を明確に区別して記録します。

| 条件 | Tsuzuri | 対応する他言語の条件 |
| --- | --- | --- |
| **完全コールド** | 既定経路、空のキャッシュ（`run-build.mjs` の `build-runtime-cold`） | Go の `GOCACHE` 完全コールド（`build`） |
| **std・ランタイム warm** | 既定経路。キャッシュはルートマーカー `.tsuzuri-cache`・`runtime/`・`tools/`・`frontend/std-*.tzs` のみを保持し、計測対象プログラムを捨てるキャッシュで計測と同一引数でビルドして作成する。プロジェクトキャッシュ（`units/`・`thinlto/`・`inputs/`・whole-build・`frontend/` の `p-`/`m-`/`s-`）は空（`run-build.mjs` の `build-std-warm`、およびアルゴリズムベンチマークの計測ビルド） | Go の標準 `std` キャッシュ済（使用 `std` パッケージのみを入れた最適化段別 `GOCACHE`）、C・C++・Rust のクリーンビルド（標準ライブラリはツールチェーンに事前ビルド済み） |
| **`--no-cache`** | `--no-cache` と `TSUZURI_CACHE_DIR=`（`run-build.mjs` の `build`・`build-wasm`・`emit-llvm`） | 該当なし（既定でない経路） |

- **ハーネスごとの適用**:
  - `benchmarks/algorithm/run.mjs`（`deflate`・`regex`・`dijkstra`）: Tsuzuri は `std・ランタイム warm` 条件で計測し、各標本ビルド（`--strip` を含む）の直後に stderr に `cache disabled` が出ないこと、および `runtime/` と `frontend/std-*.tzs` のエントリが増えないことを自動検証します。他言語はプロジェクトキャッシュなし（Go は使用 `std` のみの `GOCACHE`、Zig はグローバルキャッシュ）です。
  - `benchmarks/run-build.mjs`: Tsuzuri は上記 3 条件（`build-std-warm`・`build-runtime-cold`・`build`）と増分系列（`build-warm`・`build-edit-body`・`build-edit-signature`）、Go は `build-std-warm`・`build` と増分系列を計測します。既存の `build-runtime-warm` は whole-build エントリのみを削除し `units/`・`thinlto/`・`frontend/` を残すため、公開比較表には掲載しません。
- **空に近いキャッシュと段別計上に関する注意**:
  - `std・ランタイム warm` のキャッシュには whole-build エントリがほぼ存在しないため、多数エントリ蓄積時の `BuildCache::evict` コストはこの条件の計測値に現れません（[PB51](../_perfs/_completed/PB51-whole-build-cache-evict-scans-metadata-on-every-store.md) で 10 分間隔・stat 統計・区画窓按分へ改善済み）。なお `copyStdCache` はルートの `.evicted` を複製しないため、`std・ランタイム warm` の各標本ビルドでは空に近いキャッシュへの名前列挙と `.evicted` 書き込みが `cache` 段に含まれます。
  - `run-build.mjs` の段別列（`breakdown`）の `cache` は `TSUZURI_TIME_PASSES` の `cache`・`units` 段の合計であり、入力メモの書き込み（`record_pre_analysis_cache`）とランタイムオブジェクトの読み出し（`compile_runtime_object`）は含まず、どちらも `other` に計上されます。
- **PB51 `cache-evict` 前後比較（2026-12-15、Apple M1 Max・macOS arm64、Apple clang 21.0.0、9 サンプル中央値、生データ `target/perf/PB51-before`・`target/perf/PB51-after`）**:
  - Before コンパイラ: `PW00-compiler`（SHA-256 `461ed612...`、`uptime` `103.44 149.14 198.60` → `348.21 239.91 224.84`）／After コンパイラ: PB51 リリースビルド（SHA-256 `6c2d23a9...`、`uptime` `350.12 249.16 228.62` → `517.93 328.27 261.07`、並列レーン稼働下の高負荷参考値。上限収束検証では 6,000 項目・2.235 GiB の合成キャッシュが期限到来保存 4 回で `1.999 GiB` / 5,371 項目へ収束し、before は 0 件回収）。

  | ワークロード（合成項目数） | 指標 | Before 中央値 (ms) | After 中央値 (ms) | After / Before |
  | --- | --- | ---: | ---: | ---: |
  | `hello-cold-store`（0） | `cache` / `total` | 137.012 / 770.267 | 122.688 / 727.044 | `0.895` / `0.944` |
  | `hello-cold-store`（1,000） | `cache` / `total` | 1,053.926 / 1,759.827 | **128.233** / 744.059 | **`0.122`** / `0.423` |
  | `hello-cold-store`（4,000） | `cache` / `total` | 3,297.811 / 3,952.044 | **86.594** / 743.367 | **`0.026`** / `0.188` |
  | `hello-cold-store-due`（0） | `cache` / `total` | 257.406 / 720.183 | 123.974 / 794.748 | `0.482` / `1.104` |
  | `hello-cold-store-due`（1,000） | `cache` / `total` | 843.195 / 1,508.367 | **112.256** / 696.949 | **`0.133`** / `0.462` |
  | `hello-cold-store-due`（4,000） | `cache` / `total` | 2,904.656 / 3,450.294 | **195.112** / 874.338 | **`0.067`** / `0.253` |

- **Wave 1（[PW01](../_perfs/_completed/PW01-wave1-approval-free-p0-measures.md)）再計測の記録（`PW01-after`）**:
  - **計測日**: `2026-12-15`（`dirty: false`、競合ビルドなしの単独実行）
  - **計測機**: Apple M1 Max（10 コア: 8P+2E、`arm64`）、macOS（Darwin 27.2.0 / 27.2.1）、`cpu_mode: generic`
  - **コンパイラ**: `tsuzuri 2026.12.14+stable.1`、SHA-256 `29defe72cb0803dc261c46428fab2fcffb641159b38eec2bfdbfc2a47575c4c4`（`target/perf/PW01-compiler/tsuzuri`）、PR `#325`
  - **ソースツリー識別（記録の規約 2）**: `src` `1390154417f479a5cf3ce21b685cd98921f1c6d3` / `crates` `88ad8a0c076c596b4aba1d876089b30e26350339` / `std` `7c6d7d6e13c9dc4d68d1986c5ed57a5bcb0fbc90` / `guide` `99f96874e6acde8d434b0a7ad795a3dddecb646e` / `Cargo.toml` `34233528ee5ec5a076e76ff4961444fa13f694ed` / `Cargo.lock` `cc9a51e3395a56916ccf890a39198987f21bf659`
  - **`tsuzuri toolchain info` 要約**: `distribution: none`、`TSUZURI_CLANG: /usr/bin/clang (Apple clang version 21.0.0 (clang-2100.4.1.1))`、`TSUZURI_DSYMUTIL: /usr/bin/dsymutil (Apple LLVM version 21.0.0)`、`node: /opt/homebrew/Cellar/node@20/20.19.6/bin/node (v20.19.6)`
  - **計測前後の負荷（`uptime`）**: 開始前 `24.19 29.72 35.70` → 終了後 `18.46 22.41 26.82`（企業デスクトップ常駐サービスあり、競合ビルドなし）
  - **生データ保存先**: `target/perf/PW01-after`（全 9 言語 `algorithm`・`build`・`size`・`process`・`rational`・`gpu-ops`）および `target/perf/PW01-regex-t2`・`PW01-regex-t3`（`regex` 順序ローテーション追加 2 試行）
  - **主な改善（対 `PW00-after`）**: `PB46` により `regex` `-O3` ビルド `2,732.4 → 1,277.2 ms`（`0.467×`）・`deflate` `-O3` ビルド `1,912.6 → 1,190.6 ms`（`0.622×`）・`regex` 独立 3 試行幾何平均 `0.891 → 0.817 ms`（幅 `0.814〜0.822 ms`）、`PB46 + PM22` により `deflate --strip` `184,344 → 134,856 B`・`regex --strip` `217,864 → 168,376 B`・`dijkstra --strip` `134,744 → 118,312 B`・`hello -O0` `70,360 → 53,848 B`（全単一スレッド実行ファイルで `writable_data_bytes = 0`）、`PM23` によりピーク RSS が `deflate` 圧縮 `4.13 → 3.30 MiB`・`regex` Captures `4.86 → 3.78 MiB`、`PR49` により Vulkan `Gpu.Auto` 1024² `81.92 → 8.053 ms`、`GA16` により VSIX macOS 同梱 `hello -O3` `51,368 → 34,704 B`。詳細比較表は [PW01 完了記録](../_perfs/_completed/PW01-wave1-approval-free-p0-measures.md) を参照。

- **Wave 2（[PW02](../_perfs/_completed/PW02-wave2-runtime-and-formatter-measures.md)）再計測の記録（`PW02-after`）**:
  - **計測日**: `2026-12-15`（`dirty: false` 全 2,723 行、競合ビルドなしの単独実行）
  - **計測機**: Apple M1 Max（10 コア: 8P+2E、`arm64`）、macOS（Darwin 27.2.0 / 27.2.1）、`cpu_mode: generic`
  - **コンパイラ**: `tsuzuri 2026.12.14+stable.1`、SHA-256 `83993005137816f28ee9c36220a25a138dd6ddadf6ee0c8eda85e92de2530896`（`target/perf/PW02-compiler/tsuzuri`）、PR `#327`
  - **ソースツリー識別（記録の規約 2）**: `src` `eea8a9c12d74da727f8d37b812121e528685f3ab` / `crates` `88ad8a0c076c596b4aba1d876089b30e26350339` / `std` `7c6d7d6e13c9dc4d68d1986c5ed57a5bcb0fbc90` / `guide` `99f96874e6acde8d434b0a7ad795a3dddecb646e` / `Cargo.toml` `34233528ee5ec5a076e76ff4961444fa13f694ed` / `Cargo.lock` `cc9a51e3395a56916ccf890a39198987f21bf659`
  - **`tsuzuri toolchain info` 要約**: `distribution: none`、`TSUZURI_CLANG: /usr/bin/clang (Apple clang version 21.0.0 (clang-2100.4.1.1))`、`TSUZURI_DSYMUTIL: /usr/bin/dsymutil (Apple LLVM version 21.0.0)`、`node: /opt/homebrew/Cellar/node@20/20.19.6/bin/node (v20.19.6)`（`run-apps.mjs` は Node `v24.21.0`）、MoltenVK `1.4.2`
  - **計測前後の負荷（`uptime`）**: 開始前 `11.73 13.61 30.28` → 終了後 `9.91 11.04 14.42`（企業デスクトップ常駐サービスあり、競合ビルドなし）
  - **生データ保存先**: `target/perf/PW02-after`（全 9 言語 `algorithm`・`build` 20/200 モジュール・`size`・`process`・`rational`・`apps`・`dyn.txt`・`gpu-ops`）
  - **PB47 構成別短縮量（ランタイムキャッシュ空／`--no-cache`、`target/perf/PB47-{before,after}`）**:

    | 構成 | 種目 | Before | After | 短縮量 |
    | --- | --- | ---: | ---: | ---: |
    | 自動 ThinLTO（native `-O3`） | `regex` / `deflate` / `dijkstra` | 3.42 / 3.44 / 3.29 s | **2.28 / 2.30 / 1.98 s** | **−33.3% / −33.1% / −39.8%** |
    | 単一モジュール（`-O3 --lto full`、Phase 2） | `regex` / `deflate` / `dijkstra` | 4.28 / 3.56 / 3.55 s | **2.45 / 1.87 / 1.85 s** | **−42.8% / −47.5% / −47.9%** |
    | `wasm32 --wasm-host wasi -O3` | `regex` | 2.53 s | **2.14 s** | **−15.4%** |
    | `run-build.mjs` `build-runtime-cold -O3` | `synthetic (20)` / `examples/io` | 1,620.3 / 1,438.2 ms (`PW01-after`) | **1,082.4 / 873.8 ms** (`PW02-after`) | **−33.2% / −39.2%** |

  - **PR50 `r64`/`r128` 改善と D2 比較（`target/perf/PR50-{before,phase1,after}` および `PW02-after`）**:
    - `rational_mixed_accum [r64-lazy]`: `30.410 ms`（`PW01-after`、`PR50-before` `31.407 ms`）→ Phase 1 `8.617 ms` → Phase 2 候補 2（`tz_rat64_op_gcd`）**`7.794 ms`**（`PW02-after`、`0.256×` / **3.90 倍高速化**）。`[r128-lazy]`: `21.114 → 14.793 ms`。
    - D2 比較（`r64-lazy` / `chain_6op`）: 1 段ビット長和 `llvm.ctlz`（採択: `8.617 / 0.494 ms`）が代案 A `smul.with.overflow`（`8.944 / 0.480 ms`）および代案 B 2 段判定（`8.828 / 0.560 ms`）を上回った。詳細比較表は [PW02 完了記録](../_perfs/_completed/PW02-wave2-runtime-and-formatter-measures.md) を参照。

- **Wave 6（[PW06](../_perfs/_completed/PW06-wave6-ownership-lowering-static-drops-and-in-place-handoff.md)）再計測の記録（`PW06-before`・`PW06-after`、所有値のコード生成の方式の変更［`PX07`・`PR61`〜`PR66`］）**:
  - **計測日**: `2026-12-20`（日本時間。記録の `date` は UTC の `2026-12-19`。記録はすべて `dirty: false`）。計測は 2 回行いました。1 回目（02:18〜02:42）は、ほかのジョブのビルドとテストが重なり、負荷平均が最大 51 になったので、時間は公開しません。`algorithm` と `apps` の時間は、計測機が静かな時間（負荷平均 7〜14）に取り直した 2 回目（06:50〜06:57）の値で、公開値です。`handoff` の値は 1 回目の値です。実行命令数は負荷にほとんど左右されないので、1 回目の値を使います。
  - **計測対象**: `benchmarks/algorithm` の 3 スイート（`deflate`・`regex`・`dijkstra`）の `Tsuzuri` と `Tsuzuri (FP)`、`apps` 11 種目、`run-handoff.mjs`（PX07）。ほかの 8 言語は再計測していません。
  - **計測機**: Apple M1 Max（10 コア: 8P+2E、`arm64`）、macOS 27.2.1（Darwin 27.2.1）、Apple clang 21.0.0（`/usr/bin/clang`。環境変数 `TSUZURI_CLANG` は未設定）、`-O3 --cpu generic --no-kg`、9 サンプルの中央値（`apps` の時間は 15 サンプル）。Node.js は `v20.19.6`（`run-apps.mjs` は `v24.21.0`）。
  - **コンパイラ（before）**: `tsuzuri 2026.12.14+stable.1`、`origin/main` のコミット `f74e03dd0efc32848b03e142ae2f912dedc8e264`（`git merge-base --is-ancestor` が成功する `main` のコミット）の release ビルド、SHA-256 `4a1b5073c1e0a8ad8baf70af50cf90785e47c99c115ed2e239e9abafe0038646`（`target/perf/PW06-compiler/tsuzuri`）
  - **コンパイラ（after）**: `tsuzuri 2026.12.14+stable.1`、Wave 6 のトレインの木の release ビルド、SHA-256 `44aa41c390a7da874438113748a2fa79f0fa8455bd4154bf0aff1888f2b6e1f2`（`target/perf/PW06-compiler-final/tsuzuri`）、レビュー用 PR `#344`（`PX07`・`PR61`・`PR62`）・`#346`（`PR63`・`PR66`・`PR65`・`PR64`）
  - **ソースツリー識別（記録の規約 2、after）**: `src` `7916f994cdf7d6abb87cad6c48b9e8b4a455ef3d` / `crates` `4288fcf4a56938be68192d16e2dc3148937e3162` / `std` `2ad393b3106bbb7cfb4c13e653e88d4633a68069` / `guide` `99f96874e6acde8d434b0a7ad795a3dddecb646e` / `Cargo.toml` `34233528ee5ec5a076e76ff4961444fa13f694ed` / `Cargo.lock` `cc9a51e3395a56916ccf890a39198987f21bf659`。PX01 記録の `commit` は、ハーネスを実行した作業ツリーの `HEAD`（トレインのブランチ上のコミット `56e31c91f5b6307489628c3fef0a4ba3fff8d048`）で、`main` の祖先ではありません（記録の規約 3）。マージ後に同じ識別を持つ `main` のコミットが確定したら、この欄に追記します。
  - **計測後の変更**: 計測後に、ジャンプで抜けるときの解放の順序だけを変える数行の修正を足した。計測した 6 つのプログラムの出力 IR は、この修正の前後で同一である。
  - **`tsuzuri toolchain info` 要約**: `distribution: none`、`TSUZURI_CLANG: /usr/bin/clang (Apple clang version 21.0.0 (clang-2100.4.1.1))`（環境変数は未設定で、`PATH` から見つけた `clang`）、`node: v20.19.6`（`run-apps.mjs` は Node `v24.21.0`）
  - **計測前後の負荷（`uptime`、負荷平均の 1・5・15 分）**: 1 回目の「開始前」は、前のステップの終了時の値です（`measure-run1.log` は、各ステップの終了時に `uptime` を記録します）。

    | 計測 | ステップ | 開始前 | 終了後 |
    | --- | --- | --- | --- |
    | 2 回目（静かな時間。公開値） | before `algorithm` | `11.43 7.36 6.04` | `14.11 11.54 8.06` |
    | 2 回目 | before `apps` | `14.11 11.54 8.06` | `9.05 10.48 7.95` |
    | 2 回目 | after `algorithm` | `9.05 10.48 7.95` | `7.76 9.24 7.78` |
    | 2 回目 | after `apps` | `7.76 9.24 7.78` | `7.44 8.78 7.72` |
    | 1 回目（`handoff` だけを使用） | before `handoff` | `9.30 17.50 44.50` | `51.00 27.97 41.93` |
    | 1 回目 | before `algorithm`（不使用） | `51.00 27.97 41.93` | `41.41 41.32 44.64` |
    | 1 回目 | before `apps`（不使用） | `41.41 41.32 44.64` | `20.90 35.10 42.02` |
    | 1 回目 | before `build`（不使用） | `20.90 35.10 42.02` | `26.23 29.43 37.64` |
    | 1 回目 | after `handoff` | `26.23 29.43 37.64` | `10.94 21.49 32.75` |
    | 1 回目 | after `algorithm`（不使用） | `10.94 21.49 32.75` | `18.85 20.43 30.37` |
    | 1 回目 | after `apps`（不使用） | `18.85 20.43 30.37` | `11.83 18.07 28.64` |
    | 1 回目 | after `build`（不使用） | `11.83 18.07 28.64` | `12.85 17.37 26.11` |

  - **生データ保存先**: `target/perf/PW06-before`・`target/perf/PW06-after`（`algorithm/algorithm.jsonl`・`apps/apps.jsonl`・`handoff/handoff.jsonl`・`build/build.jsonl`、報告 `algorithm.out`・`apps.out`・`handoff.out`・`build.out`、負荷の記録 `measure-quiet.log`・`measure-run1.log`）。1 回目の計測の全体は `target/perf/PW06-before-run1`・`target/perf/PW06-after-run1` にあり、時間は公開しません。
  - **`Tsuzuri (FP)` と `Tsuzuri` の Before → After（9 サンプル中央値）**: Before は、着手時の `origin/main` `f74e03dd0` のコンパイラで、同じ計測機・同じ手順で取った `PW06-before` の値です。Wave 4 の公開値（`PW04-after`）ではありません。「1 サンプルあたりの実行命令数」の行は、1 回目の計測の `run-handoff.mjs`（既定のビルド）の値です。

    | `deflate` | FP Before | FP After | FP 変化 | 命令型 Before | 命令型 After | 命令型 変化 |
    | --- | ---: | ---: | ---: | ---: | ---: | ---: |
    | `compress_fast` (ms) | 2.884 | 2.438 | −15.5% | 1.983 | 2.064 | +4.1% |
    | `compress_default` (ms) | 11.586 | 11.142 | −3.8% | 9.214 | 9.168 | −0.5% |
    | `inflate` (ms) | 1.211 | 1.193 | −1.5% | 0.897 | 0.883 | −1.6% |
    | 3 種目幾何平均 (ms) | 3.433 | 3.188 | **−7.1%** | 2.540 | 2.557 | +0.7% |
    | 1 サンプルあたりの実行命令数 | 164.32 M | 149.87 M | −8.8% | 113.49 M | 113.49 M | 0.0% |
    | ピーク RSS 圧縮 / 展開 (MiB) | 3.84 / 4.38 | 3.81 / 4.38 | −0.8% / 0.0% | 3.27 / 3.08 | 3.28 / 3.08 | +0.5% / 0.0% |
    | `-O3` ビルド (ms) | 1,169.3 | 1,110.5 | −5.0% | 996.6 | 817.5 | −18.0% |
    | `-O0` ビルド (ms) | 476.8 | 435.3 | −8.7% | 336.6 | 251.1 | −25.4% |
    | 実行ファイル (B) | 142,968 | 142,984 | 0.0% | 124,184 | 124,216 | 0.0% |
    | `--strip` (B) | 135,352 | 135,352 | 0.0% | 118,328 | 118,328 | 0.0% |
    | `__text` (B) | 84,820 | 84,820 | 0.0% | 71,892 | 70,292 | −2.2% |

    | `regex` | FP Before | FP After | FP 変化 | 命令型 Before | 命令型 After | 命令型 変化 |
    | --- | ---: | ---: | ---: | ---: | ---: | ---: |
    | `regex_prefilter` (ms) | 0.461 | 0.600 | +30.2% | 0.390 | 0.462 | +18.5% |
    | `regex_dfa` (ms) | 9.765 | 4.636 | **−52.5%** | 2.874 | 2.997 | +4.3% |
    | `regex_captures` (ms) | 1.006 | 0.602 | **−40.2%** | 0.507 | 0.494 | −2.6% |
    | 3 種目幾何平均 (ms) | 1.654 | 1.187 | **−28.2%** | 0.828 | 0.881 | +6.4% |
    | 1 サンプルあたりの実行命令数 | 95.84 M | 42.52 M | **−55.6%** | 31.49 M | 31.50 M | 0.0% |
    | ピーク RSS DFA / Captures (MiB) | 4.30 / 3.45 | 4.25 / 3.42 | −1.1% / −0.9% | 3.58 / 3.73 | 3.56 / 3.75 | −0.4% / +0.4% |
    | `-O3` ビルド (ms) | 2,447.7 | 1,758.3 | −28.2% | 1,139.9 | 1,034.1 | −9.3% |
    | `-O0` ビルド (ms) | 560.7 | 461.7 | −17.7% | 353.4 | 321.8 | −8.9% |
    | 実行ファイル (B) | 210,008 | 176,968 | −15.7% | 142,152 | 142,200 | 0.0% |
    | `--strip` (B) | 201,448 | 168,424 | −16.4% | 135,336 | 135,336 | 0.0% |
    | `__text` (B) | 167,188 | 130,068 | −22.2% | 99,476 | 98,068 | −1.4% |

    | `dijkstra` | FP Before | FP After | FP 変化 | 命令型 Before | 命令型 After | 命令型 変化 |
    | --- | ---: | ---: | ---: | ---: | ---: | ---: |
    | `dijkstra_build` (ms) | 2.887 | 2.337 | −19.1% | 0.908 | 1.231 | +35.6% |
    | `dijkstra_sssp` (ms) | 5.639 | 5.565 | −1.3% | 4.281 | 4.326 | +1.1% |
    | `dijkstra_bidir` (ms) | 7.421 | 7.600 | +2.4% | 5.744 | 5.477 | −4.6% |
    | 3 種目幾何平均 (ms) | 4.944 | 4.624 | **−6.5%** | 2.816 | 3.078 | +9.3% |
    | 1 サンプルあたりの実行命令数 | 128.43 M | 126.06 M | −1.8% | 79.62 M | 79.49 M | −0.2% |
    | ピーク RSS SSSP / Bidir (MiB) | 4.86 / 5.14 | 4.84 / 5.08 | −0.3% / −1.2% | 5.19 / 5.77 | 5.19 / 5.77 | 0.0% / 0.0% |
    | `-O3` ビルド (ms) | 890.7 | 840.4 | −5.6% | 736.1 | 627.4 | −14.8% |
    | `-O0` ビルド (ms) | 376.0 | 323.2 | −14.0% | 273.2 | 245.2 | −10.2% |
    | 実行ファイル (B) | 126,520 | 126,536 | 0.0% | 107,800 | 107,848 | 0.0% |
    | `--strip` (B) | 118,392 | 118,392 | 0.0% | 101,784 | 101,784 | 0.0% |
    | `__text` (B) | 83,092 | 78,612 | −5.4% | 67,284 | 65,556 | −2.6% |

    - **時間の比**: `Tsuzuri (FP)` と命令型の時間の比（3 種目の幾何平均）は、`deflate` が `1.35 → 1.25`、`regex` が `2.00 → 1.35`、`dijkstra` が `1.76 → 1.50` になりました。実行命令数の比（既定のビルド）は、`deflate` が `1.45 → 1.32`、`regex` が `3.04 → 1.35`、`dijkstra` が `1.61 → 1.59` です。
    - **`--strip` サイズの Wave 4 の記録との差**: `Tsuzuri (FP)` の `--strip` は、Wave 4 の記録（`PW04-after`）から Wave 6 の前の `main`（`PW06-before`）までに、`deflate` が `116.1 → 132.2 KB` に増え、`regex` が `212.9 → 196.7 KB` に減りました（`dijkstra` は `115.6 KB` のまま）。原因は調べていません。Wave 6 の前後では、`regex` が `196.7 → 164.5 KB` に減り、`deflate` と `dijkstra` は変わりません。
  - **PX07 `run-handoff.mjs` の Before → After**（9 サンプルの中央値、1 回目の計測。既定のビルドは `-O3` で IR が 192 KiB 以上のときの自動 ThinLTO。生データ `target/perf/PW06-before/handoff`・`target/perf/PW06-after/handoff`）:

    | ビルド | 形式 | 呼び出し 1 回あたりの命令数 | 1 バイトあたりの命令数 |
    | --- | --- | ---: | ---: |
    | 既定（自動 ThinLTO） | `fp` | 305.2 → **93.0**（−69.5%） | 27.00 → 24.03 |
    | 既定（自動 ThinLTO） | `imp` | 37.9 → 38.0（+0.3%） | 23.01 → 23.01 |
    | `--lto full` | `fp` | 304.2 → **91.6**（−69.9%） | 27.01 → 24.02 |
    | `--lto full` | `imp` | 37.9 → 38.3（+1.1%） | 23.00 → 23.01 |

    | スイート・実装 | ビルド | 1 サンプルあたりの命令数 | 1 サンプルあたりの `free(NULL)` | 1 サンプルあたりの RSS の増分 |
    | --- | --- | ---: | ---: | ---: |
    | `deflate` `tsuzuri` | 既定 | 113.49 M → 113.49 M | 0 → 0 | 0.00 → 0.05 MiB |
    | `deflate` `tsuzuri` | `--lto full` | 116.74 M → 116.76 M | 0 → 0 | 0.00 → 0.00 MiB |
    | `deflate` `tsuzuri_fp` | 既定 | 164.32 M → **149.87 M** | 362,687 → **0** | 0.44 → −0.05 MiB |
    | `deflate` `tsuzuri_fp` | `--lto full` | 153.25 M → 148.03 M | 9 → 0 | 0.49 → −0.05 MiB |
    | `regex` `tsuzuri` | 既定 | 31.49 M → 31.50 M | 0 → 0 | 0.00 → 0.00 MiB |
    | `regex` `tsuzuri` | `--lto full` | 31.65 M → 31.66 M | 0 → 0 | 0.00 → 0.00 MiB |
    | `regex` `tsuzuri_fp` | 既定 | 95.84 M → **42.52 M** | 1,868,137 → **0** | 1.07 → 0.00 MiB |
    | `regex` `tsuzuri_fp` | `--lto full` | 60.64 M → 41.25 M | 13 → 0 | 1.09 → 0.00 MiB |
    | `dijkstra` `tsuzuri` | 既定 | 79.62 M → 79.49 M | 0 → 0 | 0.01 → 0.01 MiB |
    | `dijkstra` `tsuzuri` | `--lto full` | 74.92 M → 74.80 M | 0 → 0 | 0.02 → 0.02 MiB |
    | `dijkstra` `tsuzuri_fp` | 既定 | 128.43 M → **126.06 M** | 3 → **0** | 1.41 → 0.00 MiB |
    | `dijkstra` `tsuzuri_fp` | `--lto full` | 127.33 M → 123.25 M | 0 → 0 | 1.32 → 0.01 MiB |

    | スイート・実装 | `--emit llvm` の行数 | `call void @tz.free(` | `zeroinitializer, ptr` |
    | --- | ---: | ---: | ---: |
    | `deflate` `tsuzuri` | 58,870 → 57,127 | 326 → 235 | 492 → 224 |
    | `deflate` `tsuzuri_fp` | 71,060 → 66,711 | 949 → 457 | 1,439 → 321 |
    | `regex` `tsuzuri` | 69,193 → 66,483 | 772 → 548 | 1,005 → 203 |
    | `regex` `tsuzuri_fp` | 116,840 → 89,741 | 5,392 → 858 | 4,643 → 575 |
    | `dijkstra` `tsuzuri` | 56,661 → 54,853 | 399 → 298 | 659 → 220 |
    | `dijkstra` `tsuzuri_fp` | 67,891 → 62,432 | 1,084 → 372 | 1,315 → 250 |

  - **ビルドの実行命令数**（`tsuzuri build <プログラム> -O0|-O3 --cpu generic --no-kg`。キャッシュなし。clang の子プロセスを含むパイプライン全体が実行した命令数 `instructions retired`。`benchmarks/algorithm` の 6 つのプログラムを `-O0` と `-O3` で測った、before → after）: 命令型は、6 通りすべてで −0.8%〜+0.6% でした。`Tsuzuri (FP)` は、`regex` が `-O0` で −12.7%・`-O3` で −7.2%、`deflate` が −2.7%・−0.6%、`dijkstra` が −3.5%・−1.7% でした。出力 IR が小さくなった分だけ減っています。`algorithm` の手順で測ったビルド時間（上の表の `-O3`・`-O0` ビルド）は、測った値をそのまま載せています。静かな時間の取り直しでは、先に測る before より after が 12 通りすべてで 5〜28% 速く出ました（命令型 9〜25%）。命令型はビルドの命令数が同じなので、ビルド時間の判定には使いません。
  - **計測のゆらぎ**:
    - 命令型の 1 サンプルあたりの実行命令数は、3 スイートとも Wave 6 の前後で変わりません（±0.2%）。このため、命令型の時間の差（3 種目の幾何平均で `deflate` +0.7%、`regex` +6.4%、`dijkstra` +9.3%）は、計測のゆらぎとして扱います。
    - 1 ms 未満の種目（`regex_prefilter`、`dijkstra_build`）は、同じ実行ファイルでも実行ごとに 10〜35% 動きます。1 回の実行の最初の数サンプルが遅いためです。
    - `dijkstra` の命令型を、before と after のコンパイラで交互に 4 回（1 回 41 サンプル）測りました。`dijkstra_build` の中央値は、before が 0.82〜0.91 ms、after が 0.90〜1.01 ms で、最小値は 0.78〜0.84 ms と 0.80〜0.86 ms でした。4 回とも after が高く、差は 4〜23% でした（4 回をまとめた中央値で 10.5%）。命令数が変わらないので、この差は命令数の変化ではありません。原因は調べていません。`dijkstra_sssp` は +0.8%、`dijkstra_bidir` は −0.2% でした（4 回をまとめた中央値）。
    - `PR61` の null 判定を外したコンパイラを加えた 3 回（1 回 41 サンプル）では、`dijkstra_build` の中央値は、before が 0.88〜0.91 ms、after が 0.88〜0.95 ms、判定を外したものが 0.88〜0.90 ms で、3 つの範囲は重なりました。
    - `regex` の FP と命令型の時間の比（3 種目の幾何平均）は、after のコンパイラの 9 サンプルの 2 回の計測で `1.22` 倍と `1.35` 倍でした。0.4 ms 前後の `prefilter` の 9 サンプルの中央値が 0.40〜0.60 ms の間で動くためです。41 サンプルの 4 回で、最後の 30 サンプルの中央値（定常の値）を使うと、`1.17`・`1.11`・`1.21`・`1.18` 倍でした。実行命令数の比は `1.35` 倍（FP が 1 サンプルあたり 42.52 M、命令型が 31.50 M）です。Before は、時間の比が `2.00` 倍、実行命令数の比が `3.04` 倍でした。41 サンプルの計測は作業用の出力で、`PW06-before`・`PW06-after` には含まれません。
  - **`apps` 11 種目（`apps/apps.jsonl`、15 サンプル中央値）**: `Tsuzuri` は、before → after で ±1% を超えて動いたのが 4 種目でした（`map_count` `2.902 → 3.087 ms`（+6.4%）、`tree_transform` `10.325 → 10.478 ms`（+1.5%）、`graph_bfs` `3.570 → 3.527 ms`（−1.2%）、`format_join` `5.031 → 5.087 ms`（+1.1%））。参照実装の C・C++・Rust・Go は、44 件の中央値のうち 14 件が ±1% を超えて動きました（−5.4%〜+6.7%。`format_join` の C++ `6.334 → 6.760 ms`、`closure_pipeline` の Go `2.873 → 2.717 ms` など）。このため、`apps` の差は ±5% 程度のゆらぎを含みます。参照実装の値は公開表に使わず、ゆらぎの目安にだけ使いました。`Tsuzuri` のピーク RSS は、before → after で 11 種目とも 0.03 MiB 以内の差です。Wave 3 の記録値との差が最大なのは `tokenize` で、`10.61 → 11.59 MiB`（before）→ `11.58 MiB`（after）です。この増加は Wave 6 の前の `main` の時点で起きており、原因は調べていません。
  - **`PR61` の null 判定を残す決定（D9、`PR62` の後）**: 統合した木から `src/runtime/heap-native.ll`・`heap-small-native.ll`・`heap-wasm-threads.ll` を `main` の版に戻して、判定を外した release のコンパイラを作り、9 サンプルの中央値で比べました。判定を外すと、1 サンプルあたりの実行命令数は、3 スイートの 6 実装の、既定と `--lto full` のすべて（12 通り）で ±0.15% 以内でした（`regex` の FP は `42.64 M → 42.58 M`、命令型は `31.51 M → 31.55 M`）。`__text` は 0.6〜2.2% 小さくなります（`regex` の命令型は `98,068 → 95,892 B`、FP は `130,068 → 128,084 B`）が、実行ファイルのサイズは変わりません。命令型の `handoff` の 1 呼び出しあたりの命令数は、判定を外すと 3.1% 増えます（`--lto full` では 1.5%）。命令数が減らず、`__text` の差が 1〜2% なので、判定を残します。

- **Wave 4（[PW04](../_perfs/_completed/PW04-wave4-idiomatic-functional-performance-parity.md)）再計測の記録（`PW04-after`、関数型プログラミング記述の汎用最適化＋標準ライブラリ改善）**:
  - **計測日**: `2026-12-16`（`dirty: false` 全 282 行 + `apps` 全 11 種目、単独実行）
  - **計測機**: Apple M1 Max（10 コア: 8P+2E、`arm64`）、macOS 27.2.1（Darwin 27.2.1）、`cpu_mode: generic`
  - **コンパイラ**: `tsuzuri 2026.12.14+stable.1`、SHA-256 `abe82e4a1e5e9a1c09ac0b6c3852ad46cfebf59fffefd0c8e5103a3b0b362ecd`（`target/perf/PW04-compiler/tsuzuri`）、PR `#331`
  - **ソースツリー識別（記録の規約 2）**: `src` `6b7b586756b5c890582d404b8197e8040fc28e90` / `crates` `88ad8a0c076c596b4aba1d876089b30e26350339` / `std` `b920d188b4998b17d511bef5c8a705cae76fe3b1` / `guide` `99f96874e6acde8d434b0a7ad795a3dddecb646e` / `Cargo.toml` `34233528ee5ec5a076e76ff4961444fa13f694ed` / `Cargo.lock` `cc9a51e3395a56916ccf890a39198987f21bf659`
  - **`tsuzuri toolchain info` 要約**: `distribution: none`、`TSUZURI_CLANG: /usr/bin/clang (Apple clang version 21.0.0 (clang-2100.4.1.1))`、`node: v20.19.6`（`run-apps.mjs` は Node `v24.21.0`）
  - **計測前後の負荷（`uptime`）**: 開始前 `8.87 14.74 21.10` → 終了後 `13.38 14.73 16.17`
  - **生データ保存先**: `target/perf/PW04-after`（全 10 実装 `algorithm`［`tsuzuri`・`tsuzuri_fp`・C・C++・Rust・Zig・Go・C#・JS・Python］＋`apps` 11 種目）
  - **`Tsuzuri (FP)` Before（Wave 3 `ac87327f`）→ After（Wave 4 `PW04-after`、9 サンプル中央値）**:
    - `deflate`: 幾何平均 **`4.181 → 3.445 ms`（−17.6%）**、`compress_fast` **`3.933 → 2.913 ms`（−25.9%、Go・C# 超え）**、`inflate` **`1.456 → 1.212 ms`（−16.8%）**、`-O3` ビルド `1,285.8 → 1,196.2 ms`（−7.0%）、`--strip` **`132.2 → 116.1 KB`（−12.2%）**。
    - `regex`: 幾何平均 **`2.253 → 1.805 ms`（−19.9%、JavaScript 超え）**、`regex_captures` **`1.998 → 0.949 ms`（−52.5%・2.11 倍高速化、JavaScript 超え）**、`regex_dfa` `9.686 → 9.461 ms`、Captures RSS `3.55 → 3.42 MiB`。
    - `dijkstra`: 幾何平均 **`5.563 → 4.560 ms`（−18.0%、Go 4.708 ms 超え）**、`dijkstra_build` **`3.044 → 2.207 ms`（−27.5%）**、`dijkstra_sssp` **`6.493 → 5.682 ms`（−12.5%）**、`dijkstra_bidir` **`8.709 → 7.563 ms`（−13.2%）**、ピーク RSS **`5.08/5.53 → 4.86/5.09 MiB`（命令型・Rust より省メモリ）**、`-O3` ビルド `913.2 → 889.6 ms`。
    - **既存 `apps` 11 種目無退行確認（`target/perf/PW04-after/apps.jsonl`）**: `csv_aggregate` `8.624 → 7.810 ms`（−9.4%）、`format_join` `5.117 → 4.770 ms`（−6.8%）、`tokenize` `2.815 → 2.638 ms`（−6.3%）、`filter_pipeline` `0.574 → 0.571 ms`（−0.6%）など全 11 種目で退行なし。

- **Wave 3（[PW03](../_perfs/_completed/PW03-wave3-conditional-measures-after-remeasurement.md)）再計測の記録（`PW03-after`、性能改善計画（改訂 2）完了）**:
  - **計測日**: `2026-12-16`（`dirty: false` 全 2,886 行、`slot.mjs` 単独実行）
  - **計測機**: Apple M1 Max（10 コア: 8P+2E、`arm64`）、macOS 27.2.1（Darwin 27.2.1）、`cpu_mode: generic`
  - **コンパイラ**: `tsuzuri 2026.12.14+stable.1`、SHA-256 `cb118a3209bfe086bf008214d19ee7d56bdf7b176252a174db48ad41fcecbfb3`（`target/perf/PW03-compiler/tsuzuri`）、PR `#328`
  - **ソースツリー識別（記録の規約 2）**: `src` `a8b9a3d4a3369571668571ed7abb03625d784c85` / `crates` `88ad8a0c076c596b4aba1d876089b30e26350339` / `std` `4d7adfa791edcdf11c0a0fdf3c15581e617e8d7d` / `guide` `99f96874e6acde8d434b0a7ad795a3dddecb646e` / `Cargo.toml` `34233528ee5ec5a076e76ff4961444fa13f694ed` / `Cargo.lock` `cc9a51e3395a56916ccf890a39198987f21bf659`
  - **`tsuzuri toolchain info` 要約**: `distribution: none`、`TSUZURI_CLANG: /usr/bin/clang (Apple clang version 21.0.0 (clang-2100.4.1.1))`、`TSUZURI_WASM_LD: /opt/homebrew/bin/wasm-ld`、`TSUZURI_OBJDUMP: /opt/homebrew/opt/llvm@21/bin/llvm-objdump`、`node: v20.19.6`（`run-apps.mjs` は Node `v24`）、MoltenVK `1.4.2`
  - **計測前後の負荷（`uptime`）**: 開始前 `17.12 29.72 52.65` → 終了後 `14.25 16.47 20.70`
  - **生データ保存先**: `target/perf/PW03-after`（全 9 言語 `algorithm`・`build` 20/200/`build-edit-body`・`size`・`process`・`apps` 11 種目・`dyn`・`gpu-ops`）
  - **PB50 Phase 1 多言語 1 モジュール本体編集 `-O3` 再ビルド比較（9 標本中央値、`build-edit-body`、`target/perf/PB50-before`）**:

    | 言語 / 条件 | 合成 20 モジュール `-O3` (ms) | 合成 200 モジュール `-O3` (ms) | 備考 |
    | --- | ---: | ---: | --- |
    | **C** (`make -j` 増分) | 231.6 | 241.6 | `clang -O3`、変更ファイルのみ再コンパイル＋リンク |
    | **Tsuzuri** (自動 ThinLTO + PB49 D3(a)) | **422.1**（`PW03-after`: 413.0） | **992.8**（`PW03-after`: 958.9） | system clang 自動 ThinLTO（VSIX 既定の単一モジュールには非適用） |
    | **Go 1.27** (温まった `GOCACHE`) | 537.1 | 604.5 | `go build` |
    | **Rust workspace** (既定 `CARGO_INCREMENTAL=0`) | 574.4 | 1,437.6 | モジュール別 crate |
    | **Rust workspace** (`CARGO_INCREMENTAL=1`) | 872.9 | 2,304.7 | 増分キャッシュ有効 |
    | **C++20** (`make -j` 増分) | 659.6 | 681.4 | `clang++ -O3` |
    | **Rust 単一 crate** (既定 `CARGO_INCREMENTAL=0`) | 809.7 | 5,810.5 | 単一 crate |
    | **Rust 単一 crate** (`CARGO_INCREMENTAL=1`) | 890.6 | 2,966.3 | 単一 crate 増分キャッシュ有効 |

  - **Wave 3 子チケット別ハイライト（詳細は [PW03 完了記録](../_perfs/_completed/PW03-wave3-conditional-measures-after-remeasurement.md)）**:
    - `PB49`（D3(a) `>= 64 KiB` 支配モジュール昇格）: `deflate` コールド `-O3` `1,075.6 → 911.4 ms`（−15.3%、交互 A/B −16.7%〜−18.4%）、`Main.tz` 1 行編集 `944.8 → 550.3 ms`（−41.8%）、サイズ増 0 B。
    - `PB48`（`numeric.ll` 6 族決定的分割）: 埋め込み `--no-cache -O3` **−15.3%〜−40.6%**、非事前ビルド `runtime-cold -O3` **−32.5%〜−58.4%**、直接 `clang -O3 -c` **−45.2%〜−72.6%**。
    - `PM26`: `examples/hello` `wasm32 -O3`/`-Oz` **`4,547 / 3,455 → 194 B`**（`CODE` 82 B、−95.7% / −94.4%）。
    - `PM27`: `File.reads` 1 MiB ASCII ピーク RSS **`3,964,928 → 2,916,352 B`（−1.000 MiB）**、`alloc_bytes` `0.500×`。
    - `PR51`: 64×64 レジスタブロック行列積で純 GPU カーネル `1024²` **4.11×** / `2048²` **4.83×**、`1024² Gpu.Auto` **`5.706 → 3.031 ms`**。
    - `PR52`: 項目 A 名前付き関数 callback 確保 `1,001..1,003 → 0`（CPU `0.51 → 0.06 s`、8.5×）、3 段融合 `apps/filter_pipeline` **0.574 ms**（1 alloc・9.36 MiB）。
    - `PR53`: `dyn` **`15.354 → 4.600 ms`（3.34×）**、`dyn_random` **6.030 ms**、`dyn_many`（6 実装）15.639 ms。
    - `PR54`（Option B 単層 $\le 1,024$）: `apps/map_count` **`4.481 → 2.922 ms`（`0.652×`、Rust 3.583 ms を抜き全言語 1 位）**、`alloc_calls` 20 → 16。
    - `PB50`（Phase 1 のみ `done`）: `-O3` 編集比較・`ALGORITHM_EDIT_PROJECTS` 追加、Phase 2 は S1/S2/S3 により不採択。
- **PX05 再基準化の記録（ハーネス条件是正であり、コンパイラの高速化ではない）**:
  - **計測日**: `2026-12-15`
  - **計測機**: Apple M1 Max（10 コア: 8P+2E、`arm64`）、macOS（Darwin 27.2.0 / 27.2.1）、`cpu_mode: generic`
  - **コンパイラ**: `origin/main` コミット `7530e6af`（`7530e6af0fd64de56d3b79d29c14eb0a0544c28d`）、版 `tsuzuri 2026.12.14+stable.1`、SHA-256 `5c1df84c354f89be4f95123d2d59fcd42e8be6d872dd00b74f450f08306de6fc`
  - **`tsuzuri toolchain info` 要約**: `distribution: none`、`TSUZURI_CLANG: /usr/bin/clang (Apple clang version 21.0.0 (clang-2100.4.1.1))`、`TSUZURI_DSYMUTIL: /usr/bin/dsymutil (Apple LLVM version 21.0.0)`、`node: /opt/homebrew/Cellar/node@20/20.19.6/bin/node (v20.19.6)`
  - **ハーネス**: PX05（PR `#324`）
  - **計測前後の負荷（`uptime`）**: `PX05-before` `21.46 19.91 25.35` → `20.16 30.99 31.48`、`PX05-after` `16.68 29.30 30.86` → `29.47 49.99 53.79`（競合ビルドなし。本計測機は企業デスクトップ常駐サービス `Edge` / `Teams` / `dlp_agent` / `wdavdaemon` / `mds_stores` / `UpdateBrainService` が常時稼働しており、無負荷アイドル時でも macOS `uptime` 負荷平均が 2 を超え、既存の公開基準ラン `c57d7f8a` も同環境で 7〜15 で計測している。本再基準化は競合ビルドを完全停止した単独実行での 9 サンプル中央値であり、独立計測の `PW00-after` とも揺らぎ範囲で一致することを確認済み。専用のヘッドレス無負荷機を確保できた際に絶対値を再更新する）
  - **生データ保存先**: `target/perf/PX05-before`・`target/perf/PX05-after`（アルゴリズム比較レポート: `target/perf/PX05-after/algorithm.md`・`algorithm.json`）
  - **変化の解釈**: 旧公開値（`deflate` `-O3` 3,913.3 ms、`regex` `-O3` 4,737.7 ms、`dijkstra` `-O3` 3,059.7 ms 等）は、アルゴリズムハーネスが `.tsuzuri-cache` を複製せず全キャッシュを無効化していた欠陥と、`run-build.mjs` の比較表が `--no-cache` 経路を用いていた条件不整合によるものです。PX05 の値の変化はハーネスと計測条件の訂正であり、コンパイラの高速化ではありません。また単一実行の値であるため、ビルド時間に関する言語間の順位・倍率は記述しません。

- **ビルド・フロントエンド改善の記録（PB35〜PB39、2026-12-12 実測）**:
  - **差分 in-place `kg-publish` とピーク RSS 分離（PB35）**: 合成 20 モジュール `-O0` 1 モジュール本体編集の `kg-publish` が `400.1 ms → 19.7 ms`（合計 **435.0 ms**、Go 554.0 ms 未満）、合成 200 モジュール `-O3 --lto thin` 編集の `kg-publish` が **19.3 ms**・ピーク RSS が `312.2 → 244.5 MiB` へ短縮されました。
  - **単発 CLI `std` 要約キャッシュと未到達本体スキップ（PB36）**: `examples/hello` の単発ウォーム `tsuzuri check --no-server` がウォール `110 ms → 20 ms`（`total_ms` `85.8 → 18.1 ms`）、ピーク RSS `61.8 → 23.9 MiB`（PB39 適用後 **21.2 MiB**）へ短縮されました。
  - **AST 早期解放・モジュール横断 `TypeId` インターニング・`TypedExpr` 縮小（PB39）**: 合成 1,000 モジュール `check` のピーク RSS が `741.5 → 415.7 MiB`（**-43.9%**）、ウォールタイムが `1,857.9 → 1,324.5 ms`、`specialize` が `201.4 → 84.3 ms`（**2.39 倍高速**）へ改善されました（生成 IR 1 バイト一致）。
  - **ウォーム無変更ビルド最適化（PB38）**: `protect_sources`・`kg::build::protect` の `canonicalize` ホイストと出力 stat メモ化により、無変更ウォームビルドが合成 200 モジュール **31.0 ms**（旧 197.2 ms）、合成 1,000 モジュール **77.9 ms**（旧 417.0 ms）へ短縮されました。
  - **`fast-backend` 標準有効化と決定論的 ThinLTO バケット適応化（PB37）**: 追加 `--features` なしの標準ビルドで `--backend fast` が動作し（合成 20 モジュール `-O0` 編集のバックエンド＋リンク **72.4 ms**）、PB37 の記録では IR バイト数適応 ThinLTO バケットにより合成 20 モジュール `-O3 --lto thin` が `1,616.6 → 1,486.9 ms` へ改善されました（200・1,000 モジュール非退行）。

### 依存パッケージ縮小解析と LSP 応答レイテンシ（PB08・PB20・PB27・PB28・PB29・PB52）

- **大規模依存パッケージの縮小解析（`run-packages.mjs`、`2027-01-01`、`target/perf/v2027-01-01-packages`、500 モジュール SDK のうち 3 モジュールを使用するアプリを毎回編集）**:
  - キャッシュなし全量解析（`check-uncached`）: **557.7 ms**（ピーク RSS **247.4 MiB**）
  - 依存要約を利用した高速 `check --no-kg`: **188.7 ms（2.96 倍高速、ピーク RSS 134.3 MiB で約 46% 削減）**
  - 知識グラフ生成込みの既定 `check` / `build -O0` / `build -O3`: それぞれ **514.9 ms**（209.7 MiB） / **406.8 ms**（197.1 MiB） / **252.3 ms**（71.2 MiB、未使用の 497 モジュールのコード生成と KG を省略）。
- **root 型名衝突時の縮小解析維持（PB52、Wave 9 / `run-packages.mjs --collide-pair`、9 サンプル中央値、2026-12-21）**:
  - 計測機: Apple M3 / Darwin 27.2.0 arm64 / `tsuzuri 2026.12.14+stable.1` / Apple clang 21.0.0（`distribution: none`）/ 生データ: `target/perf/{PW09-before,PW09-after,PB52-before-new,PW09-after-collide-pair}`。
  - ベースライン識別: `main` `afb85e9c`（SHA-256 `85c77dfb…`）。after 識別（train/pw09-all）: tree hash `src` `60143fea…` / `crates` `b861dc2c…` / `std` `48ad3cd1…` / `guide` `99f96874…` / `Cargo.toml` `34233528…` / `Cargo.lock` `cc9a51e3…`（ベンチマーク計測時は `f9776eab`、PB52 対象モジュールは同一）。

  | ワークロード / variant | before 中央値 (ms) | after 中央値 (ms) | after/before | 非衝突比 | ピーク RSS (before → after) |
  | --- | ---: | ---: | ---: | ---: | --- |
  | `sdk-500-used-3` / `check` | 355.784 | 354.119 | 0.995× | 1.000× | 186.6 → 190.8 MB |
  | `sdk-500-used-3` / `check-no-kg` | 68.390 | 68.836 | 1.007× | 1.000× | 59.1 → 59.3 MB |
  | `sdk-500-used-3` / `build-o0` | 372.150 | 367.244 | 0.987× | 1.000× | 198.1 → 199.8 MB |
  | `sdk-500-used-3` / `build-o3` | 187.389 | 187.105 | 0.998× | 1.000× | 66.3 → 67.0 MB |
  | `sdk-500-used-3-collide-pair` / `check` | 1171.824 | 353.130 | 0.301× | 0.997× | 340.6 → 192.8 MB |
  | `sdk-500-used-3-collide-pair` / `check-no-kg` | 437.327 | 69.135 | 0.158× | 1.004× | 241.3 → 59.4 MB |
  | `sdk-500-used-3-collide-pair` / `build-o0` | 1171.121 | 368.234 | 0.314× | 1.003× | 369.8 → 201.9 MB |
  | `sdk-500-used-3-collide-pair` / `build-o3` | 946.257 | 187.253 | 0.198× | 1.001× | 326.6 → 67.0 MB |

  - 全衝突バリアントで `phase_time [parse]` が消失し（`summary-plan` のみで完結）、非衝突ワークロード比は `0.997×〜1.004×`（目標 ≤ 1.10×）、既存ワークロードの変化は `0.987×〜1.007×`（目標 ≤ +2%）。
  - 注記: 単一試行（9 サンプル）の前後比較であり、3 試行幅基準（規約 4）による順位主張は行わない。
- **LSP インクリメンタル再解析レイテンシ（`run-lsp.mjs`、PB08、`2027-01-01`、`target/perf/v2027-01-01-lsp`、9 サンプル中央値）**:
  - 編集後の `semanticTokens/full` 応答（`refresh-auto`）: `hello` **3.0 ms**、500 モジュール依存 `packages` **98.4 ms**、合成 200 モジュール `syn200` **102.2 ms**、`big` **1,246.5 ms**（未編集時のトークン取得は **0.1〜0.6 ms**）。
  - 単一診断に対する Quick Fix コードアクション応答（`big`）: **767.5〜768.7 ms**（カーソルのみ **0.0 ms**、fixAll **816.5 ms**）。

## 性能指標の記録

### 記録の規約

性能の公開値・チケット完了報告・Wave の締めくくり記録（`target/perf/PW00-after` 等）は、次の 9 規約に従って記述します。

1. **計測メタデータの必須添付**: 公開する値には、計測したコンパイラ（規約 2）、版（`tsuzuri --version`）、SHA-256、`tsuzuri toolchain info` の要約（`distribution` と `TSUZURI_CLANG`）、計測機（CPU・OS）、日付、前後の負荷（`uptime`）、生データの保存先（`target/perf/<run_id>`）、試行回数を添える。
2. **squash・rebase 耐性のあるコンパイラ識別**: PR やトレインブランチのコミットは squash・rebase で `main` から消えるため、ブランチ SHA のみを書かない。
   - `main` 上のコミットからビルドしたコンパイラで計測した値は、`git merge-base --is-ancestor <sha> origin/main` が成功する `main` のコミットを記載する。
   - トレイン内で子チケットの変更を含むコンパイラで計測した値（Wave 親チケットの締めくくり等）は、squash・rebase 後も不変なソース識別（`git rev-parse HEAD:src HEAD:crates HEAD:std HEAD:guide HEAD:Cargo.toml HEAD:Cargo.lock` の 6 個のハッシュ。`guide/` は `src/guide.rs` でバイナリに埋め込まれる）と PR 番号を記載する。マージ後に同一識別を持つ `main` コミットが確定したら、次にその節を更新するチケットで追記する。
   - ハーネスを変更したトレイン内で計測した値は、ハーネス変更チケット ID と PR 番号を併記する（例: PX05）。
3. **PX01 `commit` フィールドの扱い**: PX01 記録の `commit` はハーネス実行時の作業ツリー `HEAD` であり、コンパイラ実体は `host.tsuzuri_sha256` で識別される。コンパイラの出所は規約 2 に従い別途記載する。
4. **順位・倍率の 3 試行幅基準**: 言語間の順位や倍率（表の倍率列を含む）は、独立した 3 回の試行の幅（各試行の中央値の最小〜最大）が重ならない場合のみ記載し、重なる場合は「同等」と書く。本規約は PX06 以降に記述・更新する順位・倍率へ適用する（規約 4 以前の未再計測節における順位・倍率は、独立 3 試行の幅で検証していない）。
5. **プロファイル値の再現性**: プロファイル値（`TSUZURI_TIME_PASSES`、`clang -ftime-trace`・`-ftime-report`）は入力ファイル（ユニットの `.ll` 等）とコマンドを併記し、手元で再現しない値は引用しない。
6. **比較値の出典と条件一致**: 他言語の比較値は同一の計測器・標本数で実測した値のみを採用し、出典のない比較値は記載しない。
7. **非同等ワークロードの注記**: 安全検査の有無やアルゴリズム・データ構造の差異など同じ仕事でない比較は、表の注記に明記する。
8. **同一計測機・構成の原則**: 前後比較（版間比較を含む）は同一の計測機・OS・構成の値同士で行う。計測機が異なる値を並べる場合は計測機を明記し、その差を退行または改善と呼ばない（例: D16 完了時の `rational_mixed_accum` 20.204 ms は Windows x86-64、現行公開値 31.284 ms は Apple M1 Max の値であり直接比較できない）。
9. **ツールチェーンの固定**: 命令数と時間の前後比較は、`tsuzuri toolchain info` の `TSUZURI_CLANG` が同じ Clang でビルドした値同士で行う。基準にする値は、配布物に同梱するツールチェーンと同じ LLVM 21 系列の Clang で測る（開発構成では `/usr/bin/clang` の Apple Clang 21）。Clang のバージョンを更新するときは、同じコンパイラを新旧の Clang でビルドして `benchmarks/run-styles.mjs` を測り直し、Clang による差を、コンパイラの変更による差と分けて記録する（例: `list-reduce/pipeline` の `-O3` の命令数比は、Clang 23.1.7 で 2.10、Apple Clang 21.0.0 で 3.02）。

### 実行命令数と所有値の受け渡しの計測（PX07）

指標 `instructions`（単位 `count`）は、プログラムが実行した命令の数です。計測機の負荷が高いと時間はばらつきますが、命令数はほとんど変わりません。同じ実行ファイルを負荷平均 67〜150 のときに 5 回実行した差は、0.2% 以下でした。ただし、呼び出し 1 回あたりの命令数（下の `handoff`）は 4 回の実行の差から求めるので、ばらつきがこれより大きくなります。9 サンプルの記録では、`imp` の値の幅が 2.6〜9.0%、`fp` の値の幅が 0.4〜1.9% でした。時間の差を判定できないときの根拠に使い、CI の合否には使いません。

| ホスト | 読み方 | 数える範囲 |
| --- | --- | --- |
| macOS | `/usr/bin/time -l` の `instructions retired` | ユーザーモードとカーネルモード |
| Linux | `perf stat -x, -e instructions:u` | ユーザーモード |
| Windows、`perf` を使えない Linux、命令数を数えられない仮想マシン | 測らない。ランナーは「測れない」と表示して、終了コード 0 で終わる | – |

`benchmarks/run-handoff.mjs` は、所有値の受け渡しと、ムーブ済みの値の解放にかかる費用を測るランナーです。Tsuzuri だけを測ります。

- `handoff`: `benchmarks/handoff` は、同じ表を同じ手順で走査する処理を 2 通りに書いたプログラムです。`fp` は所有するレコードを引数と戻り値のタプルで受け渡し、`imp` は `ref mut` で更新します。1 回の呼び出しで走査する長さを 32 バイトと 4,096 バイトに変えて、呼び出し 1 回あたりと 1 バイトあたりの命令数を求めます。
- `algorithm`: `benchmarks/algorithm` の `tsuzuri` と `tsuzuri_fp` について、`bench` の 1 サンプル（3 種目の合計）あたりの命令数、C ライブラリに届いた `free(NULL)` の回数、最大 RSS の増分を求めます。`--emit llvm` の出力（LLVM が最適化する前の IR）に含まれる、解放の呼び出し `call void @tz.free(` と、ゼロ書き込み `zeroinitializer, ptr` の個数も数えます。

命令数、`free(NULL)` の回数、RSS の増分は、反復の回数だけを変えた 2 回の実行の差を回数で割った値です。起動、コーパスの読み込み、正規表現のコンパイルの費用は入りません。`free` の回数は、`benchmarks/handoff/free_probe.c` を共有ライブラリにして実行ファイルに読み込ませ、1 回だけ数えます。ほかの値は `--samples` 回（既定は 9）測った中央値です。

```sh
node benchmarks/run-handoff.mjs target/release/tsuzuri --metrics target/perf/after      # 2 つのスイートを、既定のビルドと --lto full のビルドで測る
node benchmarks/run-handoff.mjs target/release/tsuzuri --suite handoff --lto default --samples 1   # 最小プログラムだけを、既定のビルドで 1 回測る
node benchmarks/metrics.mjs report target/perf/after --baseline target/perf/before      # 命令数を前後で比べる
```

`--metrics` の記録 `handoff.jsonl` には、命令数だけが入ります。`workload` は `handoff-call`・`handoff-byte`・`algorithm-<スイート>-sample`、`variant` は書き方と LTO の構成（`fp-lto-default`、`tsuzuri-fp-lto-full` など）です。標本は命令数の差で、`size` はその差に含まれる回数（呼び出し 650,240 回、20,971,520 バイト、20 サンプル）です。1 回あたりの値は、標本を `size` で割って求めます。`--samples` が 9 未満の記録は `quick` になります。

既定のビルドは、`-O3` で IR が 192 KiB 以上のとき、自動で ThinLTO になります。下の表のプログラムは、すべてこの条件に当てはまります。`TSUZURI_CLANG` に拡張子つきのスクリプトを指定すると自動 ThinLTO が使われず、既定のビルドの値が `--lto full` と同じになるので、ランナーは `TSUZURI_CLANG` の値を表の後に表示します。

次の表は、[PX07](../_perfs/_completed/PX07-owned-handoff-and-drop-measurement.md) と Wave 6 の子チケットの起票に使ったコンパイラの値です。

- **計測日**: `2026-12-19`（9 標本の中央値。記録は `dirty: true`。ランナーを足した変更をコミットする前に測ったため）
- **計測機**: Apple M1 Max（10 コア: 8P+2E、`arm64`）、macOS 27.2.1、`cpu_mode: generic`
- **コンパイラ**: `tsuzuri 2026.12.14+stable.1`、SHA-256 `abe82e4a1e5e9a1c09ac0b6c3852ad46cfebf59fffefd0c8e5103a3b0b362ecd`（PR `#331`。ソースツリー識別は「ビルド時間の計測条件」の Wave 4 の記録と同じ）
- **ビルド**: `-O3 --cpu generic --no-kg`。`tsuzuri toolchain info` は `distribution: none`、`TSUZURI_CLANG: /usr/bin/clang (Apple clang version 21.0.0 (clang-2100.4.1.1))`
- **計測前後の負荷（`uptime`）**: 開始前 `13.94 57.55 74.92` → 終了後 `11.80 37.27 63.09`
- **生データ保存先**: `target/perf/PX07-ticket-compiler`

| ビルド | 形式 | 呼び出し 1 回あたりの命令数 | 起票時の値 | 1 バイトあたりの命令数 | 起票時の値 |
| --- | --- | ---: | ---: | ---: | ---: |
| 既定（自動 ThinLTO） | `fp` | 305.6 | 305.2 | 27.02 | 27.02 |
| 既定（自動 ThinLTO） | `imp` | 37.4 | 36.7 | 23.02 | 23.03 |
| `--lto full` | `fp` | 303.9 | 299.1 | 27.02 | 27.20 |
| `--lto full` | `imp` | 37.8 | 34.4 | 23.01 | 23.01 |

| スイート・実装 | ビルド | 1 サンプルあたりの命令数 | 起票時の値 | 1 サンプルあたりの `free(NULL)` | 1 サンプルあたりの RSS の増分 |
| --- | --- | ---: | ---: | ---: | ---: |
| `deflate` `tsuzuri` | 既定 | 113.51 M | 113.46 M | 0 | 0.00 MiB |
| `deflate` `tsuzuri` | `--lto full` | 116.79 M | 116.75 M | 0 | 0.00 MiB |
| `deflate` `tsuzuri_fp` | 既定 | 162.86 M | 162.88 M | 362,687 | 0.45 MiB |
| `deflate` `tsuzuri_fp` | `--lto full` | 153.26 M | 153.22 M | 9 | 0.38 MiB |
| `regex` `tsuzuri` | 既定 | 31.55 M | 31.45 M | 0 | 0.00 MiB |
| `regex` `tsuzuri` | `--lto full` | 31.66 M | 31.60 M | 0 | 0.00 MiB |
| `regex` `tsuzuri_fp` | 既定 | 95.81 M | 95.86 M | 1,867,766 | 1.11 MiB |
| `regex` `tsuzuri_fp` | `--lto full` | 66.92 M | 66.83 M | 13 | 1.08 MiB |
| `dijkstra` `tsuzuri` | 既定 | 79.63 M | 79.56 M | 0 | 0.01 MiB |
| `dijkstra` `tsuzuri` | `--lto full` | 74.92 M | 74.88 M | 0 | 0.00 MiB |
| `dijkstra` `tsuzuri_fp` | 既定 | 129.77 M | 129.71 M | 3 | 1.43 MiB |
| `dijkstra` `tsuzuri_fp` | `--lto full` | 126.41 M | 126.30 M | 0 | 1.41 MiB |

| スイート・実装 | `--emit llvm` の行数 | `call void @tz.free(` | `zeroinitializer, ptr` |
| --- | ---: | ---: | ---: |
| `deflate` `tsuzuri` | 58,850 | 326 | 492 |
| `deflate` `tsuzuri_fp` | 70,996 | 941 | 1,451 |
| `regex` `tsuzuri` | 69,152 | 772 | 1,020 |
| `regex` `tsuzuri_fp` | 116,362 | 5,352 | 4,747 |
| `dijkstra` `tsuzuri` | 56,645 | 399 | 659 |
| `dijkstra` `tsuzuri_fp` | 67,796 | 1,070 | 1,317 |

「起票時の値」は、同じコンパイラを 2026-12-17 に作業用のスクリプトで 1 回測った値です（負荷平均 30〜60）。`free(NULL)` の回数と IR の個数は、起票時の値と一致しました。Wave 6 の後（after）の値と、前後の比較は、「ビルド時間の計測条件」の節にある Wave 6 の記録に載せています。

### 関数型実装の確保箇所と関数別の内訳（PX10）

`benchmarks/run-handoff.mjs --profile` は、`benchmarks/algorithm` の 3 スイート（`deflate`・`regex`・`dijkstra`）の関数型実装 `tsuzuri_fp` について、ヒープを確保する関数と、実行時間を使う関数を集計します。`--profile` を指定すると、`handoff` と `algorithm` の計測は実行されず、記録（`--metrics`）も書かれません。ビルドには `--lto` の最初の構成（既定は自動 ThinLTO）を使います。

- **確保箇所**: `--allocator system` でビルドした実行ファイルに `benchmarks/handoff/alloc_probe.c` を読み込ませて、C ライブラリの `malloc`・`calloc`・`realloc` の呼び出しを、戻り先のアドレスごとに数えます。`bench` の 10 サンプルの実行と 30 サンプルの実行の差を 20 で割り、`nm -n` のシンボル表でアドレスを関数にまとめます。1 サンプルあたり 1 回未満の呼び出し箇所は数えません（`bench` は計測した時間を整形して出力し、その確保の回数は時間の桁数によって実行ごとに変わるためです）。`realloc` は、新しいサイズの確保 1 回として数えます。プログラムのコードの外（C ライブラリ、動的リンカ）からの呼び出しは、1 行にまとめます。
- **関数別の内訳**: 既定のアロケータでビルドした実行ファイルの `bench` を、ホストのプロファイラで調べます。macOS は `sample` で、起動の 0.5 秒後から 2 秒間、1 ms ごとにスタックを読み、スタックの先頭にあった関数の割合を求めます（`sample` は、標本が 5 個以上の関数だけを報告します）。Linux は `perf record -e instructions:u` で 30 サンプルの実行を記録し、`perf report` のユーザーモードの命令数の割合を使います。

| ホスト | 確保箇所 | 関数別の内訳 |
| --- | --- | --- |
| macOS | `DYLD_INSERT_LIBRARIES` でプローブを読み込む | `sample`（スタックの標本の割合） |
| Linux（glibc） | `LD_PRELOAD` でプローブを読み込む | `perf record`・`perf report`（命令数の割合）。`perf` を使えないときは「測れない」と表示する |
| Windows | 測れない | 測れない |

測れない項目があっても、ランナーは理由を表示して、終了コード 0 で終わります。

```sh
node benchmarks/run-handoff.mjs target/release/tsuzuri --profile              # 既定のビルド（自動 ThinLTO）
node benchmarks/run-handoff.mjs target/release/tsuzuri --profile --lto full   # --lto full のビルド
```

`--allocator system` のビルドは、プログラムが要求した確保をすべて C ライブラリへ渡します。既定のアロケータは、小さいブロックをランタイムのプールから渡すので、C ライブラリに届く確保はこれより少なくなります（`deflate` の `tsuzuri_fp` では、1 サンプルあたり約 177 回・4.66 MB）。確保箇所の表は、プログラムが要求した確保の内訳として読みます。

次の表は、`PW33-after` の記録と同じコンパイラの結果です。

- **計測日**: `2026-12-31`（Apple M3 / 8 cores / macOS 27.2.1、`cpu_mode: generic`）
- **コンパイラ**: `tsuzuri 2026.12.30+stable.2`（`main` の `bc6d547fc664` からビルドした release ビルド、SHA-256 `fb3289410c80d9d37b14b814a3cb9fe3a7cbbde028af2bcafd0706ad629e0971`）
- **ビルド**: `-O3 --cpu generic --no-kg`（自動 ThinLTO）。`tsuzuri toolchain info` は `distribution: none`、`TSUZURI_CLANG: /usr/bin/clang (Apple clang version 21.0.0 (clang-2100.5.3.3))`
- **ハーネス**: PX10 のランナー（`--profile`）
- **計測前後の負荷（`uptime`）**: 開始前 `64.85 47.29 45.22` → 終了後 `54.74 46.56 45.03`（同じ計測機で、ほかの作業ツリーのビルドとテストが動いていました）
- **試行**: 確保回数と確保バイト数は、4 回の実行で同じ値でした。スタックの割合は実行ごとに数ポイント変わり、下の表は 4 回目の値です
- **生データ保存先**: `target/perf/PW33-after/profile.log`

| スイート・実装 | 確保する関数 | 確保の呼び出し箇所 | 1 サンプルあたりの確保回数 | 1 サンプルあたりの確保バイト数 |
| --- | --- | ---: | ---: | ---: |
| `deflate` `tsuzuri_fp` | `tz.fn.Deflate.pop_min_tree` | 4 | 30,884 | 1,565,640 |
| `deflate` `tsuzuri_fp` | `tz.fn.Deflate.build_huffman_codes` | 8 | 21,154 | 1,447,448 |
| `deflate` `tsuzuri_fp` | `tz.fn.Deflate.build_decode_table` | 4 | 104 | 1,147,520 |
| `deflate` `tsuzuri_fp` | `tz.fn.Deflate.emit_block` | 3 | 96 | 174,081 |
| `deflate` `tsuzuri_fp` | `tz.fn.Deflate.decompress_blocks` | 2 | 18 | 2,999 |
| `deflate` `tsuzuri_fp` | `tz.fn.Deflate.compress_default_with` | 1 | 1 | 1,048,992 |
| `deflate` `tsuzuri_fp` | `tz.fn.Deflate.compress_fast_with` | 1 | 1 | 1,048,992 |
| `deflate` `tsuzuri_fp` | `tz.fn.Main.main` | 1 | 1 | 1,048,576 |
| `deflate` `tsuzuri_fp` | 合計（8 関数） | 24 | 52,259 | 7,484,248 |
| `regex` `tsuzuri_fp` | `tz.fn.RegexEngine.dfa_compile_step_on` | 4 | 454 | 165,276 |
| `regex` `tsuzuri_fp` | `tz.clone.val.RegexEngine.CompiledRegex` | 17 | 42 | 216,845 |
| `regex` `tsuzuri_fp` | `tz.fn.RegexEngine.seed_rev_dfa` | 3 | 3 | 776 |
| `regex` `tsuzuri_fp` | `tz.fn.RegexEngine.seed_fwd_dfa` | 3 | 3 | 772 |
| `regex` `tsuzuri_fp` | `tz.apply.$lambda.h6ac6fa0e4c2af07d.1` | 1 | 2 | 640 |
| `regex` `tsuzuri_fp` | `tz.apply.$lambda.h4c91d8e652cef9f0.1` | 1 | 1 | 320 |
| `regex` `tsuzuri_fp` | 合計（6 関数） | 29 | 505 | 384,629 |
| `dijkstra` `tsuzuri_fp` | `tz.fn.Dijkstra.run_bidir_indices_with` | 8 | 821 | 66,956 |
| `dijkstra` `tsuzuri_fp` | `tz.fn.Dijkstra.run_sssp_indices_with` | 2 | 86 | 6,584 |
| `dijkstra` `tsuzuri_fp` | `tz.fn.Dijkstra.build_graph` | 11 | 11 | 1,820,096 |
| `dijkstra` `tsuzuri_fp` | `tz.fn.HashMap.empty_slots` | 1 | 1 | 524,288 |
| `dijkstra` `tsuzuri_fp` | 合計（4 関数） | 22 | 919 | 2,417,924 |

| スイート・実装 | スタックの先頭の関数 | 割合 |
| --- | --- | ---: |
| `deflate` `tsuzuri_fp` | `tz.fn.Deflate.compress_fast_with` | 53.9% |
| `deflate` `tsuzuri_fp` | `tz.fn.Deflate.emit_block` | 31.2% |
| `deflate` `tsuzuri_fp` | `tz.fn.Deflate.build_huffman_codes` | 5.8% |
| `deflate` `tsuzuri_fp` | `tz.fn.Deflate.pop_min_tree` | 5.2% |
| `deflate` `tsuzuri_fp` | `tz.drop.rec.Deflate.HuffTree` | 1.1% |
| `deflate` `tsuzuri_fp` | `tz.rt.tsuzuri_small_free` | 1.0% |
| `deflate` `tsuzuri_fp` | `tz.drop.rec.Deflate.HuffList` | 0.6% |
| `deflate` `tsuzuri_fp` | `tz.fn.Deflate.collect_bl_counts` | 0.6% |
| `regex` `tsuzuri_fp` | `tz.specialized.h3edc62e92b4f9443` | 40.2% |
| `regex` `tsuzuri_fp` | `tz.specialized.hbdaad1b1c8d46c7b` | 38.8% |
| `regex` `tsuzuri_fp` | `_platform_memcmp` | 8.5% |
| `regex` `tsuzuri_fp` | `tz.fn.RegexEngine.check_cand_bits` | 8.0% |
| `regex` `tsuzuri_fp` | `tz.fn.RegexEngine.find_at` | 2.3% |
| `regex` `tsuzuri_fp` | `DYLD-STUB$memcmp` | 1.3% |
| `regex` `tsuzuri_fp` | `tz.fn.RegexEngine.scan_stats_with` | 0.4% |
| `dijkstra` `tsuzuri_fp` | `tz.fn.Dijkstra.build_graph` | 49.5% |
| `dijkstra` `tsuzuri_fp` | `tz.fn.HashMap.probe_parts.$mono.h69fcf015163ff62b` | 16.7% |
| `dijkstra` `tsuzuri_fp` | `tz.fn.Dijkstra.intern_node` | 14.6% |
| `dijkstra` `tsuzuri_fp` | `tz.fn.Dijkstra.parse_dist100` | 10.0% |
| `dijkstra` `tsuzuri_fp` | `tz.fn.$builtin.Bytes.find_from` | 4.2% |
| `dijkstra` `tsuzuri_fp` | `tz.builtin.Bytes.find` | 2.5% |
| `dijkstra` `tsuzuri_fp` | `tz.rt.tsuzuri_small_free` | 2.1% |

`deflate` の確保回数の 99.6% は、`pop_min_tree` と `build_huffman_codes` にあります。この 2 つの関数がスタックの先頭にある割合は、合わせて 11.0% です。`regex` の確保する関数は、スタックの先頭の表に現れません。`dijkstra` は、確保バイト数の 75% を占める `build_graph` が、スタックの先頭の 49.5% も占めます。

### 書き方の対のベンチマーク（PX08・PX09）

`benchmarks/run-styles.mjs` は、同じ計算を命令型と関数型で書いたときの差を測るランナーです。Tsuzuri だけを測ります。`benchmarks/styles` の 19 プログラムに 74 グループがあり、各グループは命令型の基準 1 つと関数型の書き方（ランナーの表では「変種」。合計 181）で構成されます。プログラムは引数 `MODE N REPS` を取り、`MODE` が選んだ書き方で `N` 要素の計算を `REPS` 回繰り返して、チェックサムを出力します。関数型の書き方のチェックサムが基準と一致しないとき、ランナーはエラーで終了します。スタックオーバーフローなどで完走しない書き方は、エラーにならず、結果として記録されます。

| 指標 | 求め方 |
| --- | --- |
| 命令/要素 | 実行命令数（PX07 の節の表の方法）から、入力を作るだけのモードの命令数を引き、走査した要素数で割った値。`--samples` 回（既定は 9）の中央値 |
| 比 | 同じビルド条件の基準に対する命令数の比。基準の命令数が、入力を作るモードの命令数の幅以下のときは「ノイズ以下」と表示する |
| 最大 RSS | `/usr/bin/time` が報告する最大 RSS の中央値 |
| 解放/反復 | `-O3 --allocator system` の実行ファイルが C ライブラリの `free` を null 以外のポインタで呼んだ回数（`benchmarks/handoff/free_probe.c`）から、入力を作るモードの回数を引き、反復の回数で割った値。Windows は数え方が違う（「ホストごとに測れる指標」） |
| 時間（`--time`） | 下の「実行時間の測り方」で求めた ns/要素と、基準に対する比 |
| ベクトルのループ（`--check-simd`） | 下の「融合したループのベクトル命令の検査」で数えた、関数のループの数と、ベクトル命令で計算するループの数 |

ビルド条件は 6 つあります。どの条件も、`build --cpu generic --no-kg` に下の表のオプションを足してビルドします。

| 条件 | オプション | 指定 | 測る指標 |
| --- | --- | --- | --- |
| `O3` | `-O3` | `--opt O3` または `--opt both`（既定） | 命令数、最大 RSS、解放、時間 |
| `O0` | `-O0` | `--opt O0` または `--opt both`（既定） | 命令数、最大 RSS、時間 |
| `trapinfo` | `-O3 --trap-info`（`tsuzuri run` の既定） | `--profiles trapinfo` | 命令数、最大 RSS |
| `debug` | `-O3 -g` | `--profiles debug` | 命令数、最大 RSS |
| `ltofull` | `-O3 --lto full` | `--profiles ltofull` | 命令数、最大 RSS |
| `ltothin` | `-O3 --lto thin` | `--profiles ltothin` | 命令数、最大 RSS |

- `--profiles` の条件は `O3` の値と比べるので、`--opt O0` とは同時に指定できません。要約の `ratio` は同じ条件の基準に対する比、`ratio_to_plain_reference` は `O3` の基準に対する比です。
- `list-scaling`（長さに対する増え方）と `budget-*`（特殊化の上限）は、`O3` と `O0` の命令数だけを測ります。`--profiles` と `--time` の対象は、この 4 グループを除く 70 グループ、関数型の書き方 174 個です。
- PX09 で足した 48 グループは、`-O0` の要素数を `-O3` の 1/4 にします。PX08 の 26 グループの要素数は、どちらも 1,000,000 です。
- `format-fold`・`push-append`・`fuse-prefix`・`fuse-pick` は、要素数 N と 2N の 2 通りで測ります。要約の `per_visit_growth` は、2N の 1 要素あたり（`fuse-prefix` と `fuse-pick` は 1 反復あたり）の値を N の値で割った比です。計算量が要素数に比例する書き方では約 1、要素数の 2 乗に比例する書き方では約 2 になります。

#### 実行時間の測り方（`--time`）

`--time` は、`O3` と `O0` の実行ファイルで、各書き方の実行時間を測ります。

1. 反復 1 回で実行し、出力したチェックサムを基準と照合する。
2. 反復の回数を 4 倍ずつ増やし、入力を作るモードの時間を引いた時間が 40 ms 以上になる回数を探す。その値から、約 300 ms かかる回数を求める。
3. 求めた回数で `--samples` 回実行し、中央値から、入力を作るモードの中央値を引く。この値を反復の回数と要素数で割って、ns/要素にする。

反復の回数は書き方ごとに違うので、手順 3 の出力は照合しません。`--quick` では、回数を探さず、命令数と同じ回数で測ります。

#### 独立した 3 回の試行の集計（`--merge`）

記録の規約 4 の比較は、`--json` または `--metrics` が書いた要約を 3 つ以上 `--merge` に渡して作ります。試行ごとの中央値の最小〜最大を書き方ごとに求め、基準の幅と重なる書き方を「同等」、重ならない書き方を比の幅で表示します。ビルド条件と指標ごとの分布（基準より速い、同等、1.05〜2 倍、2〜10 倍、10〜100 倍、100 倍以上、完走しない）と幾何平均も表示します。幾何平均は、「同等」を 1、ほかを比の最小と最大の幾何平均として、完走した書き方で求めます。対象の書き方は、性能差が出る書き方を集めたものです。幾何平均を、一般のプログラムの平均の速度差として使いません。

```sh
node benchmarks/run-styles.mjs target/release/tsuzuri --metrics target/perf/<run_id>                 # O3 と O0 の命令数・最大 RSS・解放を測り、記録を書く
node benchmarks/run-styles.mjs target/release/tsuzuri --samples 3 --time --profiles trapinfo,debug,ltofull,ltothin --json target/perf/<run_id>/trial-1.json   # 6 条件の命令数と、O3・O0 の時間を測る（1 試行）
node benchmarks/run-styles.mjs --merge target/perf/<run_id>/trial-1.json target/perf/<run_id>/trial-2.json target/perf/<run_id>/trial-3.json --json target/perf/<run_id>/merged.json   # 3 試行を集計する
node benchmarks/run-styles.mjs target/release/tsuzuri --only max,fuse-pick --opt O3                  # グループと最適化水準を選ぶ
```

`--metrics` は、`O3` と `O0` の記録を `styles.jsonl` に、`--profiles` の条件の記録を `styles-<条件>.jsonl` に、要約を `styles-summary.json` に書きます。記録の `workload` はグループ名、`variant` は書き方の名前です。2N の記録は、`workload` が `<グループ>-x2` になります。`instructions` と `peak_rss` の `size` は走査した要素数、`wall_time` の `size` は要素数 N で、`wall_time` の標本は反復 1 回あたりの ms です。`--samples` が 9 未満の実行は、`--quick` を除いて、記録を書けません（要約は `--json` で書けます）。

#### ホストごとに測れる指標（PX10）

要約（`--json`）と記録（`--metrics`）の形式は、どのホストでも同じです。ホストが測れない指標は、要約では `null`、表では「測れない」または `-` になります。測れない指標があっても、ランナーは残りの指標を出力して、終了コード 0 で終わります。

| ホスト | 命令/要素・比 | 最大 RSS | 解放/反復（要約の `frees`） | 時間（`--time`） | `--check-simd` |
| --- | --- | --- | --- | --- | --- |
| macOS | `/usr/bin/time -l` | `/usr/bin/time -l` | `free_probe.c` を読み込む（`measured`） | 測る | 検査する |
| Linux | `perf stat`。使えないときは `null` | GNU `time -v`。ないときは `null` | `free_probe.c` を読み込む（`measured`） | 測る | 検査する |
| Windows | `null` | `null` | 計数アロケータの解放回数（`counting`） | 測る | 検査する |

Windows では、共有ライブラリを実行ファイルへ読み込ませて `free` を数える方法が使えません。代わりに、`--allocator counting` でビルドした実行ファイルへ `benchmarks/handoff/alloc_stats.c` をリンクし、計数アロケータが数えた解放回数（`tsuzuri_alloc_stats`）を終了時に出力させます。`measured` はシステムのアロケータのビルドの値、`counting` は計数アロケータのビルドの値なので、2 つの値は直接比べません。macOS で両方を測ると、`--quick` の実行で、70 グループの基準と書き方 244 個のうち 8 個の値が違い、どれも `counting` のほうが大きい値でした（例: `callback/read-callback` は `measured` が 0、`counting` が 1 反復あたり 1,000）。システムのアロケータのビルドでは LLVM が `malloc` と `free` の組を取り除けることが原因と考えられますが、IR では確認していません。

#### 融合したループのベクトル命令の検査（`--check-simd`、PX10）

`--check-simd` は、融合したパイプラインのループがベクトル命令になるかを、命令セットごとに検査します。対象は、整数の配列を 1 回走査する 10 グループ（`reduce`・`dot`・`build`・`count`・`max`・`fuse-for`・`fuse-len`・`fuse-three`・`fuse-init`・`fuse-build`）の基準と、関数型の書き方 26 個です。`benchmarks/styles/cases.mjs` の `kernel` に、書き方ごとのループを持つ関数の名前があります。`--opt` には `O3` が必要です。

1. プログラムを `build -O3 --cpu generic --no-kg --allocator small --emit llvm` で LLVM IR にする。
2. その IR を、下の表のオプションごとに `clang -O3 -S` でアセンブリにする。`-mllvm -force-attribute=tz.fn.Main.<関数>:noinline` を付けて、検査する関数が呼び出し元へインライン展開されないようにする。
3. `benchmarks/assembly.mjs` の `functionLines` で関数の本体を取り出し、`vectorLoops` でループを数える。ループは、ラベルから、そのラベルへ戻る最後の分岐までの範囲とする（WebAssembly は `loop` から `end_loop` まで）。ベクトルレジスタの複数のレーンで演算する命令が 1 つ以上あるループを「ベクトルのループ」と数える。ベクトルレジスタの移動・ロード・ストア・定数の設定と、スカラの値のために使われるベクトル命令（AArch64 の `cnt.8b`・`uaddlv.8b` によるビット数の計算、x86 の同じレジスタ同士の `pxor` と `xorps`・`andps` など）は数えない。
4. 基準に「ベクトルのループ」があり、関数型の書き方に 1 つもない命令セットを、その書き方の「スカラ落ち」として記録する。

| 命令セット | `clang` のオプション |
| --- | --- |
| `neon` | `--target=arm64-apple-macos14` |
| `sse2` | `--target=x86_64-unknown-linux-gnu` |
| `avx2` | `--target=x86_64-unknown-linux-gnu -mavx2` |
| `simd128` | `--target=wasm64 -msimd128` |

要約の各書き方の `simd` は、命令セットごとの `loops`（ループの数）と `vector_loops`（ベクトルのループの数）です。`simd_fallback` は「スカラ落ち」の命令セットの配列です。`TSUZURI_CLANG` の Clang がターゲットのバックエンドを持たないときは、その命令セットの値が `status`（Clang のエラーの 1 行目）になり、ランナーは終了コード 0 で終わります。

検査には次の制約があります。

- 検査するのは実行ファイルの逆アセンブルではなく、同じ IR から作ったアセンブリです。実行ファイルでは、検査する関数が呼び出し元へインライン展開されて、呼び出し元のループと区別できないためです。`simd128` は、64 ビットのホスト用の IR を `wasm64` 向けにコンパイルします（`benchmarks/styles` のプログラムは `Env.args` を使うので、`--target wasm32 --emit llvm` ではビルドできません）。
- 「スカラ落ち」は、基準が「ベクトルのループ」を持つ命令セットだけで判定します。基準がベクトル化されない組み合わせ（下の表の `reduce` の全命令セット、`max` の `neon`・`sse2` など）では、変更の前後の要約の `vector_loops` を比べます。
- 検査するのはベクトル命令の有無で、速度ではありません。速度は、命令/要素と `--time` で比べます。

```sh
node benchmarks/run-styles.mjs target/release/tsuzuri --quick --no-frees --opt O3 --check-simd --only reduce,dot,build,count,max,fuse-for,fuse-len,fuse-three,fuse-init,fuse-build --json target/perf/<run_id>/simd.json
```

次の表は、`main` の `bc6d547fc664` のコンパイラ（下の `PW33-after` の記録と同じコンパイラ、同じ Apple clang 21.0.0）の結果で、「ベクトルのループの数/ループの数」を示します。結果は入力の要素数に依存しません。Clang が違うと、ループの数とベクトル化の結果が変わります。Homebrew の clang 21.1.8 で同じ検査をすると、「スカラ落ち」の列は全行で同じになり、4 行（`build/map-mapi`・`fuse-three/three-maps`・`fuse-init/imp`・`fuse-init/new-sum`）の数が変わりました。生データは `target/perf/PW33-after/simd.json` にあります。

| グループ | 書き方 | `neon` | `sse2` | `avx2` | `simd128` | スカラ落ち |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| reduce | `imp-for` | 0/1 | 0/1 | 0/1 | 0/1 | 基準 |
| reduce | `pipeline-fold` | 0/2 | 0/1 | 2/3 | 1/2 | なし |
| reduce | `pipeline-sum` | 0/2 | 0/1 | 2/3 | 1/2 | なし |
| reduce | `let-callbacks` | 0/2 | 0/1 | 2/3 | 1/2 | なし |
| reduce | `compose` | 0/2 | 0/1 | 2/3 | 1/2 | なし |
| reduce | `iter-chain` | 0/3 | 0/2 | 3/4 | 1/2 | なし |
| reduce | `iter-slice-chain` | 0/2 | 0/1 | 2/3 | 1/2 | なし |
| dot | `imp-dot` | 0/3 | 1/2 | 1/2 | 1/2 | 基準 |
| dot | `fold2` | 0/2 | 1/3 | 2/4 | 1/2 | なし |
| dot | `map2-sum` | 0/2 | 1/3 | 2/4 | 1/2 | なし |
| dot | `zip-fold` | 0/2 | 1/3 | 2/4 | 1/2 | なし |
| build | `imp-build` | 0/2 | 1/2 | 2/3 | 1/2 | 基準 |
| build | `mapi` | 0/2 | 2/4 | 2/5 | 1/3 | なし |
| build | `init` | 0/2 | 2/4 | 2/5 | 1/3 | なし |
| build | `map-mapi` | 0/6 | 2/6 | 2/5 | 1/2 | なし |
| count | `imp-count` | 1/2 | 0/1 | 2/4 | 1/2 | 基準 |
| count | `map-count` | 1/2 | 0/1 | 2/4 | 1/2 | なし |
| max | `imp-max` | 0/2 | 0/4 | 2/3 | 1/2 | 基準 |
| max | `map-max` | 0/1 | 0/2 | 0/2 | 0/1 | `avx2`・`simd128` |
| max | `map-fold-max` | 0/2 | 0/4 | 2/3 | 1/2 | なし |
| fuse-for | `imp` | 0/2 | 1/3 | 2/4 | 1/2 | 基準 |
| fuse-for | `for-call` | 2/4 | 3/6 | 4/8 | 2/5 | なし |
| fuse-for | `acc-first` | 2/4 | 3/6 | 4/8 | 2/5 | なし |
| fuse-for | `let-first` | 0/2 | 1/3 | 2/4 | 1/2 | なし |
| fuse-len | `imp` | 1/2 | 1/3 | 2/4 | 1/2 | 基準 |
| fuse-len | `filter-len` | 0/2 | 0/2 | 0/2 | 0/1 | `neon`・`sse2`・`avx2`・`simd128` |
| fuse-len | `count` | 1/2 | 1/3 | 2/4 | 1/2 | なし |
| fuse-len | `iter-count` | 0/1 | 0/1 | 0/1 | 0/1 | `neon`・`sse2`・`avx2`・`simd128` |
| fuse-three | `imp` | 0/2 | 1/2 | 2/3 | 1/2 | 基準 |
| fuse-three | `three-maps` | 3/9 | 4/11 | 5/11 | 2/5 | なし |
| fuse-init | `imp` | 1/2 | 1/2 | 2/3 | 1/2 | 基準 |
| fuse-init | `init-sum` | 2/5 | 3/5 | 4/7 | 2/4 | なし |
| fuse-init | `new-sum` | 1/2 | 1/2 | 2/3 | 1/2 | なし |
| fuse-build | `imp` | 0/2 | 1/2 | 2/3 | 1/2 | 基準 |
| fuse-build | `iter-to-array` | 0/3 | 0/1 | 0/1 | 0/1 | `sse2`・`avx2`・`simd128` |
| fuse-build | `map` | 0/3 | 2/4 | 2/5 | 1/3 | なし |

- `max/map-max`（`Array.map |> Array.max`）は、融合して 1 つのループになりますが、`avx2` と `simd128` でベクトル化されません。同じ計算を `Array.fold` で書いた `max/map-fold-max` と、命令型の基準は、ベクトル化されます。
- `fuse-len/filter-len`（`Array.filter |> Array.len`）、`fuse-len/iter-count`、`fuse-build/iter-to-array`（`Iter.map |> Iter.to_array`）は、基準がベクトル化される命令セットのすべてで、スカラのループになります。
- `neon` では、`x * 3 + 1` の総和や写像を行う基準（`fuse-for`・`fuse-build`・`reduce` など）が「ベクトルのループ」になりません。`fuse-for` の基準のアセンブリは、ベクトルレジスタを使わず、4 要素分のスカラ命令を並べたループです。この組み合わせは「スカラ落ち」の判定の対象になりません。

#### 1% 未満の改善の採否基準（PX09）

同じ実行ファイルを測り直したときの独立した 3 回の試行の幅は、実行時間で 1〜3%、命令数で約 0.1% です（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) の FP-N04。242 項目の中央値は、時間が 1.27%、命令数が 0.11%）。このため、効果が 1% 未満の改善は、記録の規約 4 の時間の比較では「同等」になります。効果が 1% 未満の改善は、次の 3 つをすべて満たすときに採用します。

1. 対象の書き方の命令/要素が、独立した 3 回の試行の幅で減っている（変更後の最大が、変更前の最小より小さい）。対象の関数の最適化後の IR または逆アセンブルの差分で、命令が減った理由を確認する。
2. `benchmarks/run-styles.mjs` のほかの書き方と、`benchmarks/run-handoff.mjs --suite algorithm` の 1 サンプルあたりの命令数が、3 回の試行の幅で増えていない。
3. 実行ファイルのサイズ（`executable_bytes`）とビルド時間（`benchmarks/run-build.mjs`）が、3 回の試行の幅で増えていない。

時間の比較が「同等」であることは、不採用の理由にしません。命令数が減っても時間が 3 回の試行の幅で増えた変更は、採用しません。前後の値は、同じ計測機（規約 8）と同じ Clang（規約 9）で測ります。

### 実行ファイルと同じ条件の LLVM IR を調べる手順（GE20）

`tsuzuri build --emit llvm` の IR は、オプションを足さないと、実行ファイルのビルドとアロケータと LTO の単位が異なります（条件の表は [`_docs/architecture.md`](architecture.md#--emit-llvm-と実行ファイルで異なるアロケータと-lto-の条件ge20)）。確保と解放の経路や、関数をまたぐインライン展開を IR で調べるときは、次の手順で条件をそろえます。

1. `--allocator small` を付けて IR を出力する。付けない IR はシステムのアロケータを使い、実行ファイルが確保に使う `@tz.alloc.fast` の定義と呼び出しを含まない。

   ```sh
   tsuzuri build <project> -O3 --cpu generic --no-kg --emit llvm --allocator small -o target/perf/<run_id>/app.ll
   grep -c 'call .*@tz.alloc.fast' target/perf/<run_id>/app.ll
   ```

2. 実行ファイルが 1 つのモジュールでビルドされるかを、`TSUZURI_TIME_PASSES=1` の出力で確かめる。stderr の最後の JSON の `phases` に `split` と `units` があれば、自動 ThinLTO（`-O2`・`-O3` で、未使用の関数を除いた IR が 192 KiB 以上）で複数のモジュールに分けてビルドされている。

   ```sh
   TSUZURI_TIME_PASSES=1 tsuzuri build <project> -O3 --cpu generic --no-kg -o target/perf/<run_id>/app
   ```

3. 自動 ThinLTO でビルドされるプログラムでは、手順 1 の IR（分割する前の 1 つのモジュール）に対応するのは `--lto full` の実行ファイルである。既定のビルドの機械語を調べるときは、実行ファイルを逆アセンブルする。
4. 最適化後のコードは、手順 1 の IR を `clang -O3 -S` でアセンブリにして調べる（「融合したループのベクトル命令の検査」の手順 2）。

開発構成（`distribution: none`、Apple clang 21.0.0）では、`benchmarks/styles/lists` の出力に `split` と `units` があり、`examples/hello` の出力にはありません。`benchmarks/styles/lists` の IR は、`--allocator small` を付けたときだけ `@tz.alloc.fast` の呼び出しを含みます。

### Wave 7（`PW07`）再計測の記録（`PW07-before` → `PW07-after`）

- **計測日**: `2026-12-20`〜`2026-12-21`（9 サンプル中央値、Apple M3 / 8 cores / macOS 27.2.1、`cpu_mode: generic`）
- **コンパイラ（before）**: `tsuzuri 2026.12.14+stable.1`（SHA-256 `35bae32513ec95684527481c104f2a116e6e1850c58fd0a9f709ef74671eeab7`、`cdc08e95`、`dirty: false`、`target/perf/PW07-before`）
- **コンパイラ（after）**: `tsuzuri 2026.12.14+stable.1`（Train 3 プレビュー木 `eb8a330b`、`styles`/`algorithm`/`apps` は SHA-256 `1e19d4c1583c2422df08809908f7a736bf114ed2a165897ba29c9c17ad0ad30d`、`build` 再計測 `build-lazy-fusion` は遅延初期化追加後の `4020adf75f1ed9a2550d85698d3300bd5e11141090f2207119d7b5f0febef5e8`、`dirty: true`）
- **ツールチェーン**: `styles`/`algorithm`/`build` は Homebrew clang 23.1.7、`apps` は `TSUZURI_CLANG=/usr/bin/clang`（Apple clang 21.0.0。[GA61](../_features/_completed/GA61-run-apps-strict-float-ir-llvm23-vector-fdiv.md)）
- **生データ保存先**: `target/perf/PW07-before`・`target/perf/PW07-after`（および `target/perf/PW07-after/build-lazy-fusion`）

#### `benchmarks/run-styles.mjs`（`-O3` 命令/要素・比・解放/反復）

| グループ / 変種 | Before `-O3`（比 / 解放） | After `-O3`（比 / 解放） | 備考 |
| --- | ---: | ---: | --- |
| `reduce/pipeline-sum` | 10.92（1.56 / 4） | **6.00（0.86 / 0）** | PR71 単一法則融合 |
| `reduce/let-callbacks` | 13.36（1.91 / 4） | **6.00（0.86 / 0）** | PR70 + PR71 |
| `reduce/compose` | 16.36（2.34 / 4） | **6.00（0.86 / 0）** | PR70 + PR71 |
| `reduce/iter-chain` | 11.50（1.64 / 0） | **6.00（0.86 / 0）** | PR71 `__step` + PR72 |
| `reduce/iter-slice-chain` | 9.00（1.29 / 0） | **6.00（0.86 / 0）** | PR71 `__step` |
| `dot/map2-sum` | 6.79（1.70 / 1） | **4.00（1.00 / 0）** | PR71 |
| `dot/zip-fold` | 5.83（1.46 / 1） | **4.00（1.00 / 0）** | PR71 |
| `build/map-mapi` | 5.71（1.11 / 2） | **4.67（0.91 / 1）** | PR71 |
| `filter-build/filter-map` | 10.35（1.45 / 4） | **7.77（1.10 / 3）** | PR71 |
| `scan/scan` | 9.73（2.28 / 4） | **4.66（1.09 / 1）** | PR71 `Vec.__push_within` |
| `count/map-count` | 9.17（1.53 / 1） | **6.00（1.00 / 0）** | PR71 |
| `grid/mapir-mapi-sum` | 1.67 倍 | **4.02（1.00 / 0）** | PR71 |
| `option-chain/{maybe-bind,maybe-ce,user-bind,user-map-bind}` | 1.45〜2.14 倍 | **9.13（1.12 / 0）** | `maybe-match` と同一（PR67・PR70） |
| `state-builder/state-ce` | 18.86 倍（PR70 起票時） | **5.25（1.00 / 0）** | PR70 |
| `closures/compose` | 1.00 倍 | **4.00（1.00 / 0）** | PR70 |
| `dispatch/rec` | 1.00 倍 | **6.50（1.00 / 0）** | PR69 |
| `budget-{last,deep}/last` | – | **8.00 / 8.02（1.00 / 0）** | PR73 |
| `seq/seq-map-filter` | 27.08 倍（2,000,003） | **155.01（22.14 / 3）** | PR71 Phase 4 案 C（`Seq.__state`、確保定数 3 回） |
| `max/map-max` | 9.33（1.55 / 1） | 16.00（2.67 / 0） | 融合済みだが `Array.max` 内の `Maybe` 分岐が残る（`map-fold-max` は `6.00 / 1.00`） |
| `list-reduce/pipeline` | – | 14.67（2.10 / 5） | Step 13（S8/D9/A31）で組み込み `List.map` を維持 |
| `list-map/map-fold` | – | 7.29（1.46 / 1） | 同上 |
| `list-map/mapi-fold` | – | 26.68（5.33 / 262） | `of_vec` が `List.fold` 前に連結リストを構築 |
| `list-scaling (N=1M)/ref-pattern` | trap | trap（stack overflow） | `ListTail` ビューは PR69 規則 6 対象外 |

`reduce/user-fold-rec` は `-O0` でスタックオーバーフローしていた状態から `-O0` 比 `2.50` で完走しました。

#### `benchmarks/algorithm`（3 種目幾何平均、ms）・`apps`・`build`

- `algorithm`:
  - `deflate`: `Tsuzuri` `1.889 → 1.846 ms`、`Tsuzuri (FP)` `2.431 → 2.403 ms`
  - `regex`: `Tsuzuri` `0.994 → 0.955 ms`、`Tsuzuri (FP)` `1.106 → 1.116 ms`（`-O3` ビルド `1071.9 → 979.4 ms`）
  - `dijkstra`: `Tsuzuri` `2.840 → 2.941 ms`、`Tsuzuri (FP)` `4.107 → 4.069 ms`
- `apps`（11 種目）: `filter_pipeline` の `alloc_calls` が **`1 → 0`**（他 10 種目は確保回数不変）。`PW07-before/apps` は高負荷時のノイズを含んでいたため（例: `tokenize` `7.185 → 2.195 ms`）、wall time の減少幅は改善値として主張せず退行なしと記録します。
- `build`（`build-lazy-fusion`）: 実サンプル 8 種目はすべて `0.37×`〜`1.006×`。`synthetic/200` は `-O0` `459.788 → 496.041 ms`（`+7.9%`、`cpu_time` `1430 → 1470 ms`）、`-O3` `1705.767 → 1775.146 ms`（`+4.1%`、S6 上限 `+5%` 内、`executable_bytes` `259,768 → 226,744 B` **`-12.7%`**、`phase_time:emit` `117.189 → 194.93 ms`、`peak_rss` `136.6 → 173.0 MiB`）。

### Wave 29（`PW29`）再計測の記録（`PW29-before` → `PW29-after`）

- **計測日**: `2026-12-28`（Apple M3 / 8 cores / macOS 27.2.0、`cpu_mode: generic`、`-O3 --cpu generic`、静穏環境で連続計測）
- **コンパイラ（before）**: `tsuzuri 2026.12.22+stable.1`（`train/pw28-all` `780f88265`、SHA-256 `7f881511a7b075394a9a5c44f3a3a0620c20b70b8f23f4e898355690f22a4fba`、`target/perf/PW29-before`）
- **コンパイラ（after）**: `tsuzuri 2026.12.22+stable.1`（`train/pw29-all` `4456dfa13`、SHA-256 `1708541d69a6312415357a2a5cd70b40ee5e204e4f2cd0b9d086e0ff8c7a6949`、`target/perf/PW29-after`）
- **ツールチェーン**: Apple clang 21.0.0（`TSUZURI_CLANG=/usr/bin/clang`）、`rustc 1.100.1`、Node.js `v26.15.1`
- **生データ保存先**: `target/perf/PW29-before/{apps,algorithm,cpp}.jsonl`・`pw29-focused.json`、および `target/perf/PW29-after/{apps,algorithm,cpp}.jsonl`・`pw29-focused.json`

#### `benchmarks/run-apps.mjs`（`-O3 --cpu generic`、中央値・ピーク RSS・確保回数・確保量）

全 11 ワークロードで Native `-O0`/`-O3` および WebAssembly `-O0`/`-O3` の各 275 件の正当性検証を通過し、全件 `live: 0` を確認しました。

| ワークロード | Wall Time（Before → After） | Peak RSS（Before → After） | 確保回数（Before → After） | 確保量（Before → After） | 同条件参考（C++ / Rust） |
| --- | ---: | ---: | ---: | ---: | --- |
| `format_join`（`PM30`・`PM31`・`PR98`） | 3.636 → **1.395 ms（2.61×）** | 8.20 → **3.59 MiB（−56.2%）** | 99,998 → **1** | 5.58 → **2.10 MB（−62.4%）** | C++ 5.061 ms / Rust 7.004 ms |
| `csv_aggregate`（`PM30`・`PM31`・`PM34`・`PR98`） | 5.652 → **1.698 ms（3.33×）** | 6.39 → **2.44 MiB（−61.9%）** | 100,016 → **4** | 9.32 → **1.72 MB（−81.5%）** | C++ 8.224 ms / Rust 13.837 ms |
| `tokenize`（`PM30`・`PM31`） | 2.161 → 2.514 ms（0.86×） | 11.53 → **4.86 MiB（−57.9%）** | 15 → **3** | 11.74 → **4.30 MB（−63.4%）** | C++ 3.898 ms / Rust 9.089 ms |
| `record_sort`（`PM33`） | 2.737 → **2.623 ms（1.04×）** | 10.86 → **7.80 MiB（−28.2%）** | 3 → **2** | 9.60 → **6.40 MB（−33.3%）** | C++ 2.975 ms / Rust 4.475 ms |
| `graph_bfs`（`PM34`） | 2.932 → **2.914 ms（1.01×）** | 14.66 → **13.13 MiB（−10.4%）** | 7 → 7 | 13.60 → 13.60 MB | C++ 2.754 ms / Rust 2.861 ms |
| `tree_transform` | 7.114 → **6.762 ms（1.05×）** | 1.77 → **1.73 MiB** | 397,202 → 397,202 | 9.53 → 9.53 MB | – |
| `map_count`・`binary_trees`・`closure_pipeline`・`filter_pipeline`・`spectral_norm` | 0.99×〜1.01×（退行なし） | 0.99×〜1.00× | 不変 | 不変 | – |

#### `std/Regex` 1 MiB コーパス（`D34`）・`benchmarks/run-algorithm.mjs`・`benchmarks/run-cpp.mjs --quick`

- **`std/Regex` 1 MiB コーパス（`D34`、3 種目幾何平均）**:
  - `prefilter`: `3.270 → 0.351 ms`（**9.32×**、470 件一致）
  - `dfa`: `2.630 → 3.532 ms`（1,243 件一致）
  - `captures`: `3.271 → 0.290 ms`（**11.28×**、checksum 13,203 一致）
  - **幾何平均**: **`3.041 → 0.711 ms`（4.28×、Blood `v0.0.22` 基準 0.834 ms を下回る）**
- **`benchmarks/run-algorithm.mjs`（`tsuzuri` / `tsuzuri_fp`、`--cpu generic`）**:
  - `deflate`（`fast`/`default`/`decompress`）: `default` `1.578/6.989/0.595 → 1.562/6.995/0.609 ms`、`functional` `1.775/8.672/0.901 → 1.783/8.648/0.871 ms`（`-O3` ビルド `481.4 → 482.4 ms`）
  - `regex`（独自エンジン比較、`prefilter`/`dfa`/`captures`）: `default` `0.525/3.185/0.450 → 0.570/3.256/0.464 ms`、`functional` `0.649/3.995/0.499 → 0.673/4.008/0.500 ms`（`-O3` ビルド `606.6 → 608.6 ms`）
  - `dijkstra`（`graph-build`/`sssp`/`bidir`）: `default` `1.262/3.710/4.331 → 1.285/3.686/4.391 ms`、ピーク RSS は `PM34` 早期解放により `sssp` `5.11 → 4.77 MiB`（**−6.7%**）・`bidir` **`5.69 → 4.81 MiB`（−15.4%）**
- **`benchmarks/run-cpp.mjs --quick`（`--cpu generic`）**: 全 12 種目で正当性チェックサム一致および確保回数不変を確認しました（`--quick` スモーク実行のため、実行時間・他言語比は公開値に含めません）。

#### 単発 CLI `tsuzuri check`（`build20`、`PB55`・`PB56`）

| モード | 条件 | Before 中央値 / RSS | After 中央値 / RSS | 倍率 / 改善 |
| --- | --- | ---: | ---: | --- |
| 既定（KG 有効） | 無変更 warm `check`（`PB55`） | 33.60 ms / 31.67 MiB | **6.76 ms（min 6.68 ms） / 7.31 MiB** | **4.97×（RSS −76.9%）** |
| 既定（KG 有効） | 1 関数本体編集 `check`（`PB56`） | 65.50 ms / 39.36 MiB | **46.54 ms（min 46.24 ms） / 34.03 MiB** | **1.41×（RSS −13.5%）** |
| `--no-kg` | 無変更 warm `check`（`PB55`） | 33.47 ms / 31.36 MiB | **6.51 ms（min 6.33 ms） / 6.94 MiB** | **5.14×（RSS −77.9%）** |
| `--no-kg` | 1 関数本体編集 `check`（`PB56`） | 34.37 ms / 33.14 MiB | **26.18 ms（min 26.04 ms） / 29.19 MiB** | **1.31×（RSS −11.9%）** |

なお、初回 cold `check`（キャッシュ未生成時）はディスク永続ルートスナップショット（`.tzrc`/`.tzs`）の書き出しを伴うため `--no-kg` で `71.90 → 75.66 ms`、KG 有効時で `116.94 → 684.81 ms`（初回のみ KG 索引構築＋永続化）となり、2 回目以降の無変更・1 関数編集で上記の短縮効果を得ます。

### Wave 33（`PW33`）の書き方の対の基準記録（`PW33-after`）

Wave 34 以降の変更と比べるための、`benchmarks/run-styles.mjs` の 74 グループの記録です。ランナーを 74 グループへ広げた PX09 の時点の `main` のコンパイラで測った値で、Wave 33 のほかのチケットによるコンパイラの変更は含みません。

- **計測日**: `2026-12-31`（Apple M3 / 8 cores / macOS 27.2.1、`cpu_mode: generic`）
- **コンパイラ**: `tsuzuri 2026.12.30+stable.2`（`main` の `bc6d547fc664` からビルドした release ビルド、SHA-256 `fb3289410c80d9d37b14b814a3cb9fe3a7cbbde028af2bcafd0706ad629e0971`）
- **ツールチェーン**: `distribution: none`、`TSUZURI_CLANG=/usr/bin/clang`（Apple clang 21.0.0、`clang-2100.5.3.3`）
- **ハーネス**: PX09 のランナー（`--time --profiles trapinfo,debug,ltofull,ltothin`）
- **試行**: 独立した 3 回（試行 1 と 2 は `--samples 3`、試行 3 は 9 サンプルで `--metrics` の記録も書く）
- **負荷**（`uptime` の 1 分・5 分・15 分の値、開始 → 終了）: 試行 1 は `23.93 24.05 22.69 → 5.41 11.61 17.76`、試行 2 は `35.04 20.84 20.44 → 16.25 10.40 12.23`、試行 3 は `13.38 10.61 12.22 → 42.16 26.27 21.97`。同じ計測機で、ほかの作業ツリーの `cargo` ビルドとテストが動いていました
- **生データ保存先**: `target/perf/PW33-after`（要約の `trial-1.json`・`trial-2.json`・`styles-summary.json`、PX01 形式の `styles.jsonl`・`styles-<条件>.jsonl`、集計の `merged.json`・`merged.md`）

基準を含む全項目で 3 回の試行の幅（最大と最小の差を最小で割った値）を求めると、命令/要素の幅の中央値は `-O3` で 0.24%、`-O0` で 0.21% でした（90 パーセンタイルは 3.16% と 1.46%）。実行時間の幅の中央値は `-O3` で 76%、`-O0` で 73% でした（90 パーセンタイルは 265% と 213%）。負荷のない計測機での実行時間の幅は 1〜3% なので、この記録の実行時間は、変更前後の比較に使いません。実行時間を比べるときは、負荷のない計測機で 3 試行を測り直します。命令数と解放の回数は、この記録と比べます。

#### 基準に対する比の分布（`PW33-after`）

対象は、6 つのビルド条件をすべて測る 70 グループの、関数型の書き方 174 個です（2N の値は含みません）。分類と幾何平均の求め方は「独立した 3 回の試行の集計」のとおりです。

| ビルド条件と指標 | 基準より速い | 同等（1.05 倍以下） | 1.05〜2 倍 | 2〜10 倍 | 10〜100 倍 | 100 倍以上 | 完走しない | ノイズ以下 | 幾何平均 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `-O3`、命令数 | 27 | 55 | 39 | 39 | 9 | 2 | 1 | 2 | 1.66 |
| `-O0`、命令数 | 15 | 3 | 26 | 99 | 24 | 3 | 3 | 1 | 4.26 |
| `--trap-info`、命令数 | 13 | 48 | 56 | 43 | 9 | 4 | 1 | 0 | 1.99 |
| `-g`、命令数 | 15 | 45 | 55 | 45 | 9 | 4 | 1 | 0 | 2.03 |
| `--lto full`、命令数 | 25 | 58 | 42 | 36 | 8 | 4 | 1 | 0 | 1.75 |
| `--lto thin`、命令数 | 22 | 59 | 40 | 39 | 9 | 4 | 1 | 0 | 1.81 |
| `-O3`、実行時間（負荷あり） | 16 | 104 | 8 | 31 | 10 | 3 | 1 | 1 | 1.59 |
| `-O0`、実行時間（負荷あり） | 2 | 49 | 6 | 72 | 38 | 4 | 3 | 0 | 4.25 |

- 完走しない書き方は、どれもスタックオーバーフローで停止します。`lists-owned/map-rec` は 6 条件のすべてで、`sum-recursion/nontail` と `lists-owned/sum-rec` は `-O0` で完走しません。70 グループの外では、`list-scaling/ref-pattern` が要素数 1,000,000 の `-O3` と `-O0` で完走しません。
- `-O3` の命令数が「ノイズ以下」の 2 個は、`push-append/append-fold` と `fuse-pick/map-index` です。この 2 グループの `-O3` の基準の命令数は、反復全体で 49 万〜72 万です。入力を作るモードの命令数の幅は試行によって 14 万〜100 万で、`push-append` の試行 1 と `fuse-pick` の試行 3 では基準の命令数以上でした。この 2 個の比は、下の表の 2N の値で比べます。
- 試行 3 の `-O3` の解放/反復は、関数型の書き方 181 個のうち 55 個が基準より多く、122 個が基準と同じ、3 個が基準より少ない値でした（残る 1 個は完走しません）。

#### `-O3` の命令数が基準の 10 倍以上の書き方（`PW33-after`）

比は、同じビルド条件の基準に対する命令数の比で、3 回の試行の最小〜最大です。

| グループ | 書き方 | N | `-O3` 命令/要素 | `-O3` | `-O0` | `--trap-info` | `-g` | `--lto full` | `--lto thin` |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `sum-recursion` | `divide-conquer` | 1,000,000 | 11.77〜11.78 | 11.70〜11.76 | 2.06〜2.07 | 11.81〜11.91 | 11.77〜11.78 | 11.62〜11.81 | 11.65〜11.77 |
| `seq` | `seq-map-filter` | 1,000,000 | 155.01〜155.10 | 22.11〜22.15 | 62.41〜62.49 | 24.74〜24.79 | 22.42〜22.43 | 22.15〜22.24 | 22.01〜22.14 |
| `hof-cps` | `cps` | 100,000 | 72.59〜72.63 | 10.35〜10.40 | 10.57〜11.21 | 11.93〜11.96 | 10.36〜10.42 | 10.34〜10.46 | 10.82〜10.85 |
| `lists` | `fold-back` | 1,000,000 | 65.71〜66.25 | 13.15〜13.22 | 19.71〜19.76 | 15.33〜15.36 | 3.14〜3.31 | 3.13〜3.25 | 13.13〜13.14 |
| `format-fold`（2N） | `format-fold` | 40,000 | 12637.94〜12655.53 | 11.75〜11.77 | 130.05〜130.35 | 11.65〜11.67 | 11.92 | 11.88〜11.90 | 11.74〜11.76 |
| `range` | `seq-unfold` | 1,000,000 | 143.01〜143.03 | 20.41〜20.45 | 79.17〜79.74 | 23.61〜23.69 | 20.92〜20.96 | 20.63〜20.65 | 20.44〜20.45 |
| `pairwise` | `windowed` | 1,000,000 | 75.41〜75.42 | 15.45〜15.47 | 9.74〜9.75 | 16.04〜16.38 | 14.36〜14.65 | 14.49〜14.78 | 15.25〜15.48 |
| `flat` | `collect` | 1,000,000 | 103.59〜103.86 | 45.78〜46.06 | 20.25〜20.41 | 43.72〜48.51 | 43.37〜46.64 | 42.24〜46.90 | 41.57〜46.16 |
| `push-append` | `append-fold` | 20,000 | 4364.60〜4371.19 | ノイズ以下 | ノイズ以下 | 340.64〜384.38 | 325.33〜349.22 | 330.12〜339.94 | 288.72〜347.09 |
| `push-append`（2N） | `append-fold` | 40,000 | 8225.33〜8234.93 | 761.77〜802.88 | 59.09〜60.98 | ノイズ以下 | 787.08〜837.87 | 781.64〜809.47 | ノイズ以下 |
| `callback` | `param-direct` | 1,000,000 | 89.00〜89.01 | 14.82〜14.84 | 20.41 | 17.78〜17.84 | 15.14〜15.18 | 15.14〜15.19 | 14.81〜14.84 |
| `table` | `read-capture` | 100,000 | 6788.63〜6799.26 | 1349.51〜1357.98 | 427.40〜433.52 | 1362.19〜1364.76 | 1361.42〜1370.88 | 1354.96〜1360.20 | 1326.98〜1361.87 |
| `fuse-len` | `iter-count` | 1,000,000 | 22.00〜22.02 | 12.40〜12.58 | 14.66〜14.68 | 同等 | 1.00〜1.01 | 12.38〜12.59 | 12.53〜12.62 |
| `fuse-prefix` | `map-take` | 10,000 | 9462.96〜9519.99 | 1260.93〜1276.27 | 947.57〜959.81 | 1265.40〜1325.82 | 1265.43〜1277.29 | 1237.68〜1268.73 | 1260.01〜1290.93 |
| `fuse-prefix`（2N） | `map-take` | 20,000 | 18700.77〜18761.99 | 2491.34〜2507.53 | 1891.44〜1900.92 | 2495.16〜2618.96 | 2510.37〜2524.92 | 2481.50〜2536.38 | 2420.77〜2513.58 |
| `fuse-pick` | `map-index` | 10,000 | 61917.92〜61962.50 | ノイズ以下 | 6274.77〜6593.20 | 9098.87〜9233.59 | 8401.67〜8963.71 | 8530.66〜9121.67 | 8944.52〜9275.23 |
| `fuse-pick`（2N） | `map-index` | 20,000 | 121941.57〜121996.68 | 17065.97〜18695.89 | 12437.83〜12916.87 | 15134.73〜18569.04 | 17658.71〜18512.18 | 17141.92〜20225.63 | ノイズ以下 |

`fuse-prefix` と `fuse-pick` の命令/要素は、1 反復あたりの値です。ビルド条件で命令/要素が大きく変わる書き方が 2 個あります。`fuse-len/iter-count` は、`-O3`・`--lto full`・`--lto thin` で 22.00〜22.10、`--trap-info` と `-g` で 1.75〜1.77（基準と同じ）です。`lists/fold-back` は、`-O3`・`--trap-info`・`--lto thin` で 65.70〜77.20、`-g` と `--lto full` で 15.69〜16.65 です。

#### 要素数を 2 倍にしたときの増え方（`PW33-after`、`-O3`）

| グループ | 書き方 | N → 2N | 命令/要素（N） | 命令/要素（2N） | 2N ÷ N |
| --- | --- | --- | ---: | ---: | ---: |
| `format-fold` | `imp-append`（基準） | 20,000 → 40,000 | 1074.62〜1077.20 | 1075.20〜1075.54 | 1.00 |
| `format-fold` | `format-fold` | 20,000 → 40,000 | 7017.43〜7028.84 | 12637.94〜12655.53 | 1.80 |
| `push-append` | `imp-vec-push`（基準） | 20,000 → 40,000 | 12.13〜14.88 | 10.24〜10.81 | 0.69〜0.89 |
| `push-append` | `append-fold` | 20,000 → 40,000 | 4364.60〜4371.19 | 8225.33〜8234.93 | 1.88〜1.89 |
| `fuse-prefix` | `imp`（基準） | 10,000 → 20,000 | 7.41〜7.51 | 7.46〜7.53 | 0.99〜1.02 |
| `fuse-prefix` | `map-take` | 10,000 → 20,000 | 9462.96〜9519.99 | 18700.77〜18761.99 | 1.96〜1.98 |
| `fuse-prefix` | `take-map` | 10,000 → 20,000 | 16.99〜17.57 | 16.99〜17.03 | 0.97〜1.00 |
| `fuse-prefix` | `iter-take` | 10,000 → 20,000 | 6.17〜6.48 | 6.42〜6.47 | 0.99〜1.05 |
| `fuse-pick` | `imp`（基準） | 10,000 → 20,000 | 6.64〜7.16 | 6.53〜7.15 | 0.91〜1.08 |
| `fuse-pick` | `map-index` | 10,000 → 20,000 | 61917.92〜61962.50 | 121941.57〜121996.68 | 1.97 |

`format-fold/format-fold`・`push-append/append-fold`・`fuse-prefix/map-take`・`fuse-pick/map-index` は、要素数を 2 倍にすると 1 要素（または 1 反復）あたりの命令数が 1.80〜1.98 倍になります。この 4 個の計算量は、要素数の 2 乗に比例します。

### Wave 40（`PW40`）最終再計測の記録（`PW40-after`）

Wave 36〜Wave 40（`PW36`〜`PW40`、子チケット 29 件）の完了後に、`PW33-after` と同じ計測機（Apple M3）で静穏環境（他作業ツリーでの並列ビルド・テストなし）にて再計測した記録です。`run-styles.mjs`（3 試行 + `--merge` + `--check-simd`）、`run-algorithm.mjs`（`deflate` / `regex` / `dijkstra`、`Tsuzuri` 対 `Tsuzuri (FP)`）、および `run-apps.mjs`（11 ワークロード）を実行しました。

- **計測日**: `2027-01-01`（Apple M3 / 8 cores / macOS 27.2.1、`cpu_mode: generic`）
- **コンパイラ**: `tsuzuri 2026.12.30+stable.2`（`train/all` の `f541a937d` からビルドした release ビルド、SHA-256 `392234334ce7619a9dbee5e7f2b4de73a64e8eb700d4e715c965eee17ccac40a`）
- **ツールチェーン**: `distribution: none`、`TSUZURI_CLANG=/usr/bin/clang`（Apple clang 21.0.0、`clang-2100.5.3.3`）
- **ハーネス**: `benchmarks/run-styles.mjs`（`--time --profiles trapinfo,debug,ltofull,ltothin`、試行 3 で `--check-simd --metrics`）、`benchmarks/run-algorithm.mjs`（`--suites deflate,regex,dijkstra --languages tsuzuri,tsuzuri_fp --samples 9 --build-runs 3 --rss-runs 3`）、`benchmarks/run-apps.mjs`
- **試行と負荷**（`uptime` の 1 分・5 分・15 分の値、開始 → 終了）:
  - `run-styles` 試行 1（`--samples 3`）: `2.70 3.17 4.62 → 2.05 2.45 3.47`
  - `run-styles` 試行 2（`--samples 3`）: `2.05 2.45 3.47 → 1.71 1.87 2.57`
  - `run-styles` 試行 3（9 サンプル、`--check-simd --metrics`）: `1.71 1.87 2.57 → 1.70 1.83 1.93`
  - `run-algorithm` / `run-apps`: `1.70 1.83 1.93 → 2.18 1.98 1.98`
- **生データ保存先**: `target/perf/PW40-after`（`trial-1.json`・`trial-2.json`・`styles-summary.json`・`merged.json`・`merged.md`・`algorithm.json`・`algorithm.md`・`apps.md`）

基準を含む全項目で 3 回の試行の幅（最大と最小の差を最小で割った値）を求めると、命令/要素の幅の中央値は `-O3` で 0.07%（90 パーセンタイル 0.88%）、`-O0` で 0.06%（90 パーセンタイル 0.43%）でした。実行時間の幅の中央値は `-O3` で 0.31%（90 パーセンタイル 4.52%）、`-O0` で 0.29%（90 パーセンタイル 3.96%）となり、静穏環境で再現性の高い実行時間比較が得られました。

#### 基準に対する比の分布（`PW40-after`）

対象は、`PW33-after` と同じ 70 グループの関数型の書き方 174 個です（2N の値は含みません）。

| ビルド条件と指標 | 基準より速い | 同等（1.05 倍以下） | 1.05〜2 倍 | 2〜10 倍 | 10〜100 倍 | 100 倍以上 | 完走しない | ノイズ以下 | 幾何平均（`PW33-after` → `PW40-after`） |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `-O3`、命令数 | 48 | 79 | 34 | 10 | 3 | 0 | 0 | 0 | 1.66 → **1.09** |
| `-O3`、実行時間（静穏） | 57 | 85 | 20 | 10 | 2 | 0 | 0 | 0 | 1.59 → **0.81** |
| `-O0`、命令数 | 18 | 3 | 33 | 100 | 18 | 2 | 0 | 0 | 4.26 → **3.59** |
| `-O0`、実行時間（静穏） | 16 | 3 | 29 | 86 | 38 | 2 | 0 | 0 | 4.25 → **4.56** |
| `--trap-info`、命令数 | 44 | 82 | 34 | 11 | 3 | 0 | 0 | 0 | 1.99 → **1.09** |
| `-g`、命令数 | 40 | 85 | 35 | 11 | 3 | 0 | 0 | 0 | 2.03 → **1.07** |
| `--lto full`、命令数 | 44 | 82 | 35 | 10 | 3 | 0 | 0 | 0 | 1.75 → **1.09** |
| `--lto thin`、命令数 | 44 | 83 | 34 | 10 | 3 | 0 | 0 | 0 | 1.81 → **1.09** |

- **完走しない書き方は全 6 条件および 70 グループ外を含め 0 件**になりました。`lists-owned/map-rec`（`-O3` 3.28 倍・実行時間 2.07〜2.10 倍）、`sum-recursion/nontail`（`-O0` 同等・実行時間 0.64〜0.66 倍）、`lists-owned/sum-rec`（`-O0` 0.94〜0.95 倍）、および `list-scaling/ref-pattern`（`N=1,000,000`、`-O3` 同等・`-O0` 0.61〜0.62 倍）がすべてスタックオーバーフローせず完走します。
- `-O3` 命令数で **100 倍以上は 0 件**になり、基準より速いまたは同等（1.05 倍以下）の割合は 47.1%（82/174）から **73.0%（127/174）** へ増加しました。`-O3` 実行時間では 81.6%（142/174）が基準より速いまたは同等であり、幾何平均は **0.81** です。
- 試行 3 の `-O3` の解放/反復は、70 グループの関数型の書き方 174 個のうち基準より多いものが **21 個**（`PW33-after` は 55 個）、基準と同じが 146 個、基準より少ないものが 7 個でした（`list-scaling` と `budget-*` を含む全 192 個では 21 / 164 / 7 個）。
- `--check-simd`（10 グループ、関数型の書き方 26 個、NEON / SSE2 / AVX2 / WebAssembly `simd128`）では、実体ループが残る全ケースで SIMD ベクトル化の後退は 0 件でした（`build/mapi` と `build/init` はループ自体が閉形式へ簡約されて `0.00` 命令/要素となったためベクトルループ数も 0 です）。

#### `-O3` の命令数が基準の 10 倍以上の残存項目と主要改善（`PW40-after`）

`PW33-after` で 10 倍以上（または 2N で 100 倍以上）だった 13 項目（2N 含む 17 行）のうち 10 項目が 2 倍未満へ解消され、残存は **3 件** のみです。

| グループ | 書き方 | N | `-O3` 命令/要素 | `-O3` 命令数比 | `-O3` 時間比 | `-O0` 命令数比 | `--trap-info` | `-g` | `--lto full` | `--lto thin` |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `sum-recursion` | `divide-conquer` | 1,000,000 | 11.42 | 11.41〜11.44 | 8.54〜8.90 | 1.83〜1.84 | 11.51 | 11.74〜11.77 | 11.38〜11.39 | 11.42〜11.43 |
| `hof-cps` | `cps` | 100,000 | 99.36〜99.39 | 14.13〜14.23 | 14.87〜17.36 | 11.71〜11.86 | 14.31〜14.40 | 14.13〜14.23 | 14.15〜14.28 | 14.16〜14.24 |
| `pairwise` | `windowed` | 1,000,000 | 97.15〜97.17 | 19.89〜19.96 | 19.98〜20.05 | 8.73〜8.77 | 19.31〜19.51 | 19.90〜19.94 | 19.87〜19.96 | 19.88〜19.96 |

`PW33-after` で 10 倍以上だった他の項目は次のように改善しました（`-O3` 命令数比、`PW33-after` → `PW40-after`）:

- `fuse-pick/map-index`（2N）: 17,066〜18,696 倍 → **同等（1.00 倍）**
- `fuse-prefix/map-take`（2N）: 2,491〜2,508 倍 → **0.54〜0.55 倍**
- `table/read-capture`: 1,350〜1,358 倍 → **同等（1.00 倍）**
- `push-append/append-fold`（2N）: 762〜803 倍 → **同等（1.00 倍）**
- `flat/collect`: 45.78〜46.06 倍 → **同等（0.99〜1.00 倍）**
- `seq/seq-map-filter`: 22.11〜22.15 倍 → **1.64 倍**（実行時間 1.04〜1.06 倍）
- `range/seq-unfold`: 20.41〜20.45 倍 → **1.43 倍**（実行時間 0.87 倍）
- `callback/param-direct`: 14.82〜14.84 倍 → **0.83 倍**
- `lists/fold-back`: 13.15〜13.22 倍 → **同等（1.00 倍）**
- `fuse-len/iter-count`: 12.40〜12.58 倍 → **同等（1.00 倍、全 6 条件で一致）**
- `format-fold/format-fold`（2N）: 11.75〜11.77 倍（12,638 命令/要素） → **0.94〜0.95 倍**（226 命令/要素）

#### 要素数を 2 倍にしたときの増え方（`PW40-after`、`-O3`）

| グループ | 書き方 | N → 2N | 命令/要素（N） | 命令/要素（2N） | 2N ÷ N（`PW33-after` → `PW40-after`） |
| --- | --- | --- | ---: | ---: | ---: |
| `format-fold` | `imp-append`（基準） | 20,000 → 40,000 | 241.33〜241.75 | 239.45〜239.56 | 1.00 → **0.99** |
| `format-fold` | `format-fold` | 20,000 → 40,000 | 227.90〜228.36 | 226.15〜226.50 | 1.80 → **0.99** |
| `push-append` | `imp-vec-push`（基準） | 20,000 → 40,000 | 12.48〜13.26 | 10.08〜10.21 | 0.69〜0.89 → **0.77〜0.81** |
| `push-append` | `append-fold` | 20,000 → 40,000 | 12.21〜12.55 | 9.91〜10.33 | 1.88〜1.89 → **0.81〜0.83** |
| `fuse-prefix` | `imp`（基準） | 10,000 → 20,000 | 7.33〜7.38 | 7.30〜7.33 | 0.99〜1.02 → **0.99〜1.00** |
| `fuse-prefix` | `map-take` | 10,000 → 20,000 | 3.98〜4.01 | 3.91〜4.01 | 1.96〜1.98 → **0.98〜1.00** |
| `fuse-prefix` | `take-map` | 10,000 → 20,000 | 20.30〜20.38 | 20.31〜20.38 | 0.97〜1.00 → **1.00** |
| `fuse-prefix` | `iter-take` | 10,000 → 20,000 | 6.16〜6.21 | 6.14〜6.20 | 0.99〜1.05 → **1.00** |
| `fuse-pick` | `imp`（基準） | 10,000 → 20,000 | 6.90〜7.15 | 6.88〜7.25 | 0.91〜1.08 → **0.99〜1.01** |
| `fuse-pick` | `map-index` | 10,000 → 20,000 | 6.81〜7.12 | 6.73〜6.94 | 1.97 → **0.94〜0.99** |

`PW33-after` で $O(N^2)$ だった 4 項目（`format-fold/format-fold`・`push-append/append-fold`・`fuse-prefix/map-take`・`fuse-pick/map-index`）は、すべて `-O3` で $O(N)$（`2N ÷ N` = 0.81〜1.00）へ改善しました。

#### アルゴリズムベンチマーク（`PW40-after`、1 MiB コーパス 9 サンプル中央値）

| スイート | 境界検証 | `Tsuzuri` 3種目幾何平均 (ms) | `Tsuzuri (FP)` 3種目幾何平均 (ms) | FP / 手続き比 | 種目別中央値（`Tsuzuri` / `Tsuzuri (FP)`、ms） |
| --- | --- | ---: | ---: | ---: | --- |
| `deflate` | 25/25 通過 | 1.914 | 2.377 | 1.24× | `fast` 1.599 / 1.953、`default` 6.993 / 8.758、`decompress` 0.627 / 0.785 |
| `regex` | 28/28 通過 | 0.914 | 1.071 | 1.17× | `prefilter` 0.545 / 0.581、`dfa` 3.139 / 4.319、`captures` 0.447 / 0.490 |
| `dijkstra` | 28/28 通過 | 2.717 | 3.999 | 1.47× | `build` 1.209 / 2.404、`sssp` 3.793 / 4.818、`bidir` 4.375 / 5.522 |

#### アプリケーションベンチマーク（`PW40-after`、`benchmarks/run-apps.mjs`、12 サンプル中央値）

Native `-O0`・`-O3`（C / C++ / Rust / Tsuzuri）および WebAssembly `-O0`・`-O3` の全 275 件の正しさ検証を通過し、アロケータ呼び出しのリークは全 11 ワークロードで `live: 0` でした。主要ワークロードの壁時計中央値（Tsuzuri / 対 C 比 / 対 C++ 比 / 対 Rust 比）は次のとおりです:

- `tokenize`: 1.488 ms（0.18× / 0.38× / 0.16×、3 確保）
- `format_join`: 1.281 ms（0.11× / 0.25× / 0.18×、1 確保）
- `csv_aggregate`: 1.666 ms（0.08× / 0.21× / 0.12×、4 確保）
- `map_count`: 2.583 ms（0.63× / 0.66× / 0.90×、16 確保）
- `record_sort`: 2.580 ms（0.77× / 0.83× / 0.57×、2 確保）
- `tree_transform`: 7.024 ms（0.63× / 0.41× / 0.58×）
- `binary_trees`: 12.171 ms（0.56× / 0.32× / 0.48×）
- `closure_pipeline`: 1.102 ms（0.55× / 0.38× / 0.55×、4 確保）
- `filter_pipeline`: 0.255 ms（0.32× / 0.28× / 0.35×、0 確保）
- `graph_bfs`: 2.904 ms（1.04× / 1.06× / 1.01×、7 確保）
- `spectral_norm`: 7.401 ms（1.21× / 1.21× / 1.23×、41 確保）

### Wave 47（`PW47`）多言語ベンチマーク計測の記録（`PX12`・`PX13`・`PX14`、Apple M1 Max・2027-01-03）

- **計測機と条件（記録の規約 1・2・8）**: Apple M1 Max（10 コア、64 GiB RAM、macOS 27.3 arm64）、`cpu_mode: generic`。コンパイラは `origin/main` のクリーンビルド `tsuzuri 2027.1.1+stable.4`（コミット `1f91a6ae8742`、`dirty: false`、SHA-256 `551d07ea66ab22e626b95e5e7130effa946954d803b1dd2a41e62950a65bb2c4`、Apple Clang 21.0.0・`rustc 1.100.1`・`zig 0.16.0` `ReleaseSafe`・`go1.27.5`・.NET SDK `11.0.101`・Node.js `v26.15.1`・Python `3.14.11`）。生データは `target/perf/PX12-after`・`target/perf/PX13-after`・`target/perf/PX14-after` に保存した（計測開始時ロードアベレージ `77.12`、終了時 `9.31`、言語順序を変えた独立 3 試行 × 各 9 サンプルの中央値と最小〜最大を集計）。※ 2027-01-01 の Apple M3 一括計測とは別ホストであり、異ホスト間の直接比較は行わない。

#### 1. 自作 `json`・`bptree` 10 実装比較（`benchmarks/algorithm/{json,bptree}`、1 MiB コーパス）

- **`json`（35 境界ケース通過・`json_encode` 出力 `855,420 B` 全 10 実装バイト一致）**: 3 種目幾何平均（ms）は **Tsuzuri `1.425` (1.372〜1.445)**・Tsuzuri (FP) `1.592` (1.584〜1.593)・C++ `1.890` (1.884〜1.898)・C `1.904` (1.842〜1.908)・Rust `2.070` (2.069〜2.195)・Zig `2.399` (2.383〜2.411)・Go `4.876`・JavaScript `9.095`・C# `19.729`・Python `107.310`。命令型・純粋関数型の両方が 3 試行幅すべてで C / C++ / Rust / Zig を上回った。`json_decode` 単体のみ C++（**1.976 ms**）が Tsuzuri（`2.168 ms`）・Tsuzuri (FP)（`2.599 ms`）を上回った。
- **`bptree`（26 境界ケース通過・`N=65,536` 挿入後葉数 `1,473` / 高さ `3` / FNV-1a `784606984`、削除後葉数 `830` / 高さ `3` / `2206625600` 全 10 実装一致）**: 3 種目幾何平均（ms）は Tsuzuri `4.370` (4.353〜4.509)・C++ `4.450` (4.384〜4.470)・C `4.484` (4.337〜4.485)・Rust `4.575` (4.506〜4.595)・Tsuzuri (FP) `4.656` (4.601〜4.727、コア **288 SLOC** で全 10 実装中最小)・Zig `4.711` (4.560〜4.732)・Go `5.538`・C# `8.348`・JavaScript `28.089`・Python `107.128`。
- **純粋関数型プロファイル（`run-handoff.mjs --suite algorithm --profile`）**: `json` `tsuzuri_fp` は 1 サンプルあたり 146,387 確保 / 10.58 MiB（上位スタック: `tz.specialized` 30.3%・`parse_obj_loop` 10.8%・`parse_value` 10.2%・`tsuzuri_small_free_med` 7.6%・`drop.rec.Value` 7.6%・`tz.string.validate_utf8.portable` 7.2%）。`bptree` `tsuzuri_fp` は 317,919 確保 / 28.65 MiB（`insert_node` 36.4%・`_platform_memmove` 28.4%・`delete_node` 22.2%・`tsuzuri_small_free_med` 6.0%）。

#### 2. 標準 JSON ライブラリ 7 言語比較（`benchmarks/libraries/json`、1 MiB コーパス）

| ライブラリ | `tree_visit` (ms) | `typed_decode` (ms) | `typed_encode` (ms) | 出力サイズ (B) |
| --- | ---: | ---: | ---: | ---: |
| Tsuzuri `std/Json` | 6.125 (6.093〜6.147) | 2.753 (2.751〜2.789) | 1.101 (1.080〜1.135) | 858,110 |
| Rust `serde_json` | **5.062** (4.990〜5.174) | **2.454** (2.429〜2.462) | **1.010** (1.007〜1.041) | 858,110 |
| Go `encoding/json` | 18.173 (17.972〜23.441) | 6.622 (6.524〜8.394) | 2.473 (2.338〜2.498) | 858,110 |
| Go `encoding/json/v2` | 9.829 (9.769〜11.296) | 5.254 (5.248〜5.350) | 2.408 (2.348〜2.518) | 858,110 |
| C# `System.Text.Json` | 24.743 (21.621〜25.072) | 12.797 (8.191〜13.010) | 3.802 (3.714〜3.888) | 937,038 |
| Node.js `JSON` | 6.614 (6.607〜7.567) | – | 1.666 (1.648〜1.748) | 858,110 |
| Python `json` | 26.961 (26.956〜27.031) | – | 7.935 (7.831〜8.054) | 858,110 |
| Zig `std.json` | 19.776 (19.760〜19.776) | 4.789 (4.675〜4.795) | 2.154 (2.135〜2.215) | 858,110 |

> 意味論の差（6 項目プローブ実測済）: 厳密な重複キー拒否をツリー・型付き両方で行うのは Tsuzuri `std/Json`・Go `encoding/json/v2`・Zig `std.json` のみ。深さ 257 を拒否するのは Tsuzuri・Rust `serde_json`・C# `System.Text.Json` のみ。C# の既定エスケープは非 ASCII を `\uXXXX` 化するため出力サイズが大きい（`937,038 B`）。Node.js は `i64` 最大値を `f64` へ丸め、Node.js・Python は型付きデコードを持たない。Tsuzuri `std/Json` と Rust `serde_json` の差（1.09〜1.21 倍）は [PS36](../_perfs/PS36-std-json-simd-span-strings-direct-field-dispatch-and-utf8-ascii-fastpath.md) へ起票した。

#### 3. 並行チャネルパイプライン 5 言語比較（`benchmarks/pipeline`、ワーカー 1・4・8）

- **`channel_transfer`（1,000,000 件 `i64`、容量 1,024）**: `w1` は Rust **26.461**・Go `31.218`・C# `69.252`・Zig `78.794`・Tsuzuri `87.050 ms`（CPU `160 ms`、RSS `1.69 MiB`）。`w4` は Go **47.094**・Tsuzuri `71.300`・Rust `71.311`・Zig `95.063`・C# `129.334 ms`。`w8` は Go **58.610**・Rust `71.056`・Tsuzuri `79.188`・Zig `183.267`・C# `186.588 ms`。
- **`log_aggregate`（8 MiB ログ、64 KiB チャンク）**: `w1` は Rust **10.093**・Go `10.470`・Tsuzuri `13.180`・Zig `13.968`・C# `18.782 ms`。`w4` は Rust **3.391**・Go `3.570`・Tsuzuri `4.211`・Zig `4.458`・C# `7.324 ms`。`w8` は Rust **2.854**・Tsuzuri `3.518`・Go `3.532`・Zig `3.746`・C# `7.506 ms`（Tsuzuri は `w8` で Go・Zig・C# を上回った）。
- **`shared_table`（64 シャードロック + ハッシュ表）**: `w1` は C# **10.624**・Go `12.016`・Rust `13.467`・Zig `14.798`・Tsuzuri `17.486 ms`。`w4` は Rust `17.552`・C# `18.126`・Zig `20.480`・Go `22.388`・Tsuzuri `22.590 ms`。`w8` は C# **20.075**・Zig `22.759`・Tsuzuri `24.688`・Go `29.140`・Rust `33.584 ms`（Tsuzuri は `w8` で Go・Rust を上回った）。`tzr_chan` のリング剰余とスカラ送受信・非競合 `Mutex.with_lock` の改善は [PS37](../_perfs/PS37-tzroutine-channel-fast-ring-wrap-scalar-send-recv-and-uncontended-mutex-with-lock.md) へ起票した。

#### 4. 標準順序付きマップ 5 言語比較（`benchmarks/libraries/ordered_map`、N = 10k / 100k / 1M）

| 規模 | ライブラリ | `insert_random` (ms) | `lookup_random` (ms) | `remove_random` (ms) | `insert_ascending` (ms) | ピーク RSS (MiB) |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 10,000 | Tsuzuri `std/Map` | 1.028 | **0.316** | 0.949 | **0.051** | 2.06 |
| 10,000 | Rust `BTreeMap` | **0.667** | 0.550 | **0.775** | 0.459 | **1.84** |
| 10,000 | C++ `std::map` | 0.922 | 0.569 | 0.833 | 0.400 | 1.86 |
| 10,000 | C# `SortedDictionary` | 5.531 | 0.914 | 6.339 | 5.377 | 39.59 |
| 10,000 | Zig `std.Treap` | 1.039 | 0.726 | 0.879 | 0.427 | 2.05 |
| 100,000 | Tsuzuri `std/Map` | 16.923 | **5.319** | 15.810 | **0.482** | **4.50** |
| 100,000 | Rust `BTreeMap` | **9.033** | 7.969 | **10.424** | 5.365 | 4.92 |
| 100,000 | C++ `std::map` | 13.952 | 9.958 | 13.480 | 4.764 | 6.69 |
| 100,000 | C# `SortedDictionary` | 32.672 | 12.875 | 19.515 | 11.160 | 41.67 |
| 100,000 | Zig `std.Treap` | 18.055 | 14.438 | 16.113 | 4.962 | 6.84 |
| 1,000,000 | Tsuzuri `std/Map` | 327.577 | **167.732** | 367.373 | **4.997** | **31.06** |
| 1,000,000 | Rust `BTreeMap` | **166.352** | 189.829 | **202.637** | 58.779 | 35.66 |
| 1,000,000 | C++ `std::map` | 493.014 | 383.218 | 391.302 | 56.728 | 54.94 |
| 1,000,000 | C# `SortedDictionary` | 907.655 | 503.875 | 585.903 | 167.589 | 102.38 |
| 1,000,000 | Zig `std.Treap` | 719.356 | 701.753 | 570.306 | 54.273 | 54.94 |

> 構造差の注記: Tsuzuri `std/Map` は最大 512 要素のソート済みチャンク配列、Rust `BTreeMap` は B 木、C++ `std::map` と C# `SortedDictionary` は赤黒木（1 エントリごとにノード確保）、Zig `std.Treap` は侵入型トレップ（ハーネス側で `N` ノードの事前確保プールを使用）である。`std/Map` は全規模の `lookup_random`・`insert_ascending`（1M で Rust 比 11.8 倍高速）および 100k/1M のピーク RSS で最速・最小であり、1M ランダム更新でも C++・Zig・C# を上回ったが、Rust `BTreeMap` とのランダム更新差（1.81〜1.97 倍）は [PS38](../_perfs/PS38-std-map-fence-key-directory-and-adaptive-chunk-size-for-random-mutations.md) へ起票した。

### PX01 形式の記録と公開値

PX01 形式は `schema: 1` の決定論的 JSON Lines フォーマットです。各レコードは生サンプル配列、中央値、最小値、最大値、`run_id`、`commit`、`dirty` フラグ、ホスト環境（CPU・コア数・OS・Clang・`rustc`・Node.js）、および計測対象 `tsuzuri` バイナリの SHA-256 を保持します。生データは `target/perf/<run_id>/<suite>.jsonl` に出力し、公開集計データは [metrics.json](benchmarks-data/metrics.json) から `node scripts/gen-docs.mjs` によって以下のブロックへ自動展開されます。

```sh
node benchmarks/metrics.mjs report target/perf/v2026-12-core target/perf/v2026-12-apps \
  target/perf/v2026-12-compiler target/perf/v2026-12-packages --publish
node benchmarks/metrics.mjs report target/perf/after --baseline target/perf/before
```

> 出所注記: 下の生成ブロックはコミット `694ee285d13f`（`tsuzuri 2027.1.1+stable.2`、SHA-256 `328b65de…`、`dirty: false`）で `2027-01-01` に Apple M3 で採取した `v2027-01-01-{core,apps,compiler,packages}` の実測値です。`v2027-01-01-packages` には `check`・`check-no-kg`・`check-uncached`・`build-o0`・`build-o3` の全 5 バリアントを収録しています。

<!-- generated:perf-metrics -->
**run `v2027-01-01-core`** / 2027-01-01T13:09:36.811Z / commit `694ee285d13f`

- CPU: Apple M3 / arm64 / 8 cores / darwin 27.2.1
- Clang: Apple clang version 21.0.0 (clang-2100.5.3.3) / rustc: rustc 1.100.1 (20ddd0171 2026-11-25) / Node: v26.15.1
- Tsuzuri SHA-256: `328b65de8011f7e3e1d3800288df0b33cd34a3c3effb9a6681c76d09edc6ec11`

**wall_time (ms) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri direct | Tsuzuri computation | Tsuzuri | Tsuzuri dispatch | Tsuzuri scalar | Tsuzuri cpu-reference | Tsuzuri linalg-matmul-parallel | Tsuzuri vulkan-warm | Tsuzuri vulkan-roundtrip | Tsuzuri auto | Tsuzuri vulkan | Tsuzuri object | Tsuzuri bitcode | Tsuzuri build | Tsuzuri build-object | Tsuzuri execute | Tsuzuri vector | Tsuzuri parallel-init-cold | Tsuzuri parallel-init-warm | Tsuzuri parallel-init-warm-p50 | Tsuzuri array-init-cold | Tsuzuri array-init-warm | Tsuzuri array-init-warm-p50 | Tsuzuri parallel-map-cold | Tsuzuri parallel-map-warm | Tsuzuri parallel-map-warm-p50 | Tsuzuri array-map-cold | Tsuzuri array-map-warm | Tsuzuri array-map-warm-p50 | Tsuzuri parallel-sum-cold | Tsuzuri parallel-sum-warm | Tsuzuri parallel-sum-warm-p50 | Tsuzuri array-sum-cold | Tsuzuri array-sum-warm | Tsuzuri array-sum-warm-p50 | Tsuzuri parallel-sum-only-cold | Tsuzuri parallel-sum-only-warm | Tsuzuri parallel-sum-only-warm-p50 | Tsuzuri array-sum-only-cold | Tsuzuri array-sum-only-warm | Tsuzuri array-sum-only-warm-p50 | Tsuzuri pool-cold | Tsuzuri pool-warm | Tsuzuri pool-warm-p50 | Tsuzuri serial | Tsuzuri parallel | Tsuzuri blocked | C | C c-only | C++ | Rust | Go | C# | JavaScript |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `computations/bind` | 200000 | 0.247 | 0.247 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.247 | 0.247 | - | - | - |
| `computations/checked` | 200000 | 0.395 | 0.395 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.395 | 0.395 | - | - | - |
| `computations/delayed` | 50000 | 0.099 | 0.099 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.099 | 0.099 | - | - | - |
| `computations/array_for` | 820 | 0.000409 | 0.000408 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.000452 | 0.000458 | - | - | - |
| `computations/array_bind` | 820 | 0.000409 | 0.000410 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.000452 | 0.000457 | - | - | - |
| `computations/owned_capture` | 820 | 0.002 | 0.002 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.002 | 0.002 | - | - | - |
| `computations/std_option` | 200000 | 0.345 | 0.345 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.345 | 0.345 | - | - | - |
| `computations/std_result` | 200000 | 0.394 | 0.395 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.395 | 0.395 | - | - | - |
| `computations/std_option_owned` | 820 | 0.001 | 0.001 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.015 | 0.001 | - | - | - |
| `computations/std_option_length` | 200000 | 0.296 | 0.296 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.296 | 0.345 | - | - | - |
| `control/while_mix` | 800000 | - | - | 0.987 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.988 | - | 0.988 | 0.987 | - | - | - |
| `control/for_mix` | 800000 | - | - | 1.382 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.987 | - | 0.987 | 0.987 | - | - | - |
| `control/tail_mix` | 800000 | - | - | 0.987 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.987 | - | 0.987 | 0.987 | - | - | - |
| `control/tail_if_mix` | 800000 | - | - | 0.987 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.988 | - | 0.987 | 0.987 | - | - | - |
| `control/tail_builtin_mix` | 800000 | - | - | 0.987 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.987 | - | 0.987 | 0.987 | - | - | - |
| `control/match_dispatch` | 800000 | - | - | 0.207 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.212 | - | 0.212 | 0.210 | - | - | - |
| `control/array_sum` | 400000 | - | - | 0.102 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.138 | - | 0.141 | 0.140 | - | - | - |
| `control/array_index_sum` | 400000 | - | - | 0.102 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.139 | - | 0.141 | 0.141 | - | - | - |
| `control/array_copy` | 200000 | - | - | 0.111 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.111 | - | 0.111 | 0.111 | - | - | - |
| `control/list_sum` | 10000 | - | - | 0.003 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.114 | - | 0.115 | 0.114 | - | - | - |
| `control/closure_capture` | 100000 | - | - | 0.123 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.148 | - | 0.148 | 0.148 | - | - | - |
| `control/closure_churn` | 100000 | - | - | 0.502 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.501 | - | 0.500 | 0.652 | - | - | - |
| `control/record_pipeline` | 800000 | - | - | 0.987 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.987 | - | 0.987 | 0.987 | - | - | - |
| `control/integer128_mix` | 200000 | - | - | 0.399 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.401 | - | 0.400 | 0.400 | - | - | - |
| `control/float32_mix` | 400000 | - | - | 0.691 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.691 | - | 0.691 | 0.691 | - | - | - |
| `control/float64_mix` | 400000 | - | - | 0.691 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.691 | - | 0.691 | 0.691 | - | - | - |
| `cpp/integer_mix` | 2000000 | - | - | 2.467 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 2.469 | 2.468 | - | - | - |
| `cpp/mandelbrot` | 243 | - | - | 9.619 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 9.713 | 9.711 | - | - | - |
| `cpp/array_sum` | 800000 | - | - | 0.205 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.277 | 0.281 | - | - | - |
| `cpp/utf16_scan` | 26215 | - | - | 0.005 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.006 | 0.006 | - | - | - |
| `cpp/utf16_compare` | 26215 | - | - | 0.003 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.029 | 0.016 | - | - | - |
| `cpp/utf16_validate` | 26215 | - | - | 0.024 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.040 | 0.079 | - | - | - |
| `cpp/utf8_roundtrip` | 26215 | - | - | 0.051 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.074 | 0.086 | - | - | - |
| `cpp/format_parse` | 5000 | - | - | 0.105 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.205 | 0.671 | - | - | - |
| `cpp/math_intrinsics` | 50000 | - | - | 0.395 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.395 | 0.395 | - | - | - |
| `cpp/task_sequence` | 50000 | - | - | 0.062 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.062 | 0.062 | - | - | - |
| `cpp/task_sequential` | 50000 | - | - | 0.987 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.987 | 0.987 | - | - | - |
| `cpp/task_parallel` | 50000 | - | - | 0.238 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.253 | 0.291 | - | - | - |
| `dispatch/sum` | 1048577 | - | - | - | 0.077 | 0.077 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.077 | - | - | - | - | - | - |
| `gpu-ops/gpu-matmul-f32-512` | 134217728 | - | - | - | - | - | 7.148 | 2.302 | 0.707 | 0.775 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `gpu-ops/gpu-matmul-f32-1024` | 1073741824 | - | - | - | - | - | - | 18.024 | 2.958 | 3.432 | 3.317 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `gpu-ops/gpu-map2-f32-1m` | 1048576 | - | - | - | - | - | 0.234 | - | - | - | - | 1.865 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `gpu-ops/gpu-reduce-f32-1m` | 1048576 | - | - | - | - | - | 0.142 | - | - | - | - | 1.443 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `gpu-ops/gpu-matmul-f32-64` | 262144 | - | - | - | - | - | 0.026 | - | 0.314 | 0.264 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `gpu-ops/gpu-matmul-f32-128` | 2097152 | - | - | - | - | - | 0.128 | - | 0.319 | 0.332 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `gpu-ops/gpu-matmul-f32-256` | 16777216 | - | - | - | - | - | 0.917 | - | 0.347 | 0.366 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `gpu-ops/gpu-matmul-f32-2048` | 8589934592 | - | - | - | - | - | - | - | 17.501 | 19.048 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `gpu-ops/gpu-matmul-i32-512` | 134217728 | - | - | - | - | - | 7.166 | - | 1.489 | 1.011 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `gpu-ops/gpu-matmul-i32-1024` | 1073741824 | - | - | - | - | - | - | - | 4.183 | 4.630 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `lto/small_call` | 1000000000 | - | - | - | - | - | - | - | - | - | - | - | 748.951 | 289.798 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 289.438 | - | - | - | - | - |
| `managed/control-while_mix` | 800000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 1.252 | 1.184 | 31.367 |
| `managed/control-for_mix` | 800000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 1.186 | 1.184 | 31.021 |
| `managed/control-tail_mix` | 800000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 1.185 | 1.185 | 30.303 |
| `managed/control-tail_if_mix` | 800000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 1.185 | 1.185 | 29.866 |
| `managed/control-tail_builtin_mix` | 800000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 1.185 | 1.184 | 30.239 |
| `managed/control-match_dispatch` | 800000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 1.046 | 1.160 | 36.866 |
| `managed/control-array_sum` | 400000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.463 | 0.424 | 11.145 |
| `managed/control-array_index_sum` | 400000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.460 | 0.424 | 11.139 |
| `managed/control-array_copy` | 200000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.341 | 0.295 | 9.156 |
| `managed/control-list_sum` | 10000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.070 | 0.166 | 0.445 |
| `managed/control-closure_capture` | 100000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.195 | 0.161 | 3.751 |
| `managed/control-closure_churn` | 100000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.674 | 1.347 | 9.259 |
| `managed/control-record_pipeline` | 800000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 1.185 | 1.184 | 30.051 |
| `managed/control-integer128_mix` | 200000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.494 | 0.544 | 8.979 |
| `managed/control-float32_mix` | 400000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.722 | 0.691 | 4.995 |
| `managed/control-float64_mix` | 400000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.740 | 0.691 | 3.305 |
| `managed/cpp-integer_mix` | 2000000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 2.964 | 2.468 | 53.775 |
| `managed/cpp-mandelbrot` | 243 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 9.991 | 11.108 | 11.185 |
| `managed/cpp-array_sum` | 800000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.910 | 0.849 | 21.288 |
| `managed/cpp-utf16_scan` | 26215 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.020 | 0.015 | 0.056 |
| `managed/cpp-utf16_compare` | 26215 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.045 | 0.014 | 0.007 |
| `managed/cpp-utf16_validate` | 26215 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.067 | 0.053 | 0.266 |
| `managed/cpp-utf8_roundtrip` | 26215 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.217 | 0.062 | 0.310 |
| `managed/cpp-format_parse` | 5000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.207 | 0.208 | 0.559 |
| `managed/cpp-math_intrinsics` | 50000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.407 | 0.395 | 0.421 |
| `managed/cpp-task_sequence` | 50000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.123 | 0.454 | 1.343 |
| `managed/cpp-task_sequential` | 50000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 1.185 | 0.987 | 21.085 |
| `managed/cpp-task_parallel` | 50000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.271 | 0.237 | 23.576 |
| `managed/computations-bind` | 200000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.318 | 0.265 | 7.455 |
| `managed/computations-checked` | 200000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.645 | 0.654 | 10.560 |
| `managed/computations-delayed` | 50000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.144 | 0.147 | 5.868 |
| `managed/computations-array_for` | 820 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.000893 | 0.000927 | 0.060 |
| `managed/computations-array_bind` | 820 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.000905 | 0.000925 | 0.060 |
| `managed/computations-owned_capture` | 820 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.002 | 0.003 | 0.048 |
| `managed/computations-std_option` | 200000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.461 | 0.421 | 10.080 |
| `managed/computations-std_result` | 200000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.636 | 0.604 | 11.234 |
| `managed/computations-std_option_owned` | 820 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.022 | 0.018 | 0.044 |
| `managed/computations-std_option_length` | 200000 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.467 | 0.436 | 10.298 |
| `mix/integer_mix` | 5000000 | - | - | 6.877 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 6.664 | - | - | - | - | - | - |
| `process/examples/hello` | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 131.597 | 116.483 | 4.367 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `simd/sum` | 1048577 | - | - | - | - | 0.077 | - | - | - | - | - | - | - | - | - | - | - | 0.278 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.077 | - | - | - | - | - | - |
| `tasks-data/small` | 64 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.006 | 0.000219 | 0.000208 | 0.000250 | 0.000176 | 0.000167 | 0.007 | 0.000249 | 0.000209 | 0.000291 | 0.000176 | 0.000167 | 0.006 | 0.000219 | 0.000208 | 0.000291 | 0.000176 | 0.000167 | 0.006 | 0.000019 | 0.000 | 0.000042 | 0.000005 | 0.000 | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `tasks-data/chunk-boundary` | 8193 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.067 | 0.040 | 0.039 | 0.053 | 0.053 | 0.053 | 0.072 | 0.041 | 0.041 | 0.053 | 0.053 | 0.053 | 0.094 | 0.076 | 0.077 | 0.053 | 0.053 | 0.053 | 0.036 | 0.017 | 0.016 | 0.000834 | 0.000538 | 0.000542 | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `tasks-data/bulk` | 262144 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 1.074 | 0.940 | 0.936 | 5.013 | 4.733 | 4.673 | 1.256 | 0.969 | 0.986 | 5.000 | 4.705 | 4.672 | 4.903 | 4.737 | 4.731 | 4.829 | 4.678 | 4.673 | 0.097 | 0.058 | 0.054 | 0.036 | 0.018 | 0.018 | - | - | - | - | - | - | - | - | - | - | - | - | - |
| `tasks/tiny` | 4 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.036 | 0.012 | 0.012 | - | - | - | - | - | - | - | - | - | - |
| `tasks/small` | 32 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.114 | 0.046 | 0.043 | - | - | - | - | - | - | - | - | - | - |
| `tasks/bulk` | 1024 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 1.457 | 0.856 | 0.841 | - | - | - | - | - | - | - | - | - | - |
| `tasks/coarse` | 16 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.314 | 0.234 | 0.224 | - | - | - | - | - | - | - | - | - | - |
| `tensor/matrix-mul-512` | 262144 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 15.758 | 4.690 | - | - | - | - | - | - | - | - |
| `tensor/linalg-matmul-bt-512` | 262144 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 11.616 | 2.536 | - | - | - | - | - | - | - | - |
| `tensor/linalg-cholesky-384` | 147456 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 2.812 | - | - | - | - | - | - | - |
| `tensor/tensor-exp-1m` | 1048576 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 2.147 | 0.474 | - | - | - | - | - | - | - | - |
| `tensor/tensor-add-into-1m` | 1048576 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.305 | 0.251 | - | - | - | - | - | - | - | - |
| `tensor/tensor-sum-axis0-1024x1024` | 1048576 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.160 | 0.159 | - | - | - | - | - | - | - | - |
| `tensor/linalg-matmul-512` | 262144 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 11.644 | 2.499 | - | - | - | - | - | - | - | - |
| `tensor/tensor-add-row-1024x1024` | 1048576 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.306 | 0.504 | - | - | - | - | - | - | - | - |
| `tensor/tensor-add-scalar-1024x1024` | 1048576 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.289 | 0.475 | - | - | - | - | - | - | - | - |

**cpu_time (ms) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri direct | Tsuzuri computation | Tsuzuri | Tsuzuri build | Tsuzuri build-object | Tsuzuri execute | Tsuzuri parallel-init-warm | Tsuzuri array-init-warm | Tsuzuri parallel-map-warm | Tsuzuri array-map-warm | Tsuzuri parallel-sum-warm | Tsuzuri array-sum-warm | Tsuzuri parallel-sum-only-warm | Tsuzuri array-sum-only-warm | Tsuzuri pool-warm | C | C++ | Rust |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `computations/bind` | 200000 | 0.247 | 0.247 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.247 | 0.247 |
| `computations/checked` | 200000 | 0.395 | 0.395 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.395 | 0.395 |
| `computations/delayed` | 50000 | 0.099 | 0.099 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.099 | 0.099 |
| `computations/array_for` | 820 | 0.000409 | 0.000408 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.000452 | 0.000458 |
| `computations/array_bind` | 820 | 0.000409 | 0.000410 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.000452 | 0.000457 |
| `computations/owned_capture` | 820 | 0.002 | 0.002 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.002 | 0.002 |
| `computations/std_option` | 200000 | 0.345 | 0.345 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.345 | 0.345 |
| `computations/std_result` | 200000 | 0.394 | 0.395 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.395 | 0.395 |
| `computations/std_option_owned` | 820 | 0.001 | 0.001 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.015 | 0.001 |
| `computations/std_option_length` | 200000 | 0.296 | 0.296 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.296 | 0.345 |
| `control/while_mix` | 800000 | - | - | 0.987 | - | - | - | - | - | - | - | - | - | - | - | - | 0.987 | 0.987 | 0.987 |
| `control/for_mix` | 800000 | - | - | 1.382 | - | - | - | - | - | - | - | - | - | - | - | - | 0.987 | 0.987 | 0.987 |
| `control/tail_mix` | 800000 | - | - | 0.987 | - | - | - | - | - | - | - | - | - | - | - | - | 0.987 | 0.987 | 0.987 |
| `control/tail_if_mix` | 800000 | - | - | 0.987 | - | - | - | - | - | - | - | - | - | - | - | - | 0.987 | 0.987 | 0.987 |
| `control/tail_builtin_mix` | 800000 | - | - | 0.987 | - | - | - | - | - | - | - | - | - | - | - | - | 0.987 | 0.987 | 0.987 |
| `control/match_dispatch` | 800000 | - | - | 0.207 | - | - | - | - | - | - | - | - | - | - | - | - | 0.212 | 0.212 | 0.210 |
| `control/array_sum` | 400000 | - | - | 0.102 | - | - | - | - | - | - | - | - | - | - | - | - | 0.138 | 0.141 | 0.140 |
| `control/array_index_sum` | 400000 | - | - | 0.102 | - | - | - | - | - | - | - | - | - | - | - | - | 0.139 | 0.141 | 0.141 |
| `control/array_copy` | 200000 | - | - | 0.111 | - | - | - | - | - | - | - | - | - | - | - | - | 0.111 | 0.111 | 0.111 |
| `control/list_sum` | 10000 | - | - | 0.003 | - | - | - | - | - | - | - | - | - | - | - | - | 0.114 | 0.115 | 0.114 |
| `control/closure_capture` | 100000 | - | - | 0.123 | - | - | - | - | - | - | - | - | - | - | - | - | 0.148 | 0.148 | 0.148 |
| `control/closure_churn` | 100000 | - | - | 0.502 | - | - | - | - | - | - | - | - | - | - | - | - | 0.501 | 0.500 | 0.652 |
| `control/record_pipeline` | 800000 | - | - | 0.987 | - | - | - | - | - | - | - | - | - | - | - | - | 0.987 | 0.987 | 0.987 |
| `control/integer128_mix` | 200000 | - | - | 0.399 | - | - | - | - | - | - | - | - | - | - | - | - | 0.400 | 0.400 | 0.400 |
| `control/float32_mix` | 400000 | - | - | 0.691 | - | - | - | - | - | - | - | - | - | - | - | - | 0.691 | 0.691 | 0.691 |
| `control/float64_mix` | 400000 | - | - | 0.691 | - | - | - | - | - | - | - | - | - | - | - | - | 0.691 | 0.691 | 0.691 |
| `cpp/integer_mix` | 2000000 | - | - | 2.467 | - | - | - | - | - | - | - | - | - | - | - | - | - | 2.469 | 2.468 |
| `cpp/mandelbrot` | 243 | - | - | 9.618 | - | - | - | - | - | - | - | - | - | - | - | - | - | 9.712 | 9.710 |
| `cpp/array_sum` | 800000 | - | - | 0.205 | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.277 | 0.281 |
| `cpp/utf16_scan` | 26215 | - | - | 0.005 | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.006 | 0.006 |
| `cpp/utf16_compare` | 26215 | - | - | 0.003 | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.029 | 0.016 |
| `cpp/utf16_validate` | 26215 | - | - | 0.024 | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.040 | 0.079 |
| `cpp/utf8_roundtrip` | 26215 | - | - | 0.051 | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.074 | 0.086 |
| `cpp/format_parse` | 5000 | - | - | 0.105 | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.205 | 0.671 |
| `cpp/math_intrinsics` | 50000 | - | - | 0.395 | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.395 | 0.395 |
| `cpp/task_sequence` | 50000 | - | - | 0.062 | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.062 | 0.062 |
| `cpp/task_sequential` | 50000 | - | - | 0.986 | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.987 | 0.987 |
| `cpp/task_parallel` | 50000 | - | - | 1.346 | - | - | - | - | - | - | - | - | - | - | - | - | - | 1.342 | 1.319 |
| `mix/integer_mix` | 5000000 | - | - | 6.877 | - | - | - | - | - | - | - | - | - | - | - | - | 6.660 | - | - |
| `process/examples/hello` | - | - | - | - | 300.000 | 250.000 | 0.000 | - | - | - | - | - | - | - | - | - | - | - | - |
| `tasks-data/small` | 64 | - | - | - | - | - | - | 0.000227 | 0.000180 | 0.000250 | 0.000187 | 0.000227 | 0.000188 | 0.000023 | 0.000008 | - | - | - | - |
| `tasks-data/chunk-boundary` | 8193 | - | - | - | - | - | - | 0.095 | 0.053 | 0.096 | 0.053 | 0.087 | 0.053 | 0.026 | 0.000563 | - | - | - | - |
| `tasks-data/bulk` | 262144 | - | - | - | - | - | - | 6.790 | 4.733 | 6.828 | 4.705 | 4.909 | 4.678 | 0.214 | 0.018 | - | - | - | - |
| `tasks/tiny` | 4 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.025 | - | - | - |
| `tasks/small` | 32 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 0.181 | - | - | - |
| `tasks/bulk` | 1024 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 6.099 | - | - | - |
| `tasks/coarse` | 16 | - | - | - | - | - | - | - | - | - | - | - | - | - | - | 1.291 | - | - | - |

**alloc_calls (count) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri direct | Tsuzuri computation | Tsuzuri |
| --- | ---: | ---: | ---: | ---: |
| `computations/bind` | 64 | 0 | 0 | - |
| `computations/checked` | 64 | 0 | 0 | - |
| `computations/delayed` | 64 | 0 | 0 | - |
| `computations/array_for` | 64 | 0 | 0 | - |
| `computations/array_bind` | 64 | 0 | 0 | - |
| `computations/owned_capture` | 64 | 1 | 1 | - |
| `computations/std_option` | 64 | 0 | 0 | - |
| `computations/std_result` | 64 | 0 | 0 | - |
| `computations/std_option_owned` | 64 | 0 | 0 | - |
| `computations/std_option_length` | 64 | 0 | 0 | - |
| `control/while_mix` | 800000 | - | - | 0 |
| `control/for_mix` | 800000 | - | - | 0 |
| `control/tail_mix` | 800000 | - | - | 0 |
| `control/tail_if_mix` | 800000 | - | - | 0 |
| `control/tail_builtin_mix` | 800000 | - | - | 0 |
| `control/match_dispatch` | 800000 | - | - | 0 |
| `control/array_sum` | 400000 | - | - | 0 |
| `control/array_index_sum` | 400000 | - | - | 0 |
| `control/array_copy` | 200000 | - | - | 2 |
| `control/list_sum` | 10000 | - | - | 0 |
| `control/closure_capture` | 100000 | - | - | 0 |
| `control/closure_churn` | 100000 | - | - | 0 |
| `control/record_pipeline` | 800000 | - | - | 0 |
| `control/integer128_mix` | 200000 | - | - | 0 |
| `control/float32_mix` | 400000 | - | - | 0 |
| `control/float64_mix` | 400000 | - | - | 0 |
| `cpp/integer_mix` | 2000000 | - | - | 0 |
| `cpp/mandelbrot` | 243 | - | - | 0 |
| `cpp/array_sum` | 800000 | - | - | 0 |
| `cpp/utf16_scan` | 26215 | - | - | 23 |
| `cpp/utf16_compare` | 26215 | - | - | 23 |
| `cpp/utf16_validate` | 26215 | - | - | 25 |
| `cpp/utf8_roundtrip` | 26215 | - | - | 25 |
| `cpp/format_parse` | 5000 | - | - | 0 |
| `cpp/math_intrinsics` | 50000 | - | - | 0 |
| `cpp/task_sequence` | 50000 | - | - | 0 |
| `cpp/task_sequential` | 50000 | - | - | 0 |
| `cpp/task_parallel` | 50000 | - | - | 1 |

**alloc_bytes (bytes) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri direct | Tsuzuri computation | Tsuzuri |
| --- | ---: | ---: | ---: | ---: |
| `computations/bind` | 64 | 0 | 0 | - |
| `computations/checked` | 64 | 0 | 0 | - |
| `computations/delayed` | 64 | 0 | 0 | - |
| `computations/array_for` | 64 | 0 | 0 | - |
| `computations/array_bind` | 64 | 0 | 0 | - |
| `computations/owned_capture` | 64 | 2048 | 2048 | - |
| `computations/std_option` | 64 | 0 | 0 | - |
| `computations/std_result` | 64 | 0 | 0 | - |
| `computations/std_option_owned` | 64 | 0 | 0 | - |
| `computations/std_option_length` | 64 | 0 | 0 | - |
| `control/while_mix` | 800000 | - | - | 0 |
| `control/for_mix` | 800000 | - | - | 0 |
| `control/tail_mix` | 800000 | - | - | 0 |
| `control/tail_if_mix` | 800000 | - | - | 0 |
| `control/tail_builtin_mix` | 800000 | - | - | 0 |
| `control/match_dispatch` | 800000 | - | - | 0 |
| `control/array_sum` | 400000 | - | - | 0 |
| `control/array_index_sum` | 400000 | - | - | 0 |
| `control/array_copy` | 200000 | - | - | 3200000 |
| `control/list_sum` | 10000 | - | - | 0 |
| `control/closure_capture` | 100000 | - | - | 0 |
| `control/closure_churn` | 100000 | - | - | 0 |
| `control/record_pipeline` | 800000 | - | - | 0 |
| `control/integer128_mix` | 200000 | - | - | 0 |
| `control/float32_mix` | 400000 | - | - | 0 |
| `control/float64_mix` | 400000 | - | - | 0 |
| `cpp/integer_mix` | 2000000 | - | - | 0 |
| `cpp/mandelbrot` | 243 | - | - | 0 |
| `cpp/array_sum` | 800000 | - | - | 0 |
| `cpp/utf16_scan` | 26215 | - | - | 98272 |
| `cpp/utf16_compare` | 26215 | - | - | 98272 |
| `cpp/utf16_validate` | 26215 | - | - | 229348 |
| `cpp/utf8_roundtrip` | 26215 | - | - | 163808 |
| `cpp/format_parse` | 5000 | - | - | 0 |
| `cpp/math_intrinsics` | 50000 | - | - | 0 |
| `cpp/task_sequence` | 50000 | - | - | 0 |
| `cpp/task_sequential` | 50000 | - | - | 0 |
| `cpp/task_parallel` | 50000 | - | - | 128 |

**wall_time (ms) / wasm32 / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri direct | Tsuzuri computation | Tsuzuri | Tsuzuri build-wasm |
| --- | ---: | ---: | ---: | ---: | ---: |
| `computations/bind` | 1024 | 0.002 | 0.002 | - | - |
| `computations/checked` | 1024 | 0.002 | 0.002 | - | - |
| `computations/delayed` | 1024 | 0.002 | 0.002 | - | - |
| `computations/array_for` | 820 | 0.000417 | 0.000417 | - | - |
| `computations/array_bind` | 820 | 0.000415 | 0.000415 | - | - |
| `computations/owned_capture` | 820 | 0.003 | 0.003 | - | - |
| `computations/std_option` | 1024 | 0.002 | 0.002 | - | - |
| `computations/std_result` | 1024 | 0.002 | 0.002 | - | - |
| `computations/std_option_owned` | 820 | 0.005 | 0.001 | - | - |
| `computations/std_option_length` | 1024 | 0.002 | 0.002 | - | - |
| `mix/integer_mix` | 5000000 | - | - | 6.169 | - |
| `process/examples/hello` | - | - | - | - | 127.494 |

**wasm_bytes (bytes) / wasm32 / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri computation | Tsuzuri | Tsuzuri build-wasm | Tsuzuri nocache |
| --- | ---: | ---: | ---: | ---: | ---: |
| `computations/module` | - | 11424 | - | - | - |
| `mix/module` | - | - | 318 | - | - |
| `process/examples/hello` | - | - | - | 194 | - |
| `size/hello` | - | - | 194 | - | 194 |
| `size/io` | - | - | 11944 | - | 11944 |
| `size/point` | - | - | 74 | - | 74 |
| `size/functional` | - | - | 6109 | - | 6109 |
| `size/currying` | - | - | 169 | - | 169 |

**user_time (ms) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri object | Tsuzuri bitcode | Tsuzuri build | Tsuzuri build-object | Tsuzuri execute | C c-only |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `lto/small_call` | 1000000000 | 740.000 | 280.000 | - | - | - | 280.000 |
| `process/examples/hello` | - | - | - | 260.000 | 220.000 | 0.000 | - |

**executable_bytes (bytes) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri object | Tsuzuri bitcode | Tsuzuri build | Tsuzuri | Tsuzuri nocache | Tsuzuri strip | C c-only | C | Rust | Go |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `lto/small_call` | 1000000000 | 33704 | 33656 | - | - | - | - | 33656 | - | - | - |
| `process/examples/hello` | - | - | - | 33912 | - | - | - | - | - | - | - |
| `size/hello` | - | - | - | - | 33912 | 33912 | 33880 | - | 33432 | 471736 | 2429698 |
| `size/io` | - | - | - | - | 53048 | 53048 | 51416 | - | - | - | - |
| `size/point` | - | - | - | - | 50344 | 50344 | 50104 | - | - | - | - |
| `size/functional` | - | - | - | - | 33928 | 33928 | 33896 | - | - | - | - |
| `size/computations` | - | - | - | - | 33432 | 33432 | 33432 | - | - | - | - |
| `size/control` | - | - | - | - | 34856 | 34856 | 34456 | - | - | - | - |
| `size/currying` | - | - | - | - | 33880 | 33880 | 33848 | - | - | - | - |
| `size/polymorphism` | - | - | - | - | 33432 | 33432 | 33432 | - | - | - | - |
| `size/tzroutines` | - | - | - | - | 109848 | 109848 | 103672 | - | - | - | - |

**wall_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check |
| --- | ---: | ---: |
| `process/examples/hello` | - | 51.419 |

**cpu_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check |
| --- | ---: | ---: |
| `process/examples/hello` | - | 150.000 |

**user_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check |
| --- | ---: | ---: |
| `process/examples/hello` | - | 150.000 |

**sys_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check |
| --- | ---: | ---: |
| `process/examples/hello` | - | 0.000 |

**peak_rss (bytes) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check |
| --- | ---: | ---: |
| `process/examples/hello` | - | 45760512 |

**phase_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check |
| --- | ---: | ---: |
| `process/examples/hello [load]` | - | 0.328 |
| `process/examples/hello [cache]` | - | 0.014 |
| `process/examples/hello [parse]` | - | 3.872 |
| `process/examples/hello [check]` | - | 35.997 |
| `process/examples/hello [specialize]` | - | 4.318 |
| `process/examples/hello [closures]` | - | 0.040 |
| `process/examples/hello [ownership]` | - | 0.542 |
| `process/examples/hello [total]` | - | 46.168 |

**wall_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build | Tsuzuri execute |
| --- | ---: | ---: | ---: |
| `process/examples/hello` | - | 119.568 | 4.473 |

**cpu_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build | Tsuzuri execute |
| --- | ---: | ---: | ---: |
| `process/examples/hello` | - | 250.000 | 0.000 |

**user_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build | Tsuzuri execute |
| --- | ---: | ---: | ---: |
| `process/examples/hello` | - | 220.000 | 0.000 |

**sys_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build | Tsuzuri execute |
| --- | ---: | ---: | ---: |
| `process/examples/hello` | - | 30.000 | 0.000 |

**peak_rss (bytes) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build | Tsuzuri execute |
| --- | ---: | ---: | ---: |
| `process/examples/hello` | - | 54870016 | 1638400 |

**phase_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build |
| --- | ---: | ---: |
| `process/examples/hello [load]` | - | 0.318 |
| `process/examples/hello [cache]` | - | 0.001 |
| `process/examples/hello [parse]` | - | 3.855 |
| `process/examples/hello [check]` | - | 35.393 |
| `process/examples/hello [specialize]` | - | 4.345 |
| `process/examples/hello [closures]` | - | 0.040 |
| `process/examples/hello [ownership]` | - | 0.541 |
| `process/examples/hello [emit]` | - | 7.173 |
| `process/examples/hello [tool.clang]` | - | 58.477 |
| `process/examples/hello [tool.backend.fast]` | - | 1.460 |
| `process/examples/hello [total]` | - | 114.900 |

**executable_bytes (bytes) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: | ---: |
| `process/examples/hello` | - | 34488 | - | - |
| `size/hello` | - | - | 34488 | 34488 |
| `size/io` | - | - | 107064 | 107064 |
| `size/point` | - | - | 67096 | 50632 |
| `size/functional` | - | - | 36152 | 36152 |
| `size/computations` | - | - | 33736 | 33736 |
| `size/control` | - | - | 35864 | 35864 |
| `size/currying` | - | - | 35176 | 35176 |
| `size/polymorphism` | - | - | 33960 | 33960 |
| `size/tzroutines` | - | - | 132104 | 132104 |

**sys_time (ms) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build | Tsuzuri build-object | Tsuzuri execute |
| --- | ---: | ---: | ---: | ---: |
| `process/examples/hello` | - | 40.000 | 30.000 | 0.000 |

**peak_rss (bytes) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build | Tsuzuri build-object | Tsuzuri execute |
| --- | ---: | ---: | ---: | ---: |
| `process/examples/hello` | - | 53395456 | 53575680 | 1638400 |

**phase_time (ms) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build | Tsuzuri build-object |
| --- | ---: | ---: | ---: |
| `process/examples/hello [load]` | - | 0.318 | 0.317 |
| `process/examples/hello [cache]` | - | 0.001 | 0.002 |
| `process/examples/hello [parse]` | - | 3.865 | 3.855 |
| `process/examples/hello [check]` | - | 35.636 | 35.634 |
| `process/examples/hello [specialize]` | - | 4.405 | 4.426 |
| `process/examples/hello [closures]` | - | 0.041 | 0.040 |
| `process/examples/hello [ownership]` | - | 0.542 | 0.541 |
| `process/examples/hello [emit]` | - | 11.069 | 7.099 |
| `process/examples/hello [tool.clang]` | - | 68.978 | 57.707 |
| `process/examples/hello [total]` | - | 126.863 | 111.799 |

**object_bytes (bytes) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-object | Tsuzuri object |
| --- | ---: | ---: | ---: |
| `process/examples/hello` | - | 3416 | - |
| `size/hello` | - | - | 3416 |
| `size/io` | - | - | 70128 |
| `size/point` | - | - | 392 |
| `size/functional` | - | - | 3432 |
| `size/computations` | - | - | 336 |
| `size/control` | - | - | 336 |
| `size/currying` | - | - | 3376 |
| `size/polymorphism` | - | - | 336 |
| `size/tzroutines` | - | - | 172848 |

**cpu_time (ms) / wasm32 / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-wasm |
| --- | ---: | ---: |
| `process/examples/hello` | - | 230.000 |

**user_time (ms) / wasm32 / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-wasm |
| --- | ---: | ---: |
| `process/examples/hello` | - | 220.000 |

**sys_time (ms) / wasm32 / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-wasm |
| --- | ---: | ---: |
| `process/examples/hello` | - | 10.000 |

**peak_rss (bytes) / wasm32 / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-wasm |
| --- | ---: | ---: |
| `process/examples/hello` | - | 52723712 |

**phase_time (ms) / wasm32 / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-wasm |
| --- | ---: | ---: |
| `process/examples/hello [load]` | - | 0.315 |
| `process/examples/hello [cache]` | - | 0.001 |
| `process/examples/hello [parse]` | - | 3.891 |
| `process/examples/hello [check]` | - | 35.520 |
| `process/examples/hello [specialize]` | - | 4.359 |
| `process/examples/hello [closures]` | - | 0.040 |
| `process/examples/hello [ownership]` | - | 0.541 |
| `process/examples/hello [emit]` | - | 6.979 |
| `process/examples/hello [tool.clang]` | - | 51.808 |
| `process/examples/hello [tool.wasm-ld]` | - | 17.656 |
| `process/examples/hello [total]` | - | 122.954 |

**text_bytes (bytes) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 2148 | 2148 |
| `size/io` | - | 68352 | 68352 |
| `size/point` | - | 22348 | 16308 |
| `size/functional` | - | 7952 | 7952 |
| `size/computations` | - | 1616 | 1616 |
| `size/control` | - | 4500 | 4500 |
| `size/currying` | - | 3508 | 3508 |
| `size/polymorphism` | - | 1384 | 1384 |
| `size/tzroutines` | - | 71996 | 71996 |

**rodata_bytes (bytes) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 200 | 200 |
| `size/io` | - | 1291 | 1291 |
| `size/point` | - | 9880 | 9888 |
| `size/functional` | - | 400 | 400 |
| `size/computations` | - | 200 | 200 |
| `size/control` | - | 345 | 345 |
| `size/currying` | - | 280 | 280 |
| `size/polymorphism` | - | 200 | 200 |
| `size/tzroutines` | - | 1107 | 1107 |

**writable_data_bytes (bytes) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 0 | 0 |
| `size/io` | - | 0 | 0 |
| `size/point` | - | 0 | 0 |
| `size/functional` | - | 0 | 0 |
| `size/computations` | - | 0 | 0 |
| `size/control` | - | 0 | 0 |
| `size/currying` | - | 0 | 0 |
| `size/polymorphism` | - | 0 | 0 |
| `size/tzroutines` | - | 3040 | 3040 |

**text_bytes (bytes) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache | Tsuzuri strip | C | Rust | Go |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `size/hello` | - | 484 | 484 | 484 | 48 | 218408 | 632452 |
| `size/io` | - | 19460 | 19460 | 19460 | - | - | - |
| `size/point` | - | 10680 | 11296 | 10680 | - | - | - |
| `size/functional` | - | 496 | 496 | 496 | - | - | - |
| `size/computations` | - | 164 | 164 | 164 | - | - | - |
| `size/control` | - | 1464 | 1464 | 1464 | - | - | - |
| `size/currying` | - | 472 | 472 | 472 | - | - | - |
| `size/polymorphism` | - | 164 | 164 | 164 | - | - | - |
| `size/tzroutines` | - | 48024 | 48024 | 48024 | - | - | - |

**rodata_bytes (bytes) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache | Tsuzuri strip | C | Rust | Go |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `size/hello` | - | 0 | 0 | 0 | 4 | 24388 | 0 |
| `size/io` | - | 284 | 284 | 284 | - | - | - |
| `size/point` | - | 10064 | 10064 | 10064 | - | - | - |
| `size/functional` | - | 0 | 0 | 0 | - | - | - |
| `size/computations` | - | 0 | 0 | 0 | - | - | - |
| `size/control` | - | 73 | 73 | 73 | - | - | - |
| `size/currying` | - | 0 | 0 | 0 | - | - | - |
| `size/polymorphism` | - | 0 | 0 | 0 | - | - | - |
| `size/tzroutines` | - | 1062 | 1062 | 1062 | - | - | - |

**writable_data_bytes (bytes) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache | Tsuzuri strip | C | Rust | Go |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `size/hello` | - | 0 | 0 | 0 | 0 | 2632 | 18194 |
| `size/io` | - | 0 | 0 | 0 | - | - | - |
| `size/point` | - | 0 | 0 | 0 | - | - | - |
| `size/functional` | - | 0 | 0 | 0 | - | - | - |
| `size/computations` | - | 0 | 0 | 0 | - | - | - |
| `size/control` | - | 0 | 0 | 0 | - | - | - |
| `size/currying` | - | 0 | 0 | 0 | - | - | - |
| `size/polymorphism` | - | 0 | 0 | 0 | - | - | - |
| `size/tzroutines` | - | 3040 | 3040 | 3040 | - | - | - |

**executable_bytes (bytes) / native / Os / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 33944 | 33944 |
| `size/io` | - | 52968 | 52968 |
| `size/point` | - | 50344 | 50344 |
| `size/functional` | - | 34792 | 34792 |
| `size/computations` | - | 33432 | 33432 |
| `size/control` | - | 35000 | 35000 |
| `size/currying` | - | 33912 | 33912 |
| `size/polymorphism` | - | 33432 | 33432 |
| `size/tzroutines` | - | 94696 | 94696 |

**text_bytes (bytes) / native / Os / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 460 | 460 |
| `size/io` | - | 15196 | 15196 |
| `size/point` | - | 9064 | 9064 |
| `size/functional` | - | 2596 | 2596 |
| `size/computations` | - | 164 | 164 |
| `size/control` | - | 1400 | 1400 |
| `size/currying` | - | 448 | 448 |
| `size/polymorphism` | - | 164 | 164 |
| `size/tzroutines` | - | 37252 | 37252 |

**rodata_bytes (bytes) / native / Os / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 0 | 0 |
| `size/io` | - | 341 | 341 |
| `size/point` | - | 10072 | 10072 |
| `size/functional` | - | 288 | 288 |
| `size/computations` | - | 0 | 0 |
| `size/control` | - | 73 | 73 |
| `size/currying` | - | 0 | 0 |
| `size/polymorphism` | - | 0 | 0 |
| `size/tzroutines` | - | 1078 | 1078 |

**writable_data_bytes (bytes) / native / Os / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 0 | 0 |
| `size/io` | - | 0 | 0 |
| `size/point` | - | 0 | 0 |
| `size/functional` | - | 0 | 0 |
| `size/computations` | - | 0 | 0 |
| `size/control` | - | 0 | 0 |
| `size/currying` | - | 0 | 0 |
| `size/polymorphism` | - | 0 | 0 |
| `size/tzroutines` | - | 3040 | 3040 |

**executable_bytes (bytes) / native / Oz / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache | Tsuzuri strip | C | Rust | Go |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `size/hello` | - | 33944 | 33944 | 33880 | 33432 | 471736 | 1587714 |
| `size/io` | - | 54472 | 54472 | 51496 | - | - | - |
| `size/point` | - | 50648 | 50712 | 50104 | - | - | - |
| `size/functional` | - | 35048 | 35048 | 34056 | - | - | - |
| `size/computations` | - | 33464 | 33464 | 33432 | - | - | - |
| `size/control` | - | 35032 | 35032 | 34472 | - | - | - |
| `size/currying` | - | 34456 | 34456 | 33944 | - | - | - |
| `size/polymorphism` | - | 33464 | 33464 | 33432 | - | - | - |
| `size/tzroutines` | - | 98760 | 98760 | 87352 | - | - | - |

**text_bytes (bytes) / native / Oz / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache | Tsuzuri strip | C | Rust | Go |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `size/hello` | - | 468 | 468 | 468 | 48 | 218408 | 632452 |
| `size/io` | - | 15644 | 15644 | 15644 | - | - | - |
| `size/point` | - | 8700 | 8708 | 8700 | - | - | - |
| `size/functional` | - | 2720 | 2720 | 2720 | - | - | - |
| `size/computations` | - | 164 | 164 | 164 | - | - | - |
| `size/control` | - | 1688 | 1688 | 1688 | - | - | - |
| `size/currying` | - | 1048 | 1048 | 1048 | - | - | - |
| `size/polymorphism` | - | 164 | 164 | 164 | - | - | - |
| `size/tzroutines` | - | 33972 | 33972 | 33972 | - | - | - |

**rodata_bytes (bytes) / native / Oz / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache | Tsuzuri strip | C | Rust | Go |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `size/hello` | - | 0 | 0 | 0 | 4 | 24388 | 0 |
| `size/io` | - | 1381 | 1381 | 1381 | - | - | - |
| `size/point` | - | 10104 | 10104 | 10104 | - | - | - |
| `size/functional` | - | 336 | 336 | 336 | - | - | - |
| `size/computations` | - | 0 | 0 | 0 | - | - | - |
| `size/control` | - | 305 | 305 | 305 | - | - | - |
| `size/currying` | - | 88 | 88 | 88 | - | - | - |
| `size/polymorphism` | - | 0 | 0 | 0 | - | - | - |
| `size/tzroutines` | - | 1086 | 1086 | 1086 | - | - | - |

**writable_data_bytes (bytes) / native / Oz / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache | Tsuzuri strip | C | Rust | Go |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `size/hello` | - | 0 | 0 | 0 | 0 | 2632 | 18194 |
| `size/io` | - | 0 | 0 | 0 | - | - | - |
| `size/point` | - | 0 | 0 | 0 | - | - | - |
| `size/functional` | - | 0 | 0 | 0 | - | - | - |
| `size/computations` | - | 0 | 0 | 0 | - | - | - |
| `size/control` | - | 0 | 0 | 0 | - | - | - |
| `size/currying` | - | 0 | 0 | 0 | - | - | - |
| `size/polymorphism` | - | 0 | 0 | 0 | - | - | - |
| `size/tzroutines` | - | 3040 | 3040 | 3040 | - | - | - |

**object_bytes (bytes) / native / Oz / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri object |
| --- | ---: | ---: |
| `size/hello` | - | 3408 |
| `size/io` | - | 58096 |
| `size/point` | - | 392 |
| `size/functional` | - | 5632 |
| `size/computations` | - | 336 |
| `size/control` | - | 336 |
| `size/currying` | - | 3968 |
| `size/polymorphism` | - | 336 |
| `size/tzroutines` | - | 142040 |

**wasm_bytes (bytes) / wasm32 / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 1965 | 1965 |
| `size/io` | - | 26415 | 26415 |
| `size/point` | - | 219 | 219 |
| `size/functional` | - | 12954 | 12954 |
| `size/currying` | - | 5040 | 5040 |

**wasm_code_bytes (bytes) / wasm32 / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 1596 | 1596 |
| `size/io` | - | 25978 | 25978 |
| `size/point` | - | 151 | 151 |
| `size/functional` | - | 12289 | 12289 |
| `size/currying` | - | 4577 | 4577 |

**wasm_data_bytes (bytes) / wasm32 / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 210 | 210 |
| `size/io` | - | 61 | 61 |
| `size/point` | - | 0 | 0 |
| `size/functional` | - | 342 | 342 |
| `size/currying` | - | 274 | 274 |

**wasm_code_bytes (bytes) / wasm32 / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 82 | 82 |
| `size/io` | - | 11677 | 11677 |
| `size/point` | - | 16 | 16 |
| `size/functional` | - | 5937 | 5937 |
| `size/currying` | - | 74 | 74 |

**wasm_data_bytes (bytes) / wasm32 / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 0 | 0 |
| `size/io` | - | 41 | 41 |
| `size/point` | - | 0 | 0 |
| `size/functional` | - | 13 | 13 |
| `size/currying` | - | 0 | 0 |

**wasm_bytes (bytes) / wasm32 / Os / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 194 | 194 |
| `size/io` | - | 9244 | 9244 |
| `size/point` | - | 74 | 74 |
| `size/functional` | - | 5388 | 5388 |
| `size/currying` | - | 169 | 169 |

**wasm_code_bytes (bytes) / wasm32 / Os / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 82 | 82 |
| `size/io` | - | 8979 | 8979 |
| `size/point` | - | 16 | 16 |
| `size/functional` | - | 4895 | 4895 |
| `size/currying` | - | 74 | 74 |

**wasm_data_bytes (bytes) / wasm32 / Os / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 0 | 0 |
| `size/io` | - | 41 | 41 |
| `size/point` | - | 0 | 0 |
| `size/functional` | - | 274 | 274 |
| `size/currying` | - | 0 | 0 |

**wasm_bytes (bytes) / wasm32 / Oz / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 194 | 194 |
| `size/io` | - | 8555 | 8555 |
| `size/point` | - | 74 | 74 |
| `size/functional` | - | 5447 | 5447 |
| `size/currying` | - | 1730 | 1730 |

**wasm_code_bytes (bytes) / wasm32 / Oz / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 82 | 82 |
| `size/io` | - | 8272 | 8272 |
| `size/point` | - | 16 | 16 |
| `size/functional` | - | 4896 | 4896 |
| `size/currying` | - | 1517 | 1517 |

**wasm_data_bytes (bytes) / wasm32 / Oz / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | Tsuzuri nocache |
| --- | ---: | ---: | ---: |
| `size/hello` | - | 0 | 0 |
| `size/io` | - | 41 | 41 |
| `size/point` | - | 0 | 0 |
| `size/functional` | - | 306 | 306 |
| `size/currying` | - | 73 | 73 |

**run `v2027-01-01-apps`** / 2027-01-01T13:15:41.479Z / commit `694ee285d13f`

- CPU: Apple M3 / arm64 / 8 cores / darwin 27.2.1
- Clang: Apple clang version 21.0.0 (clang-2100.5.3.3) / rustc: rustc 1.100.1 (20ddd0171 2026-11-25) / Node: v26.15.1
- Tsuzuri SHA-256: `328b65de8011f7e3e1d3800288df0b33cd34a3c3effb9a6681c76d09edc6ec11`

**wall_time (ms) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | C | C++ | Rust | Zig | Go |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `apps/tokenize` | 200000 | 1.500 | 7.918 | 3.051 | 7.506 | 10.574 | 7.292 |
| `apps/format_join` | 100000 | 1.289 | 12.402 | 4.643 | 5.935 | 15.352 | 6.816 |
| `apps/csv_aggregate` | 100000 | 1.672 | 20.085 | 7.071 | 12.128 | 21.769 | 12.478 |
| `apps/map_count` | 200000 | 2.583 | 3.780 | 3.901 | 2.960 | 6.504 | 9.869 |
| `apps/record_sort` | 200000 | 2.616 | 3.261 | 3.312 | 4.492 | 6.888 | 5.104 |
| `apps/tree_transform` | 256 | 7.025 | 11.166 | 17.543 | 12.687 | 11.527 | 7.354 |
| `apps/binary_trees` | 2000 | 12.151 | 21.959 | 37.397 | 26.715 | 22.508 | 14.733 |
| `apps/closure_pipeline` | 1000000 | 1.102 | 2.011 | 2.833 | 2.022 | 6.841 | 2.638 |
| `apps/filter_pipeline` | 1000000 | 0.254 | 0.818 | 0.940 | 0.736 | 5.582 | 2.060 |
| `apps/graph_bfs` | 100000 | 3.128 | 2.973 | 3.000 | 3.027 | 6.693 | 3.440 |
| `apps/spectral_norm` | 500 | 7.349 | 6.120 | 6.120 | 6.036 | 8.669 | 6.521 |

**cpu_time (ms) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | C | C++ | Rust | Zig | Go |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `apps/tokenize` | 200000 | 1.500 | 7.920 | 3.053 | 7.501 | 10.585 | 8.637 |
| `apps/format_join` | 100000 | 1.289 | 12.404 | 4.644 | 5.934 | 15.354 | 8.186 |
| `apps/csv_aggregate` | 100000 | 1.672 | 20.087 | 7.072 | 12.127 | 21.767 | 14.543 |
| `apps/map_count` | 200000 | 2.583 | 3.781 | 3.902 | 2.960 | 6.504 | 9.907 |
| `apps/record_sort` | 200000 | 2.616 | 3.264 | 3.312 | 4.491 | 6.888 | 5.297 |
| `apps/tree_transform` | 256 | 7.024 | 11.166 | 17.542 | 12.686 | 11.540 | 8.843 |
| `apps/binary_trees` | 2000 | 12.150 | 21.968 | 37.395 | 26.713 | 22.536 | 16.481 |
| `apps/closure_pipeline` | 1000000 | 1.101 | 2.011 | 2.834 | 2.022 | 6.842 | 2.782 |
| `apps/filter_pipeline` | 1000000 | 0.254 | 0.820 | 0.941 | 0.736 | 5.582 | 2.346 |
| `apps/graph_bfs` | 100000 | 3.129 | 2.975 | 3.001 | 3.026 | 6.697 | 3.778 |
| `apps/spectral_norm` | 500 | 7.348 | 6.121 | 6.120 | 6.036 | 8.669 | 6.541 |

**peak_rss (bytes) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri | C | C++ | Rust | Zig | Go |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `apps/tokenize` | 200000 | 5095424 | 12566528 | 12484608 | 20725760 | 15859712 | 14270464 |
| `apps/format_join` | 100000 | 3768320 | 11829248 | 8585216 | 16875520 | 29720576 | 13549568 |
| `apps/csv_aggregate` | 100000 | 2555904 | 7421952 | 7421952 | 12500992 | 9207808 | 13991936 |
| `apps/map_count` | 200000 | 1769472 | 1753088 | 1720320 | 1818624 | 1851392 | 4325376 |
| `apps/record_sort` | 200000 | 8175616 | 11386880 | 11370496 | 11436032 | 11419648 | 14565376 |
| `apps/tree_transform` | 256 | 1851392 | 1867776 | 1884160 | 1933312 | 1884160 | 10747904 |
| `apps/binary_trees` | 2000 | 1818624 | 1802240 | 1802240 | 1835008 | 1818624 | 10977280 |
| `apps/closure_pipeline` | 1000000 | 1720320 | 17760256 | 17743872 | 17825792 | 17776640 | 21233664 |
| `apps/filter_pipeline` | 1000000 | 1720320 | 19857408 | 21872640 | 19955712 | 19939328 | 31768576 |
| `apps/graph_bfs` | 100000 | 13762560 | 15351808 | 15335424 | 15400960 | 15400960 | 18907136 |
| `apps/spectral_norm` | 500 | 1769472 | 1736704 | 1753088 | 1835008 | 1753088 | 4423680 |

**alloc_calls (count) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri |
| --- | ---: | ---: |
| `apps/tokenize` | 200000 | 3 |
| `apps/format_join` | 100000 | 1 |
| `apps/csv_aggregate` | 100000 | 4 |
| `apps/map_count` | 200000 | 16 |
| `apps/record_sort` | 200000 | 2 |
| `apps/tree_transform` | 256 | 397202 |
| `apps/binary_trees` | 2000 | 1018000 |
| `apps/closure_pipeline` | 1000000 | 4 |
| `apps/filter_pipeline` | 1000000 | 0 |
| `apps/graph_bfs` | 100000 | 7 |
| `apps/spectral_norm` | 500 | 41 |

**alloc_bytes (bytes) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri |
| --- | ---: | ---: |
| `apps/tokenize` | 200000 | 4295731 |
| `apps/format_join` | 100000 | 2100000 |
| `apps/csv_aggregate` | 100000 | 1720804 |
| `apps/map_count` | 200000 | 36768 |
| `apps/record_sort` | 200000 | 6400000 |
| `apps/tree_transform` | 256 | 9532848 |
| `apps/binary_trees` | 2000 | 16288000 |
| `apps/closure_pipeline` | 1000000 | 64 |
| `apps/filter_pipeline` | 1000000 | 0 |
| `apps/graph_bfs` | 100000 | 13600008 |
| `apps/spectral_norm` | 500 | 164000 |

**run `v2027-01-01-compiler`** / 2027-01-01T13:41:00.763Z / commit `694ee285d13f`

- CPU: Apple M3 / arm64 / 8 cores / darwin 27.2.1
- Clang: Apple clang version 21.0.0 (clang-2100.5.3.3) / rustc: rustc 1.100.1 (20ddd0171 2026-11-25) / Node: v26.15.1
- Tsuzuri SHA-256: `328b65de8011f7e3e1d3800288df0b33cd34a3c3effb9a6681c76d09edc6ec11`

**wall_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check |
| --- | ---: | ---: |
| `frontend/hello` | - | 56.208 |
| `frontend/synthetic-200` | 200 | 244.270 |
| `frontend/synthetic-1000` | 1000 | 1225.840 |

**cpu_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check |
| --- | ---: | ---: |
| `frontend/hello` | - | 150.000 |
| `frontend/synthetic-200` | 200 | 660.000 |
| `frontend/synthetic-1000` | 1000 | 2880.000 |

**user_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check |
| --- | ---: | ---: |
| `frontend/hello` | - | 150.000 |
| `frontend/synthetic-200` | 200 | 630.000 |
| `frontend/synthetic-1000` | 1000 | 2750.000 |

**sys_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check |
| --- | ---: | ---: |
| `frontend/hello` | - | 0.000 |
| `frontend/synthetic-200` | 200 | 30.000 |
| `frontend/synthetic-1000` | 1000 | 130.000 |

**peak_rss (bytes) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check |
| --- | ---: | ---: |
| `frontend/hello` | - | 45645824 |
| `frontend/synthetic-200` | 200 | 131121152 |
| `frontend/synthetic-1000` | 1000 | 471433216 |

**phase_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check |
| --- | ---: | ---: |
| `frontend/hello [load]` | - | 0.332 |
| `frontend/hello [cache]` | - | 0.010 |
| `frontend/hello [parse]` | - | 4.356 |
| `frontend/hello [check]` | - | 40.163 |
| `frontend/hello [specialize]` | - | 4.751 |
| `frontend/hello [closures]` | - | 0.049 |
| `frontend/hello [ownership]` | - | 0.609 |
| `frontend/hello [total]` | - | 51.183 |
| `frontend/synthetic-200 [load]` | 200 | 22.396 |
| `frontend/synthetic-200 [cache]` | 200 | 0.015 |
| `frontend/synthetic-200 [parse]` | 200 | 10.912 |
| `frontend/synthetic-200 [check]` | 200 | 139.701 |
| `frontend/synthetic-200 [specialize]` | 200 | 17.904 |
| `frontend/synthetic-200 [closures]` | 200 | 3.740 |
| `frontend/synthetic-200 [ownership]` | 200 | 24.775 |
| `frontend/synthetic-200 [total]` | 200 | 237.993 |
| `frontend/synthetic-1000 [load]` | 1000 | 108.723 |
| `frontend/synthetic-1000 [cache]` | 1000 | 0.021 |
| `frontend/synthetic-1000 [parse]` | 1000 | 40.981 |
| `frontend/synthetic-1000 [check]` | 1000 | 697.356 |
| `frontend/synthetic-1000 [specialize]` | 1000 | 77.152 |
| `frontend/synthetic-1000 [closures]` | 1000 | 21.587 |
| `frontend/synthetic-1000 [ownership]` | 1000 | 185.589 |
| `frontend/synthetic-1000 [total]` | 1000 | 1217.445 |

**wall_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri emit-llvm |
| --- | ---: | ---: |
| `frontend/hello` | - | 58.721 |
| `frontend/synthetic-200` | 200 | 386.851 |
| `frontend/synthetic-1000` | 1000 | 2069.733 |

**cpu_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri emit-llvm |
| --- | ---: | ---: |
| `frontend/hello` | - | 160.000 |
| `frontend/synthetic-200` | 200 | 1030.000 |
| `frontend/synthetic-1000` | 1000 | 5320.000 |

**user_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri emit-llvm |
| --- | ---: | ---: |
| `frontend/hello` | - | 160.000 |
| `frontend/synthetic-200` | 200 | 990.000 |
| `frontend/synthetic-1000` | 1000 | 5150.000 |

**sys_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri emit-llvm |
| --- | ---: | ---: |
| `frontend/hello` | - | 0.000 |
| `frontend/synthetic-200` | 200 | 40.000 |
| `frontend/synthetic-1000` | 1000 | 170.000 |

**peak_rss (bytes) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri emit-llvm |
| --- | ---: | ---: |
| `frontend/hello` | - | 52084736 |
| `frontend/synthetic-200` | 200 | 158318592 |
| `frontend/synthetic-1000` | 1000 | 552697856 |

**phase_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri emit-llvm |
| --- | ---: | ---: |
| `frontend/hello [load]` | - | 0.316 |
| `frontend/hello [cache]` | - | 0.003 |
| `frontend/hello [parse]` | - | 3.851 |
| `frontend/hello [check]` | - | 36.268 |
| `frontend/hello [specialize]` | - | 4.378 |
| `frontend/hello [closures]` | - | 0.041 |
| `frontend/hello [ownership]` | - | 0.545 |
| `frontend/hello [emit]` | - | 6.064 |
| `frontend/hello [total]` | - | 53.556 |
| `frontend/synthetic-200 [load]` | 200 | 22.330 |
| `frontend/synthetic-200 [cache]` | 200 | 0.002 |
| `frontend/synthetic-200 [parse]` | 200 | 11.064 |
| `frontend/synthetic-200 [check]` | 200 | 149.432 |
| `frontend/synthetic-200 [specialize]` | 200 | 17.709 |
| `frontend/synthetic-200 [closures]` | 200 | 3.638 |
| `frontend/synthetic-200 [ownership]` | 200 | 24.466 |
| `frontend/synthetic-200 [emit]` | 200 | 128.748 |
| `frontend/synthetic-200 [total]` | 200 | 380.974 |
| `frontend/synthetic-1000 [load]` | 1000 | 109.179 |
| `frontend/synthetic-1000 [cache]` | 1000 | 0.002 |
| `frontend/synthetic-1000 [parse]` | 1000 | 38.671 |
| `frontend/synthetic-1000 [check]` | 1000 | 671.907 |
| `frontend/synthetic-1000 [specialize]` | 1000 | 76.330 |
| `frontend/synthetic-1000 [closures]` | 1000 | 20.828 |
| `frontend/synthetic-1000 [ownership]` | 1000 | 173.424 |
| `frontend/synthetic-1000 [emit]` | 1000 | 844.659 |
| `frontend/synthetic-1000 [total]` | 1000 | 2061.649 |

**run `v2027-01-01-packages`** / 2027-01-01T13:41:43.474Z / commit `694ee285d13f`

- CPU: Apple M3 / arm64 / 8 cores / darwin 27.2.1
- Clang: Apple clang version 21.0.0 (clang-2100.5.3.3) / rustc: rustc 1.100.1 (20ddd0171 2026-11-25) / Node: v26.15.1
- Tsuzuri SHA-256: `328b65de8011f7e3e1d3800288df0b33cd34a3c3effb9a6681c76d09edc6ec11`

**wall_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check | Tsuzuri check-no-kg | Tsuzuri check-uncached |
| --- | ---: | ---: | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 514.875 | 188.735 | 557.727 |

**cpu_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check | Tsuzuri check-no-kg | Tsuzuri check-uncached |
| --- | ---: | ---: | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 830.000 | 290.000 | 1410.000 |

**user_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check | Tsuzuri check-no-kg | Tsuzuri check-uncached |
| --- | ---: | ---: | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 700.000 | 240.000 | 1340.000 |

**sys_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check | Tsuzuri check-no-kg | Tsuzuri check-uncached |
| --- | ---: | ---: | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 130.000 | 50.000 | 70.000 |

**peak_rss (bytes) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check | Tsuzuri check-no-kg | Tsuzuri check-uncached |
| --- | ---: | ---: | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 219889664 | 140853248 | 259440640 |

**phase_time (ms) / native / none / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri check | Tsuzuri check-no-kg | Tsuzuri check-uncached |
| --- | ---: | ---: | ---: | ---: |
| `packages/sdk-500-used-3 [load]` | 500 | 55.229 | 55.139 | 54.479 |
| `packages/sdk-500-used-3 [cache]` | 500 | 3.198 | 3.274 | 0.023 |
| `packages/sdk-500-used-3 [parse]` | 500 | 12.199 | 12.186 | 21.464 |
| `packages/sdk-500-used-3 [check]` | 500 | 72.598 | 69.339 | 316.205 |
| `packages/sdk-500-used-3 [kg-capture]` | 500 | 22.635 | - | - |
| `packages/sdk-500-used-3 [specialize]` | 500 | 12.097 | 11.796 | 43.758 |
| `packages/sdk-500-used-3 [closures]` | 500 | 0.758 | 0.717 | 9.650 |
| `packages/sdk-500-used-3 [ownership]` | 500 | 3.268 | 2.525 | 69.824 |
| `packages/sdk-500-used-3 [disk-root-incremental]` | 500 | 0.000 | 0.000 | - |
| `packages/sdk-500-used-3 [kg-model]` | 500 | 27.480 | - | - |
| `packages/sdk-500-used-3 [kg-brief]` | 500 | 110.693 | - | - |
| `packages/sdk-500-used-3 [kg-views]` | 500 | 22.340 | - | - |
| `packages/sdk-500-used-3 [kg-publish]` | 500 | 8.949 | - | - |
| `packages/sdk-500-used-3 [total]` | 500 | 508.456 | 183.458 | 551.323 |

**wall_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-o0 |
| --- | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 406.762 |

**cpu_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-o0 |
| --- | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 810.000 |

**user_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-o0 |
| --- | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 720.000 |

**sys_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-o0 |
| --- | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 90.000 |

**peak_rss (bytes) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-o0 |
| --- | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 206700544 |

**phase_time (ms) / native / O0 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-o0 |
| --- | ---: | ---: |
| `packages/sdk-500-used-3 [load]` | 500 | 55.669 |
| `packages/sdk-500-used-3 [cache]` | 500 | 16.247 |
| `packages/sdk-500-used-3 [summary-plan]` | 500 | 83.990 |
| `packages/sdk-500-used-3 [check]` | 500 | 21.943 |
| `packages/sdk-500-used-3 [kg-capture]` | 500 | 5.884 |
| `packages/sdk-500-used-3 [specialize]` | 500 | 1.433 |
| `packages/sdk-500-used-3 [closures]` | 500 | 0.090 |
| `packages/sdk-500-used-3 [ownership]` | 500 | 1.336 |
| `packages/sdk-500-used-3 [kg-model]` | 500 | 8.904 |
| `packages/sdk-500-used-3 [emit]` | 500 | 12.511 |
| `packages/sdk-500-used-3 [tool.backend.fast]` | 500 | 10.399 |
| `packages/sdk-500-used-3 [tool.clang]` | 500 | 33.134 |
| `packages/sdk-500-used-3 [total]` | 500 | 401.057 |

**wall_time (ms) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-o3 |
| --- | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 252.340 |

**cpu_time (ms) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-o3 |
| --- | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 420.000 |

**user_time (ms) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-o3 |
| --- | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 340.000 |

**sys_time (ms) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-o3 |
| --- | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 70.000 |

**peak_rss (bytes) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-o3 |
| --- | ---: | ---: |
| `packages/sdk-500-used-3` | 500 | 74612736 |

**phase_time (ms) / native / O3 / generic / 中央値**

| 種目 | 仕事量 | Tsuzuri build-o3 |
| --- | ---: | ---: |
| `packages/sdk-500-used-3 [load]` | 500 | 56.591 |
| `packages/sdk-500-used-3 [cache]` | 500 | 15.355 |
| `packages/sdk-500-used-3 [summary-plan]` | 500 | 21.289 |
| `packages/sdk-500-used-3 [check]` | 500 | 21.363 |
| `packages/sdk-500-used-3 [specialize]` | 500 | 1.417 |
| `packages/sdk-500-used-3 [closures]` | 500 | 0.091 |
| `packages/sdk-500-used-3 [ownership]` | 500 | 1.374 |
| `packages/sdk-500-used-3 [emit]` | 500 | 21.022 |
| `packages/sdk-500-used-3 [split]` | 500 | 1.569 |
| `packages/sdk-500-used-3 [units]` | 500 | 1.640 |
| `packages/sdk-500-used-3 [tool.clang]` | 500 | 91.625 |
| `packages/sdk-500-used-3 [total]` | 500 | 247.160 |
<!-- /generated:perf-metrics -->

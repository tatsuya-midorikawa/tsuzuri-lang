# Tsuzuri ベンチマーク最新結果

> 本ファイルは現行最新バージョン（`tsuzuri 2026.12.22+stable.1`・コミット `21fc5ed07a61`）における同一環境一括実測スナップショットのみを収録します（[algorithm/](algorithm/README.md) 配下の多言語・5 観点アルゴリズム比較ベンチマークを含む全スイートが反映対象です）。インタラクティブ・グラフ版は [results.html](results.html)、詳細な計測プロトコルおよびスキーマ仕様は [../_docs/benchmarks.md](../_docs/benchmarks.md)・[../_docs/ai-cost.md](../_docs/ai-cost.md) を参照してください。

---

## 1. エグゼクティブ・スコアカード

```text
+----------------------------------+---------------------------------------------------------+
| カテゴリ                         | 最新実測ハイライト (Apple M1 Max / macOS 27.3 arm64)    |
+----------------------------------+---------------------------------------------------------+
| 多言語横断マイクロベンチ (38種目)| 相対性能 >=0.99: 29/38 | >=0.96: 33/38 | 対 Go 35/38    |
| 実アプリケーション比較   (11種目)| 11種目幾何平均 3.56ms (10種目 4.49ms) | RSS 2.94 MiB    |
| アルゴリズム 5観点比較 (deflate) | 9言語3試行: 2.45ms (FP 3.27ms) | -O3 629ms | Strip 116KB|
| アルゴリズム 5観点比較 (regex)   | 9言語3試行: 1.04ms (FP 1.23ms) | -O3 828ms | Strip 133KB|
| アルゴリズム 5観点比較 (dijkstra)| 9言語3試行: 3.43ms (FP 4.65ms) | -O3 480ms | Strip 100KB|
| フロントエンド・デバッグビルド   | 20モジュール(std・ランタイムwarm) -O0:157ms | -O3編集:233ms |
| リリース・ウォーム・縮小解析     | syn200 -O3編集:893ms | ウォーム12.0ms | -O0編集168ms    |
| バイナリサイズ & メモリ          | hello -O3 33.9KB(__text 484B) | wasm32 -O3/-Oz 194B     |
| 並列・数値・線形代数・FFT・GPU   | r64混合 7.66ms | dyn 4.52ms | Vulkan 1024² Auto 2.90ms  |
| AI エージェント作業コスト        | kg callers: 107 tok (1/29.4) | tests-for: 84 tok (1/11.5)|
+----------------------------------+---------------------------------------------------------+
```

- **処理時間・レイテンシ・サイズ・RSS・トークン数**はすべて**数値が小さいほど良好**です。
- **相対性能**は各行の最速実装を `1.000` とした比率（`最速時間 / Tsuzuri 時間`）であり、**`1.000` に近いほど高速**です。

---

## 2. 計測環境・共通条件

| 項目 | 内容 |
| --- | --- |
| **コンパイラ** | `tsuzuri 2026.12.22+stable.1`（`origin/main` コミット `21fc5ed07a61`、`2026-12-29` Release ビルド、SHA-256 `a459359712ad4e986cdaaa1251adb97409f64634ae867e269bc1e6dd69bd59f6`、`dirty: false`。ソース識別: `src` `4cd767d2` / `crates` `a66804e1` / `std` `a5a03e26` / `guide` `7ac1a854` / `Cargo.toml` `d53b61be` / `Cargo.lock` `29b70802`。`benchmarks/run-fft.mjs` のみ旧 API 名修正コミット `5cdaa059` 上で同一コンパイラバイナリにより計測） |
| **構成** | Apple の `ld` でリンクする開発構成（`tsuzuri toolchain info`: `distribution: none`、`TSUZURI_CLANG=/usr/bin/clang`［Apple Clang 21.0.0］、`wasm-ld` Homebrew LLD 22.1.8、`llvm-link` / `llvm-objdump` Homebrew LLVM 23.1.8、`DOTNET_ROLL_FORWARD=Major`）。VSIX 同梱ツールチェーン構成との 3 点の差異は [../_docs/benchmarks.md](../_docs/benchmarks.md#ベンチマークの構成と-vsix-の構成の違い) を参照 |
| **ハードウェア / OS** | Apple M1 Max（10 論理コア、`arm64`、64 GiB RAM）/ macOS 27.3（Darwin 27.3.0） |
| **比較ツールチェーン** | Apple Clang 21.0.0（`clang-2100.5.3.3`）、`rustc 1.100.1`、Go `go1.27.5`、Zig `0.16.0`（`ReleaseSafe`）、.NET SDK `11.0.101`（ランタイム `.NET 11.0.1`）、Node.js `v26.15.1`、Python `3.14.11` |
| **GPU ランタイム** | MoltenVK `1.4.2`（Vulkan、`vulkan-loader 1.4.370.0`） |
| **最適化・演算条件** | `-O3`、`cpu_mode: generic`、`-fno-fast-math`、`-ffp-contract=off`（厳密 IEEE 754・安全性検査有効） |
| **集計方式** | ウォームアップ後の単調時計ウォールタイム中央値。横断比較（§3）は独立 3 試行 × 12〜15 サンプル、アルゴリズム比較（§5 の `deflate`・`regex`・`dijkstra` 全 3 種）は言語順序を変えた独立 3 試行 × 9 サンプルの中央値と最小〜最大（[記録の規約 4](../_docs/benchmarks.md#記録の規約) に従い、3 試行の幅が重ならない厳密 1 位のみ太字） |
| **負荷・生データ** | 計測時ロードアベレージ `3.7〜8.2`（初期ウォームアップ直前のみ `26.05`）。生データは `target/perf/v2026-12-29-{managed-1..3,core,apps,algorithm,algorithm-t2,algorithm-t3,compiler,packages,build,build-200,lsp,decimal,fixed,rational,dyn,blas,fft,ai-cost}` に保存 |

---

## 3. 多言語横断マイクロベンチマーク（38 ワークロード × 7 言語）

すべてのワークロードで境界条件 25 ケースおよび本計測サンプルのチェックサム完全一致を検証済みです（独立 3 試行中央値、単位: **ms / 呼び出し**、太字は行内最速）。

### 3.1 制御構文・コレクション・クロージャ・数値演算（`control` 16 種目）

| ワークロード | 入力サイズ | Tsuzuri | C | C++ | Rust | Go | C# | JavaScript | 最速実装 | 相対性能 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | ---: |
| `while_mix` | 800,000 | 1.251 | 1.252 | **1.250** | 1.252 | 1.504 | 1.501 | 40.128 | C++ | `0.999` |
| `for_mix` | 800,000 | 1.997 | 1.249 | **1.248** | 1.249 | 1.503 | 1.502 | 40.014 | C++ | `0.625` |
| `tail_mix` | 800,000 | 1.251 | 1.250 | 1.252 | **1.249** | 1.504 | 1.506 | 39.144 | Rust | `0.998` |
| `tail_if_mix` | 800,000 | 1.250 | 1.250 | 1.251 | **1.248** | 1.503 | 1.498 | 39.074 | Rust | `0.998` |
| `tail_builtin_mix` | 800,000 | **1.246** | 1.249 | 1.252 | 1.248 | 1.507 | 1.498 | 39.005 | **Tsuzuri** | `1.000` |
| `match_dispatch` | 800,000 | **0.250** | 0.407 | 0.408 | 0.252 | 1.239 | 1.466 | 46.452 | **Tsuzuri** | `1.000` |
| `array_sum` | 400,000 | **0.135** | 0.352 | 0.352 | 0.352 | 0.626 | 0.749 | 14.688 | **Tsuzuri** | `1.000` |
| `array_index_sum` | 400,000 | 0.348 | 0.348 | 0.351 | **0.341** | 0.625 | 0.745 | 14.640 | Rust | `0.979` |
| `array_copy` | 200,000 | 0.307 | **0.303** | 0.308 | 0.309 | 0.484 | 0.571 | 11.936 | C | `0.989` |
| `list_sum` | 10,000 | **0.0034** | 0.193 | 0.194 | 0.194 | 0.100 | 0.234 | 0.587 | **Tsuzuri** | `1.000` |
| `closure_capture` | 100,000 | 0.188 | 0.187 | **0.187** | 0.187 | 0.224 | 0.191 | 5.002 | C++ | `0.998` |
| `closure_churn` | 100,000 | 0.627 | 0.623 | **0.623** | 0.892 | 0.798 | 2.248 | 11.726 | C++ | `0.993` |
| `record_pipeline` | 800,000 | 1.251 | **1.249** | 1.250 | 1.250 | 1.502 | 1.502 | 38.550 | C | `0.999` |
| `integer128_mix` | 200,000 | 0.570 | **0.510** | 0.511 | 0.511 | 0.619 | 0.695 | 12.156 | C | `0.894` |
| `float32_mix` | 400,000 | 0.876 | 0.875 | 0.875 | **0.874** | 0.878 | 0.875 | 6.645 | Rust | `0.998` |
| `float64_mix` | 400,000 | 0.874 | 0.874 | 0.875 | 0.874 | 0.876 | **0.873** | 3.606 | C# | `0.999` |

### 3.2 数値計算・UTF 処理・フォーマット・並行スコープ（`cpp` 12 種目）

| ワークロード | 入力サイズ | Tsuzuri | C++ | Rust | Go | C# | JavaScript | 最速実装 | 相対性能 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | ---: |
| `integer_mix` | 2,000,000 | 3.122 | 3.123 | **3.121** | 3.749 | 3.124 | 68.945 | Rust | `1.000` |
| `mandelbrot` | 243 × 243 | 12.930 | 12.943 | **12.913** | 13.096 | 14.789 | 13.980 | Rust | `0.999` |
| `array_sum` | 800,000 | **0.270** | 0.723 | 0.726 | 1.206 | 1.527 | 28.745 | **Tsuzuri** | `1.000` |
| `utf16_scan` | 26,215 | **0.0179** | 0.0318 | 0.0242 | 0.0313 | 0.0280 | 0.0665 | **Tsuzuri** | `1.000` |
| `utf16_compare` | 26,215 | 0.0165 | 0.0797 | 0.0479 | 0.0623 | 0.0181 | **0.0081** | JavaScript | `0.494` |
| `utf16_validate` | 26,215 | **0.0579** | 0.0819 | 0.1168 | 0.0908 | 0.0745 | 0.3165 | **Tsuzuri** | `1.000` |
| `utf8_roundtrip` | 26,215 | **0.0832** | 0.1267 | 0.1314 | 0.2790 | 0.0959 | 0.3668 | **Tsuzuri** | `1.000` |
| `format_parse` | 5,000 | **0.1293** | 0.3215 | 1.0929 | 0.2606 | 0.2676 | 0.7019 | **Tsuzuri** | `1.000` |
| `math_intrinsics` | 50,000 | 0.5007 | 0.5014 | 0.5008 | 0.5164 | **0.5003** | 0.5010 | C# | `0.999` |
| `task_sequence` | 50,000 | **0.0780** | 0.0781 | 0.0780 | 0.1337 | 0.7527 | 1.7887 | **Tsuzuri** | `1.000` |
| `task_sequential` | 50,000 | 1.249 | 1.250 | 1.251 | 1.506 | **1.249** | 27.707 | C# | `0.999` |
| `task_parallel` | 50,000 | **0.229** | 0.264 | 0.275 | 0.328 | 0.270 | 23.283 | **Tsuzuri** | `1.000` |

> 単体 `Mix.tz`（`run.mjs`、5,000,000 反復）では Native `-O3` が **7.88 ms**（C: **7.92 ms**）、WebAssembly `wasm32 -O3` が **8.17 ms**（モジュールサイズ **329 B**）と同等です。

### 3.3 コンピュテーション式・モナド抽象化（`computations` 10 種目）

`Tsuzuri (CE)` はコンピュテーション式構文（3 試行中央値）、`Tsuzuri (Direct)` は等価な直接制御フロー記述です。すべての種目で CE による追加ヒープ確保は **0 回**です。

| ワークロード | 入力サイズ | Tsuzuri (CE) | Tsuzuri (Direct) | C++ | Rust | Go | C# | JavaScript | 最速実装 | 相対性能 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | ---: |
| `bind` | 200,000 | 0.313 | 0.313 | 0.313 | 0.313 | 0.376 | **0.312** | 9.757 | C# | `0.999` |
| `checked` | 200,000 | 0.509 | 0.500 | 0.501 | **0.500** | 0.819 | 0.803 | 13.815 | Rust | `0.981` |
| `delayed` | 50,000 | 0.127 | 0.127 | **0.126** | 0.127 | 0.176 | 0.180 | 7.577 | C++ | `0.993` |
| `array_for` | 820 | 0.00199 | 0.00197 | 0.00199 | 0.00199 | **0.00152** | 0.00253 | 0.07929 | Go | `0.764` |
| `array_bind` | 820 | 0.00195 | 0.00195 | 0.00198 | 0.00198 | **0.00152** | 0.00253 | 0.07895 | Go | `0.776` |
| `owned_capture` | 820 | 0.00260 | 0.00260 | **0.00258** | 0.00266 | 0.00294 | 0.00305 | 0.06412 | C++ | `0.991` |
| `std_option` | 200,000 | 0.439 | 0.438 | **0.438** | 0.438 | 0.548 | 0.521 | 12.951 | C++ | `0.998` |
| `std_result` | 200,000 | 0.509 | 0.510 | **0.500** | 0.500 | 0.804 | 0.742 | 14.680 | C++ | `0.983` |
| `std_option_owned` | 820 | **0.00151** | 0.00159 | 0.03245 | 0.00153 | 0.02757 | 0.02185 | 0.05765 | **Tsuzuri** | `1.000` |
| `std_option_length` | 200,000 | 0.375 | 0.381 | **0.375** | 0.438 | 0.591 | 0.567 | 13.562 | C++ | `1.000` |

#### 構造的差異および変化点に関する補足
- **`list_sum`**: Tsuzuri の組み込み連結リスト `[|T|]` はチャンク連続配列構造を採用しており、1 要素ずつヒープノードを確保する Go（0.100 ms）の約 29.5 倍、C / C++ / Rust の約 57 倍高速です（連続メモリ同士の比較は `array_sum` を参照）。
- **`format_parse` & `std_option_owned` & `task_parallel`**: 16B インライン SSO（PM16）・8 桁 SWAR 整数パース（PR44）・リテラル連結畳み込み（PR39）・適応的プリパークスピン（PR46）により、`format_parse`（0.129 ms）・`std_option_owned`（0.00151 ms）・`task_parallel`（0.229 ms）のすべてで全 7 言語最速です。
- **`utf16_compare`**: ネイティブ勢では Tsuzuri（0.0165 ms）が最速（Rust 0.0479 ms・Go 0.0623 ms・C++ 0.0797 ms）ですが、JavaScript（V8、0.0081 ms）は遅延ロープ（`ConsString`）かつ 1-byte Latin-1 保持により実体コピーを省略するためメモリモデルが異なります。
- **`control/for_mix` & `control/integer128_mix`**: 今スナップショットでは `for_mix`（1.997 ms vs C/C++/Rust 1.248〜1.249 ms）と `integer128_mix`（0.570 ms vs 0.510〜0.511 ms）でネイティブ参照より遅い値が出ています。一方 `control/array_sum`（0.135 ms）と `cpp/array_sum`（0.270 ms）は単一ループ融合により C / C++ / Rust の約 2.6〜2.7 倍高速です。

---

## 4. 実アプリケーション・ベンチマーク（`apps` 11 ワークロード × 6 言語）

全 6 言語（Tsuzuri・C11・C++20・Rust 1.100.1・Go 1.27.5・Zig 0.16.0 `ReleaseSafe`）を `2026-12-29` の同一実行（`target/perf/v2026-12-29-apps`、`dirty: false`、15 サンプル中央値、単位: **ms**）で全 11 種目まとめて計測した結果です。全 11 種目で Native `-O0` / `-O3` および WebAssembly `-O0` / `-O3` の各 275 ケース検証を通過し、全件 `live: 0` を確認しました。

- **11 種目幾何平均（`filter_pipeline` 含む、全 6 言語）**: ウォールタイム **Tsuzuri 3.56 ms**（C++ 7.45 ms・Go 7.60 ms・Rust 8.34 ms・C 9.15 ms・Zig 14.22 ms）、ピーク RSS **Tsuzuri 2.94 MiB**（C++ 5.46 MiB・C 5.59 MiB・Zig 6.42 MiB・Rust 6.47 MiB・Go 11.42 MiB）。
- **従来の 10 種目幾何平均（`filter_pipeline` 除く、全 6 言語）**: ウォールタイム **Tsuzuri 4.49 ms**（C++ 8.27 ms・Go 8.37 ms・Rust 9.51 ms・C 10.53 ms・Zig 14.99 ms）、ピーク RSS **Tsuzuri 3.18 MiB**（C++ 4.78 MiB・C 4.96 MiB・Zig 5.76 MiB・Rust 5.82 MiB・Go 10.61 MiB）。

| ワークロード | 入力サイズ | Tsuzuri | C | C++ | Rust | Go | Zig 0.16 | ピーク RSS（Tz / Go） | 特性メモ |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `tokenize` | 200,000 | **3.18** | 12.18 | 4.36 | 11.84 | 8.73 | 15.63 | **4.56** / 13.44 MiB | コンパクト文字列 + 16B SSO + `PM30`/`PM31`（3 allocs）で全言語最速・最小 RSS |
| `format_join` | 100,000 | **1.97** | 17.14 | 6.37 | 9.70 | 8.91 | 24.08 | **3.25** / 12.98 MiB | 1 alloc / 2.10 MB（`PM30`/`PM31`/`PR98`）で全言語最速・最小 RSS |
| `csv_aggregate` | 100,000 | **2.21** | 30.45 | 9.62 | 19.36 | 15.18 | 32.80 | **2.14** / 13.33 MiB | 4 allocs / 1.72 MB（`PM30`/`PM31`/`PM34`/`PR98`）で全言語最速・最小 RSS |
| `map_count` | 200,000 | **2.90** | 4.88 | 4.73 | 3.47 | 10.88 | 7.63 | 1.42 / 3.91 MiB | 単層表現（$\le 1,024$ 要素、16 allocs）で全言語最速 |
| `record_sort` | 200,000 | **3.44** | 4.71 | 4.76 | 6.16 | 5.74 | 9.13 | **7.45** / 13.69 MiB | 2 allocs（`PM33`・`PR37`）で全言語最速・最小 RSS |
| `tree_transform` | 256 | 11.73 | 20.79 | 26.66 | 20.78 | **10.50** | 20.90 | 1.47 / 10.06 MiB | FBIP セル再利用（PM21）で C/C++/Rust/Zig 比 1.77〜2.27× 高速、Go 比 RSS 1/6.8 |
| `binary_trees` | 2,000 | 22.83 | 40.65 | 56.90 | 44.11 | **19.67** | 40.98 | **1.41** / 10.33 MiB | C/Rust/Zig/C++ 比 1.78〜2.49× 高速、Go 比 RSS 1/7.3 |
| `closure_pipeline` | 1,000,000 | **2.15** | 3.46 | 4.11 | 3.46 | 2.83 | 9.14 | **8.95** / 19.81 MiB | エフェクト証明 `map->fold` 融合（PR43）で全言語最速・最小 RSS |
| `filter_pipeline` | 1,000,000 | **0.35** | 2.25 | 2.61 | 2.24 | 2.91 | 8.35 | **1.36** / 23.86 MiB | 3 段融合（`PR52`・`PR71`、**0 allocs**）※下記構造注記 |
| `graph_bfs` | 100,000 | 4.57 | 4.47 | 4.58 | 4.57 | **4.31** | 8.85 | **12.05** / 17.83 MiB | C / C++ / Rust と同等、`PM34` 早期解放で最小 RSS |
| `spectral_norm` | 500 | 9.09 | **8.73** | 8.74 | 8.82 | 9.12 | 9.63 | **1.41** / 3.95 MiB | 厳密 IEEE 754 昇順加算で同等、RSS は Go の約 1/2.8 |

> ※ **`filter_pipeline` の構造的差異（PR52 D3）**: 各言語の参照実装（C・C++・Rust・Go・Zig）は正格な段ごとに中間配列を実体化しており、Tsuzuri は正格な `Array.map |> Array.filter |> Array.fold` をコンパイラ融合によって中間配列ゼロ（0 allocs）で実行します。Rust のイテレータ連鎖や C++ の `std::views` など、中間配列を作らない慣用的な書き方は各言語にも存在します。

---

## 5. アルゴリズム 9 言語 × 5 観点ベンチマーク（`benchmarks/algorithm`: `deflate` / `regex` / `dijkstra`）

外部ライブラリを一切使わず各言語の標準プリミティブ・SIMD・イディオムのみで自己完結実装した中規模アルゴリズム（`deflate`・`regex`・`dijkstra`）を、**処理速度・メモリ（ピーク RSS）・SLOC・ビルド速度・バイナリサイズ** の 5 観点で 9 言語・10 実装（命令型 `Tsuzuri` と純粋関数型 `Tsuzuri (FP)` を併記）横断比較した結果です（詳細: [algorithm/README.md](algorithm/README.md)）。

全 3 スイート・全 10 実装を `2026-12-29` の同一環境で**言語順序を変えた独立 3 試行 × 9 サンプル**（生データ `target/perf/v2026-12-29-algorithm`・`algorithm-t2`・`algorithm-t3`、`dirty: false`）で計測しました。処理速度表の太字は [記録の規約 4](../_docs/benchmarks.md#記録の規約) に従い、全 10 実装と 3 試行の幅が重ならない厳密 1 位のみに付しています。

### 5.1 `deflate`（RFC 1951 Raw DEFLATE：1 MiB 混合コーパス）

外部圧縮ライブラリ不使用の RFC 1951 準拠圧縮器 2 種＋展開器です（1 MiB 混合コーパス `1,048,576 B`、境界条件 25 ケースおよび圧縮サイズ `fast: 230,360 B` / `default: 204,610 B`・展開 CRC-32 `0x5a19a188` 全言語完全一致）。

#### 5.1.1 処理速度比較（1 MiB 混合コーパス、独立 3 試行 × 9 サンプルの中央値と最小〜最大）

| 言語 | `deflate_fast`（L1 相当） | `deflate_default`（L6 相当） | `inflate`（展開） | 3 種目幾何平均 | 対 Tsuzuri 倍率（3 試行判定） |
| --- | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 1.959 ms (1.938〜1.979, 510.5 MiB/s) | 8.863 ms (8.863〜8.892, 112.8 MiB/s) | 0.852 ms (0.850〜0.852, 1,173.7 MiB/s) | 2.453 ms (2.449〜2.463) | `1.00x`（基準） |
| **Tsuzuri (FP)** | 2.389 ms (2.341〜2.413, 418.6 MiB/s) | 11.093 ms (10.980〜11.159, 90.1 MiB/s) | 1.304 ms (1.292〜1.336, 766.9 MiB/s) | 3.268 ms (3.214〜3.290) | `1.33x`（Tz が高速） |
| **C（C11）** | 1.998 ms (1.981〜2.018, 500.5 MiB/s) | 8.591 ms (8.507〜8.621, 116.4 MiB/s) | 0.813 ms (0.807〜0.814, 1,230.0 MiB/s) | 2.402 ms (2.400〜2.412) | `0.98x`（C が高速） |
| **C++20** | 1.945 ms (1.937〜1.978, 514.1 MiB/s) | **8.372 ms** (8.367〜8.435, 119.4 MiB/s) | **0.800 ms** (0.797〜0.802, 1,250.0 MiB/s) | **2.350 ms** (2.349〜2.374) | `0.96x`（C++ が高速） |
| **Rust** | **1.840 ms** (1.831〜1.867, 543.5 MiB/s) | 8.945 ms (8.830〜9.046, 111.8 MiB/s) | 0.923 ms (0.916〜0.942, 1,083.4 MiB/s) | 2.470 ms (2.462〜2.515) | 同等（1.01x） |
| **Zig 0.16（`ReleaseSafe`）** | 2.277 ms (2.241〜2.350, 439.2 MiB/s) | 9.146 ms (8.978〜9.597, 109.3 MiB/s) | 0.856 ms (0.852〜0.988, 1,168.2 MiB/s) | 2.613 ms (2.578〜2.814) | `1.07x`（Tz が高速） |
| **C#（.NET 11）** | 2.833 ms (2.798〜2.920, 353.0 MiB/s) | 10.546 ms (10.518〜10.947, 94.8 MiB/s) | 0.905 ms (0.904〜0.946, 1,105.0 MiB/s) | 3.001 ms (2.986〜3.115) | `1.22x`（Tz が高速） |
| **Go 1.27** | 3.224 ms (3.209〜3.240, 310.2 MiB/s) | 10.882 ms (10.857〜10.987, 91.9 MiB/s) | 0.922 ms (0.916〜0.924, 1,084.6 MiB/s) | 3.180 ms (3.179〜3.205) | `1.30x`（Tz が高速） |
| **JavaScript（Node.js v26）** | 4.723 ms (4.688〜4.731, 211.7 MiB/s) | 15.540 ms (15.482〜15.586, 64.4 MiB/s) | 1.940 ms (1.936〜2.071, 515.5 MiB/s) | 5.223 ms (5.209〜5.333) | `2.13x`（Tz が高速） |
| **Python 3.14** | 213.458 ms (199.961〜215.807, 4.7 MiB/s) | 856.528 ms (792.848〜871.634, 1.2 MiB/s) | 57.501 ms (57.092〜58.280, 17.4 MiB/s) | 219.067 ms (208.403〜222.147) | `89.3x`（Tz が高速） |

#### 5.1.2 メモリ・SLOC・ビルド速度・バイナリサイズ 総合比較（`deflate` 5 観点一覧）

| 言語 | 処理速度（3 試行幾何平均） | ピーク RSS（圧縮 / 展開） | SLOC（コア / 全体） | ビルド時間（`-O3` / `-O0`） | 成果物サイズ（`-O3` / Strip, `__text`） |
| --- | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 2.453 ms | 2.89 / 2.69 MiB | 829 / 955 行 | 628.6 / 168.2 ms（std・ランタイム warm） | 119.9 / 116.2 KB（`__text` 73.2 KB、Apple ld 開発構成） |
| **Tsuzuri (FP)** | 3.268 ms | 3.39 / 2.94 MiB | 860 / 1,010 行 | 934.5 / 282.5 ms（std・ランタイム warm） | 137.9 / 132.8 KB（`__text` 88.1 KB） |
| **C（C11）** | 2.402 ms | **2.70 / 2.52 MiB** | 836 / 971 行 | 285.3 / 92.0 ms | **50.8 / 50.1 KB**（`__text` 18.4 KB） |
| **C++20** | **2.350 ms** | 3.78 / 2.59 MiB | 795 / 924 行 | 1,263.9 / 1,015.8 ms | 72.0 / 69.3 KB（`__text` 22.6 KB） |
| **Rust** | 2.470 ms | 2.91 / 2.73 MiB | 1,085 / 1,241 行 | 1,513.9 / 212.7 ms | 491.3 / 397.5 KB（`__text` 259.4 KB） |
| **Zig 0.16** | 2.613 ms | 3.91 / 2.73 MiB | 926 / 1,082 行 | 7,308.7 / 1,574.1 ms | 498.5 / 266.0 KB（`__text` 299.0 KB） |
| **Go 1.27** | 3.180 ms | 5.48 / 5.17 MiB | 1,018 / 1,177 行 | 157.6 / 149.0 ms | 2,490.5 / 1,631.9 KB（`__text` 661.4 KB） |
| **C#（.NET 11）** | 3.001 ms | 40.23 / 39.63 MiB | 891 / 1,006 行 | 306.5 / 411.1 ms | 21.0 KB（`.dll`、別途 .NET Runtime） |
| **JavaScript** | 5.223 ms | 51.84 / 49.44 MiB | **764 / 866 行** | 53.6 / 0.0 ms（構文検査） | 29.9 KB（スクリプト、別途 Node/V8） |
| **Python 3.14** | 219.067 ms | 25.53 / 21.83 MiB | 832 / 955 行 | 199.7 / 0.0 ms（`py_compile`） | 33.4 KB（スクリプト、別途 CPython） |

- **`deflate` 総括**: 命令型 `Tsuzuri` は 3 試行幾何平均 **2.453 ms**（Rust 2.470 ms と同等、Zig・C#・Go・JS・Python を上回る）、ピーク RSS **2.89 / 2.69 MiB**、`-O3` ビルド **628.6 ms**（`-O0` **168.2 ms**）、`--strip` バイナリ **116.2 KB**（`__text` 73.2 KB）です。純粋関数型 `Tsuzuri (FP)` は幾何平均 **3.268 ms**（`deflate_fast` 2.389 ms は Go・C# より高速）・ピーク RSS **3.39 / 2.94 MiB** です。

### 5.2 `regex`（線形時間 正規表現エンジン：1 MiB 複合テキストコーパス）

外部正規表現ライブラリや組み込みエンジンを一切使わず、**構文解析・AST リテラル抽出・SIMD Teddy / 高速バイト探索プリフィルタ・1-Load マスク付き Lazy DFA・OnePass キャプチャ DFA・Thompson PikeVM** を自己完結実装した 9 言語比較です（1 MiB 複合コーパス `1,048,576 B`、28 境界ケースおよび一致数 `2,151 / 24,407 / 2,616`・FNV-1a チェックサム全言語完全一致）。

#### 5.2.1 処理速度比較（1 MiB 複合テキストコーパス、独立 3 試行 × 9 サンプルの中央値と最小〜最大）

| 言語 | `regex_prefilter`（複合リテラル） | `regex_dfa`（高密度トークン） | `regex_captures`（6群抽出） | 3 種目幾何平均 | 対 Tsuzuri 倍率（3 試行判定） |
| --- | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 0.636 ms (0.412〜0.727, 1,572.3 MiB/s) | 3.379 ms (2.930〜3.573, 295.9 MiB/s) | 0.520 ms (0.486〜0.538, 1,923.1 MiB/s) | 1.038 ms (0.837〜1.118) | `1.00x`（基準） |
| **Tsuzuri (FP)** | 0.675 ms (0.490〜0.681, 1,481.5 MiB/s) | 4.573 ms (4.259〜4.674, 218.7 MiB/s) | 0.595 ms (0.594〜0.601, 1,680.7 MiB/s) | 1.228 ms (1.078〜1.234) | 同等（1.18x） |
| **C++20** | 0.783 ms (0.491〜0.825, 1,277.1 MiB/s) | 3.024 ms (2.477〜3.024, 330.7 MiB/s) | 0.540 ms (0.491〜0.541, 1,851.9 MiB/s) | 1.085 ms (0.842〜1.105) | 同等※（1.05x） |
| **C（C11）** | 0.810 ms (0.551〜0.886, 1,234.6 MiB/s) | 2.984 ms (2.523〜3.019, 335.1 MiB/s) | 0.546 ms (0.500〜0.549, 1,831.5 MiB/s) | 1.099 ms (0.886〜1.135) | 同等※（1.06x） |
| **Zig 0.16（`ReleaseSafe`）** | 1.221 ms (1.086〜1.258, 819.0 MiB/s) | 3.167 ms (3.153〜3.176, 315.8 MiB/s) | 0.530 ms (0.526〜0.533, 1,886.8 MiB/s) | 1.271 ms (1.224〜1.278) | `1.23x`（Tz が高速） |
| **Go 1.27** | 1.150 ms (1.140〜1.168, 869.6 MiB/s) | 3.745 ms (3.698〜3.760, 267.0 MiB/s) | 0.527 ms (0.524〜0.530, 1,897.5 MiB/s) | 1.311 ms (1.308〜1.323) | `1.26x`（Tz が高速） |
| **Rust** | 0.958 ms (0.871〜1.113, 1,043.8 MiB/s) | 3.421 ms (3.039〜3.627, 292.3 MiB/s) | 0.796 ms (0.751〜0.816, 1,256.3 MiB/s) | 1.415 ms (1.257〜1.447) | `1.36x`（Tz が高速） |
| **C#（.NET 11）** | 1.080 ms (1.071〜1.084, 925.9 MiB/s) | 3.741 ms (3.667〜3.765, 267.3 MiB/s) | 0.718 ms (0.714〜0.726, 1,392.8 MiB/s) | 1.424 ms (1.423〜1.425) | `1.37x`（Tz が高速） |
| **JavaScript（Node.js v26）** | 1.889 ms (1.884〜1.915, 529.4 MiB/s) | 4.622 ms (4.564〜4.694, 216.4 MiB/s) | 0.964 ms (0.890〜0.968, 1,037.3 MiB/s) | 2.034 ms (1.970〜2.057) | `1.96x`（Tz が高速） |
| **Python 3.14** | 16.792 ms (16.751〜17.043, 59.6 MiB/s) | 94.028 ms (93.751〜94.491, 10.6 MiB/s) | 19.329 ms (19.191〜19.424, 51.7 MiB/s) | 31.250 ms (31.120〜31.508) | `30.1x`（Tz が高速） |

> ※ **DFA 遷移表の引き方の差異（記録の規約 7）**: C・C++ はマスクも境界検査もなしで表を引き（`regex_engine.c:1728`・`regex_engine.cpp:1314`）、ほかの 7 実装（Tsuzuri・Rust・Zig・Go・C#・JavaScript・Python）は `& DFA_MASK` でマスクします。`regex_dfa` は同じ仕事ではありません。

#### 5.2.2 メモリ・SLOC・ビルド速度・バイナリサイズ 総合比較（`regex` 5 観点一覧）

| 言語 | 処理速度（3 試行幾何平均） | ピーク RSS（DFA / Captures） | SLOC（コア / 全体） | ビルド時間（`-O3` / `-O0`） | 成果物サイズ（`-O3` / Strip, `__text`） |
| --- | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 1.038 ms (0.837〜1.118) | 3.22 / 3.38 MiB | 1,512 / 1,684 行 | 827.8 / 220.9 ms（std・ランタイム warm） | 137.4 / 132.8 KB（`__text` 96.2 KB、Apple ld 開発構成） |
| **Tsuzuri (FP)** | 1.228 ms (1.078〜1.234) | 3.89 / 3.09 MiB | 1,614 / 1,785 行 | 1,351.3 / 325.9 ms（std・ランタイム warm） | 171.2 / 165.1 KB（`__text` 130.1 KB） |
| **C（C11）** | 1.099 ms (0.886〜1.135) | **2.58 / 2.58 MiB** | 1,832 / 2,010 行 | 445.3 / 161.4 ms | **67.4 / 66.7 KB**（`__text` 31.2 KB） |
| **C++20** | 1.085 ms (0.842〜1.105) | 2.91 / 3.03 MiB | 1,428 / 1,591 行 | 1,668.8 / 1,194.2 ms | 73.8 / 68.1 KB（`__text` 42.5 KB） |
| **Rust** | 1.415 ms (1.257〜1.447) | 3.13 / 3.23 MiB | 1,539 / 1,682 行 | 1,586.4 / 229.8 ms | 493.4 / 397.6 KB（`__text` 269.1 KB） |
| **Zig 0.16** | 1.271 ms (1.224〜1.278) | 3.45 / 3.63 MiB | 1,513 / 1,711 行 | 7,748.2 / 1,652.2 ms | 790.3 / 538.5 KB（`__text` 322.0 KB） |
| **Go 1.27** | 1.311 ms (1.308〜1.323) | 5.69 / 5.88 MiB | 1,859 / 2,055 行 | 170.2 / 161.4 ms | 2,539.0 / 1,664.6 KB（`__text` 678.9 KB） |
| **C#（.NET 11）** | 1.424 ms (1.423〜1.425) | 40.52 / 40.42 MiB | 1,412 / 1,559 行 | 262.9 / 266.1 ms | 33.5 KB（`.dll`、別途 .NET Runtime） |
| **JavaScript** | 2.034 ms (1.970〜2.057) | 47.16 / 46.00 MiB | **1,070 / 1,186 行** | 52.9 / 0.0 ms（構文検査） | 45.1 KB（スクリプト、別途 Node/V8） |
| **Python 3.14** | 31.250 ms (31.120〜31.508) | 22.47 / 22.59 MiB | 1,109 / 1,235 行 | 206.2 / 0.0 ms（`py_compile`） | 45.4 KB（スクリプト、別途 CPython） |

- **`regex` 総括**: 命令型 `Tsuzuri` は 3 試行幾何平均 **1.038 ms**（0.837〜1.118 ms）で C++（1.085 ms）・C（1.099 ms）と幅が重なり同等、Zig・Go・Rust・C#・JS・Python を 3 試行幅すべてで上回ります。純粋関数型 `Tsuzuri (FP)`（1.228 ms）も Rust・C#・Go・JS・Python を下回る高速水準かつ Captures RSS **3.09 MiB** です。

### 5.3 `dijkstra`（道路網グラフ構築 & 最短経路探索：1 MiB 都市道路網 CSV コーパス）

外部グラフライブラリを一切使わず、**CSV パース＋頂点インターニング＋順方向・逆方向フラット CSR 構築・4 分木トーナメントヒープ SSSP（16 クエリ）・エポックパック双方向 Dijkstra（64 クエリ）＋完全経路復元** を自己完結実装した 9 言語比較です（1 MiB 道路網コーパス `1,048,576 B`、`V=9,131` 頂点・`E=22,629` 有向辺、28 境界ケースおよび `sssp_visited=130,338`・`bidir_reachable=59/64`・全 FNV-1a チェックサム全言語完全一致）。

#### 5.3.1 処理速度比較（1 MiB 道路網 CSV コーパス、独立 3 試行 × 9 サンプルの中央値と最小〜最大）

| 言語 | `dijkstra_build`（CSR 構築） | `dijkstra_sssp`（16 クエリ） | `dijkstra_bidir`（64 クエリ） | 3 種目幾何平均 | 対 Tsuzuri 倍率（3 試行判定） |
| --- | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 1.618 ms (1.075〜1.661, 618.0 MiB/s) | 4.456 ms (4.149〜4.566, 3,591 Q/s) | 5.534 ms (5.448〜5.636, 11,565 Q/s) | 3.429 ms (2.912〜3.466) | `1.00x`（基準） |
| **Tsuzuri (FP)** | 2.640 ms (2.017〜2.657, 378.8 MiB/s) | 5.423 ms (5.414〜5.574, 2,950 Q/s) | 7.038 ms (6.982〜7.188, 9,093 Q/s) | 4.651 ms (4.252〜4.729) | `1.36x`（Tz が高速） |
| **C（C11）** | 1.431 ms (0.983〜1.604, 698.8 MiB/s) | 4.202 ms (3.752〜4.415, 3,808 Q/s) | **4.918 ms** (4.874〜4.980, 13,013 Q/s) | 3.105 ms (2.620〜3.266) | 同等（0.91x） |
| **C++20** | 1.644 ms (0.994〜1.667, 608.3 MiB/s) | 4.039 ms (3.662〜4.420, 3,961 Q/s) | 5.047 ms (4.991〜5.054, 12,681 Q/s) | 3.239 ms (2.629〜3.324) | 同等（0.94x） |
| **Rust** | 1.683 ms (1.124〜1.707, 594.2 MiB/s) | 4.328 ms (4.001〜4.435, 3,697 Q/s) | 5.240 ms (5.152〜5.286, 12,214 Q/s) | 3.383 ms (2.851〜3.404) | 同等（0.99x） |
| **Zig 0.16（`ReleaseSafe`）** | 1.893 ms (1.850〜1.948, 528.3 MiB/s) | 4.262 ms (4.221〜4.520, 3,754 Q/s) | 5.295 ms (5.278〜5.473, 12,087 Q/s) | 3.518 ms (3.492〜3.577) | `1.03x`（Tz が高速） |
| **C#（.NET 11）** | 0.929 ms (0.900〜1.026, 1,076.4 MiB/s) | 7.927 ms (7.899〜8.070, 2,018 Q/s) | 8.789 ms (8.784〜8.956, 7,282 Q/s) | 4.010 ms (3.973〜4.201) | `1.17x`（Tz が高速） |
| **Go 1.27** | 1.611 ms (1.551〜1.793, 620.7 MiB/s) | 8.448 ms (8.398〜8.653, 1,894 Q/s) | 9.617 ms (9.617〜9.858, 6,655 Q/s) | 5.095 ms (5.067〜5.261) | `1.49x`（Tz が高速） |
| **JavaScript（Node.js v26）** | 1.842 ms (1.835〜2.035, 542.9 MiB/s) | 10.667 ms (10.643〜10.810, 1,500 Q/s) | 12.930 ms (12.915〜13.278, 4,950 Q/s) | 6.334 ms (6.318〜6.634) | `1.85x`（Tz が高速） |
| **Python 3.14** | 19.757 ms (19.583〜21.293, 50.6 MiB/s) | 80.138 ms (77.350〜91.047, 200 Q/s) | 125.613 ms (123.848〜148.291, 510 Q/s) | 58.096 ms (57.516〜65.999) | `16.9x`（Tz が高速） |

#### 5.3.2 メモリ・SLOC・ビルド速度・バイナリサイズ 総合比較（`dijkstra` 5 観点一覧）

| 言語 | 処理速度（3 試行幾何平均） | ピーク RSS（SSSP / Bidir） | SLOC（コア / 全体） | ビルド時間（`-O3` / `-O0`） | 成果物サイズ（`-O3` / Strip, `__text`） |
| --- | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 3.429 ms (2.912〜3.466) | 4.42 / **4.47 MiB** | 589 / 733 行 | 479.9 / 155.5 ms（std・ランタイム warm） | 103.8 / 100.1 KB（`__text` 69.3 KB、Apple ld 開発構成） |
| **Tsuzuri (FP)** | 4.651 ms (4.252〜4.729) | 4.36 / 4.61 MiB | 384 / 542 行 | 633.8 / 214.7 ms（std・ランタイム warm） | 120.9 / 116.2 KB（`__text` 81.8 KB） |
| **C（C11）** | 3.105 ms (2.620〜3.266) | **4.33** / 4.58 MiB | 648 / 807 行 | 209.3 / 90.1 ms | **34.4 / 34.2 KB**（`__text` 9.8 KB） |
| **C++20** | 3.239 ms (2.629〜3.324) | 4.89 / 4.89 MiB | 541 / 676 行 | 1,137.1 / 956.5 ms | 53.5 / 51.7 KB（`__text` 13.6 KB） |
| **Rust** | 3.383 ms (2.851〜3.404) | 4.53 / 4.77 MiB | 585 / 709 行 | 1,448.4 / 168.0 ms | 475.2 / 381.5 KB（`__text` 245.6 KB） |
| **Zig 0.16** | 3.518 ms (3.492〜3.577) | 5.45 / 5.44 MiB | 610 / 780 行 | 7,518.6 / 1,609.2 ms | 499.1 / 250.0 KB（`__text` 297.2 KB） |
| **Go 1.27** | 5.095 ms (5.067〜5.261) | 7.66 / 7.80 MiB | 602 / 773 行 | 152.5 / 144.7 ms | 2,456.1 / 1,599.2 KB（`__text` 649.7 KB） |
| **C#（.NET 11）** | 4.010 ms (3.973〜4.201) | 40.64 / 41.30 MiB | 571 / 708 行 | 229.4 / 228.1 ms | 15.0 KB（`.dll`、別途 .NET Runtime） |
| **JavaScript** | 6.334 ms (6.318〜6.634) | 49.86 / 50.70 MiB | 522 / 637 行 | 53.3 / 0.0 ms（構文検査） | 17.8 KB（スクリプト、別途 Node/V8） |
| **Python 3.14** | 58.096 ms (57.516〜65.999) | 30.34 / 30.19 MiB | **300 / 406 行** | 199.3 / 0.0 ms（`py_compile`） | 12.8 KB（スクリプト、別途 CPython） |

- **`dijkstra` 総括**: 命令型 `Tsuzuri` は 3 試行幾何平均 **3.429 ms** で C・C++・Rust と幅が重なり同等、Zig・C#・Go・JS・Python を上回ります。`PM34` 早期解放により双方向探索のピーク RSS は **4.47 MiB** と全 10 実装中で最小です。純粋関数型 `Tsuzuri (FP)`（コア **384 SLOC**）は 3 試行幾何平均 **4.651 ms** で Go（5.095 ms）・JS・Python より高速かつピーク RSS **4.36 / 4.61 MiB** です。

---

## 6. コンパイル・ビルド・LSP 応答性能

- **計測条件（`--no-cache` 経路の定義）**:
  - `benchmarks/run-build.mjs` の `build`・`build-wasm`・`emit-llvm` は、`--no-cache` と `TSUZURI_CACHE_DIR=` で計測しています。
  - この経路は既定のビルド経路ではありません。IR ランタイム（`numeric.ll` など）をモジュールに埋め込んでモジュールと一緒に剪定し、ネイティブの C ランタイム（`runtime.c`）はビルドごとに一時オブジェクトファイルへコンパイルします。いずれもキャッシュに保存せず、再利用もしません。
  - ソースからビルドした `tsuzuri` とシステムの Clang を用いる環境（配布物の同梱オブジェクトファイルは読まない）では、この `--no-cache` 経路は既定の経路を空のキャッシュから始めるビルド（`build-runtime-cold`）より高速です。

### 6.1 Tsuzuri フロントエンド・フルビルド・キャッシュ応答（9 サンプル中央値）

下表の `emit-llvm -O0`・`Native -O0`・`Native -O3`・`WASM -O0`・`WASM -O3` 列はすべて **`--no-cache` 経路**（`TSUZURI_CACHE_DIR=`）の値です（全行 `2026-12-29` 実測、`target/perf/v2026-12-29-{compiler,build,build-200}`）。

| プロジェクト（規模） | `check` | `emit-llvm -O0` (`--no-cache`) | Native `-O0` (`--no-cache`) | Native `-O3` (`--no-cache`) | WASM `-O0` (`--no-cache`) | WASM `-O3` (`--no-cache`) | ウォーム `-O0` | `check` スループット | ピーク RSS（`check` / ウォーム） |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `examples/hello`（12 行） | 63.7 ms | 70.0 ms | 145.1 ms | 161.8 ms | 93.9 ms | 160.5 ms | **7.2 ms** | – | 41.6 MiB / 6.6 MiB |
| 合成 20 モジュール | 88.0 ms | 111.4 ms | 235.2 ms | 634.7 ms | 140.7 ms | 323.3 ms | **12.0 ms** | 31,687 行/秒 | 47.8 MiB / 7.2 MiB |
| 合成 200 モジュール（27,810 行） | 324.5 ms | 500.5 ms | 649.3 ms | **1,620.8 ms** | 556.8 ms | **1,184.7 ms** | **45.5 ms** | **85,690 行/秒** | 112.3 MiB / **8.3 MiB** |
| 合成 1,000 モジュール（139,010 行） | 1,594.2 ms | 2,759.9 ms | – | – | – | – | – | **87,199 行/秒** | 404.3 MiB / – |

- 合成 20 モジュールの `--no-cache` ビルド時ピーク RSS は Native `-O0` **58.4 MiB**・Native `-O3` **86.3 MiB**（WASM `-O0` 54.9 MiB / `-O3` 56.8 MiB）です。

`examples/hello` の 3 条件比較（`2026-12-29` 実測、9 サンプル中央値、生データ `target/perf/v2026-12-29-build`）:

| 条件（`examples/hello`） | Native `-O0` | Native `-O3` | WASM `-O0` | WASM `-O3` | Native `-O0` / `-O3` ピーク RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| `std・ランタイム warm`（`build-std-warm`） | 92.6 ms | 119.5 ms | 70.7 ms | 136.7 ms | 44.3 / 44.3 MiB |
| `完全コールド`（`build-runtime-cold`） | 383.6 ms | 402.7 ms | 352.3 ms | 417.1 ms | 50.3 / 48.2 MiB |
| `--no-cache`（`build` / `build-wasm`） | 145.1 ms | 161.8 ms | 93.9 ms | 160.5 ms | 48.2 / 47.1 MiB |

- **実アルゴリズム 1 関数本体編集 `-O3` 再ビルド（`PB50`、`2026-12-29` 実測）**: `deflate/Main.tz` **371.6 ms**・`deflate/Deflate.tz` **602.5 ms**・`regex/Main.tz` **539.3 ms**・`regex/RegexEngine.tz` **778.1 ms**。

### 6.2 多言語ビルド速度比較（合成 20 モジュール・同一ロジック、ms）

全行とも `2026-12-29` の同一 `run-build.mjs` 実行（9 サンプル中央値、生データ `target/perf/v2026-12-29-build`、200 モジュール編集のみ `target/perf/v2026-12-29-build-200`）による実測値です。単一実行のため、ビルド時間に関する言語間の順位・倍率は記述しません（[記録の規約 4](../_docs/benchmarks.md#記録の規約)）。

| 言語 / 構成 | `-O0` ビルド | `-O3` ビルド | 無変更ウォーム | 本体編集 `-O0` | 本体編集 `-O3`（PB50） | 公開 API 編集 `-O0` | `-O0` ピーク RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri（std・ランタイム warm）** | 157.4 | 356.7 | 12.0 | 167.7 | **232.9**（200mod: **892.8**） | 165.4 | 48.1 MiB |
| **Tsuzuri（完全コールド）** | 483.5 | 894.0 | – | – | – | – | 59.7 MiB |
| **C（`make -j10` + Clang）** | 216.7 | 243.5 | 16.3 | 112.6 | 128.1 | 115.5 | 39.5 MiB |
| **Go 1.27（標準 `std` キャッシュ済）** | 252.9 | 263.4 | 108.5 | 212.1 | 216.0 | 209.5 | 63.9 MiB |
| **Go 1.27（`GOCACHE` 完全コールド）** | 1,628.9 | 2,039.9 | – | – | – | – | 211.3 MiB |
| **C++20（`make -j10` + Clang）** | 1,155.4 | 1,235.2 | 16.6 | 462.1 | 504.5 | 472.4 | 98.3 MiB |
| **Rust（単一 crate）** | 497.1 | 553.0 | 29.8 | 269.2 | 476.1 / inc 285.0 | 271.8 | 153.1 MiB |
| **Rust（モジュール別 workspace）** | 794.4 | 570.6 | 34.9 | 269.9 | 292.1 / inc 273.6 | 262.7 | 117.7 MiB |

- **各行の計測条件（`run-build.mjs`）**:
  - **Tsuzuri（std・ランタイム warm）**: `build-std-warm`（既定経路。ルートマーカー・`runtime/`・`tools/`・`frontend/std-*.tzs` のみを複製しプロジェクトキャッシュは空）。`-O3` 時のピーク RSS は 86.0 MiB。
  - **Tsuzuri（完全コールド）**: `build-runtime-cold`（標本ごとにキャッシュルートを全削除）。`-O3` 時のピーク RSS は 85.6 MiB。
  - **Go 1.27（標準 `std` キャッシュ済 / 完全コールド）**: `build-std-warm` と `build`（`GOCACHE`・`app` 削除）。
  - **C・C++・Rust**: クリーンビルド（`.o`・`.d`・`app` または `target/` 削除）。

### 6.3 依存パッケージ縮小解析 & LSP インクリメンタル応答レイテンシ

| 計測項目 | シナリオ / 対象 | ウォールタイム中央値 | ピーク RSS / 備考 |
| --- | --- | ---: | --- |
| **依存パッケージ縮小解析**（500 モジュール SDK のうち 3 モジュール使用） | キャッシュなし全量 `check --no-kg` | 794.9 ms | 219.8 MiB（`v2026-12-29-packages`） |
| 同上 | キャッシュ利用 `build -O0` / `build -O3` | **603.7 / 307.7 ms** | 178.0 / **62.3 MiB**（`build -O3` は KG 省略 + IR 剪定）※ |
| **LSP 再解析レイテンシ**（`didChange` → `semanticTokens/full`） | `hello` / `big` / `packages` / `syn200` | **4.5 / 116.9 / 147.9 / 149.4 ms** | 未編集時トークン取得: **0.10〜1.01 ms**（`v2026-12-29-lsp`） |
| **LSP Quick Fix 応答**（`textDocument/codeAction`） | `big`（単一診断レンジ指定 / quickfix） | **1.33 / 1.35 ms** | カーソルのみ: **0.06 ms**、fixAll: **1.50 ms** |

> ※ `tsuzuri 2026.12.22+stable.1`（`21fc5ed0`）では、`run-packages.mjs` のキャッシュ利用 `check` / `check-no-kg` で依存パッケージの非公開型に対し誤警告 `W1002` が発生する回帰（`AssertionError: check: diagnostics changed`）を検出したため、本スナップショットでは完走する `check-uncached`・`build-o0`・`build-o3` のみを収録しています。

---

## 7. メモリレイアウト・バイナリサイズ・ThinLTO

### 7.1 データ型メモリレイアウト（`arm64` / `x86_64` / `wasm32`）

| 型カテゴリ | 具体型 | Native 64-bit サイズ (align) | `wasm32` サイズ (align) |
| --- | --- | ---: | ---: |
| タグのみ列挙共用体 | `Color`（3 バリアント） | **1 B** (1 B) | **1 B** (1 B) |
| 小規模ペイロード共用体 | `Small` / `Maybe<bool>` | **2 B** (1 B) | **2 B** (1 B) |
| ポインタ・参照オプション | `Maybe<ref Point>` | **16 B** (8 B) | **8 B** (4 B) |
| 64-bit 値オプション / クロージャ | `Maybe<i64>` / `Point` / 関数値 `A -> B` | **16 B** (8 B) | **16 B** (8 B) |
| 複合共用体 | `Result<i64, string>` / `Shape` | **24 B** (8 B) | **24 B** (8 B) |

### 7.2 生成アーティファクトサイズ（`examples/hello`）と ThinLTO

| ターゲット / 言語 | ビルドオプション | 全体サイズ | コードセクション（`__text` / `CODE`） | データセクション |
| --- | --- | ---: | ---: | ---: |
| **Tsuzuri Native（開発構成 / Apple ld）** | `-O0` / `-O3` / `--strip -Oz` | **34,488** / **33,912** / **33,880 B** | 2,148 / **484** / **468 B** | 200 / **0** / **0 B**（`writable_data_bytes` 0 B） |
| **Tsuzuri Object** | `--emit object -O3` / `-Oz` | **3,416** / **3,408 B** | – | – |
| **C Native（参考）** | `clang -O3` | **33,432 B** | 48 B | 4 B |
| **Rust Native（参考）** | `rustc -C opt-level=3` | 436,312 B | 218,536 B | 26,852 B（rodata 24,220 + data 2,632） |
| **Go Native（参考）** | `go build` 既定 / `-ldflags="-s -w"` | 2,429,698 / 1,587,714 B | 632,452 B | 18,194 B |
| **Tsuzuri WebAssembly** | `wasm32` `-O0` / `-O3` / **`-Oz`** | 1,965 / **194** / **194 B** | 1,596 / **82** / **82 B** | 210 / **0** / **0 B**（PM24 + PM26） |

- **実行時ピーク RSS & 出所**: `examples/hello` のサイズおよび Native `-O3` 実行時ピーク RSS **1.28 MiB**（1,343,488 B）は `2026-12-29` 実測（Apple `ld` 開発構成、`target/perf/v2026-12-29-core/{size,process}.jsonl`、`dirty: false`）の値です。Native `-O3` は C（33.4 KB）とほぼ同一の **33.9 KB**（`__text` **484 B**、Rust 比 1/12.9、Go 比 1/72）、`wasm32 -O3` / `-Oz` は **194 B**（`CODE` **82 B**）を維持しています。
- **静的データテーブル走査**（4 MiB、`statics`）: Tsuzuri 静的データ参照 **10.51 ms**（`in_place`）/ **10.58 ms**（`bound`）vs C `static const` **10.56 ms**（ヒープ複製経路 53.12 ms の **5.05 倍高速**）。
- **言語間 ThinLTO**（`lto/small_call`）: `--emit object` リンク時 **944.6 ms** → **`--emit bitcode` ThinLTO リンク時 502.2 ms**（C 単体実装 **502.3 ms** と同速）。

---

## 8. 並列ランタイム・高精度数値・線形代数・FFT・GPU

### 8.1 データ並列 `Parallel.*` 対 逐次 `Array.*`（`tzroutine` スケジューラ、ms）

| ワークロード（要素数 / 反復） | `Parallel.init` | `Array.init` | `Parallel.map` | `Array.map` | `Parallel.sum` | `Array.sum` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `small`（64 / 8） | 0.0003 | **0.0002** | 0.0003 | **0.0002** | 0.0003 | **0.0002** |
| `chunk-boundary`（8,193 / 16） | 0.0641 | **0.0556** | 0.0744 | **0.0548** | 0.0957 | **0.0551** |
| `bulk`（262,144 / 32） | **0.8702** | 5.0849 | **1.1166** | 5.0788 | 5.2450 | **5.0768** |

> 純粋コールバックの小規模逐次カットオフ（PR42）により `small` のオーバーヘッドが解消され、`bulk` では `Parallel.init` が **5.84 倍**、`Parallel.map` が **4.55 倍高速**です（`sum` は入力生成の逐次処理を含む合計時間。純粋加算単体 `sum-only` は `bulk` 0.0937 ms / `Array.sum` 0.0244 ms）。

### 8.2 高精度数値プリミティブ & ディスパッチ方式比較

| ドメイン | ワークロード（入力サイズ） | 実測値（中央値） | 比較対象 / 備考 |
| --- | --- | ---: | --- |
| **10進浮動小数点 `d64`** | 同一量子加算 / 台帳乗加算（$10^6$） | **9.257 ms / 8.054 ms** | `f64` 参考値: 1.785 ms（`d64` は十進丸め誤差ゼロ、旧ソフト経路 2,425.9 ms 比 **262×**） |
| **固定小数点 `fix64<4>`** | SIMD 総和 / 配列総和（$10^6$） | **0.102 ms / 1.090 ms** | `f64` 総和（1.117 ms / 2.108 ms）より **11.0 倍 / 1.93 倍高速** |
| **遅延約分有理数 `r64` / `r128`** | 6 演算連鎖 / 混合累積（$10^6$） | **0.561 ms / 7.657 ms**（`r128`: **14.619 ms**） | 即時 Euclid 互除法（23.086 ms / 36.381 ms）比 **41.2× / 4.75×**、`f64` 6 演算連鎖 0.884 ms より高速 |
| **ディスパッチ方式（PR53）** | `generic` / `union` / `dyn Shape`（3,000 × 2,000） | **2.221 / 3.893 / 4.515 ms** | 閉世界脱仮想化後のコスト比 `1 : 1.75 : 2.03`。不規則並び `dyn_random` **5.848 ms**（`union_random` 5.170 ms）、純粋な間接呼び出し基準 `dyn_many`（6 実装 > 上限 4）**15.332 ms** |

### 8.3 線形代数・混合基数 FFT・GPU アクセラレーション

| ドメイン | ワークロード | 逐次 / 基準経路 | 並列 / アクセラレータ経路 | スピードアップ・スループット |
| --- | --- | ---: | ---: | --- |
| **`Tensor` / `Linalg`** | `512 × 512` `f64` 行列積 | 12.80 ms | **2.55 ms**（CPU 並列、`bt` **2.47 ms**） | **5.02 倍高速**（`384×384` Cholesky: **4.00 ms**） |
| **`Tensor.exp`** | 1,048,576 要素 `f64` | 3.57 ms | **0.77 ms**（CPU 並列） | **4.62 倍高速** |
| **外部 `Blas`** | `1024 × 1024` `f64` 行列積（Accelerate） | 99.99 ms（純 `Linalg`） | **7.09 ms**（`Blas`） | **303.1 GFLOP/s**（C 直接 5.83 ms / 368.0 GFLOP/s、最大誤差 $3.9 \times 10^{-14}$） |
| **混合基数 `Fft`** | バッチ `[64, 65536]` / `[200, 10007]` | 64.39 ms / 91.24 ms | **16.81 ms / 16.67 ms** | **3.83 倍 / 5.47 倍高速**（2 次元 `2048×2048`: **37.71 ms**, 2.89×） |
| **`Linalg` `f32` 並列** | `512 × 512` / `1024 × 1024` `f32` 行列積 | 9.30 ms（`CpuReference` 512） | **1.39 ms / 8.79 ms**（CPU 並列） | 4×8 SIMD マイクロカーネル（PR41） |
| **`Gpu.matmul_relaxed`（512²）** | `512 × 512` `f32` 行列積（Vulkan・PR51） | 9.30 ms（`CpuReference`） | **0.96 ms**（warm）/ **1.18 ms**（roundtrip） | 64×64 レジスタブロックタイル（MoltenVK 1.4.2、CPU 並列 1.39 ms 超え） |
| **`Gpu.matmul_relaxed`（1024²）** | `1024 × 1024` `f32` 行列積（Vulkan / `Gpu.Auto`・PR51） | 8.79 ms（CPU 並列 `Linalg`） | **2.56 ms**（warm）/ **4.33 ms**（roundtrip）/ **`Gpu.Auto` 2.90 ms（Vulkan）** | CPU 並列比 **3.43 倍高速**（`2048²` warm **12.07 ms**・roundtrip **17.43 ms**） |
| **`Gpu`（Vulkan）** | 1,048,576 要素 `f32` `reduce_relaxed` / `map2_relaxed` | 0.15 ms / 0.90 ms（`CpuReference`） | 1.46 ms / 2.37 ms（Vulkan） | 1M 要素の軽量 1-lane 演算は転送費により CPU 参照が高速（`v2026-12-29-core/gpu-ops.jsonl`） |

---

## 9. AI エージェント作業コスト（37 タスク、下位中央値）

LLM 非依存の決定論的ハーネスによるコンテキスト読込量（概算トークン数 `est_tokens`）およびツール呼び出し回数（`calls`）の比較です（`tsuzuri 2026.12.22+stable.1`・コミット `21fc5ed07a61`、`target/perf/v2026-12-29-ai-cost`）。

| タスク種別（件数） | 全文 `grep` 上限 | 最小ウィンドウ下限 (`grep-window`) | Tsuzuri 専用ツール（`tsuzuri kg` / `diag-v2`） | 完了数 | 最小下限比 |
| --- | ---: | ---: | ---: | ---: | ---: |
| **定義参照 `definition`（6）** | 3,784 tok / 3 回 | 126 tok / 1 回 | **`kg show`: 95 tok / 1 回** | 6 / 6 | **0.75x トークン** |
| **影響テスト特定 `impact`（6）** | 1,073 tok / 8 回 | 964 tok / 6 回 | **`kg tests-for`: 84 tok / 1 回** | 6 / 6 | **0.09x トークン（約 1/11.5）・回数 1/6** |
| **型シグネチャ検索 `type-search`（6）** | 4,277 tok / 2 回 | **47 tok / 1 回** | `kg find`: 96 tok / 1 回 | 6 / 6 | `grep` 上限比 **0.02x トークン** |
| **診断修復 `diagnostic`（7）** | – | `diag-v1`: 475 tok / 6 回 | **`diag-v2`（関連スパン）: 324 tok / 6 回** | 7 / 7 | **0.68x トークン（32% 削減）** |
| **呼び出し元探索 `callers`（6）** | 72,737 tok / 6 回 | 3,151 tok / 4 回 | **`kg callers`: 107 tok / 1 回** | 6 / 6 | **0.03x トークン（約 1/29.4）・回数 1/4** |
| **言語仕様参照 `spec`（5）** | 667,646 tok / 2 回 | **194 tok / 1 回** | – | 5 / 5 | – |

- **静的ガイド・ブリーフのトークンサイズ**: `llms.txt` **239 tok**、`AGENTS.md` **872 tok**、`kg brief`（L2 / L1 / L0）**139 / 167 / 284 tok**、`guide`（L0 / `std Array` / L1）**1,496 / 1,488 / 4,878 tok**、`mcp tools/list` **4,019 tok**（すべて契約上限内）。

---

## 10. 最新スナップショット再計測コマンド

> `benchmarks/results.md` および `benchmarks/results.html` を更新する際は、下記すべてのスイート（`benchmarks/algorithm/*` 配下の全アルゴリズム比較ベンチマークを含む）を反映対象としてください（規約: [../.github/instructions/benchmarks.instructions.md](../.github/instructions/benchmarks.instructions.md)）。

```sh
cargo build --release --locked
export DOTNET_ROLL_FORWARD=Major
export TSUZURI_CLANG=/usr/bin/clang
export TSUZURI_ZIG="$PWD/target/toolchain/zig/zig"
export TSUZURI_PYTHON=/opt/homebrew/bin/python3.14
export TSUZURI_OBJDUMP=/opt/homebrew/opt/llvm/bin/llvm-objdump

# 1. 多言語横断マイクロベンチマーク (38種目 × 3試行) & 実アプリ比較 (11種目) & アルゴリズム 5観点比較 (benchmarks/algorithm/* × 3試行)
node benchmarks/run-managed.mjs target/release/tsuzuri --no-report --scale 0.1 --artifacts target/perf/latest-managed-1 --metrics target/perf/latest-core
node benchmarks/run-managed.mjs target/release/tsuzuri --no-report --scale 0.1 --artifacts target/perf/latest-managed-2
node benchmarks/run-managed.mjs target/release/tsuzuri --no-report --scale 0.1 --artifacts target/perf/latest-managed-3
node benchmarks/report.mjs target/perf/latest-managed-1/result.json target/perf/latest-managed-2/result.json target/perf/latest-managed-3/result.json
node benchmarks/run-apps.mjs target/release/tsuzuri --metrics target/perf/latest-apps
node benchmarks/run-algorithm.mjs target/release/tsuzuri --suites deflate,regex,dijkstra --samples 9 --build-runs 9 --rss-runs 9 --out target/perf/latest-algorithm/result.json --markdown target/perf/latest-algorithm/report.md --metrics target/perf/latest-algorithm

# 2. フロントエンド・パッケージ縮小解析・ビルド・LSP・サイズ
node benchmarks/run-frontend.mjs target/release/tsuzuri --out target/perf/latest-compiler
node benchmarks/run-packages.mjs target/release/tsuzuri --out target/perf/latest-packages
node benchmarks/run-build.mjs target/release/tsuzuri --out target/perf/latest-build --sizes 20 --languages tsuzuri,c,cpp,rust,rust-workspace,go
node benchmarks/lsp/workloads.mjs target/perf/latest-lsp-workloads --force
node benchmarks/run-lsp.mjs target/release/tsuzuri --out target/perf/latest-lsp --workloads target/perf/latest-lsp-workloads --samples 9
node benchmarks/metrics.mjs process target/release/tsuzuri --out target/perf/latest-core
node benchmarks/metrics.mjs size target/release/tsuzuri --out target/perf/latest-core

# 3. 並列・高精度数値・線形代数・FFT・GPU・AI コスト
node benchmarks/run-tasks.mjs target/release/tsuzuri --metrics target/perf/latest-core
node benchmarks/run-tasks.mjs target/release/tsuzuri --data-parallel --metrics target/perf/latest-core
node benchmarks/run-decimal.mjs target/release/tsuzuri --samples 9 --out target/perf/latest-decimal
node benchmarks/run-fixed.mjs target/release/tsuzuri --samples 9 --out target/perf/latest-fixed
node benchmarks/run-rational.mjs target/release/tsuzuri --samples 9 --out target/perf/latest-rational
node benchmarks/run-dyn.mjs target/release/tsuzuri --metrics target/perf/latest-dyn
node benchmarks/run-tensor.mjs target/release/tsuzuri --runs 9 --metrics target/perf/latest-core
node benchmarks/run-blas.mjs target/release/tsuzuri --runs 9 --metrics target/perf/latest-blas
node benchmarks/run-fft.mjs target/release/tsuzuri --runs 9 --metrics target/perf/latest-fft
node benchmarks/run-gpu-ops.mjs target/release/tsuzuri --runs 9 --metrics target/perf/latest-core
node benchmarks/ai/run.mjs run --compiler target/release/tsuzuri --out target/perf/latest-ai-cost
node benchmarks/ai/run.mjs report --out target/perf/latest-ai-cost --doc _docs/ai-cost.md --publish
```

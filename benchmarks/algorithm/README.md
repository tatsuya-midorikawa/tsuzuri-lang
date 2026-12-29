# アルゴリズム比較ベンチマーク (`benchmarks/algorithm`)

実世界の中規模アルゴリズム実装を通じ、**Tsuzuri（命令型最適化版および純粋関数型版 `Tsuzuri (FP)`）・C・C++・Rust・Zig・Go・C#・JavaScript・Python** の 9 言語・10 実装を以下の **5 観点** で横断比較するベンチマークスイートです。

1. **処理速度（Execution Speed）**: ウォームアップ後のインプロセス単調時計ウォールタイム中央値（ms および MiB/s）
2. **メモリ（Memory / Peak RSS）**: 単一ワークロード実行プロセスに対する `/usr/bin/time` 最大常駐セットサイズ（MiB）
3. **SLOC（Source Lines of Code）**: 空行・コメント（ブロックコメント・Python docstring を含む）を除いた実行コード行数（コアライブラリ単体 SLOC / CLI ハーネス込み全体 SLOC）
4. **ビルド速度（Build Speed）**: リリースビルド（`-O3`）およびデバッグビルド（`-O0`）の所要時間（プロジェクトのキャッシュなし。Tsuzuri は std の要約とランタイム（`numeric` と C ランタイム）を計測対象プログラムで事前に構築したキャッシュで実行する `std・ランタイム warm` 条件）
5. **バイナリサイズ（Binary / Artifact Size）**: 生成された単体実行ファイルサイズ・Strip 後サイズ・コードセクション（`__text` / `.text`）サイズ（IL / スクリプト言語は成果物種別を明記）

> 最新スナップショットの全体統合レポートは [../results.md](../results.md) およびインタラクティブ可視化版 [../results.html](../results.html) に収録されています。本ディレクトリ配下のベンチマーク（`deflate`・`regex`・`dijkstra` ほか今後追加されるスイートを含む）はすべて両ファイルの反映対象です。

---

## 実行方法

```sh
# クイックスモーク実行（deflate + regex + dijkstra 全スイート・64 KiB コーパス + 境界ケース全検証）
node benchmarks/run-algorithm.mjs target/release/tsuzuri --quick

# フルベンチマーク実行（1 MiB コーパス・9 サンプル中央値 + JSON / Markdown 出力）
node benchmarks/run-algorithm.mjs target/release/tsuzuri \
  --suites deflate,regex,dijkstra \
  --samples 9 --build-runs 5 --rss-runs 5 \
  --out target/perf/algorithm/result.json \
  --markdown target/perf/algorithm/report.md

# schema-1 JSONL メトリクス出力（benchmarks/metrics.mjs 互換）
node benchmarks/run-algorithm.mjs target/release/tsuzuri --metrics target/perf/algorithm-run1
```

---

## 収録アルゴリズム 1: `deflate`（RFC 1951 Raw DEFLATE）

外部の圧縮ライブラリ（`libz` / `zlib` / `flate` 等）を一切呼び出さず、各言語の標準プリミティブと特有のイディオムのみで **RFC 1951 準拠の圧縮器 2 種＋高速展開器** を自己完結実装しています。

- **`compress_fast`（高速圧縮・L1 相当）**: 32 KiB スライド窓、4 バイト乗算ハッシュ表、64-bit / 32-bit ワード XOR＋`ctz` 一致長延長、2 キュー線形時間＋Kraft 修復による長さ制限付きカノニカル Huffman 符号生成（最大 15 bit / precode 7 bit）、非圧縮ブロックの Stored 自動フォールバック、64-bit ビットバッファ出力。
- **`compress_default`（標準圧縮・L6 相当）**: `head` / `prev` ハッシュ鎖探索＋1 ステップ Lazy マッチング＋動的 Huffman ブロック符号化。
- **`decompress`（高速展開・Inflate）**: Stored（`BTYPE=00`）・Fixed Huffman（`BTYPE=01`）・Dynamic Huffman（`BTYPE=10`）全対応、2 段ルックアップテーブル（10-bit 主表＋部分表）＋64-bit ビットリーダ＋8 バイト非整列ワード複写／短距離周期 RLE 展開。

### 各言語実装における主なイディオム・高速化手法

| 言語 | ディレクトリ | 採用した言語固有イディオム・最適化 |
| --- | --- | --- |
| **Tsuzuri** | [deflate/tsuzuri](./deflate/tsuzuri) | `const def` によるコンパイル時 `.rodata` テーブル構築（D22）、スタック固定長配列 `[T; N]`（A45）＋排他スライス（A41）、`Bytes.load_u64_le` / `store_u64_le`（D18）、`Bytes.copy_within_repeat` SIMD 周期複写（D24）、`Checksum.crc32` ハードウェア CRC、`@inline(always)` / `@cold`（F18）、早期 `return`（B11）・タプル再代入（B14）・`unsafe` ゼロ |
| **Tsuzuri (FP)** | [deflate/tsuzuri_fp](./deflate/tsuzuri_fp) | コア実装で `let mut`・`ref mut`・`while`・`for`・`break`・`continue`・`return` ゼロの純粋関数型実装。`union Token` / `DecodeEntry` 代数的データ型、パイプライン（`\|>`）＋ `Iter.fold`・`Array.init`・`Result` CE、末尾再帰（`def rec` / `let rec`）による不変ビットストリーム・LZ77・カノニカル Huffman 符号化／展開 |
| **C (C11)** | [deflate/c](./deflate/c) | `restrict` ポインタ修飾、`memcpy` イディオムによる UB なし非整列 16/32/64-bit ロード／ストア、`__builtin_ctzll` 8 バイト一致延長 |
| **C++ (C++20)** | [deflate/cpp](./deflate/cpp) | `consteval` による全テーブルのコンパイル時定数生成、`std::span`、`std::countr_zero`、`std::array` スクラッチ再利用、`noexcept` |
| **Rust** | [deflate/rust](./deflate/rust) | `#![forbid(unsafe_code)]` 安全 Rust、`const fn` 静的テーブル構築、固定長スライス `from_le_bytes` / `to_le_bytes`、`trailing_zeros` / `reverse_bits` |
| **Zig (0.16)** | [deflate/zig](./deflate/zig) | `comptime` テーブル生成、`std.mem.readInt` / `writeInt`、`@ctz` / `@bitReverse`、`ReleaseSafe`（境界安全性維持） |
| **Go (1.27)** | [deflate/go](./deflate/go) | `encoding/binary.LittleEndian` コンパイラ intrinsic、`math/bits.TrailingZeros64` / `Reverse16`、事前確保 `Scratch` 構造体による GC 確保ゼロ化 |
| **C# (.NET 10)** | [deflate/csharp](./deflate/csharp) | `AllowUnsafeBlocks=false` 安全 C#、`Span<T>` / `ReadOnlySpan<T>`、`stackalloc`、`BinaryPrimitives`、`BitOperations.TrailingZeroCount`、TieredPGO |
| **JavaScript** | [deflate/javascript](./deflate/javascript) | `Uint8Array` / `Uint16Array` / `Uint32Array` 事前確保、`DataView` LE アクセス、`Math.imul`・`Math.clz32` による 32-bit SMI TurboFan 最適化（`BigInt` ボクシング回避） |
| **Python 3** | [deflate/python](./deflate/python) | 純 Python 実装（`zlib` 不使用）、任意精度 `int` 64-bit 一括ビットフラッシュ、`bytearray` スライス一括比較・周期スライス代入、ローカルシンボル束縛 |

すべての実行において、各言語の圧縮出力を Node.js 標準の `zlib.inflateRawSync` で展開照合する **25 個の RFC 1951 境界ケース検証**（空入力、Stored 64 KiB 分割、Fixed Huffman、15-bit Kraft 長さ制限修復、32 KiB 窓境界、短距離周期 RLE 等）が自動実行されます。

### 最新実測スナップショット: `deflate`（Apple M1 Max / macOS arm64 / 1 MiB コーパス）

- **環境**: `tsuzuri 2026.12.22+stable.1`（`origin/main` コミット `21fc5ed07a61`、`2026-12-29` 一括再計測、`dirty: false`、SHA-256 `a4593597…`、開発構成 Apple `ld`、生データ `target/perf/v2026-12-29-algorithm`・`algorithm-t2`・`algorithm-t3`）、Apple Clang 21.0.0（`clang-2100.5.3.3`）、`rustc 1.100.1`、`zig 0.16.0`（`ReleaseSafe`）、`go1.27.5`、.NET SDK `11.0.101`（`.NET 11.0.1`）、Node.js `v26.15.1`、Python `3.14.11`（`cpu_mode: generic`）
- **入力**: 1,048,576 bytes（JSON ログ・ソースコード・周期バイナリレコード・高エントロピー領域の複合コーパス、正規圧縮ストリーム 194,181 B）

### 1. 処理速度（独立 3 試行 × 9 サンプルの中央値と最小〜最大）

| 言語 | `compress_fast` (ms) | Fast (MiB/s) | `compress_default` (ms) | Default (MiB/s) | `decompress` (ms) | Inflate (MiB/s) | 3種目幾何平均 (ms) | 圧縮後サイズ (Fast / Default) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 1.959 (1.938〜1.979) | 510.5 | 8.863 (8.863〜8.892) | 112.8 | 0.852 (0.850〜0.852) | 1173.7 | 2.453 (2.449〜2.463) | 230,360 / 204,610 B |
| **Tsuzuri (FP)** | 2.389 (2.341〜2.413) | 418.6 | 11.093 (10.980〜11.159) | 90.1 | 1.304 (1.292〜1.336) | 766.9 | 3.268 (3.214〜3.290) | 230,360 / 204,610 B |
| **C** | 1.998 (1.981〜2.018) | 500.5 | 8.591 (8.507〜8.621) | 116.4 | 0.813 (0.807〜0.814) | 1230.0 | 2.402 (2.400〜2.412) | 230,360 / 204,610 B |
| **C++** | 1.945 (1.937〜1.978) | 514.1 | **8.372** (8.367〜8.435) | **119.4** | **0.800** (0.797〜0.802) | **1250.0** | **2.350** (2.349〜2.374) | 230,360 / 204,610 B |
| **Rust** | **1.840** (1.831〜1.867) | **543.5** | 8.945 (8.830〜9.046) | 111.8 | 0.923 (0.916〜0.942) | 1083.4 | 2.470 (2.462〜2.515) | 230,360 / 204,610 B |
| **Zig** | 2.277 (2.241〜2.350) | 439.2 | 9.146 (8.978〜9.597) | 109.3 | 0.856 (0.852〜0.988) | 1168.2 | 2.613 (2.578〜2.814) | 230,360 / 204,610 B |
| **Go** | 3.224 (3.209〜3.240) | 310.2 | 10.882 (10.857〜10.987) | 91.9 | 0.922 (0.916〜0.924) | 1084.6 | 3.180 (3.179〜3.205) | 230,360 / 204,610 B |
| **C#** | 2.833 (2.798〜2.920) | 353.0 | 10.546 (10.518〜10.947) | 94.8 | 0.905 (0.904〜0.946) | 1105.0 | 3.001 (2.986〜3.115) | 230,360 / 204,610 B |
| **JavaScript** | 4.723 (4.688〜4.731) | 211.7 | 15.540 (15.482〜15.586) | 64.4 | 1.940 (1.936〜2.071) | 515.5 | 5.223 (5.209〜5.333) | 230,360 / 204,610 B |
| **Python** | 213.458 (199.961〜215.807) | 4.7 | 856.528 (792.848〜871.634) | 1.2 | 57.501 (57.092〜58.280) | 17.4 | 219.067 (208.403〜222.147) | 230,360 / 204,610 B |

### 2. メモリ・SLOC・ビルド速度・バイナリサイズ（RSS 9 回中央値、ビルド 9 回中央値）

| 言語 | ピーク RSS: 圧縮 / 展開 (MiB) | コア SLOC / 全体 SLOC | リリース `-O3` ビルド (ms) | デバッグ `-O0` ビルド (ms) | 成果物サイズ (`-O3` / Strip) | コード `__text` (KB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 2.89 / 2.69 | 829 / 955 | 628.6（std・ランタイム warm） | 168.2（std・ランタイム warm） | 119.9 KB / 116.2 KB | 73.2 |
| **Tsuzuri (FP)** | 3.39 / 2.94 | 860 / 1010 | 934.5（std・ランタイム warm） | 282.5（std・ランタイム warm） | 137.9 KB / 132.8 KB | 88.1 |
| **C** | **2.70 / 2.52** | 836 / 971 | 285.3 | 92.0 | **50.8 KB / 50.1 KB** | **18.4** |
| **C++** | 3.78 / 2.59 | 795 / 924 | 1263.9 | 1015.8 | 72.0 KB / 69.3 KB | 22.6 |
| **Rust** | 2.91 / 2.73 | 1085 / 1241 | 1513.9 | 212.7 | 491.3 KB / 397.5 KB | 259.4 |
| **Zig** | 3.91 / 2.73 | 926 / 1082 | 7308.7 | 1574.1 | 498.5 KB / 266.0 KB | 299.0 |
| **Go** | 5.48 / 5.17 | 1018 / 1177 | 157.6 | 149.0 | 2490.5 KB / 1631.9 KB | 661.4 |
| **C#** | 40.23 / 39.63 | 891 / 1006 | 306.5 | 411.1 | 21.0 KB (.dll) | - |
| **JavaScript** | 51.84 / 49.44 | **764 / 866** | 53.6 (`--check`) | 0 (AOT不要) | 29.9 KB (script) | - |
| **Python** | 25.53 / 21.83 | 832 / 955 | 199.7 (`py_compile`) | 0 (AOT不要) | 33.4 KB (script) | - |

> 全 10 実装を 2026-12-29 の同一環境（`tsuzuri 2026.12.22+stable.1`、`21fc5ed07a61`、`dirty: false`）で言語順序を変えて独立 3 試行計測した値です（太字は記録の規約 4 に従い 3 試行の幅が重ならない厳密 1 位のみ）。命令型 `Tsuzuri` の 3 試行幾何平均 2.453 ms（2.449〜2.463 ms）は Rust（2.470 ms、2.462〜2.515 ms）と同等で、Zig・C#・Go・JavaScript・Python を上回ります。

---

## 収録アルゴリズム 2: `regex`（線形時間 正規表現エンジン）

外部の正規表現ライブラリや標準組み込みエンジン（Rust `regex`、Go `regexp`、C# `System.Text.RegularExpressions`、JavaScript `RegExp`、Python `re`、PCRE2 / RE2 等）を一切使用せず、各言語の標準プリミティブ・SIMD・イディオムのみで **構文解析・AST リテラル抽出・SIMD プリフィルタ・遅延構築 DFA（Lazy DFA）・単一パス捕捉 DFA（OnePass）・Thompson PikeVM フォールバック** の多段線形時間（$O(N)$）正規表現エンジンを自己完結実装しています。

- **`regex_prefilter`（多重キーワード／複合リテラル走査）**: `(?:ERROR|FATAL|CRITICAL) \[[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z\]|(?:https?|wss?)://[A-Za-z0-9._-]+/[A-Za-z0-9/_.-]+|[A-Za-z0-9._%+-]+@tsuzuri-lang\.org` — AST から必須プリフィックス／固定インフィックス候補群を抽出し、Teddy 2-byte ニブルシャッフル SIMD または高速部分バイト列探索で候補位置へスキップした上で遅延 DFA 検証を実行（一致 2,151 件）。
- **`regex_dfa`（高密度トークン・純粋状態遷移ループ）**: `\b(?:[A-Za-z_][A-Za-z0-9_]{3,15}\s*=\s*(?:0x[0-9a-fA-F]+|\d+(?:\.\d+)?)|[0-9]{1,3}(?:\.[0-9]{1,3}){3}:\d{2,5})\b` — 共通リテラルを持たない複合パターンに対する初期状態バイト範囲 SIMD スキップ＋1-Load マスク付き遅延構築 DFA（単語境界 `\b` 用の前文字クラス文脈付き状態キャッシュ）による高頻度一致走査（一致 24,407 件）。
- **`regex_captures`（構造化ログ部分マッチ捕捉）**: `ts=(\d{4}-\d{2}-\d{2})T(\d{2}:\d{2}:\d{2})Z\s+level=(INFO|WARN|ERROR|DEBUG)\s+req=([a-f0-9]{8})-([a-f0-9]{4})\s+lat=(\d+)us` — 固定アンカー探索＋曖昧性のない捕捉グループを DFA 遷移ごとのスロットビットマスク操作のみで確定する **OnePass DFA**（非 OnePass パターンは Thompson **PikeVM** へ自動フォールバック）による 6 グループ同時抽出（一致 2,616 件）。

すべての実行において、Node.js `RegExp` オラクルと全一致スパン・全キャプチャグループを照合する **28 個の境界ケース検証**（空文字列・ゼロ長一致進行・非貪欲量指定子 `*?`/`+?`/`??`・`\b`/`\B` 境界・入れ子反復・多バイト UTF-8 スカラー・OnePass 非適用時の PikeVM 自動切替等）および 1 MiB コーパスの FNV-1a チェックサム完全一致検証が自動実行されます。

### 各言語実装における主なイディオム・高速化手法

| 言語 | ディレクトリ | 採用した言語固有イディオム・最適化 |
| --- | --- | --- |
| **Tsuzuri** | [regex/tsuzuri](./regex/tsuzuri) | アリーナ添字型 `Copy` AST によるヒープ確保・再帰 Drop 排除、`const def` コンパイル時文字クラス表、`Bytes.find_sub` / `Bytes.find_from`、16 レーン `Simd.swizzle` + `Simd.to_bitmask` による 2-byte Teddy SIMD および初期状態バイト範囲一括スキップ、`Bool.likely` / `Bool.unlikely`、マスク添字 1-Load Lazy DFA + OnePass DFA（`unsafe` ゼロ） |
| **Tsuzuri (FP)** | [regex/tsuzuri_fp](./regex/tsuzuri_fp) | コア実装で `let mut`・`ref mut`・`while`・`for`・`break`・`continue`・`return` ゼロの純粋関数型実装。代数的データ型（`union Ast` / `Prefilter` / `DfaTarget` / `OnePassTrans`）、パターンマッチ＋`Iter` パイプライン・線形所有 `DfaCache` 状態スレッディングによる Lazy DFA・OnePass DFA・PikeVM 実装 |
| **C (C11)** | [regex/c](./regex/c) | `restrict` ポインタ修飾、ARM NEON (`vqtbl1q_u8`) / x86 SSSE3 (`_mm_shuffle_epi8`) による 16 バイト Teddy & 初期範囲スキップ、`memchr` / `memcmp`、事前確保スクラッチバッファによるホットループ `malloc` ゼロ |
| **C++ (C++20)** | [regex/cpp](./regex/cpp) | `consteval` 文字クラス・ニブル表生成、`std::span<const uint8_t>`、`[[likely]]` / `[[unlikely]]`、NEON / SSSE3 16 レーン SIMD スキップ、再利用 `Scratch` 構造体 + `noexcept` |
| **Rust** | [regex/rust](./regex/rust) | `#![forbid(unsafe_code)]` 安全 Rust、`const fn` テーブル生成、スライスイテレータによる SIMD 化バイト探索、8 レーン展開 2-byte ビットマスクフィルタ、固定長パワーオブ 2 配列マスク（`& 0xFFFF`）による境界検査消去 Lazy DFA + OnePass |
| **Zig (0.16)** | [regex/zig](./regex/zig) | `comptime` テーブル構築、`@Vector(16, u8)` ポータブル SIMD による初期範囲・2-byte フィルタ、`std.mem.indexOfScalarPos` / `indexOfPos`、`ReleaseSafe`（安全性検査維持） |
| **Go (1.27)** | [regex/go](./regex/go) | `bytes.Index` / `bytes.IndexByte`（ランタイムアセンブリ SIMD）によるリテラル・アンカー探索、固定長配列 `& 0xFFFF` マスク添字 Lazy DFA、事前確保 `Scratch` による GC アロケーションゼロ化 |
| **C# (.NET 10)** | [regex/csharp](./regex/csharp) | `AllowUnsafeBlocks=false` 安全 C#、`ReadOnlySpan<byte>`、`System.Buffers.SearchValues<byte>`（ランタイム自動ベクトル化プリフィルタ）、`stackalloc` スロット退避、TieredPGO |
| **JavaScript** | [regex/javascript](./regex/javascript) | 組み込み `RegExp` 不使用、`Int32Array` / `Uint8Array` フラット状態遷移表、`Buffer.prototype.indexOf` ネイティブ部分列探索、32-bit SMI ビットマスク OnePass（`BigInt` 不使用） |
| **Python 3** | [regex/python](./regex/python) | 標準 `re` モジュール不使用、`bytes.find` による C レベル高速プリフィルタ／アンカースキップ、1 次元 `list[int]` フラット遷移表 Lazy DFA + OnePass、ローカル変数束縛最適化 |

### 最新実測スナップショット: `regex`（Apple M1 Max / macOS arm64 / 1 MiB コーパス）

- **環境**: `tsuzuri 2026.12.22+stable.1`（`origin/main` コミット `21fc5ed07a61`、`2026-12-29` 一括再計測、`dirty: false`、SHA-256 `a4593597…`、開発構成 Apple `ld`、生データ `target/perf/v2026-12-29-algorithm`・`algorithm-t2`・`algorithm-t3`）、Apple Clang 21.0.0（`clang-2100.5.3.3`）、`rustc 1.100.1`、`zig 0.16.0`（`ReleaseSafe`）、`go1.27.5`、.NET SDK `11.0.101`（`.NET 11.0.1`）、Node.js `v26.15.1`、Python `3.14.11`（`cpu_mode: generic`）
- **入力**: 1,048,576 bytes（構造化ログ・URL/メール・コード設定・IPv4 エンドポイント・UTF-8 テキストの複合コーパス、一致数 `2,151 / 24,407 / 2,616`・FNV-1a チェックサム全言語完全一致）

#### 1. 処理速度（全 10 実装・独立 3 試行 × 9 サンプルの中央値と最小〜最大）

| 言語 | `regex_prefilter` (ms) | Prefilter (MiB/s) | `regex_dfa` (ms) | DFA (MiB/s) | `regex_captures` (ms) | Captures (MiB/s) | 3種目幾何平均 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 0.636 (0.412〜0.727) | 1572.3 | 3.379 (2.930〜3.573) | 295.9 | 0.520 (0.486〜0.538) | 1923.1 | 1.038 (0.837〜1.118) |
| **Tsuzuri (FP)** | 0.675 (0.490〜0.681) | 1481.5 | 4.573 (4.259〜4.674) | 218.7 | 0.595 (0.594〜0.601) | 1680.7 | 1.228 (1.078〜1.234) |
| **C** | 0.810 (0.551〜0.886) | 1234.6 | 2.984 (2.523〜3.019) | 335.1 | 0.546 (0.500〜0.549) | 1831.5 | 1.099 (0.886〜1.135) |
| **C++** | 0.783 (0.491〜0.825) | 1277.1 | 3.024 (2.477〜3.024) | 330.7 | 0.540 (0.491〜0.541) | 1851.9 | 1.085 (0.842〜1.105) |
| **Rust** | 0.958 (0.871〜1.113) | 1043.8 | 3.421 (3.039〜3.627) | 292.3 | 0.796 (0.751〜0.816) | 1256.3 | 1.415 (1.257〜1.447) |
| **Zig** | 1.221 (1.086〜1.258) | 819.0 | 3.167 (3.153〜3.176) | 315.8 | 0.530 (0.526〜0.533) | 1886.8 | 1.271 (1.224〜1.278) |
| **Go** | 1.150 (1.140〜1.168) | 869.6 | 3.745 (3.698〜3.760) | 267.0 | 0.527 (0.524〜0.530) | 1897.5 | 1.311 (1.308〜1.323) |
| **C#** | 1.080 (1.071〜1.084) | 925.9 | 3.741 (3.667〜3.765) | 267.3 | 0.718 (0.714〜0.726) | 1392.8 | 1.424 (1.423〜1.425) |
| **JavaScript** | 1.889 (1.884〜1.915) | 529.4 | 4.622 (4.564〜4.694) | 216.4 | 0.964 (0.890〜0.968) | 1037.3 | 2.034 (1.970〜2.057) |
| **Python** | 16.792 (16.751〜17.043) | 59.6 | 94.028 (93.751〜94.491) | 10.6 | 19.329 (19.191〜19.424) | 51.7 | 31.250 (31.120〜31.508) |

> **DFA 遷移表の引き方の差異**: C・C++ はマスクも境界検査もなしで表を引き（`regex_engine.c:1728`・`regex_engine.cpp:1314`）、ほかの 7 実装は `& DFA_MASK` でマスクします。`regex_dfa` は同じ仕事ではありません。
> 全 10 実装とも 2026-12-29 の独立 3 試行（言語順序を変更）で計測しました。`Tsuzuri`（1.038 ms、0.837〜1.118 ms）は C++（1.085 ms、0.842〜1.105 ms）・C（1.099 ms、0.886〜1.135 ms）と幅が重なり同等、Zig・Go・Rust・C#・JavaScript・Python を 3 試行幅すべてで上回ります。

#### 2. メモリ・SLOC・ビルド速度・バイナリサイズ（RSS 9 回中央値、ビルド 9 回中央値）

| 言語 | ピーク RSS: DFA / Captures (MiB) | コア SLOC / 全体 SLOC | リリース `-O3` ビルド (ms) | デバッグ `-O0` ビルド (ms) | 成果物サイズ (`-O3` / Strip) | コード `__text` (KB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 3.22 / 3.38 | 1512 / 1684 | 827.8（std・ランタイム warm） | 220.9（std・ランタイム warm） | 137.4 KB / 132.8 KB | 96.2 |
| **Tsuzuri (FP)** | 3.89 / 3.09 | 1614 / 1785 | 1351.3（std・ランタイム warm） | 325.9（std・ランタイム warm） | 171.2 KB / 165.1 KB | 130.1 |
| **C** | **2.58 / 2.58** | 1832 / 2010 | 445.3 | 161.4 | **67.4 KB / 66.7 KB** | **31.2** |
| **C++** | 2.91 / 3.03 | 1428 / 1591 | 1668.8 | 1194.2 | 73.8 KB / 68.1 KB | 42.5 |
| **Rust** | 3.13 / 3.23 | 1539 / 1682 | 1586.4 | 229.8 | 493.4 KB / 397.6 KB | 269.1 |
| **Zig** | 3.45 / 3.63 | 1513 / 1711 | 7748.2 | 1652.2 | 790.3 KB / 538.5 KB | 322.0 |
| **Go** | 5.69 / 5.88 | 1859 / 2055 | 170.2 | 161.4 | 2539.0 KB / 1664.6 KB | 678.9 |
| **C#** | 40.52 / 40.42 | 1412 / 1559 | 262.9 | 266.1 | 33.5 KB (.dll) | - |
| **JavaScript** | 47.16 / 46.00 | **1070 / 1186** | 52.9 (`--check`) | 0 (AOT不要) | 45.1 KB (script) | - |
| **Python** | 22.47 / 22.59 | 1109 / 1235 | 206.2 (`py_compile`) | 0 (AOT不要) | 45.4 KB (script) | - |

> 全 10 実装を 2026-12-29 の同一環境（`tsuzuri 2026.12.22+stable.1`、`21fc5ed07a61`、`dirty: false`）で一括再計測しました。

---

## 収録アルゴリズム 3: `dijkstra`（道路網グラフ構築 & 最短経路探索）

[`reki2000/langs-bench-dijkstra`](https://github.com/reki2000/langs-bench-dijkstra) の都市道路網 CSV 最短経路ベンチマークを題材に、外部グラフライブラリを一切使用せず各言語の標準プリミティブと最速イディオムのみで **CSV パース＋頂点インターニング＋順方向・逆方向 CSR（Compressed Sparse Row）構築＋4 分木トーナメントヒープ単一始点最短経路（SSSP）＋エポックスタンプ付き双方向 Dijkstra** を自己完結実装しています。

- **`dijkstra_build`（CSV パース & 双方向 CSR 構築）**: `XCoord,YCoord,START_NODE,END_NODE,EDGE,LENGTH` 形式の 1 MiB 道路網 CSV（22,629 有向辺・9,131 頂点）をインメモリで走査し、非連番 `NodeId` を出現順 `0..V-1` へインターニング（2 のべき乗 Fibonacci オープンアドレス表／C バックエンド `dict`）した上で、小数第 2 位切り捨て整数重み（$\lfloor \text{LENGTH} \times 100 \rfloor$）の順方向・逆方向フラット CSR グラフを構築。
- **`dijkstra_sssp`（単一始点全頂点最短経路・16 クエリ）**: 16 組の始点・終点ペアに対し、早期終了なしで到達可能全頂点を確定する標準単一始点 Dijkstra（合計 `130,338` 頂点確定）＋最短経路ノード列の完全復元を実行。
- **`dijkstra_bidir`（点対点 双方向 Dijkstra・64 クエリ）**: 順方向 CSR・逆方向 CSR の両方から交互展開し、`(epoch << 32) | dist` パック状態配列によりクエリごとの $O(V)$ ゼロクリアを完全排除、厳密停止条件 $\text{top}_f + \text{top}_b \ge \mu$ で打ち切り、合流頂点から始点〜終点の完全最短経路を復元（64 クエリ中 59 件到達）。

すべての実行において、独立 JavaScript オラクルと最短距離・ホップ数・復元ノード列を完全照合する **28 個の境界ケース検証**（空グラフ・自己ループ・多重平行辺・ゼロ重み鎖・非連結成分・有向一方通行の非対称性・10 段階ダイヤモンド DAG・双方向探索で誤った早期終了が起きやすい長距離直接辺 vs 短距離多段迂回路・CRLF 空白行等）および 1 MiB コーパスの全 FNV-1a チェックサム一致検証が自動実行されます。

### 各言語実装における主なイディオム・高速化手法

| 言語 | ディレクトリ | 採用した言語固有イディオム・最適化 |
| --- | --- | --- |
| **Tsuzuri** | [dijkstra/tsuzuri](./dijkstra/tsuzuri) | `Bytes.find_from` SIMD 改行探索、2 のべき乗マスク Fibonacci ハッシュ表、64-bit パック CSR 辺 `((w << 32) \| dst)`、2 段トーナメント比較＋ホールシフト 4 分木ヒープ、64-bit パック `(epoch << 32) \| dist` 双方向状態配列、`Array.fill`・`@inline(always)`・`Bool.unlikely`（`unsafe` ゼロ） |
| **Tsuzuri (FP)** | [dijkstra/tsuzuri_fp](./dijkstra/tsuzuri_fp) | コア実装で `let mut`・`ref mut`・`while`・`for`・`break`・`continue`・`return` ゼロの純粋関数型実装。`Iter.lines_bytes \|> Iter.skip 1 \|> Iter.fold` 宣言的 CSV パイプライン＋`Maybe` CE（`Bytes.find_from` / `Bytes.read_i64`）、標準 `HashMap.try_insert`・`Array.scan` CSR 累積和・`PriorityQueue`（4 分木トーナメント所有操作）・線形所有 64-bit エポックパック `SearchScratch`＋末尾再帰 SSSP／双方向探索（コア **384 SLOC**） |
| **C (C11)** | [dijkstra/c](./dijkstra/c) | `restrict` ポインタ修飾、`memchr` SIMD 改行探索、2 のべき乗 Fibonacci ハッシュ表、64-bit パック CSR・4 分木トーナメントヒープ・64-bit エポックパック双方向探索 |
| **C++ (C++20)** | [dijkstra/cpp](./dijkstra/cpp) | `std::span<const uint8_t>`、`std::memchr`、`__restrict` ポインタ、`[[likely]]` / `[[unlikely]]`、`noexcept`、事前確保 `Scratch` 再利用 + 4 分木トーナメントヒープ |
| **Rust** | [dijkstra/rust](./dijkstra/rust) | `#![forbid(unsafe_code)]` 安全 Rust、単一パス高速 CSV 走査、`& mask` スライス添字による境界検査消去、`&data[c0..c0+4]` 固定幅スライスによる 4 子一括境界検査 4 分木ヒープ |
| **Zig (0.16)** | [dijkstra/zig](./dijkstra/zig) | 単一パス CSV 走査、`@memset`、`data[c0..][0..4]` 固定長スライス 4 分木トーナメントヒープ、64-bit パック CSR・双方向探索、`ReleaseSafe`（安全性検査維持） |
| **Go (1.27)** | [dijkstra/go](./dijkstra/go) | 単一パス CSV 走査、BCE ヒント `data[c0 : c0+4 : c0+4]`＋コールド末尾分離（`//go:noinline`）4 分木ヒープ、事前確保 `Scratch` によるクエリあたり GC 確保ゼロ化 |
| **C# (.NET 10)** | [dijkstra/csharp](./dijkstra/csharp) | `AllowUnsafeBlocks=false` 安全 C#、`ReadOnlySpan<byte>.IndexOf` ベクトル化改行探索、`AsSpan(c0, 4)` 境界検査集約、`AggressiveOptimization` + TieredPGO |
| **JavaScript** | [dijkstra/javascript](./dijkstra/javascript) | `Buffer.prototype.indexOf` ネイティブ探索、`Int32Array` / `Uint32Array` SoA フラット CSR、`Math.imul` 32-bit SMI Fibonacci ハッシュ・SMI 並列配列 4 分木ヒープ（`BigInt` ボクシング回避） |
| **Python 3** | [dijkstra/python](./dijkstra/python) | C 実装 `bytes.splitlines` / `split` / `dict` による高速 CSV 構築、C 拡張 `_heapq`（`heappush` / `heappop`）＋単一整数ビットパック `(dist << shift) \| node`、エポックスタンプ配列 |

### 最新実測スナップショット: `dijkstra`（Apple M1 Max / macOS arm64 / 1 MiB コーパス）

- **環境**: `tsuzuri 2026.12.22+stable.1`（`origin/main` コミット `21fc5ed07a61`、`2026-12-29` 一括再計測、`dirty: false`、SHA-256 `a4593597…`、開発構成 Apple `ld`、生データ `target/perf/v2026-12-29-algorithm`・`algorithm-t2`・`algorithm-t3`）、Apple Clang 21.0.0（`clang-2100.5.3.3`）、`rustc 1.100.1`、`zig 0.16.0`（`ReleaseSafe`）、`go1.27.5`、.NET SDK `11.0.101`（`.NET 11.0.1`）、Node.js `v26.15.1`、Python `3.14.11`（`cpu_mode: generic`）
- **入力**: 1,048,576 bytes（多階層都市道路網 CSV、`V=9,131` 頂点・`E=22,629` 有向辺、`sssp_visited=130,338`・`bidir_reachable=59/64`・全 FNV-1a チェックサム全言語完全一致）

#### 1. 処理速度（全 10 実装・独立 3 試行 × 9 サンプルの中央値と最小〜最大）

| 言語 | `dijkstra_build` (ms) | Build (MiB/s) | `dijkstra_sssp` 16Q (ms) | SSSP (queries/s) | `dijkstra_bidir` 64Q (ms) | Bidir (queries/s) | 3種目幾何平均 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 1.618 (1.075〜1.661) | 618.0 | 4.456 (4.149〜4.566) | 3591 | 5.534 (5.448〜5.636) | 11565 | 3.429 (2.912〜3.466) |
| **Tsuzuri (FP)** | 2.640 (2.017〜2.657) | 378.8 | 5.423 (5.414〜5.574) | 2950 | 7.038 (6.982〜7.188) | 9093 | 4.651 (4.252〜4.729) |
| **C** | 1.431 (0.983〜1.604) | 698.8 | 4.202 (3.752〜4.415) | 3808 | **4.918** (4.874〜4.980) | **13013** | 3.105 (2.620〜3.266) |
| **C++** | 1.644 (0.994〜1.667) | 608.3 | 4.039 (3.662〜4.420) | 3961 | 5.047 (4.991〜5.054) | 12681 | 3.239 (2.629〜3.324) |
| **Rust** | 1.683 (1.124〜1.707) | 594.2 | 4.328 (4.001〜4.435) | 3697 | 5.240 (5.152〜5.286) | 12214 | 3.383 (2.851〜3.404) |
| **Zig** | 1.893 (1.850〜1.948) | 528.3 | 4.262 (4.221〜4.520) | 3754 | 5.295 (5.278〜5.473) | 12087 | 3.518 (3.492〜3.577) |
| **Go** | 1.611 (1.551〜1.793) | 620.7 | 8.448 (8.398〜8.653) | 1894 | 9.617 (9.617〜9.858) | 6655 | 5.095 (5.067〜5.261) |
| **C#** | 0.929 (0.900〜1.026) | 1076.4 | 7.927 (7.899〜8.070) | 2018 | 8.789 (8.784〜8.956) | 7282 | 4.010 (3.973〜4.201) |
| **JavaScript** | 1.842 (1.835〜2.035) | 542.9 | 10.667 (10.643〜10.810) | 1500 | 12.930 (12.915〜13.278) | 4950 | 6.334 (6.318〜6.634) |
| **Python** | 19.757 (19.583〜21.293) | 50.6 | 80.138 (77.350〜91.047) | 200 | 125.613 (123.848〜148.291) | 510 | 58.096 (57.516〜65.999) |

#### 2. メモリ・SLOC・ビルド速度・バイナリサイズ（RSS 9 回中央値、ビルド 9 回中央値）

| 言語 | ピーク RSS: SSSP / Bidir (MiB) | コア SLOC / 全体 SLOC | リリース `-O3` ビルド (ms) | デバッグ `-O0` ビルド (ms) | 成果物サイズ (`-O3` / Strip) | コード `__text` (KB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 4.42 / **4.47** | 589 / 733 | 479.9（std・ランタイム warm） | 155.5（std・ランタイム warm） | 103.8 KB / 100.1 KB | 69.3 |
| **Tsuzuri (FP)** | 4.36 / 4.61 | 384 / 542 | 633.8（std・ランタイム warm） | 214.7（std・ランタイム warm） | 120.9 KB / 116.2 KB | 81.8 |
| **C** | **4.33** / 4.58 | 648 / 807 | 209.3 | 90.1 | **34.4 KB / 34.2 KB** | **9.8** |
| **C++** | 4.89 / 4.89 | 541 / 676 | 1137.1 | 956.5 | 53.5 KB / 51.7 KB | 13.6 |
| **Rust** | 4.53 / 4.77 | 585 / 709 | 1448.4 | 168.0 | 475.2 KB / 381.5 KB | 245.6 |
| **Zig** | 5.45 / 5.44 | 610 / 780 | 7518.6 | 1609.2 | 499.1 KB / 250.0 KB | 297.2 |
| **Go** | 7.66 / 7.80 | 602 / 773 | 152.5 | 144.7 | 2456.1 KB / 1599.2 KB | 649.7 |
| **C#** | 40.64 / 41.30 | 571 / 708 | 229.4 | 228.1 | 15.0 KB (.dll) | - |
| **JavaScript** | 49.86 / 50.70 | 522 / 637 | 53.3 (`--check`) | 0 (AOT不要) | 17.8 KB (script) | - |
| **Python** | 30.34 / 30.19 | **300 / 406** | 199.3 (`py_compile`) | 0 (AOT不要) | 12.8 KB (script) | - |

> 全 10 実装を 2026-12-29 の同一環境（`tsuzuri 2026.12.22+stable.1`、`21fc5ed07a61`、`dirty: false`）で言語順序を変えて独立 3 試行計測した値です。命令型 `Tsuzuri`（3.429 ms、2.912〜3.466 ms）は C・C++・Rust と幅が重なり同等、Zig・C#・Go・JavaScript・Python を上回ります。また双方向探索のピーク RSS 4.47 MiB は全 10 実装中で最小です。純粋関数型 `Tsuzuri (FP)`（4.651 ms、コア 384 SLOC）は Go（5.095 ms）・JavaScript・Python を上回ります。


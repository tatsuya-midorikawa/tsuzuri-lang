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

### 最新実測スナップショット: `deflate`（Apple M3 / macOS arm64 / 1 MiB コーパス）

- **環境**: `tsuzuri 2027.1.1+stable.2`（コミット `694ee285d13f`、`2027-01-01` 一括再計測、`dirty: false`、SHA-256 `328b65de…`、開発構成 Apple `ld`、生データ `target/perf/v2027-01-01-algorithm`・`algorithm-t2`・`algorithm-t3`）、Apple Clang 21.0.0（`clang-2100.5.3.3`）、`rustc 1.100.1`、`zig 0.16.0`（`ReleaseSafe`）、`go1.27.5`、.NET SDK `11.0.101`（`.NET 11.0.1`）、Node.js `v26.15.1`、Python `3.14.11`（`cpu_mode: generic`）
- **入力**: 1,048,576 bytes（JSON ログ・ソースコード・周期バイナリレコード・高エントロピー領域の複合コーパス、正規圧縮ストリーム 194,181 B）

### 1. 処理速度（独立 3 試行 × 9 サンプルの中央値と最小〜最大）

| 言語 | `compress_fast` (ms) | Fast (MiB/s) | `compress_default` (ms) | Default (MiB/s) | `decompress` (ms) | Inflate (MiB/s) | 3種目幾何平均 (ms) | 圧縮後サイズ (Fast / Default) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 1.512 (1.506〜1.578) | 661.4 | 7.007 (6.973〜7.009) | 142.7 | 0.588 (0.588〜0.619) | 1700.7 | 1.863 (1.838〜1.872) | 230,360 / 204,610 B |
| **Tsuzuri (FP)** | 1.925 (1.910〜1.928) | 519.5 | 8.772 (8.753〜8.776) | 114.0 | 0.799 (0.798〜0.800) | 1251.6 | 2.378 (2.375〜2.382) | 230,360 / 204,610 B |
| **C** | 1.479 (1.478〜1.534) | 676.1 | 6.803 (6.800〜6.907) | 147.0 | 0.595 (0.585〜0.599) | 1680.7 | 1.820 (1.805〜1.847) | 230,360 / 204,610 B |
| **C++** | 1.407 (1.405〜1.416) | 710.7 | **6.656** (6.648〜6.662) | **150.2** | **0.559** (0.558〜0.563) | **1787.3** | **1.736** (1.735〜1.744) | 230,360 / 204,610 B |
| **Rust** | **1.372** (1.357〜1.382) | **729.0** | 7.081 (7.055〜7.088) | 141.2 | 0.626 (0.626〜0.643) | 1597.7 | 1.830 (1.825〜1.833) | 230,360 / 204,610 B |
| **Zig** | 1.800 (1.725〜1.805) | 555.7 | 7.339 (7.307〜7.357) | 136.3 | 0.609 (0.607〜0.609) | 1641.8 | 2.004 (1.971〜2.008) | 230,360 / 204,610 B |
| **Go** | 2.400 (2.363〜2.400) | 416.7 | 8.651 (8.591〜8.655) | 115.6 | 0.684 (0.680〜0.696) | 1461.6 | 2.422 (2.405〜2.430) | 230,360 / 204,610 B |
| **C#** | 2.038 (2.032〜2.122) | 490.8 | 8.609 (8.585〜8.901) | 116.2 | 0.703 (0.642〜0.724) | 1423.3 | 2.308 (2.240〜2.391) | 230,360 / 204,610 B |
| **JavaScript** | 3.631 (3.629〜3.658) | 275.4 | 12.790 (12.767〜13.016) | 78.2 | 1.600 (1.549〜1.631) | 625.1 | 4.228 (4.169〜4.229) | 230,360 / 204,610 B |
| **Python** | 154.039 (152.824〜154.379) | 6.5 | 604.583 (599.052〜605.983) | 1.7 | 44.801 (44.331〜44.942) | 22.3 | 160.422 (160.239〜161.229) | 230,360 / 204,610 B |

### 2. メモリ・SLOC・ビルド速度・バイナリサイズ（RSS 9 回中央値、ビルド 9 回中央値）

| 言語 | ピーク RSS: 圧縮 / 展開 (MiB) | コア SLOC / 全体 SLOC | リリース `-O3` ビルド (ms) | デバッグ `-O0` ビルド (ms) | 成果物サイズ (`-O3` / Strip) | コード `__text` (KB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 3.17 / 2.97 | 829 / 955 | 490.6（std・ランタイム warm） | 128.3（std・ランタイム warm） | 119.6 KB / 116.2 KB | 65.9 |
| **Tsuzuri (FP)** | 3.67 / 3.17 | 860 / 1010 | 777.7（std・ランタイム warm） | 196.3（std・ランタイム warm） | 121.4 KB / 116.6 KB | 81.3 |
| **C** | **2.98 / 2.80** | 836 / 971 | 208.8 | 68.4 | **50.8 KB / 50.1 KB** | **18.4** |
| **C++** | 4.05 / 2.86 | 795 / 924 | 860.3 | 679.5 | 72.0 KB / 69.3 KB | 22.6 |
| **Rust** | 3.19 / 3.02 | 1085 / 1241 | 1603.3 | 165.6 | 525.6 KB / 397.5 KB | 259.5 |
| **Zig** | 4.19 / 3.02 | 926 / 1082 | 5182.9 | 1142.8 | 498.5 KB / 266.0 KB | 299.0 |
| **Go** | 5.70 / 5.41 | 1018 / 1177 | 120.0 | 111.6 | 2490.5 KB / 1631.9 KB | 661.4 |
| **C#** | 42.36 / 41.77 | 891 / 1006 | 170.1 | 176.1 | 21.0 KB (.dll) | - |
| **JavaScript** | 52.02 / 49.67 | **764 / 866** | 40.8 (`--check`) | 0 (AOT不要) | 29.9 KB (script) | - |
| **Python** | 26.53 / 22.69 | 832 / 955 | 136.3 (`py_compile`) | 0 (AOT不要) | 33.4 KB (script) | - |

> 全 10 実装を 2027-01-01 の同一環境（`tsuzuri 2027.1.1+stable.2`、`694ee285d13f`、`dirty: false`、Apple M3）で言語順序を変えて独立 3 試行計測した値です（太字は記録の規約 4 に従い 3 試行の幅が重ならない厳密 1 位のみ）。命令型 `Tsuzuri` の 3 試行幾何平均 1.863 ms（1.838〜1.872 ms）は C（1.820 ms、1.805〜1.847 ms）と幅が重なり同等、Zig・C#・Go・JavaScript・Python を上回ります。純粋関数型 `Tsuzuri (FP)`（2.378 ms、2.375〜2.382 ms）も Go（2.422 ms、2.405〜2.430 ms）・JavaScript・Python を上回ります。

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

### 最新実測スナップショット: `regex`（Apple M3 / macOS arm64 / 1 MiB コーパス）

- **環境**: `tsuzuri 2027.1.1+stable.2`（コミット `694ee285d13f`、`2027-01-01` 一括再計測、`dirty: false`、SHA-256 `328b65de…`、開発構成 Apple `ld`、生データ `target/perf/v2027-01-01-algorithm`・`algorithm-t2`・`algorithm-t3`）、Apple Clang 21.0.0（`clang-2100.5.3.3`）、`rustc 1.100.1`、`zig 0.16.0`（`ReleaseSafe`）、`go1.27.5`、.NET SDK `11.0.101`（`.NET 11.0.1`）、Node.js `v26.15.1`、Python `3.14.11`（`cpu_mode: generic`）
- **入力**: 1,048,576 bytes（構造化ログ・URL/メール・コード設定・IPv4 エンドポイント・UTF-8 テキストの複合コーパス、一致数 `2,151 / 24,407 / 2,616`・FNV-1a チェックサム全言語完全一致）

#### 1. 処理速度（全 10 実装・独立 3 試行 × 9 サンプルの中央値と最小〜最大）

| 言語 | `regex_prefilter` (ms) | Prefilter (MiB/s) | `regex_dfa` (ms) | DFA (MiB/s) | `regex_captures` (ms) | Captures (MiB/s) | 3種目幾何平均 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 0.572 (0.565〜0.610) | 1748.3 | 3.262 (3.261〜3.286) | 306.6 | 0.491 (0.490〜0.491) | 2036.7 | 0.970 (0.967〜0.995) |
| **Tsuzuri (FP)** | 0.586 (0.585〜0.598) | 1706.5 | 4.149 (4.129〜4.161) | 241.0 | 0.502 (0.498〜0.502) | 1992.0 | 1.069 (1.066〜1.074) |
| **C** | 0.672 (0.657〜0.706) | 1488.1 | 2.795 (2.788〜2.797) | 357.8 | 0.471 (0.470〜0.471) | 2123.1 | 0.959 (0.952〜0.976) |
| **C++** | 0.703 (0.684〜0.704) | 1423.1 | 2.824 (2.774〜2.893) | 354.1 | 0.465 (0.445〜0.465) | 2151.9 | 0.974 (0.945〜0.982) |
| **Rust** | 1.022 (1.008〜1.024) | 978.4 | 3.220 (3.215〜3.221) | 310.6 | 0.690 (0.690〜0.699) | 1448.3 | 1.315 (1.308〜1.321) |
| **Zig** | 1.075 (1.058〜1.128) | 929.8 | 2.758 (2.749〜2.815) | 362.6 | 0.457 (0.446〜0.458) | 2190.6 | 1.100 (1.097〜1.133) |
| **Go** | 1.000 (0.999〜1.072) | 1000.4 | 3.260 (3.258〜3.260) | 306.8 | 0.445 (0.443〜0.447) | 2247.2 | 1.133 (1.132〜1.157) |
| **C#** | 0.869 (0.861〜0.888) | 1150.3 | 3.038 (3.031〜3.137) | 329.1 | 0.638 (0.624〜0.656) | 1568.0 | 1.190 (1.176〜1.223) |
| **JavaScript** | 1.648 (1.642〜1.659) | 606.6 | 3.782 (3.779〜3.841) | 264.4 | 0.666 (0.664〜0.896) | 1501.2 | 1.605 (1.605〜1.788) |
| **Python** | 13.362 (13.306〜13.371) | 74.8 | 69.850 (69.398〜70.819) | 14.3 | 15.059 (14.817〜15.116) | 66.4 | 24.047 (24.003〜24.281) |

> **DFA 遷移表の引き方の差異**: C・C++ はマスクも境界検査もなしで表を引き（`regex_engine.c:1728`・`regex_engine.cpp:1314`）、ほかの 7 実装は `& DFA_MASK` でマスクします。`regex_dfa` は同じ仕事ではありません。
> 全 10 実装とも 2027-01-01 の独立 3 試行（言語順序を変更）で計測しました。`Tsuzuri`（0.970 ms、0.967〜0.995 ms）は C（0.959 ms、0.952〜0.976 ms）・C++（0.974 ms、0.945〜0.982 ms）と幅が重なり同等、Zig・Go・C#・Rust・JavaScript・Python を 3 試行幅すべてで上回ります。純粋関数型 `Tsuzuri (FP)`（1.069 ms、1.066〜1.074 ms）も Zig（1.100 ms）・Go（1.133 ms）・C#（1.190 ms）・Rust（1.315 ms）・JavaScript・Python を 3 試行幅すべてで上回ります。

#### 2. メモリ・SLOC・ビルド速度・バイナリサイズ（RSS 9 回中央値、ビルド 9 回中央値）

| 言語 | ピーク RSS: DFA / Captures (MiB) | コア SLOC / 全体 SLOC | リリース `-O3` ビルド (ms) | デバッグ `-O0` ビルド (ms) | 成果物サイズ (`-O3` / Strip) | コード `__text` (KB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 3.47 / 3.66 | 1512 / 1684 | 645.5（std・ランタイム warm） | 162.2（std・ランタイム warm） | 121.1 KB / 116.6 KB | 89.8 |
| **Tsuzuri (FP)** | 4.13 / 3.30 | 1614 / 1785 | 1029.0（std・ランタイム warm） | 243.9（std・ランタイム warm） | 154.8 KB / 148.9 KB | 122.6 |
| **C** | **2.84 / 2.92** | 1832 / 2010 | 316.3 | 116.3 | **67.4 KB / 66.7 KB** | **31.2** |
| **C++** | 3.20 / 3.34 | 1428 / 1591 | 1133.5 | 784.7 | 73.8 KB / 68.1 KB | 42.5 |
| **Rust** | 3.41 / 3.56 | 1539 / 1682 | 1625.2 | 179.3 | 527.7 KB / 397.6 KB | 269.2 |
| **Zig** | 3.73 / 3.91 | 1513 / 1711 | 5454.9 | 1200.3 | 790.3 KB / 538.5 KB | 322.0 |
| **Go** | 6.02 / 6.11 | 1859 / 2055 | 128.1 | 119.3 | 2539.0 KB / 1664.6 KB | 678.9 |
| **C#** | 42.72 / 42.61 | 1412 / 1559 | 183.4 | 179.5 | 33.5 KB (.dll) | - |
| **JavaScript** | 47.45 / 46.69 | **1070 / 1186** | 41.2 (`--check`) | 0 (AOT不要) | 45.1 KB (script) | - |
| **Python** | 23.42 / 23.52 | 1109 / 1235 | 138.0 (`py_compile`) | 0 (AOT不要) | 45.4 KB (script) | - |

> 全 10 実装を 2027-01-01 の同一環境（`tsuzuri 2027.1.1+stable.2`、`694ee285d13f`、`dirty: false`、Apple M3）で一括再計測しました。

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

### 最新実測スナップショット: `dijkstra`（Apple M3 / macOS arm64 / 1 MiB コーパス）

- **環境**: `tsuzuri 2027.1.1+stable.2`（コミット `694ee285d13f`、`2027-01-01` 一括再計測、`dirty: false`、SHA-256 `328b65de…`、開発構成 Apple `ld`、生データ `target/perf/v2027-01-01-algorithm`・`algorithm-t2`・`algorithm-t3`）、Apple Clang 21.0.0（`clang-2100.5.3.3`）、`rustc 1.100.1`、`zig 0.16.0`（`ReleaseSafe`）、`go1.27.5`、.NET SDK `11.0.101`（`.NET 11.0.1`）、Node.js `v26.15.1`、Python `3.14.11`（`cpu_mode: generic`）
- **入力**: 1,048,576 bytes（多階層都市道路網 CSV、`V=9,131` 頂点・`E=22,629` 有向辺、`sssp_visited=130,338`・`bidir_reachable=59/64`・全 FNV-1a チェックサム全言語完全一致）

#### 1. 処理速度（全 10 実装・独立 3 試行 × 9 サンプルの中央値と最小〜最大）

| 言語 | `dijkstra_build` (ms) | Build (MiB/s) | `dijkstra_sssp` 16Q (ms) | SSSP (queries/s) | `dijkstra_bidir` 64Q (ms) | Bidir (queries/s) | 3種目幾何平均 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 1.202 (1.183〜1.229) | 831.9 | 3.687 (3.668〜3.709) | 4340 | 4.343 (4.340〜4.346) | 14736 | 2.686 (2.666〜2.695) |
| **Tsuzuri (FP)** | 2.307 (2.282〜2.454) | 433.5 | 4.820 (4.812〜4.831) | 3320 | 5.495 (5.494〜5.496) | 11647 | 3.939 (3.922〜4.024) |
| **C** | 1.282 (1.242〜1.291) | 780.0 | 3.445 (3.433〜3.446) | 4644 | **3.969** (3.968〜3.983) | **16125** | **2.601** (2.570〜2.601) |
| **C++** | 1.310 (1.280〜1.322) | 763.3 | 3.440 (3.415〜3.443) | 4652 | 4.078 (4.074〜4.112) | 15695 | 2.640 (2.619〜2.647) |
| **Rust** | 1.270 (1.258〜1.287) | 787.4 | 3.703 (3.703〜3.761) | 4321 | 4.237 (4.235〜4.240) | 15106 | 2.717 (2.711〜2.723) |
| **Zig** | 1.643 (1.628〜1.800) | 608.5 | 3.638 (3.628〜3.649) | 4397 | 4.438 (4.436〜4.453) | 14420 | 2.989 (2.973〜3.072) |
| **Go** | 1.511 (1.500〜1.607) | 661.9 | 7.016 (7.012〜7.030) | 2281 | 8.061 (8.058〜8.063) | 7939 | 4.403 (4.395〜4.499) |
| **C#** | **0.878** (0.836〜0.879) | **1139.0** | 6.556 (6.468〜6.596) | 2441 | 7.439 (7.435〜7.446) | 8604 | 3.498 (3.426〜3.508) |
| **JavaScript** | 1.523 (1.516〜1.530) | 656.7 | 9.009 (8.962〜9.017) | 1776 | 10.843 (10.829〜10.859) | 5902 | 5.301 (5.281〜5.306) |
| **Python** | 14.738 (14.716〜15.000) | 67.9 | 58.828 (58.657〜59.965) | 272 | 91.632 (91.581〜94.054) | 698 | 42.960 (42.947〜43.899) |

#### 2. メモリ・SLOC・ビルド速度・バイナリサイズ（RSS 9 回中央値、ビルド 9 回中央値）

| 言語 | ピーク RSS: SSSP / Bidir (MiB) | コア SLOC / 全体 SLOC | リリース `-O3` ビルド (ms) | デバッグ `-O0` ビルド (ms) | 成果物サイズ (`-O3` / Strip) | コード `__text` (KB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Tsuzuri** | 4.67 / **4.75** | 589 / 733 | 389.9（std・ランタイム warm） | 111.4（std・ランタイム warm） | 103.7 KB / 100.0 KB | 67.6 |
| **Tsuzuri (FP)** | 4.61 / 4.88 | 384 / 542 | 636.5（std・ランタイム warm） | 252.6（std・ランタイム warm） | 120.8 KB / 116.2 KB | 77.6 |
| **C** | 4.61 / 4.86 | 648 / 807 | 149.1 | 66.2 | **34.4 KB / 34.2 KB** | **9.8** |
| **C++** | 5.19 / 5.19 | 541 / 676 | 749.3 | 621.4 | 53.5 KB / 51.7 KB | 13.6 |
| **Rust** | 4.80 / 5.03 | 585 / 709 | 1500.0 | 128.1 | 509.6 KB / 381.4 KB | 245.6 |
| **Zig** | 5.73 / 5.73 | 610 / 780 | 5218.7 | 1138.6 | 499.1 KB / 250.0 KB | 297.2 |
| **Go** | 7.84 / 8.05 | 602 / 773 | 112.4 | 105.7 | 2456.1 KB / 1599.2 KB | 649.7 |
| **C#** | 42.73 / 43.44 | 571 / 708 | 158.0 | 161.4 | 15.0 KB (.dll) | - |
| **JavaScript** | 50.11 / 51.00 | 522 / 637 | 40.8 (`--check`) | 0 (AOT不要) | 17.8 KB (script) | - |
| **Python** | 31.42 / 31.34 | **300 / 406** | 134.2 (`py_compile`) | 0 (AOT不要) | 12.8 KB (script) | - |

> 全 10 実装を 2027-01-01 の同一環境（`tsuzuri 2027.1.1+stable.2`、`694ee285d13f`、`dirty: false`、Apple M3）で言語順序を変えて独立 3 試行計測した値です。命令型 `Tsuzuri`（2.686 ms、2.666〜2.695 ms）は Rust（2.717 ms、2.711〜2.723 ms）・Zig・C#・Go・JavaScript・Python を 3 試行幅すべてで上回ります。また双方向探索のピーク RSS 4.75 MiB は全 10 実装中で最小です。純粋関数型 `Tsuzuri (FP)`（3.939 ms、コア 384 SLOC）は Go（4.403 ms）・JavaScript・Python を上回ります。


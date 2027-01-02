# PW41: Wave 41: 純粋関数型アルゴリズム残差（`deflate`・`dijkstra`・`regex_dfa`）の汎用コンパイラ／標準ライブラリ高速化と純粋関数型実装・スキャナ API 改善（8 件）

| 項目 | 内容 |
| --- | --- |
| ID | PW41 |
| 分類 | Wave（実装単位の親チケット。`benchmarks/algorithm` の `Tsuzuri (FP)` 対 `Tsuzuri` 残差分析から特定した汎用コンパイラ／標準ライブラリ改善 7 件と純粋関数型データ表現・スキャナ改善 2 件の一括編成） |
| 優先度 | P1（`regex` で達成済みの手続き型比 `1.10×` 水準に対し、遅れが残る `deflate` `1.28×`・`dijkstra` `1.47×`・`regex/dfa` `1.27×` の構造的要因を、FP ソース無変更の汎用改善層と純粋関数型制約維持の実装／標準 API 層の 2 段階で解消する） |
| 規模 | XL（子チケット 8 件＋既存統合 1 件＝計 9 件：既存 `PS28` L、新規 `PS31` M・`PS32` M・`PS33` M・`PS35` M・`PM44` L・`PM45` S・`D35` S・`PS34` L） |
| 依存 | ([PW40](_completed/PW40-wave40-closure-abi-aggregate-noundef-and-fast-backend-polish.md)), [PS28](PS28-accumulator-promotion-for-self-tail-recursion-moved-buffers-and-size-levels.md), [PS31](PS31-bytes-repeat-copy-short-match-registers-and-short-span-find-swar.md), [PS32](PS32-priority-queue-loop-bounds-proofs-and-flat-copy-single-pass-sift.md), [PS33](PS33-hashmap-cold-sip13-outline-reflexive-eq-elision-and-scalar-probe.md), [PS35](PS35-guarded-match-arms-pushed-into-scrutinee-tails.md), [PM44](PM44-unpack-helper-slot-forwarding-and-multi-scalar-union-tag-packing.md), [PM45](PM45-single-threaded-large-buffer-delayed-free-cache-evaluation.md), [D35](../_features/D35-bytes-32bit-ascii-integer-scanners-and-fast-digit-loops.md), [PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) |
| 後続 | [PW42](_completed/PW42-wave42-stream-fusion-capture-borrows-linear-codegen-and-effect-parity.md), [PW43](_completed/PW43-wave43-wrapped-self-call-loops-owned-array-rest-and-kg-perf-diagnostics.md), [PW44](_completed/PW44-wave44-o0-default-simplify-typed-coverage-counters-and-inlined-debug-args.md), [PW45](_completed/PW45-wave45-cross-platform-stack-reservation-clang-compat-and-style-bench-ci.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)・[PW04](_completed/PW04-wave4-idiomatic-functional-performance-parity.md)・[PW06](_completed/PW06-wave6-ownership-lowering-static-drops-and-in-place-handoff.md)・[PW38](_completed/PW38-wave38-stdlib-collections-strings-computations-and-lazy-apis.md)・[PW40](_completed/PW40-wave40-closure-abi-aggregate-noundef-and-fast-backend-polish.md) |
| 子チケット | PS28, PS31, PS32, PS33, PS35, PM44, PM45, D35, PS34 |
| 状態 | todo |
| 起票 | 2027-01-02（`tsuzuri 2027.1.1+stable.4` における `benchmarks/algorithm/{deflate,regex,dijkstra}` 全 9 種目の命令数・確保プローブ・CPU サンプル・ARM64 逆アセンブリ比較に基づき起票。同日、試作計測の結果と `PS35` を追記） |
| 承認 | 一部要承認（`D35` Phase 2 の `std/Bytes` 公開 32-bit スキャナ 4 関数追加、`PM45` Phase 2 の単一スレッド大ブロック保持上限拡大、`PS32` Phase 4 の、キューの所有権を受け取る `pop` への単一パスの適用方法、`PS34` の B.1・B.4 の標準ライブラリ部品の手書きコードへの置き換えが要承認。`PS28`・`PS31`・`PS32` Phase 1〜3・`PS33`・`PS35`・`PM44`・`D35` Phase 1・`PM45` Phase 1・`PS34` の他の項目はすべて承認不要で先行着手可能） |
| 主な影響ファイル | `src/llvm_bulk.rs`, `src/llvm_bytes_search.rs`, `src/llvm_accumulate.rs`, `src/self_tail.rs`, `src/llvm_simplify.rs`, `src/llvm_forward.rs`, `src/llvm_drop_plan.rs`, `src/llvm_layout.rs`, `src/runtime/heap-small.c`, `std/PriorityQueue.tz`, `std/HashMap.tz`, `std/HashSet.tz`, `std/Bytes.tz`, `benchmarks/algorithm/deflate/tsuzuri_fp/Deflate.tz`, `benchmarks/algorithm/dijkstra/tsuzuri_fp/Dijkstra.tz`, `benchmarks/algorithm/regex/tsuzuri_fp/RegexEngine.tz`, `_docs/benchmarks.md` |

## 実装者向け早見

- Wave 33〜40（`PW40`）完了後、`benchmarks/algorithm` における純粋関数型 `Tsuzuri (FP)` と手続き型 `Tsuzuri` の幾何平均速度比は `regex` が **`1.10×`**（`prefilter` `1.02×`・`captures` `1.02×`・`dfa` `1.27×`）まで到達した一方、`deflate` が **`1.28×`**、`dijkstra` が **`1.47×`** の差を残しています。
- 本 Wave（`PW41`）は、この残差の原因を **2 つの明確に分離された層** として編成し、段階ごとに効果を検証します。
  1. **Stage A — コンパイラ・標準ライブラリ側の汎用改善（`tsuzuri_fp` のソースを変更せずに効果が出る施策：`PS31`・`PS32`・`PS33`・`PS35`・`PS28`・`PM44`・`D35` Phase 1）**:
     - ベンチマーク固有の特別扱いを一切入れず、手続き型・関数型の双方で共有されるバイト反復複写／検索（`PS31`）、`PriorityQueue`（`PS32`）、`HashMap` / `HashSet`（`PS33`）、`Bytes.read_i64` / `read_u64`（`D35` Phase 1）、および値渡し・再帰・共用体を使う一般のプログラムにも効果があるアキュムレータ昇格（既存 `PS28`）・分解ヘルパ越しのスロット再構築と狭幅共用体圧縮（`PM44`）・ガード付き `match` の分岐への変換（`PS35`）を実装する。
     - Stage A 完了時点で **`tsuzuri_fp` を 1 行も変更せずに** `benchmarks/algorithm`・`benchmarks/styles`・`benchmarks/handoff` を中間計測し、純粋にコンパイラ・標準ライブラリ改善だけで縮まった割合を記録する。
  2. **Stage B — 純粋関数型実装（`tsuzuri_fp`）・標準スキャナ API 側の改善と大ブロックキャッシュ採否判定（`D35` Phase 2・`PS34`・`PM45`）**:
     - `D35` Phase 2（承認後）で汎用 32-bit ASCII 整数スキャナ（`Bytes.read_i32` / `read_u32` / `parse_i32` / `parse_u32`）を追加し、`PS34` で `tests/benchmark_algorithm.mjs` の純粋関数型制約（`let mut` / `ref mut` / `while` / `for` / `break` / `continue` / `return` = 0）を 100% 維持したままデータ表現幅・インライン境界・線形 `Vec` ハフマン構築・単一パス CSV スキャナへ刷新する。
     - あわせて `PM45` Phase 1 で単一スレッド大ブロック（`64 KiB < size <= 2 MiB`）遅延返却キャッシュの実行時間対ピーク RSS トレードオフを `PS34` 適用前後で A/B 計測し、承認と明確な実益がある場合のみ Phase 2 を適用する（不要なら既定ランタイム無変更で閉じる）。
- 子チケットの一部は、起票と同じ日に試作して計測済みです。効果の大きさ、効果がなかった変更、種目ごとの到達見込みは「試作計測」の節にまとめています。試作で最も効果が大きかったのは `PS35`（`deflate/default` が 12.4% 短縮）と `PS32` Phase 1（`dijkstra/sssp` が 8.7% 短縮）で、どちらも FP ソースを変更しません。

## 目的

1. 手続き型・関数型を問わず利用される標準ライブラリ（`Bytes`・`PriorityQueue`・`HashMap`・`HashSet`）とコード生成（`@tz.bytes.repeat_copy`・短スパン検索・アキュムレータ昇格・分解ヘルパスロット再構築・狭幅共用体レイアウト）の汎用ボトルネックを解消する。
2. 純粋関数型スタイルを維持したまま、`deflate` および `dijkstra` でも `regex` と同水準（手続き型比 `1.05〜1.12×` 前後）の実行速度とゼロ余剰ヒープ確保を達成する。試作済みの変更だけでこの水準に届く見込みがあるのは、`deflate/default` と、要承認の `PS32` Phase 4 まで実施した場合の `dijkstra/bidir` の 2 種目で、他の種目は差が残る（「試作計測」の節の到達見込み）。

## 着手条件と停止条件

- **着手条件**:
  - 承認不要の範囲（`PS31`・`PS32` Phase 1〜3・`PS33`・`PS35`・`PM44`・`PS28`・`D35` Phase 1・`PS34` の B.1・B.4 以外・`PM45` Phase 1）は直ちに並列レーンで着手できる。
  - `D35` Phase 2（公開 API 4 関数追加）、`PM45` Phase 2（ランタイム保持上限変更）、`PS32` Phase 4（キューの所有権を受け取る `pop` への単一パスの適用）、`PS34` の B.1・B.4（標準ライブラリ部品の置き換え）は、それぞれの承認確認後にのみ着手する（未承認のまま Wave を締めくくる場合は、該当する Phase・項目を規定に従い別チケットへ分離または不採用記録で完了させる）。
- **停止条件**:
  - **S1**: `tests/benchmark_algorithm.mjs` の純粋関数型静的ガード・全境界テスト（25/28/28 件）・1 MiB コーパス完全一致に 1 件でも失敗した場合。
  - **S2**: 手続き型 `Tsuzuri` 側のアルゴリズムベンチマークや `benchmarks/styles`・`benchmarks/apps` で有意な速度低下または未承認のピーク RSS 増加が発生した場合。
  - **S3**: CI に実行速度の合否しきい値を追加する変更が含まれた場合（`AGENTS.md` により禁止）。

## 子チケット一覧

| ID | 層 | 領域 | 内容 | 汎用性の区分 | 優先 | 規模 | 承認 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| [PS31](PS31-bytes-repeat-copy-short-match-registers-and-short-span-find-swar.md) | Stage A（コンパイラ） | `Bytes` 組み込みコード生成 | `@tz.bytes.repeat_copy` 非重複 `<= 16 B` レジスタ直接複写化と `Bytes.find` / `find_from` 短スパン GPR SWAR 経路 | 汎用（`Bytes` の複写・検索の組み込みを使う全プログラム） | P1 | M | 不要 |
| [PS32](PS32-priority-queue-loop-bounds-proofs-and-flat-copy-single-pass-sift.md) | Stage A（標準ライブラリ） | `std/PriorityQueue.tz` | 子選択での優先度再読み込みの除去、シフトループ境界検査消去、`pop` 前処理整理、小サイズ平坦 `Copy` 要素向け単一パス 4 分ヒープシフト | 汎用（`PriorityQueue` を使う全プログラム。キューの所有権を受け取る API と可変参照を受け取る `*_mut` API の両方で計測済み） | P1 | M | Phase 4 のみ要承認 |
| [PS33](PS33-hashmap-cold-sip13-outline-reflexive-eq-elision-and-scalar-probe.md) | Stage A（標準ライブラリ） | `std/HashMap.tz`・`HashSet.tz` | `sip13` の `@cold` 非インライン分離、探査ヘルパのインライン展開、`probe_*` 単一参照化・境界検査統合、スカラキー比較軽量化 | 汎用（`HashMap`／`HashSet` を使う全プログラム） | P1 | M | 不要 |
| [PS35](PS35-guarded-match-arms-pushed-into-scrutinee-tails.md) | Stage A（コンパイラ） | 型付き AST の簡約パス | ガード付きアームを持つ `match` を対象式の各分岐へ移す Rule H の拡張 | 汎用（`Maybe`／`Result` を返す小関数の結果をガード付き `match` で受ける全プログラム） | P1 | M | 不要 |
| [PS28](PS28-accumulator-promotion-for-self-tail-recursion-moved-buffers-and-size-levels.md) | Stage A（コンパイラ・既存起票） | `src/llvm_accumulate.rs`・`self_tail.rs` | 自己末尾再帰アキュムレータ昇格、ムーブ行バッファ、自己参照更新、`-Os`/`-Oz`、`List.to_array` 往復除去 | 汎用（主に再帰・値渡し＋一部手続き型ループ。`benchmarks/algorithm` への効果は未計測） | P2 | L | 不要 |
| [PM44](PM44-unpack-helper-slot-forwarding-and-multi-scalar-union-tag-packing.md) | Stage A（コンパイラ） | スロット転送・共用体レイアウト | フィールド分解小ヘルパ前段展開による元スロット再構築と、狭幅スカラ共用体のレイアウトの確認 | 汎用（Phase 1 は所有レコードを分解して再構築するコード。Phase 2 は調査した 7 例がすべて最小のため確認が中心） | P2 | L | 不要 |
| [D35](../_features/D35-bytes-32bit-ascii-integer-scanners-and-fast-digit-loops.md) | Stage A / B（標準ライブラリ API） | `std/Bytes.tz` | Phase 1: `read_i64`/`read_u64` 18/19 桁高速ループ。Phase 2: `read_i32`/`read_u32`/`parse_i32`/`parse_u32` 追加 | 汎用（Phase 1 は `Bytes.read_i64`／`read_u64` の全呼び出し元。Phase 2 は API の追加） | P2 | S | Phase 2 のみ要承認 |
| [PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) | Stage B（純粋 FP 実装） | `benchmarks/algorithm/*/tsuzuri_fp` | 線形 `Vec` 2 キュー Huffman、狭幅 `Token`、デコード表・出力の再利用、`const def` Fixed 表、単一パス CSV、SSSP `Vec<i32>` 分離、頂点 ID 専用の表、狭幅 `DfaTarget` | ベンチマーク専用（`tsuzuri_fp` のソースだけを変更する。他のプログラムは速くならない） | P2 | L | B.1・B.4 のみ要承認 |
| [PM45](PM45-single-threaded-large-buffer-delayed-free-cache-evaluation.md) | Stage B（ランタイム評価） | `src/runtime/heap-small*` | 単一スレッド `64 KiB < size <= 2 MiB` 1 スロット遅延返却キャッシュの A/B 計測とピーク RSS トレードオフ判定 | 汎用だが常駐 RSS とのトレードオフあり（大ブロックを反復して確保するプログラム） | P3 | S | Phase 2 のみ要承認 |

## 試作計測（2027-01-02）

子チケットの一部を起票と同じ日に試作し、効果を計測しました。子チケットの「試作計測」の節は、この節の条件で計測した値です。

### 計測条件

- **機材とコンパイラ**: Apple M1 Max、`tsuzuri 2027.1.1+stable.4`、`build -O3 --cpu generic --no-kg`（`benchmarks/algorithm/run.mjs` と同じオプション）。`_docs/benchmarks.md` の公開値は Apple M3 での計測のため、絶対値は一致しません。
- **指標**: 1 反復あたりの CPU サイクル数と命令数です。反復回数の異なる 2 回の実行の差から求め、比較するバイナリを交互に 5 回ずつ実行した中央値を使いました。全バイナリの出力（チェックサムと件数）が一致することを毎回確認しています。
- **値の位置づけ**: 計測中のロードアベレージは 3.1〜4.6 で、GUIDE §14 の静穏環境の条件を満たしていません。この節の値は優先順位を決めるための試作値です。各チケットの変更前後の記録は、実装時に §14 の手順で取り直します。
- **標準ライブラリの試作方法**: 標準ライブラリのソースはコンパイラに埋め込まれているため、対象のモジュールをベンチマークのプロジェクトへ別名で複写して変更しました。変更なしの複写が元と同じ速度になることを、`PriorityQueue` と `Bytes.read_i64` で確認しています。
- **インライン展開だけを調べる試作方法**: `PS33` の試作と、`walk_chain` を呼び出し元へ展開する試作では、ソースを変更せず、コンパイラが出力した LLVM IR の関数定義へ `alwaysinline` 属性を付けました。`PATH` の先頭に置いた Clang のラッパスクリプトが IR を書き換えてから、本来の Clang を呼び出します。環境変数 `TSUZURI_CLANG` でラッパを指定したビルドは、コード生成単位（CGU）が 1 個で `-flto=thin` が付かない構成になり（既定は 9 個と `-flto=thin`）、`deflate/default` の FP 版の命令数が 113.7 M から 117.0 M へ変わりました。通常のビルドと比較できなくなるため、ラッパは `PATH` 経由で差し替えます。
- **試作の保存場所**: スクリプトとバイナリは、起票時の作業ディレクトリ `target/scratch/fp-gap-rootcause/`（Git の管理外）にあります。実装に必要なコードは各チケットへ転記済みです。

### 試作した変更と効果

単位は M サイクルです。「差に占める割合」は、その種目の FP 版と手続き型版の差のうち、試作で縮まった割合です。計測回ごとに基準値が 1% 前後変動するため、この割合は概算です。

| 子チケット | 試作した変更 | 種目 | 現状 | 試作 | 短縮 | 差に占める割合 |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `PS35` | ガード付き `match` を対象式の分岐へ移した形（ソース上の等価な書き換え） | `deflate/default` | 35.4 | 31.0 | 12.4% | 64% |
| `PS32` Phase 1 | `find_target` の子選択で優先度を読み直さない | `dijkstra/sssp` | 18.4 | 16.8 | 8.7% | 31% |
| `PS32` Phase 1 | 同上 | `dijkstra/bidir` | 21.7 | 20.5 | 5.5% | 30% |
| `PS32` Phase 4（要承認） | Phase 1 に加えて、キューの所有権を受け取る `pop` を `Copy` 要素専用の単一パスにする | `dijkstra/sssp` | 16.8 | 15.5 | 7.5% | 25% |
| `PS32` Phase 4（要承認） | 同上 | `dijkstra/bidir` | 20.5 | 19.4 | 5.6% | 29% |
| `PS33` | `hash_of_parts` と `probe_parts` のインライン展開 | `dijkstra/build` | 5.52 | 5.24 | 5.0% | 10% |
| `D35` Phase 1 | `read_i64` の先頭 18 桁の高速ループ | `dijkstra/build` | 5.49 | 5.30 | 3.1〜3.6% | 7% |
| `PS34` C.1 | `DfaTarget` を 8 B から 4 B へ | `regex/dfa` | 13.15 | 11.90 | 9.5% | 30% |
| `PS34` A.3 | デコード表を 2 倍の容量で作る | `deflate/inflate` | 4.00 | 3.87 | 3.3% | 11% |
| `PS34` A.3 | `Token` を 24 B から 6 B へ | `deflate/default` | 35.8 | 35.4 | 1.1% | 5% |
| `PS34` A.3 | 同上 | `deflate/fast` | 7.98 | 7.85 | 1.6% | 8% |

試作せず、削減量の上限だけを計測した項目は次のとおりです。

| 子チケット | 項目 | 種目 | 上限 |
| --- | --- | --- | --- |
| `PS31` Phase 1 | 短い一致の複写をレジスタで行う | `deflate/inflate` | 0.40 M サイクル（差の 32%） |
| `PS31` Phase 2 | `Bytes.find_from` の短スパン経路 | `dijkstra/build` | サンプルの 2.1% |
| `PS34` A.2 | ハフマン木を線形の `Vec` で構築する | `deflate/fast` | 0.21 M サイクル（差の 13%） |
| `PS34` A.3・`PM45` | 出力バッファの再利用（`madvise`・`__bzero` の除去） | `deflate/inflate` | サンプルの 5.0% |
| `PS34` B.1 | CSV の単一パススキャナ | `dijkstra/build` | 1.34 M サイクル（差の 48%） |
| `PS34` B.4 | 頂点 ID 専用の表 | `dijkstra/build` | 1.27 M サイクル（差の 46%） |

`PS28`、`PM44` Phase 1、`PS32` の Phase 2 と Phase 3 は、試作も上限の計測もしていません。FP 版の `dijkstra` はキューの所有権を受け取る `pop` を使うため、可変参照を受け取る `pop_mut` などを対象にする `PS32` Phase 3 は `benchmarks/algorithm` の値を変えません。`PS28` が `benchmarks/algorithm` の差を縮めるかどうかは未確認です。

### 効果がなかった変更

次の変更は試作で効果がなかったため、子チケットに含めていません。

| 変更 | 種目 | 結果 |
| --- | --- | --- |
| FP 版 `deflate` の関数 12 個への `@inline(always)` と、`prev` の長さの `assert` | `deflate/default` | 35.79 → 35.76 |
| `walk_chain` を LLVM IR 上で `alwaysinline` にして呼び出し元へ展開 | `deflate/default` | 35.39 → 35.39 |
| `walk_chain` を局所の `let rec` へ変更 | `deflate/default` | 35.79 → 35.71 |
| `resolve_cand` の条件に `Bool.likely` を付ける | `deflate/default` | 35.38〜35.49 → 35.73 |
| `DecodeEntry` のフィールドを狭める（32 B → 6 B） | `deflate/inflate` | 1.2〜1.6% 遅くなる |
| `hash_of_parts` だけをインライン展開 | `dijkstra/build` | 5.52 → 5.62 |
| `read_i64` のオーバーフロー検査だけを省略 | `dijkstra/build` | 5.49 → 5.51 |
| `PriorityQueue.pop` を探索ループへインライン展開 | `dijkstra/bidir` | 1.8 M サイクル遅くなる |

`def rec` の関数に付けた `@inline(always)` は、仕様どおり `inlinehint` へ降格されます。`walk_chain` を呼び出し元へ展開しても速度が変わらなかったため、この降格を変更するチケットは起票していません。

### 種目ごとの到達見込み

試作済みの変更を適用したときの手続き型比です。組み合わせて計測していない値は、個別の短縮量の合算です。

| 種目 | 現状 | 試作済みの変更の適用後 | 適用する変更 |
| --- | ---: | ---: | --- |
| `deflate/default` | 1.24× | 1.09× | `PS35` |
| `deflate/fast` | 1.25× | 1.23× | `PS34` A.3（`Token`） |
| `deflate/inflate` | 1.46× | 1.40× | `PS34` A.3（デコード表の容量） |
| `dijkstra/build` | 1.92× | 1.75〜1.78×（合算） | `PS33`・`D35` Phase 1 |
| `dijkstra/sssp` | 1.39× | 1.26×（Phase 1）／1.17×（Phase 4 まで） | `PS32` |
| `dijkstra/bidir` | 1.23× | 1.16×（Phase 1）／1.09×（Phase 4 まで） | `PS32` |
| `regex/dfa` | 1.46× | 1.32× | `PS34` C.1 |

- 目的 2 の水準（`1.05〜1.12×`）に届く見込みがあるのは、`deflate/default` と、`PS32` Phase 4 まで実施した場合の `dijkstra/bidir` です。
- `deflate/fast`・`deflate/inflate`・`dijkstra/build`・`regex/dfa` は、上限だけを計測した項目を加えても差が残る見込みです。`deflate/fast` の差（1.59 M サイクル）は、圧縮ループ本体（0.81 M）、`emit_block`（0.54 M）、ハフマン符号の構築（0.21 M）に分かれており、単独の原因は見つかっていません。
- 受け入れ条件は実測値の記録で、目的 2 の水準への到達は条件にしていません。差が残った種目は、原因の内訳を `_docs/benchmarks.md` に記録します。

## 仕様・レーン構成（G70）

共有合成ホットスポット（`_docs/language.md`・`_docs/architecture.md`・`_docs/benchmarks.md`・`_perfs/README.md`・`_features/README.md`）は統合ブランチ末尾で 1 回だけ生成・更新し、以下のファイル非重複レーンで並列実装します。

- **Lane 1（バイト複写・検索コード生成）**: `PS31` → `D35` Phase 1（`tests/bytes.rs` を共有するため直列；`src/llvm_bulk.rs`, `src/llvm_bytes_search.rs`, `std/Bytes.tz`, `tests/bytes.rs`）
- **Lane 2（`PriorityQueue` 標準ライブラリ）**: `PS32`（`std/PriorityQueue.tz`, `tests/priority_queue.rs`）
- **Lane 3（`HashMap` / `HashSet` 標準ライブラリ）**: `PS33`（`std/HashMap.tz`, `std/HashSet.tz`, `tests/hash_map.rs`）
- **Lane 4（簡約パスの `match` 変換 → 分解ヘルパスロット転送・共用体レイアウト）**: `PS35` → `PM44`（`src/llvm_simplify.rs` を共有するため直列；`src/llvm_simplify.rs`, `src/llvm_forward.rs`, `src/llvm_drop_plan.rs`, `src/llvm_layout.rs`, `crates/tsuzuri-fast-backend/src/lower.rs`, `tests/simplify.rs`, `tests/in_place_abi.rs`, `tests/value_layout.rs`）
- **Lane 5（アキュムレータ昇格 → `Bytes` 32-bit 公開 API 章更新）**: `PS28` → `D35` Phase 2（`_docs/language/05-control-and-expressions.md` を共有するため直列）
- **Lane 6（純粋 FP アルゴリズム実装 — Stage A 中間計測後に統合）**: `PS34`（`benchmarks/algorithm/{deflate,dijkstra,regex}/tsuzuri_fp/*.tz`, `tests/benchmark_algorithm.mjs`）
- **Lane 7（ランタイム大ブロックキャッシュ A/B 評価 — `ci:full` 分離レーン）**: `PM45`（Phase 1 計測で不採用なら `src/runtime/` 変更なし・`ci.yml` のみで完結；Phase 2 採用時のみ独立または `ci:full` 付きで統合）

## 決定事項

- **D1（Stage A / Stage B の 2 段階計測による汎用改善効果の可視化）**: `PS34`（ベンチマークの FP 実装リファクタリング）を同時に混ぜるとコンパイラ・標準ライブラリ改善単体の寄与が分離できなくなるため、必ず Stage A 統合時点（`tsuzuri_fp` 無変更）の中間計測値と Stage B 統合時点（`PW41-after`）の最終計測値の両方を記録する。
- **D2（既存 `PS28` の取り込み）**: 自己末尾再帰アキュムレータ昇格と `List.to_array` 往復除去は、既に未親チケットとして起票されていた `PS28` と同一領域であるため重複起票せず、本 Wave の子チケット（Lane 5）として統合する。
- **D3（既定案。試作計測に基づく Stage A の実施順）**: レーンを並列に実行できない場合は、試作で計測した効果の大きい順に実施します。順序は `PS35` → `PS32` Phase 1 → `PS33` → `D35` Phase 1 → `PS31` → `PM44` → `PS28` です。`PS35` と `PS32` Phase 1 は変更が小さく、他の子チケットと同じ変更に含めると効果を分離できないため、それぞれ単独のコミットにします。
- **D4（既定案。`walk_chain` は FP ソースではなくコンパイラ側で直す）**: `deflate/default` の差の原因は FP ソースの 1 行の変更でも解消できますが、`PS35` で解消します（`PS35` D1・`PS34` D1）。Stage A の中間計測で、コンパイラの改善だけによる効果として記録するためです。

## テスト計画

- 各子チケットの単体検証（T1）に加え、統合ブランチで T2 フル検証および `node scripts/check-pr-ready.mjs` を実行する。
- 静穏環境で `PW41-before`・`PW41-stageA`（FP ソース無変更）・`PW41-after` を取得する（`benchmarks/algorithm/run.mjs` 独立 3 試行、`benchmarks/run-styles.mjs`、`benchmarks/run-handoff.mjs`、`benchmarks/run-apps.mjs`）。

## 受け入れ条件

- [ ] 全子チケット（`PS28`・`PS31`・`PS32`・`PS33`・`PS35`・`PM44`・`PM45`・`D35`・`PS34`）が完了（または未承認 Phase 分離規則に従い整理）され、`_completed/` へ移動されている。
- [ ] Stage A（`tsuzuri_fp` 無変更）時点で `deflate/{default,inflate}`・`dijkstra/{build,sssp,bidir}`・`regex/dfa` の 1 反復あたり命令数・実行時間の改善が実測記録され、手続き型 `Tsuzuri` および `benchmarks/styles`・`benchmarks/apps` にデグレがない。
- [ ] Stage B（`PW41-after`）時点で `tests/benchmark_algorithm.mjs` の純粋関数型静的制約を 100% 満たしたまま `deflate`・`dijkstra`・`regex` 全 9 種目の実測結果が `_docs/benchmarks.md` に記録されている。
- [ ] `node scripts/check-pr-ready.mjs`・ワークスペース全 Rust テスト・該当 Node E2E スイートがすべて通過する。

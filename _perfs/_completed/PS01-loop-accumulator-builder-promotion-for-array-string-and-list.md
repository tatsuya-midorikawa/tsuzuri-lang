# PS01: ループ・`fold`・末尾再帰における配列・文字列・リスト累積の容量倍増ビルダへの単一パス自動昇格

| 項目 | 内容 |
| --- | --- |
| ID | PS01 |
| 分類 | 実行速度（$O(N^2)$ 累積の $O(N)$ 自動変換：配列末尾連結・文字列連結／補間・`List.cons`＋`List.rev` の統一ビルダ昇格） |
| 優先度 | P0（`push-append/fold-append` の **1,367〜1,430 倍**、`format-fold/fold-interp` の **72.8〜75.0 倍**、および手続き型を含む Mach-O 1 MiB 超の文字列連結 $O(N^2)$ 劣化を一挙に線形時間へ解消する最重要項目） |
| 規模 | L |
| 依存 | ([PS12](../PS12-non-copy-vec-into-single-chunk-list-and-builtin-list-stream-fusion.md)) |
| 後続 | [PW34](../PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-A01、FP-A02、FP-L06、FP-H04 のアキュムレータ変換部）・[GA28](../../_features/_completed/GA28-macos-realloc-doubling-retains-freed-large-blocks.md) |
| 親 | [PW34](../PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-A01, FP-A02, FP-L06, FP-H04（ループ内 `List.cons`＋出口 `List.rev` 変換部） |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 要承認（ループ実行中の一時的な最大確保容量が現行の exact-size 再確保より最大 2 倍（幾何平均約 1.5 倍）になるため、D-76 に従いピーク RSS と実行時間の実測値を提示した上で承認を得る。2026-12-31、委任で決定: 決定事項 D5） |
| 主な影響ファイル | `src/llvm_accumulate.rs`（新規）, `src/llvm.rs`, `src/runtime/string_compact.ll`, `src/check.rs`, `src/check/builtins.rs`, `src/fusion_law.rs`, `tests/fusion_law.rs`（`suite_stdlib`）, `tests/allocator.mjs`, `tests/fixtures/compact_strings/Main.tz` |

## 実装者向け早見

- 配列構造体（`{ ptr, len }`）や文字列ヘッダに暗黙のスラック領域を混ぜず（Exact-size 配列不変条件と GA28 の Mach-O 大ブロック保持対策を維持）、**ループと、インライン展開後の `fold` の内部だけでアキュムレータのバッファに容量を持たせ、ループ出口でちょうどの大きさへ縮める単一パス**を実装します（FP-A01、FP-A02、FP-L06、FP-H04）。
- 同一の変換基盤（`src/llvm_accumulate.rs`）で次の 3 パターンを処理します。
  1. **配列末尾連結（FP-A01、FP-L06）**: `acc = Array.append (ref acc) [x]`／`fold (\acc x -> Array.append ...)` → 型と表現は `['a]` のまま、隠しローカル `$accum_cap` が容量を保持し、ループ内は `$accum.__array_push`（1 要素）・`$accum.__array_extend`（配列）で空き領域へ書き込み、出口の `$accum.__array_fit` が `@tz.realloc` で exact-size へ縮小する。
  2. **文字列末尾連結・補間（FP-A02）**: `fold (\acc x -> acc + ...)`／`$"{acc}..."` **および手続き型の `let mut out = ""; for ... { out = out + ... }`／`out = $"{out}..."`** → 容量を 2 倍に増やす `@tz.string.cap.append`（compact string の Latin-1 1 B/コードユニット → UTF-16 2 B/コードユニットの拡幅に対応）＋出口の `@tz.string.cap.fit`。これにより Mach-O で 1 MiB を超えて GA28 の移動パスに入った場合も、再確保・コピー回数が $O(N)$ 回から **$O(\log N)$ 回**へ減り、ランタイムのヒープ保持量を増やさずに手続き型・関数型の双方で 2 乗時間が解消される。
  3. **`List.cons` 蓄積＋出口 `List.rev`（FP-H04 代替）**: 空のリストから始めて `acc = List.cons x acc` のみを行い、その後に 1 回だけ `List.rev acc` している形 → ループ内 `Vec.push_mut`＋出口での単一チャンク `[|T|]` 確定（`Vec.__into_array`＋`Array.to_list`）。`List.rev` が `Copy` 要素を要求するため、`PS12` の非 `Copy` 一括移動は使わない。
- 起票時の本文と実装・現行仕様との違い（2026-12-31 に本文を最新化）:
  - compact string の拡幅先は UTF-32（4 B）ではなく UTF-16（2 B）である。
  - `x :: xs` はパターン専用で式には書けないため、対象の更新式は `List.cons x acc` である。
  - `Array.append` は `Copy` 要素を要求するため、解放数のテストは非 `Copy` 要素ではなく、ヒープを所有する `Copy` 要素（`[[i64]]`）で行う。
  - `String.length` 関数は存在しないため、自己参照のテストは `$"{acc},{acc.length}"` と書く。
  - 自己末尾再帰（`src/self_tail.rs`）のループ化はコード生成時の計画で、型付き AST にループを作らないため、このチケットの対象外とする（決定事項 D4）。
  - 配列と文字列は `Vec`／文字列ビルダ型へ昇格せず、型と表現を保って容量だけを別のローカルに持つ（決定事項 D1）。そのため実装は `src/llvm_simplify.rs`・`src/llvm_strings.rs` ではなく、新規の `src/llvm_accumulate.rs` と `src/runtime/string_compact.ll` にある。

## 目的

1. `push-append/fold-append`（1,367〜1,430 倍、$N=8,000$ で 14.3 ms vs 0.010 ms）と `format-fold/fold-interp`（72.8〜75.0 倍）を線形時間（1 倍前後）へ短縮する。
2. Mach-O（macOS）で 1 MiB を超える大文字列をループ連結した際に GA28 の強制新領域移動によって発生する手続き型・関数型共通の $O(N^2)$ コピーを、ランタイム変更なしで $O(N)$ に解消する。
3. 既存の全配列操作（`Array.length`・スライス・FFI・シリアライズ）のメモリ表現を 1 ビットも変えずに安全に高速化する。

## 現状と計測

- `Array.append` は毎回 `len_a + len_b` ちょうどの新規配列を確保して全要素をコピーするため、$N$ 回反復で $\Theta(N^2)$ 要素コピーになる。
- `@tz_string_concat`／文字列補間は in-place `realloc` が効く間も毎回 `realloc` を呼び、さらに macOS で 1 MiB を超えると GA28（libmalloc `LARGE` 領域のフリーリスト滞留回避）が毎回 `malloc + memcpy + free` へ切り替えるため完全な $\Theta(N^2)$ になる。

## 変えてはいけない意味

- **適用条件の厳密化**: アキュムレータ変数 `acc` は、各反復の更新式の**先頭（左辺）オペランドに最終使用としてちょうど 1 回だけ現れ、右辺・後続の補間プレースホルダ・分岐外へのエスケープに一切現れない場合**にのみ変換する。
  - 例: `Array.append (ref acc) (ref acc)` や `$"{acc},{acc.length}"`（連結と同一式内で旧 `acc` を再参照する形）は対象外として元の意味を厳密に保つ。
  - アキュムレータやその要素への借用を保持するローカルを追記のオペランドが読む形（`let r = ref acc` に続く `acc = Array.append (ref acc) r`）、2 番目以降のオペランドが `break`・`continue` で反復を抜ける形、`let old = acc` で値を移した後にアキュムレータ自身へ代入する形も対象外とする（決定事項 D9）。
- 上限付き線形ヒープの `wasm32` で、倍増予約によって「元コードなら収まったが変換後だけ OOM トラップになる」境界変化を避けるため、初期実装では上限付きヒープの `wasm32` を対象外とする（または残りヒープ上限でクランプする）。
- ループ途中でトラップや早期 `break`／`return` が発生した際、昇格中の `Vec`／文字列ビルダバッファが確実に解放（または早期 `return` 値として縮小確定）されること。
- Compact string のエンコーディング遷移（ASCII／Latin-1 のみの間に非 Latin-1 コードポイントが追加された際の 2 B 幅（UTF-16）への拡幅）が、昇格しない場合と同一の結果を返すこと。

## 進め方

### Phase 1: アキュムレータ単一左辺使用のパターン検出と配列の容量付きバッファ昇格（FP-A01、FP-L06）
- 正規化後のループ（`while`／`for`・簡約後の `fold`）に対し、各反復の更新式が単一左辺最終使用のアキュムレータ条件を満たすかを判定する解析（`accumulate::candidates`・`accumulate::judge`）を追加する。
- 配列末尾追加（`Array.append`）を、容量付きバッファへの `$accum.__array_push`／`$accum.__array_extend`＋出口 `$accum.__array_fit` へ変換する。

### Phase 2: 文字列ビルダ昇格（`fold` および手続き型 `mut` 連結）と `List.cons`＋`List.rev` 昇格（FP-A02、FP-H04）
- `src/runtime/string_compact.ll` に容量付き文字列追記（`@tz.string.cap.append`・`@tz.string.cap.fit`。Latin-1／UTF-16 両対応、2 倍成長、出口縮小確定）を追加し、`fold`・手続き型 `let mut s` の末尾連結および先頭 `$"{acc}..."` 補間を昇格させる。
- 出口が `List.rev` に直結する `List.cons` アキュムレータを `Vec.push_mut`＋単一チャンク確定へ変換する。

### Phase 3: ピーク RSS と 2 段階 $N$ スケーリング計測（D-76）
- $N = 8,000$／$N = 64,000$ および 2 MiB 超文字列（macOS）で変換前後の実行時間・命令数・`max_rss` を実測して記録する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_ownership`
- `node tests/compact_strings.mjs target/debug/tsuzuri`
- `node tests/allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `push-append/fold-append` と `format-fold/fold-interp` の `-O3` 時間比・命令数比が 1.2 以下になり、$N$ を 2 倍にしたときの実行時間が線形（約 2 倍）にスケールする。（実測: `fold-append` は時間比 1.00・命令数比 1.00〜1.01、`fold-interp` は時間比 1.00・命令数比 0.99〜1.03。$N$ を 64,000 から 128,000 にすると実行時間は 2.0 倍・2.2 倍。「実装と検証」の表を参照）
- [x] macOS で合計 4 MiB の文字列を 1 行ずつループ連結するテストが数ミリ秒オーダーの線形時間で完了する。（実測: 80.45 s → 0.01 s。テスト `ps01_string_accumulator_grows_past_a_mebibyte_line_by_line` は、共有 CI に速度の閾値を置かない規則に従い、結果の長さとダイジェストおよび昇格後の IR を検査する）
- [x] `$"{acc},{acc.length}"`・`Array.append (ref acc) (ref acc)`・早期脱出・ヒープを所有する配列要素での解放数テストおよび `compact_strings.mjs` が全件通過する。（`Array.append` は `Copy` 要素を要求するため、非 `Copy` 要素の代わりに `[[i64]]` で `allocations == frees` を検査した）

## 決定事項

- **D1（容量を別のローカルに持つ設計）**: 配列と文字列のアキュムレータは型と表現（`%tz.array`・`%tz.string`）を変えず、ループを包むブロックの隠しローカル `$accum_cap: i64` がバッファの容量（配列は要素数、文字列はバイト数。0 は exact-size）を保持する。理由: アキュムレータがループのどの時点でも正しい値なので、ループ内の読み取り（`acc.length`・`acc[i]`・`ref acc`）、`continue`、`break`、`return`、トラップ時の解放を書き換えずに済む。代わりの案: `Vec`／文字列ビルダ型へ昇格する（ループ内のすべての読み取りの書き換えと、全出口での確定が必要になるので採らない）。
- **D2（動作条件）**: 簡約パス（`simplify`）と同じ条件で動作する。`-O1`〜`-O3` かつ `TSUZURI_SIMPLIFY=on` で、デバッグ情報（`-g`）・`--coverage`・`--overflow-report` のビルドと `-O0`・`-Os`・`-Oz` では動作しない。パスは `src/llvm.rs::lower_std_builders` の `fusion_law::recover_allocations` の直後に 1 回実行する。
- **D3（上限付き WASM ヒープは対象外。PW34 の停止条件）**: `wasm32`・`wasm64` は `--allocator host` 以外を対象外とする。倍に増やしたバッファだけが上限を超え、exact-size なら収まるプログラムがトラップする境界の変化を避ける。残りヒープ上限でのクランプは採らない（境界付近の挙動が確保順序に依存して検証しにくい）。
- **D4（対象外の形。PW34 の停止条件）**: 追記するオペランドがアキュムレータを読む形と、アキュムレータやその要素への借用を保持するローカルを読む形（`Refusal::SelfReference`）、アキュムレータをムーブ・捕捉・排他借用する形、その借用をほかの場所へ格納する形、`let old = acc` で値を移した後にアキュムレータ自身へ代入する形（`Escapes`）、2 番目以降のオペランドが `break`・`continue` で反復を抜ける形（`Interrupted`）、`try` の中のループ（`InsideTry`）、大きさ 0 の要素（`ZeroSizedElement`）は昇格しない。借用、反復の脱出、値を移した後の代入の 3 つの条件は D9 で追加した。`utf8string`、フィールドや `ref mut` 経由のアキュムレータ、自己末尾再帰の引数として運ぶアキュムレータも対象外とする。
- **D5（要承認の判断。2026-12-31、委任で決定）**: ループ実行中だけバッファ容量が最大 2 倍になる変更を採用する。根拠（D-76 の実測）: 計測した全ケースでピーク RSS は減るか変わらない（`fold-append` $N=64{,}000$: 5.7 → 3.2 MiB、`fold-interp` $N=64{,}000$: 7.1 → 4.2 MiB、4 MiB の行連結: 258.6 → 15.8 MiB）。変更前は追記のたびに旧バッファと新バッファが同時に存在するため、容量を倍にしても計測したケースのピークは増えなかった（変更前の 4 MiB の行連結が 258.6 MiB に達する内訳は調べていない）。ループの出口で exact-size へ縮めるので、ループ後の保持量は変わらない。
- **D6（成長規則）**: `$accum.__array_push` は `Vec.push` と同じ `cold noinline` の `@tz.vec.grow_one`（0 → 4、以後 2 倍）、`$accum.__array_extend` は `Vec` の `grow_vector`（2 倍と必要量の大きいほう）、文字列は `max(2 × 現容量, 必要量)` で伸長する。push の伸長をラッパの外へ出したのは、伸長をインラインで持つラッパを Clang がループへインライン展開せず、命令数比が 2.2〜2.4 倍に留まったためである（外へ出した後は 1.00〜1.01）。
- **D7（`List.cons`＋`List.rev` の条件）**: 初期値が空のリスト（リテラル、または空のリストだけを保持する不変のローカル）で、更新が `List.cons x acc` だけで、`List.rev` がループとクロージャの外に 1 回だけある場合に限り、`Vec<T>` へ置き換える。`List.rev` が `Copy` 要素を要求するため、依存の `PS12`（非 `Copy` の一括移動）は不要だった。
- **D8（GE20 が再利用する判定）**: 昇格の対象と昇格しない理由は `src/llvm_accumulate.rs` の `accumulate::candidates`（候補のローカル）・`accumulate::judge`（判定）・`accumulate::Refusal`（理由）にまとめた。対象外のターゲットと動作条件（D2・D3）は `accumulate::run` と `lower_std_builders` が検査する。
- **D9（レビューで見つかった 3 つの形を対象外にする。2026-12-31）**: 元の更新は全オペランドを評価してからアキュムレータを置き換える。昇格後は、オペランドを 1 つ評価するたびにインプレースで追記し、追記はバッファを移動することがある。この順序の違いで結果が変わる次の 3 つの形を、変換は変えずに対象外とした。
  - **借用を保持するローカルを読むオペランド**（`let r = ref acc` に続く `acc = Array.append (ref acc) r`、`let first = ref acc[0]` に続く 3 連の `Array.append` の末尾の `ref [deref first]`、`let r = ref out` に続く `out = $"{out}{i}" + r`）: 借用検査は、最後の使用が代入の右辺にある借用を許可する。昇格後は、追記元がアキュムレータ自身と重なるか、移動前のバッファを指す。`Judge::views` が、借用を保持し得るローカル（`let` の束縛、パターンの束縛、ループ変数）を記録し、オペランドがそのローカルを使うと `SelfReference` とする。借用をほかの場所へ格納する形（参照型のローカルへの代入、`Vec.push_mut (ref acc[0]) (ref mut held)`、排他スライス `ref mut held[0 ..< 1]` への書き込み）は、格納先を追跡せずに `Escapes` とする。ループの前で束縛した借用をループの中の更新で読む形は、借用検査が `E1014` で拒否するので、ループの走査だけで判定できる。代わりの案は 2 つあり、どちらも採らない。`$accum.__array_extend` を重なりに対応させる案では、要素への借用と文字列の形が残る。借用の束縛をすべて対象外にする案では、`Array.contains x (ref acc)` のようにインライン展開された関数の仮引数も借用の束縛になるので、オペランドが借用を読まないループまで対象外になる。
  - **2 番目以降のオペランドが `break`・`continue` で反復を抜ける更新**（`out = $"{out}<{i}>" + { if i == 3 then break; "b" }`）: 元の更新では代入が実行されないが、昇格後は先行するオペランドが追記済みになる。`Refusal::Interrupted` として対象外にする。全オペランドを先に束縛してから追記を並べる案は採らない。元の更新は左側の連結を次のオペランドの評価より先に実行するので、連結のトラップと後続のオペランドの副作用の順序が変わるためである。`return` で関数を抜ける形は、関数の終了時にアキュムレータが解放され、追記済みの値を読む処理がないので対象のままとする。
  - **`let old = acc` の後でアキュムレータ自身へ代入するブロック**（`let old = out`、`out = "tmp"`、`old + str i` の順に並ぶブロックを `out` へ代入する形）: 別名のブロックの残りの束縛と結果がアキュムレータを使えば `Escapes` とする。インライン展開された `fold` のコールバックは別名だけを使うので、計測した形は対象のままである。
- **D10（解放順を観測できる関数値のリストは対象外にする。2026-12-31、PR #416 のレビュー）**: リストは最後に追加した要素から、`Vec` は最初に追加した要素から解放する。要素は `Copy` なので、解放を観測できる要素は関数値だけである。`Drop` を実装した値を捕捉する関数値を 3 個追加してリストを解放すると、`-O0` は 2・1・0、`-O3` は 0・1・2 の順に `Drop` を実行していた（ループの途中の `return` の有無によらない）。要素の型が `io_direct::seen_to_drop` で、プログラムに解放を観測できる値がある（`io_direct::watches`）場合は昇格しない。観測できる値がないプログラムでは、関数値のリストも昇格する。テストは `ps01_a_list_of_function_values_stays_where_the_program_sees_its_drops` と、`ps01_cons_then_rev_builds_the_list_through_a_vec` の `thunks_cons_rev` である。

## 実装と検証（2026-12-31）

### 計測環境・コンパイラ

- **計測機**: Apple M3（8 コア: 4P+4E、`arm64`）、macOS 27.2.1、Apple clang 21.0.0（clang-2100.5.3.3）
- **変更前**: 本体チェックアウトの開発ビルド（2026-12-30 23:36 作成、`tsuzuri 2026.12.30+stable.2`、SHA-256 `2511e1548c9e58f1…`。PS01 を含まない。`fa2d6bd57`〜`a18bc0655` の時点のソースで、対応するコミットは特定していない）
- **変更後**: `origin/main` `bc6d547fc` にこのチケットの変更を加えた開発ビルド（SHA-256 `2f19d16b68a2e16d…`）
- **条件**: `build -O3`、独立 3 試行の中央値（`/usr/bin/time -l` の実時間・`maximum resident set size`・`instructions retired`）。ほかのレーンのビルドが同時に動いており、負荷平均は 33〜50 だった。実時間は負荷の影響を受けるため、比は命令数で確認した。変更前後で出力値が一致することを全ケースで確認した。
- **プローブ**: [fp-perf-100x-improvement-plan-probes.md](../../_reports/fp-perf-100x-improvement-plan-probes.md) の `multi`・`strings`（引数は `MODE N REPS`）と、64 コードユニットの行を合計 `TOTAL` コードユニットまで連結する `lines`（`out = out + "line " + str index + ": …\n"` と `out = $"{out}line {index}: …\n"`）

### `push-append`（`multi`、REPS = 200）

| $N$ | MODE | 命令数（前 → 後） | 実時間（前 → 後） | ピーク RSS（前 → 後） |
| ---: | --- | ---: | ---: | ---: |
| 8,000 | 0（入力の生成だけ） | 14.08M → 13.49M | 0.00 s → 0.00 s | 1.8 → 1.8 MiB |
| 8,000 | 30 `imp-vec-push`（基準） | 27.41M → 27.24M | 0.00 s → 0.00 s | 2.1 → 2.1 MiB |
| 8,000 | 32 `append-fold` | 2,836.91M → 27.31M | 0.35 s → 0.00 s | 3.1 → 2.1 MiB |
| 8,000 | 33 `cons-rev` | 34.20M → 29.98M | 0.00 s → 0.00 s | 2.2 → 2.2 MiB |
| 64,000 | 0 | 14.62M → 14.45M | 0.00 s → 0.00 s | 2.7 → 2.7 MiB |
| 64,000 | 30 `imp-vec-push`（基準） | 108.99M → 108.92M | 0.01 s → 0.01 s | 3.5 → 3.5 MiB |
| 64,000 | 32 `append-fold` | 163,481.86M → 108.80M | 49.38 s → 0.00 s | 5.7 → 3.2 MiB |
| 64,000 | 33 `cons-rev` | 171.43M → 128.78M | 0.01 s → 0.01 s | 3.8 → 3.5 MiB |

- MODE 0 を引いた命令数比（`append-fold`／基準）: $N=8{,}000$ で 211.8 → 1.005、$N=64{,}000$ で 1,732 → 0.999。
- `cons-rev`／基準: $N=64{,}000$ で 1.66 → 1.21。残る差は、結果のリストを `List.to_array` で配列へ戻す処理である。
- 実時間が 0.01 s 未満で比を読めないため、変更後だけ REPS を増やしてユーザー CPU 時間を測った。

| $N$ | REPS | 30 基準（ユーザー時間／命令数） | 32 `append-fold` | 時間比／命令数比 |
| ---: | ---: | ---: | ---: | ---: |
| 8,000 | 20,000 | 0.13 s／1,370.2M | 0.13 s／1,378.5M | 1.00／1.006 |
| 64,000 | 2,500 | 0.11 s／1,191.1M | 0.11 s／1,191.9M | 1.00／1.001 |
| 128,000 | 2,500 | 0.22 s／2,315.9M | 0.22 s／2,316.6M | 1.00／1.000 |

- $N$ を 64,000 から 128,000 にすると、`append-fold` のユーザー時間は 2.0 倍、命令数は 1.94 倍になる。
- 生成コード: `-O3` の実行ファイルで `nm` が示す別関数は `_tz.vec.grow_one` と `_tz.builtin.Vec.__into_array.i64` だけで、`$accum.__array_push` のラッパはループへインライン展開される。

### `format-fold`（`strings`、REPS = 5）

| $N$ | MODE | 命令数（前 → 後） | 実時間（前 → 後） | ピーク RSS（前 → 後） |
| ---: | --- | ---: | ---: | ---: |
| 8,000 | 0（入力の生成だけ） | 13.94M → 13.87M | 0.00 s → 0.00 s | 1.9 → 1.9 MiB |
| 8,000 | 20 `out = out + w`（手続き型） | 33.45M → 17.47M | 0.00 s → 0.00 s | 3.1 → 2.2 MiB |
| 8,000 | 21 `Array.foldr (\acc w -> acc + w)` | 34.05M → 17.47M | 0.00 s → 0.00 s | 3.1 → 2.2 MiB |
| 8,000 | 30 `imp-append`（基準） | 55.73M → 24.10M | 0.00 s → 0.00 s | 3.1 → 2.2 MiB |
| 8,000 | 32 `format-fold`（補間の `fold`） | 144.47M → 24.40M | 0.03 s → 0.00 s | 3.4 → 2.2 MiB |
| 64,000 | 0 | 20.81M → 20.68M | 0.00 s → 0.00 s | 3.6 → 3.6 MiB |
| 64,000 | 20 | 179.38M → 48.44M | 0.02 s → 0.01 s | 5.5 → 4.2 MiB |
| 64,000 | 21 | 179.38M → 48.46M | 0.02 s → 0.00 s | 5.5 → 4.2 MiB |
| 64,000 | 30 `imp-append`（基準） | 364.10M → 100.73M | 0.03 s → 0.01 s | 5.5 → 4.3 MiB |
| 64,000 | 32 `format-fold` | 6,203.14M → 100.49M | 3.15 s → 0.01 s | 7.1 → 4.2 MiB |

- MODE 0 を引いた命令数比（`format-fold`／基準）: $N=8{,}000$ で 3.12 → 1.030、$N=64{,}000$ で 18.0 → 0.997。基準の手続き型ループも昇格の対象なので、基準自体の命令数も 2.3〜3.6 分の 1 になった。
- 変更後のユーザー CPU 時間（REPS を増やして計測）: $N=8{,}000$・REPS 400 で基準 0.06 s／817.2M、`format-fold` 0.06 s／813.0M。$N=64{,}000$・REPS 50 で 0.06 s／818.0M と 0.06 s／814.1M。$N=128{,}000$・REPS 50 で 0.13 s／1,629.1M と 0.13 s／1,621.7M（$N$ を 2 倍にすると時間 2.2 倍、命令数 1.99 倍）。変更前は $N=8{,}000$・REPS 400 で基準 0.25 s、`format-fold` 2.07 s だった。

### 1 行ずつの文字列連結（`lines`、Mach-O の 1 MiB 超）

| 合計 | 形 | 命令数（前 → 後） | 実時間（前 → 後） | ピーク RSS（前 → 後） |
| ---: | --- | ---: | ---: | ---: |
| 1 MiB | `+` | 2,427.4M → 19.8M | 1.90 s → 0.00 s | 10.3 → 3.9 MiB |
| 1 MiB | 補間 | 820.7M → 18.5M | 0.50 s → 0.00 s | 10.3 → 3.9 MiB |
| 2.5 MB | `+` | 13,446.1M → 30.8M | 15.09 s → 0.00 s | 129.4 → 8.6 MiB |
| 2.5 MB | 補間 | 4,525.9M → 27.5M | 2.42 s → 0.00 s | 129.3 → 8.6 MiB |
| 4 MiB | `+` | 37,789.4M → 44.6M | 80.45 s → 0.01 s | 258.6 → 15.8 MiB |
| 4 MiB | 補間 | 12,860.1M → 39.5M | 44.03 s → 0.01 s | 263.7 → 15.8 MiB |
| 8 MiB | `+` | （未計測）→ 77.4M | （未計測）→ 0.01 s | （未計測）→ 31.7 MiB |
| 8 MiB | 補間 | （未計測）→ 66.9M | （未計測）→ 0.01 s | （未計測）→ 31.7 MiB |

- 入力の生成だけの実行は 12.9M 命令・1.7 MiB である。4 MiB から 8 MiB への増加で、変更後の命令数は MODE 0 を引いて 2.0 倍（`+`）・2.1 倍（補間）になる。

### 検証結果

- `cargo fmt --all -- --check`: 差分なし。`node scripts/slot.mjs -- cargo clippy --workspace --lib --bins -- -D warnings`: 警告 0 件。
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib --test suite_ownership`: 968 件実行、968 件通過、1 件スキップ。追加したテストは `tests/fusion_law.rs` の `ps01_array_and_string_accumulators_append_into_spare_capacity`（昇格する形・しない形の IR、wasm32 の System／Counting アロケータとデバッグ情報付きで昇格しないこと、wasm32 の Host アロケータで昇格すること、`-O0`〜`-O3` と wasm32 の実行結果の一致）、`ps01_string_accumulator_grows_past_a_mebibyte_line_by_line`（4 MiB の行連結。長さとダイジェストは Rust で計算した参照値）、`ps01_cons_then_rev_builds_the_list_through_a_vec`（昇格する 6 形と昇格しない 4 形）である。
- `node scripts/slot.mjs -- node tests/allocator.mjs target/debug/tsuzuri`: `allocator: ok`。`Grow.tz` の `accumulate`（配列の配列への追記、Latin-1 から UTF-16 への拡幅、`List.cons`＋`List.rev`、500 回目での `break`）を追加し、ネイティブの counting アロケータで `allocations == frees` と `live_bytes == 0`、wasm32 の host アロケータ（大きさを検査するハーネス）で件数 0・1・40・2000 の `alloc`／`free` の一致を検査した。期待値は JavaScript の参照実装で計算した。
- `node scripts/slot.mjs -- node tests/compact_strings.mjs target/debug/tsuzuri`: 通過（16 プローブ × 900 組、6 ビルドで一致、トラップ 0 件、解放漏れなし）。フィクスチャに `probe_accumulate`（先頭の補間と `+` の `while`、12 個の文字列の `Array.foldr`、`break` 付きの `for`）を追加した。
- 文書: `docs/architecture/04-ownership-and-lowering.md`（「ループ内の追記を容量付きバッファへ昇格する（PS01）」）、`docs/architecture/01-overview-and-principles.md`（`src/llvm_accumulate.rs` の行）、`docs/language/05-control-and-expressions.md`（配列・リスト API の性能特性）、`docs/language/01-overview-and-declarations.md`（`TSUZURI_SIMPLIFY` の範囲）を更新した。`docs/language.md`・`docs/architecture.md` の再生成は親の統合時に行う。
- 範囲外として残したもの（起票候補）: 自己末尾再帰の引数として運ぶアキュムレータ、`Vec.push_mut line (ref mut lines)` のように行バッファをムーブして空の文字列から作り直す形、`-O0`・`-Os`・`-Oz` での昇格、`cons-rev` の後の `List.to_array` の往復。

### D9 の修正の検証（2026-12-31）

- **コンパイラ**: 修正前は PS01 の変更だけを含む開発ビルド（SHA-256 `ebbe3ea2723fd1f4…`）、修正後は D9 の修正を加えた開発ビルド（SHA-256 `57ecfd73fcc5c8eb…`）。計測機は上と同じである。
- **再現プログラム**: 次の形は、修正前のコンパイラでは `-O0` と `-O3` で出力が異なり（解放済みバッファの読み取り、または追記の残り）、修正後は一致する。IR には `$accum.*` の呼び出しがない。
  - 借用を保持するローカルを読むオペランド: `let r = ref acc` に続く `Array.append (ref acc) r`（要素が `i64` と `[i64]`）、`ref r[i ..]`、`Array.fold` のコールバックの中の同じ形、`match ref acc with | whole -> …`、タプルに入れた参照をパターンで取り出す形、`let mut r = ref seed` の後の `r = ref acc`、`let r = ref out` に続く `out = $"{out}{i}" + r`。
  - 要素への借用を 3 番目のオペランドが読む形: `let first = ref acc[0]`、`ref i64` を返す関数の結果、`Array.try_findr` が返す `Maybe<ref i64>`、`Vec.push_mut (ref acc[0]) (ref mut held)` で格納した参照、排他スライスへ `Array.write 0 (ref acc[0]) (ref mut held[0 ..< 1])` で格納した参照、参照を捕捉したクロージャ。
  - 2 番目以降のオペランドの `break`・`continue`（配列と文字列）と、`let old = acc` の後でアキュムレータ自身へ代入するブロック（配列と文字列）。
- **対象のまま残る形**: ほかの配列への借用を束縛して追記する形、`let last = ref acc[acc.length - 1]` を条件式だけが読む形、`Array.contains x (ref acc)` で重複を除く形、2 番目のオペランドが `return` する形は、修正後も `$accum.*` を呼び出す。
- **計測した形への影響**: `multi`・`strings` プローブの `-O3` の LLVM IR は、修正前後でバイト単位で一致する（411,473 バイトと 536,105 バイト）。上の計測値は変わらない。`benchmarks/` と `examples/` の 88 プログラムのうち、単独でビルドできる 80 プログラム（残りは診断用の `benchmarks/ai/corpus/diag/c01`〜`c07` と `benchmarks/Mix.tz`）も、`build -O3 --emit llvm` の出力が修正前後で一致する。`$accum.*` を呼び出すのは `benchmarks/styles/multi`（2 か所）と `benchmarks/styles/strings`（9 か所）で、数は変わらない。
- **修正で対象外になった、結果の正しかった形**: `let r = ref out` に続く `out = $"{out}{r.length}"`。オペランドを評価し終えてから 1 回だけ追記するので結果は正しかったが、直接読む `$"{out}{out.length}"` と同じ `SelfReference` になった。
- **テスト**: `tests/fusion_law.rs` の `ps01_borrows_jumps_and_renamed_accumulators_keep_the_exact_size_update`（対象外の 19 形と対象のまま残る 4 形の IR をネイティブと wasm32 の Host アロケータで検査し、手で書いた期待値を `-O0`・`-O3` のネイティブと wasm32、fast バックエンドで照合する）。同じソースを修正前のコンパイラで `build -O3` すると、対象外の 19 形のうち 17 形の出力が `-O0` と異なる（残る 2 形は、反復回数の多い再現プログラムで異なる）。
- `node scripts/slot.mjs --` で 1 本にまとめて実行した結果: `cargo fmt --all -- --check` は差分なし、`cargo clippy --workspace --lib --bins -- -D warnings` は警告 0 件。`cargo nextest run --locked --no-fail-fast --test suite_stdlib --test suite_codegen --test suite_ownership --test suite_frontend` は 2,058 件実行、2,057 件通過、1 件スキップ、1 件失敗（`explain::the_docs_list_every_kind`。文書の再生成を待つ既知の失敗）。`node tests/allocator.mjs`・`node tests/compact_strings.mjs`・`node tests/benchmark_styles.mjs` は通過した。
- **`W1016`（GE20）**: 借用と `break`・`continue` で対象外になった 17 形は、`--warn perf` で `quadratic_append` として報告される（修正前は 0 件）。`let old = acc` の後で代入する 2 形は、アキュムレータを読まない値の代入があるので報告されない。`tests/diagnostics.rs` の `ge20_warn_perf_w1016_reports_quadratic_sites_and_no_linear_form` は変更なしで通過した。
- 範囲外として残したもの（起票候補）: 1 回だけ追記する更新で、オペランドがアキュムレータを読んで新しい値を作る形（`ref [acc[acc.length - 1] + 1]`、`$"{out}{out.length}"`、借用を経由する同じ形）の昇格。追記の前に値を作り終え、追記元がアキュムレータのバッファと重ならないので意味は変わらないが、現在は `SelfReference` で対象外である。

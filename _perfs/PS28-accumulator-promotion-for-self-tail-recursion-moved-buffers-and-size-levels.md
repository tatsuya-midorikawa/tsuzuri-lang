# PS28: 自己末尾再帰の引数・ムーブで渡す行バッファ・アキュムレータを読むオペランド・`-Os`／`-Oz` へのアキュムレータ昇格の拡張と、`cons`＋`rev` 昇格後の `List.to_array` 往復の除去

| 項目 | 内容 |
| --- | --- |
| ID | PS28 |
| 分類 | 実行速度（`src/llvm_accumulate.rs` のアキュムレータ昇格が対象外にした 5 つの形と、`-Os`・`-Oz` のビルド） |
| 優先度 | P2（PS01 が昇格するのはループと `fold` のアキュムレータに限られる。自己末尾再帰の引数として運ぶアキュムレータと、`-Os`・`-Oz` のビルドでは、要素数の 2 乗に比例する再確保が残る） |
| 規模 | L（Phase ごとに独立したコミットにできる） |
| 依存 | [PS01](_completed/PS01-loop-accumulator-builder-promotion-for-array-string-and-list.md), ([PB58](_completed/PB58-o0-test-lightweight-simplify-size-fusion-and-thinlto-cgu-colocation.md)), ([GE20](../_features/_completed/GE20-quadratic-accumulation-warnings-and-fp-perf-guides.md)) |
| 後続 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 親 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-A01 の改善案 1 のうち自己末尾再帰の部分、FP-A02、FP-H04）・[PB60](_completed/PB60-o0-light-simplify-by-default-for-builds-and-test-runner.md)（`-O0` の簡約の既定化）・[PS02](_completed/PS02-trmc-associative-accumulator-and-borrowed-list-view-tail-loops.md)・[PS12](_completed/PS12-non-copy-vec-into-single-chunk-list-and-builtin-list-stream-fusion.md)・[GE31](../_features/_completed/GE31-w1016-missed-part-copies-computed-slices-and-single-chunk-lists.md)・[PB57](_completed/PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md) |
| 状態 | todo |
| 起票 | 2026-12-31（PW33〜PW35 のバッチトレイン実装中に検出。PS01 の実装報告の起票候補 6〜9、PS01 の「範囲外として残したもの」、PS01 の決定事項 D9 の修正の後に残った 2 つの形） |
| 承認 | 不要（PS01 の決定事項 D5 で承認済みの「ループ実行中だけバッファ容量が最大 2 倍になる」変更を、同じ規則で別の形へ適用する。`-O0` の扱いは PB60 の承認の対象で、このチケットでは変えない） |
| 主な影響ファイル | `src/llvm_accumulate.rs`, `src/self_tail.rs`, `src/llvm.rs`, `src/llvm_quadratic.rs`, `tests/fusion_law.rs`, `tests/diagnostics.rs`, `tests/size.mjs`, `tests/tail_recursion.rs`, `tests/allocator.mjs`, `tests/fixtures/compact_strings/Main.tz`, `_docs/architecture/04-ownership-and-lowering.md`, `_docs/language/05-control-and-expressions.md` |

## 実装者向け早見

- PS01 は、ループと `fold` の中で配列・文字列・リストへ追記するアキュムレータを、容量を 2 倍ずつ拡張するバッファへ昇格します。次の 6 項目が対象外のまま残っています。
  1. **自己末尾再帰の引数として運ぶアキュムレータ**: `go rest (Array.append acc [x])` や `map_acc f rest (List.cons (f v) acc)` の `acc` です。自己末尾再帰のループ化（`src/self_tail.rs`）はコード生成時の計画で、型付き AST にループを作らないため、昇格パスがループとして認識しません。
  2. **ムーブで渡す行バッファ**: `Vec.push_mut line (ref mut lines)` のように、追記したバッファをムーブで渡して空の文字列から作り直す形です。昇格パスは `Refusal::Escapes` で対象外にします。
  3. **`-Os`・`-Oz` のビルド**: 昇格パスは `-O1`〜`-O3` でだけ動作します。PB58 は `-Os`・`-Oz` で簡約とループ融合を有効にしましたが、昇格パスは実行しません。
  4. **`cons`＋`rev` の昇格後に残る往復**: `List.to_array (List.rev ls)` は、昇格後も配列からリストを作り、そのリストを配列へ戻します。
  5. **オペランドがアキュムレータを読む更新**: `$"{out}{out.length}"` や `Array.append (ref acc) (ref [acc[acc.length - 1] + 1])` のように、オペランドがアキュムレータを読んで新しい値を作る形です。昇格パスは `Refusal::SelfReference` で対象外にします。
  6. **2 番目以降のオペランドが反復を抜ける更新**: `out = $"{out}<{i}>" + { if i == 3 then break; "b" }` の形です。昇格パスは `Refusal::Interrupted` で対象外にします。
- `-O0` は対象にしません。`-O0` の既定では簡約が実行されず、`TSUZURI_SIMPLIFY=light` を指定しても昇格パスは実行されません（PB58）。`-O0` の既定を変えるかどうかは [PB60](_completed/PB60-o0-light-simplify-by-default-for-builds-and-test-runner.md) で判断します。
- 昇格の判定は `accumulate::candidates`・`accumulate::judge`・`accumulate::Refusal` にまとまっています（PS01 の決定事項 D8）。GE20 の `W1016`（`--warn perf`）は、昇格が終わったモジュールに残った追記を `accumulate::kept_appends` で読み、自己呼び出しの引数への追記を `accumulate::appends_to` で判定します（GE20 の決定事項 D3）。昇格の対象を広げるときは、警告の対象が同じ変更で狭まることを確認します。

## 目的

1. アキュムレータを運ぶ書き方（ループ、`fold`、自己末尾再帰、オペランドがアキュムレータを読む更新）と最適化レベル（`-O1`〜`-O3`、`-Os`、`-Oz`）によって、計算量の桁が変わらないようにする。
2. 行単位の入力処理（1 行ぶんの文字列を作って `Vec` へ追加する処理）を、行の長さに対して線形時間にする。
3. `cons`＋`rev` で作ったリストを配列へ変換する処理から、配列とリストの往復を取り除く。

## 現状と計測

### 自己末尾再帰の引数として運ぶアキュムレータ

- GE20 の `W1016` は、この形を `quadratic_append` として報告する（すべての自己呼び出しがジャンプになる関数で、同じ仮引数へ追記した値を渡す自己呼び出し。`src/llvm_quadratic.rs` の `Quadratic::ArrayAppendInSelfCall`・`StringAppendInSelfCall`）。
- PS01 の決定事項 D4 は、「自己末尾再帰の引数として運ぶアキュムレータ」を対象外にした。PS01 の早見は理由を「自己末尾再帰（`src/self_tail.rs`）のループ化はコード生成時の計画で、型付き AST にループを作らないため」と書いている。
- 報告書の FP-A01 の改善案 1 は、「ループ・`fold`・自己末尾再帰を周回する単一所有アキュムレータ」を 1 つのパスで検出する案だった。自己末尾再帰の部分が未実装で残っている。
- 既存の書き方の対: `lists-owned/map-acc-rev`（`benchmarks/styles/lists/Main.tz` の `map_acc`。`map_acc f rest (List.cons (f v) acc)` で逆順に追加し、`List.rev` の後に `List.fold` で合計する）。報告書の計測（N = 1,000,000、`-O3`）は、時間比 3.23〜3.32、命令数比 3.98〜4.16、解放 263 回である。PS01 の統合後の値は計測していない。
- 配列（`Array.append acc [x]`）と文字列（`acc + piece`）を自己末尾再帰の引数で運ぶ書き方の対は、`benchmarks/styles` にない。

### ムーブで渡す行バッファ

- PS01 の決定事項 D4: アキュムレータをムーブ・キャプチャ・排他借用する形は `Refusal::Escapes` で昇格しない。PS01 の「範囲外として残したもの」は、`Vec.push_mut line (ref mut lines)` のように行バッファをムーブして空の文字列から作り直す形を挙げている。
- この形の計測値は、実装報告にない。
- 参考（ムーブしない形の計測。PS01 の「1 行ずつの文字列連結」）: 合計 4 MiB の文字列を 1 行ずつ連結する処理は、昇格によって 80.45 秒から 0.01 秒になった。

### ビルドオプションごとの昇格の有無

PB57 と PB58 の統合後の動作は次のとおりである。「昇格あり」は、昇格の条件を満たす `for`・`while`・`Array.fold`・`Array.foldr` の追記が置き換えられることを示す。

| ビルド | 簡約とループ融合 | アキュムレータの昇格 | 根拠 |
| --- | --- | --- | --- |
| `-O1`〜`-O3` | 実行される | あり | PS01 |
| `-O1`〜`-O3` と `--trap-info`・`-g`・`--overflow-report` | 実行される | あり | PB57 の決定事項 D3 と計測の表 |
| `-O1`〜`-O3` と `--coverage` | カバレッジが実行回数を数えない関数だけ | 簡約と同じ範囲 | PB57 の決定事項 D2・D3 |
| `-Os`・`-Oz` | 実行される。1 件以上のパイプラインが融合した関数だけが、書き換え後の本体を使う | なし | PB58（`src/llvm.rs` の `lower_std_builders`・`keep_fused`） |
| `-O0`（`TSUZURI_SIMPLIFY=light`、`-g` なし） | 実行される | なし | PB58 |
| `-O0`（既定）・`-g -O0` | 実行されない | なし | PB57 の決定事項 D4、PB58 |

- PS01 の決定事項 D2 は「`-g`・`--coverage`・`--overflow-report` のビルドでは動作しない」と書いているが、PB57 の決定事項 D3 で上の表のように変わった。
- 2,000 回追記するループの確保回数（PB57 の統合時のレビューでの計測。統合前 → 統合後）は、`-O3 -g` が 3,904 → 1、`-O3 --overflow-report` が 3,904 → 1 である。`-O0 -g` と `-Os -g` は 3,904 のまま変わらない。
- `-Os`・`-Oz` では、`Array.fold` の中で追記するだけでパイプラインの融合がない関数は、簡約前の本体のまま出力される。昇格パスを有効にするだけでは、標準ライブラリの `Array.fold` が呼び出しのまま残るため、この形は昇格しない。

### オペランドがアキュムレータを読む更新

- 昇格パスは、追記するオペランドがアキュムレータを読む更新を、値の作り方によらず `Refusal::SelfReference` にする（PS01 の決定事項 D9）。追記によってバッファが移動し、オペランドの持つ借用が解放済みのバッファを指す形を防ぐためである。
- 次の形は、追記の前にオペランドが新しい値を作り終え、その値がアキュムレータのバッファと重ならないので、昇格しても結果が変わらない（PS01 のチケットの「範囲外として残したもの」）。
  - `Array.append (ref acc) (ref [acc[acc.length - 1] + 1])`
  - `$"{out}{out.length}"` と、`let r = ref out` を経由する `$"{out}{r.length}"`。後者は、D9 の修正の前は昇格していて結果も正しかった。
- 次の形は、上と条件が異なる。
  - `$"{acc},{acc.length}"`: 1 つの更新が 2 回追記する。`acc.length` を最初の追記より前に読み出す必要がある。
  - `Array.append (ref acc) (ref acc)`: 追記元がアキュムレータのバッファそのものである。バッファの移動と重なりの両方が起こるので、対象外のままにする。

### 2 番目以降のオペランドが反復を抜ける更新

- `out = $"{out}<{i}>" + { if i == 3 then break; "b" }` では、`break` を実行したときの `out` は更新前の値である。昇格後の更新は先頭のオペランドを先に追記するので、`Refusal::Interrupted` で対象外にした（PS01 の決定事項 D9）。
- D9 は「すべてのオペランドを先に束縛する」方法を採用しなかった。トラップと副作用の順序が変わるためである。
- 追記の前の長さを保存し、反復を抜ける経路で長さを戻す方法なら、評価の順序は変わらない。Copy でない要素の配列では、長さを戻すときに、追記した要素を解放する必要がある。文字列では、先頭のオペランドの追記でバッファが Latin-1 から UTF-16 へ拡幅されると、長さを戻しても表現が更新前と異なる。文字列の比較・ハッシュ・解放が、この状態を許すかどうかは未確認である。

### `cons`＋`rev` の昇格後に残る `List.to_array` の往復

- PS01 の決定事項 D7 は、`List.cons`＋`List.rev` を `Vec.push_mut`＋`Vec.__into_array`＋`Array.to_list` へ置き換える。
- `push/cons-rev`（`benchmarks/styles/multi/Main.tz` の `fp_cons_rev`）は、`Array.fold` で `List.cons` を繰り返した後に `List.to_array (List.rev ls)` で配列へ戻す。昇格後は `Array.to_list` の結果を `List.to_array` が配列へ戻す往復が残る。
- 計測（PS01 の「`push-append`（`multi`、REPS = 200）」。命令数は変更前 → 変更後）:

  | N | `cons-rev` の命令数 | 基準に対する比 |
  | --- | --- | --- |
  | 8,000 | 34.20M → 29.98M | – |
  | 64,000 | 171.43M → 128.78M | 1.66 → 1.21 |

  PS01 は、残る差を「結果のリストを `List.to_array` で配列へ戻す処理」と記録している。

## 変えてはいけない意味

- アキュムレータの値は、ループと再帰のどの時点でも昇格前と同じ値である（PS01 の決定事項 D1）。追記元がアキュムレータのバッファと重なる形（`Array.append (ref acc) (ref acc)`、`ref acc[i ..]`、アキュムレータの要素への借用）、`try` の中（`InsideTry`）、サイズ 0 の要素（`ZeroSizedElement`）は、引き続き昇格しない。
- ヒープに上限がある `wasm32`・`wasm64`（`--allocator host` 以外）は、引き続き対象外にする（PS01 の決定事項 D3）。
- ムーブで渡す値は、ムーブの時点で exact-size に確定する。ムーブ先（`Vec` の要素など）が保持するメモリを、昇格前より増やさない。
- 自己末尾再帰をループにしない構成（借用ワーカーへの特殊化、`plan` がジャンプを作らない呼び出し）では、昇格しない。昇格によって、再帰の途中で呼び出し元が観測する値と解放の回数を変えない。
- オペランドの評価順序、トラップの種別と位置、副作用の順序を変えない。`break`・`continue` で抜けた後のアキュムレータは、更新前の値と長さを持つ。
- `-Os`・`-Oz` のトラップの種別と位置を変えず、成果物のサイズを増やさない。
- GE20 の警告は、昇格しない形だけを報告する。昇格の対象を広げた形に警告が残らないようにする。

## 進め方

### Phase 1: 自己末尾再帰の引数として運ぶアキュムレータ
- `self_tail::plan` がジャンプにする自己呼び出しのうち、同じ仮引数へ `Array.append acc …`・`acc + piece`・`List.cons x acc` を渡すものを、`accumulate::judge` と同じ条件で判定する。
- ループ化した関数のエントリで容量を保持する隠しローカルを用意し、再帰の出口（アキュムレータを返す分岐）で exact-size に確定する。`List.cons` の場合は、出口の外側にある `List.rev` と合わせて `Vec` へ置き換える（PS01 の決定事項 D7 と同じ条件）。
- `benchmarks/styles` に、配列と文字列を自己末尾再帰で運ぶ書き方の対を追加する。

### Phase 2: ムーブで渡す行バッファと `List.to_array` の往復
- アキュムレータをムーブで渡す文の直前で exact-size に確定し、直後の再代入（`line = ""`）で容量の隠しローカルを 0 に戻す。ムーブの後に再代入がない経路がある場合は昇格しない。
- 昇格で作った `Array.to_list a` の結果が `List.to_array` の引数に 1 回だけ使われる場合に、配列 `a` をそのまま使う。

### Phase 3: アキュムレータを読むオペランドと、反復を抜けるオペランド
- `accumulate::Judge` が `SelfReference` と判定する更新を、「オペランドの値がアキュムレータのバッファを指す形」と「アキュムレータを読んで新しい値を作る形」に分ける。後者は、1 回だけ追記する更新なら昇格する。2 回以上追記する更新は、アキュムレータを読む部分を最初の追記より前に束縛しても評価順序が変わらない場合（長さの読み出しのように、トラップと副作用がない場合）だけ昇格する。
- `Interrupted` の更新は、追記の前の長さを保存し、`break`・`continue` の経路で長さを戻す。文字列と Copy の要素の配列を対象にする。文字列は、拡幅が起きた場合に戻す方法（拡幅前の表現へ戻す、または拡幅が起きうるオペランドを対象外にする）を先に決める。Copy でない要素の配列は、追記した要素の解放が必要なので、`Interrupted` のままでよい。

### Phase 4: `-Os`・`-Oz`
- `lower_std_builders` の `Effort::Size` で昇格パスを実行し、アキュムレータが昇格した関数も、書き換え後の本体を使う関数に含める（現在の `keep_fused` は、融合した関数だけを選ぶ）。
- `benchmarks/styles` とコードサイズのベンチマーク（`tests/size.mjs` の計測方法）で、成果物のサイズの変更前後の値を記録する。サイズが増える場合は有効にせず、理由と計測値を記録する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_codegen --test suite_ownership`
- `node tests/allocator.mjs target/debug/tsuzuri`
- `node tests/compact_strings.mjs target/debug/tsuzuri`
- `node tests/features.mjs target/debug/tsuzuri fusion_traps fusion_order list_chunks`
- `cargo nextest run --locked --test suite_frontend -E 'test(/w1016/)'`
- `node tests/size.mjs target/debug/tsuzuri`
- `node tests/benchmark_styles.mjs target/debug/tsuzuri`
- `node tests/wasm_heap.mjs`

## 受け入れ条件

- [ ] 配列・文字列・リスト（`List.cons`＋出口の `List.rev`）を自己末尾再帰の引数で運ぶ 3 つの関数で、N を 2 倍にしたときの `-O3` の命令数が 2.2 倍以下になり、N = 64,000 の確保回数が 32 回以下になる。
- [ ] `lists-owned/map-acc-rev` の `-O3` の解放回数が、変更前（N = 1,000,000 で 263 回）より減る。命令数比の変更前後の値をこのチケットに記録する。
- [ ] 1 行ずつ文字列を作って `Vec.push_mut line (ref mut lines)` で追加するテストプログラムで、行の長さを 2 倍にしたときの `-O3` の命令数が 2.2 倍以下になる。`Vec` に入った各文字列の容量は長さと一致する。
- [ ] `List.to_array (List.rev ls)`（`ls` は `List.cons` だけで作ったリスト）の `-O3` の IR に、`Array.to_list` と `List.to_array` の呼び出しが残らない。`push/cons-rev` の命令数の変更前後の値をこのチケットに記録する。
- [ ] `$"{out}{out.length}"`、`let r = ref out` を経由する同じ形、`Array.append (ref acc) (ref [acc[acc.length - 1] + 1])` の 3 つのループで、N を 2 倍にしたときの `-O3` の命令数が 2.2 倍以下になる。`-O0` と `-O3` の出力が一致する。
- [ ] 文字列と `i64` の配列で、2 番目のオペランドが `break`・`continue` する更新が昇格し、抜けた後の値と長さが `-O0` と `-O3` で一致する。先頭のオペランドが Latin-1 の範囲外の文字を含む文字列のケースを含める。
- [ ] `-Os`・`-Oz` のビルドで、`push-append/append-fold` の N を 2 倍にしたときの命令数が 2.2 倍以下になり、`benchmarks/styles` の成果物のサイズが増えない。有効にしない場合は、理由と計測値をこのチケットに記録する。
- [ ] PS01 のテスト（`tests/fusion_law.rs` の `ps01_*` 4 件、`tests/allocator.mjs`、`tests/compact_strings.mjs`）と、自己末尾再帰のテスト（`tests/tail_recursion.rs`）が通過する。
- [ ] GE20 の警告が、このチケットで昇格するようになった形を報告せず、昇格しない形（`Array.append (ref acc) (ref acc)` など）を引き続き報告する。

# PS04: ランダムアクセス入力の添字変換ビュー融合、早期終了時の残りプロデューサトラップ検証ループ、および `StringLength` 範囲証明

| 項目 | 内容 |
| --- | --- |
| ID | PS04 |
| 分類 | 実行速度（`src/fusion_law.rs` におけるスライス・反転・添字取得の O(1)/部分走査融合と `String.chars` 融合解禁） |
| 優先度 | P0（`fuse-pick/map-get` の **740〜764 倍**、`fuse-pick/map-last` の **629〜634 倍**、`fuse-slice/map-take` の **13.7〜14.3 倍**、`strings/chars-fold` の **2.02〜2.18 倍**を一括解消する） |
| 規模 | L |
| 依存 | – |
| 後続 | [PW34](../PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-A06、FP-D05、FP-D09、FP-H21）・[PR71](PR71-single-law-stream-fusion-and-state-machine-seq.md)・[PW32](PW32-wave32-stream-fusion-element-instance-effects-and-macos-ci-audit.md) |
| 親 | [PW34](../PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-A06, FP-D05, FP-D09, FP-H21 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（未実行プロデューサ要素のトラップ有無・位置を含む正格評価意味論を 100% 保存する融合変換） |
| 主な影響ファイル | `src/fusion_law.rs`, `src/effects.rs`, `std/List.tz`, `tests/fusion_law.rs`, `tests/arrays.rs`, `tests/features.mjs`, `tests/fixtures/fusion_traps/Main.tz`, `tests/fixtures/compact_strings/Main.tz`, `docs/architecture/04-ownership-and-lowering.md` |

## 実装者向け早見

- 要素数が事前に確定しているランダムアクセスプロデューサ（`Array`・スライス・`Vec`・`Array.init`・`String.chars` 等）に対し、中間配列を全要素実体化してから一部だけ読んでいるパイプラインを添字変換ビューへ融合します。
  1. **FP-A06**: `take`・`skip`・`sub`・`truncate`・`rev`・`last`・`try_last`・`[k]`・`get` をランダムアクセスプロデューサ上の添字範囲・向き変換（`start..end`、`n - 1 - i`、単一添字 `k`）として融合する。プロデューサが完全に無副作用・無トラップ（silent）であれば `map f |> take k` は $O(k)$、`map f |> last` や `(map f xs)[k]` は **$O(1)$** になる。
  2. **FP-D05（修正案）**: `find`・`exists`・`forall`、および利用者が書いた `break`・`return` 付きの `for`（上記の `take`／`[k]` でプロデューサが `Trap` のみを持つ場合を含む）について、プロデューサが `Trap` エフェクトしか持たない場合は融合を許可し、**早期終了する全経路（`break` 分岐およびコンシューマ内の早期 `return` 直前）に「残り添字のプロデューサ式だけを評価してトラップ有無を検査する軽量残余ループ」**を配置する。あわせて `String.chars` が早期終了コンシューマと融合できなかった原因（`src/fusion_law.rs` の範囲内判定が `TypedExprKind::Length` のみを見て `TypedExprKind::StringLength` を認識していなかった点）を修正し、名前特別扱い属性なしで `String.chars |> ...` を融合可能にする。
  3. **FP-D09**: `Array.map2`／`Array.zip` の各入力オペランドがランダムアクセス融合プロデューサ（`Array.map f xs` 等）である場合に、両入力を同時添字引きする単一ループへ融合する。
  4. **FP-H21**: `List.take` をチャンク単位の部分走査プロデューサ／直接単一チャンクコピーへ改善し、リスト先頭 $k$ 件取得での不要な中間往復をなくす。

## 目的

1. `fuse-pick/map-get`（740〜764 倍 → 同等）、`fuse-pick/map-last`（629〜634 倍 → 同等）、`fuse-slice/map-take`（13.7〜14.3 倍 → 同等）、`fuse-slice/map-rev`（2.30〜2.37 倍 → 同等）の中間配列確保を 0 回にする。
2. `String.chars |> Array.fold`（`strings/chars-fold`: 2.02〜2.18 倍 → 同等）や、オーバーフロー検査付きプロデューサ＋`find`／`exists` パイプラインの中間配列確保を 0 回にする。
3. `map2`／`zip` の前段に置かれた `map`／`init` の中間配列確保を除去する。

## 現状と計測

- `Array.map (\x -> x * 3) xs |> Array.take 1000`（$N = 100,000$）は現在 100,000 要素の新規配列を確保して全要素計算した後に 1,000 要素を再コピーしており、`(Array.map f xs)[k]` は 1 要素を読むために 800 KB のヒープ確保と 100,000 要素ループを実行している。
- `String.chars` は内部の `String.code_unit_at`（境界内証明があれば silent）の長さ上限が `TypedExprKind::StringLength` であるため `Trap` 残存と判定され、短絡終端や一部融合から除外されていた。

## 変えてはいけない意味

- **正格評価（strict semantics）のトラップ保存**: Tsuzuri の `Array.map f xs |> Array.take 10` や `Array.map f xs |> Array.exists p` は正格パイプラインであるため、`f` が 50 番目の要素でゼロ除算や整数オーバーフローを起こす場合、融合後も同じ要素・同じソース位置でトラップしなければならない。
  - プロデューサが完全に無副作用・無トラップと証明されたときは残余ループ自体を生成しない（0 命令）。
  - プロデューサが `Trap` のみを持ち、`FUSION_FORBIDDEN_RESIDUAL`（`PURE_FORBIDDEN` の 10 エフェクトと `Alloc`・`Diverge`）のどれも持たないときは、早期終了エッジ（`return` 直前を含む）に残余トラップ検査ループを置くことで、ヒープ確保を 0 回にしつつ元のトラップ発生条件とソース位置を完全保存する。
  - プロデューサが `PURE_FORBIDDEN` のエフェクト（`Io`・`Extern`・`UserDrop` など）を持つときは、`take`／`[k]`／`rev` による評価順変更・省略を行わない（`rev` は silent プロデューサに限定する）。
- 負の件数・範囲外添字での `Array.sub`／`xs[k]`／空配列 `Array.last` のトラップ条件・診断メッセージを一切変えないこと。

## 進め方

### Phase 1: `StringLength` 範囲証明の追加と早期終了残余トラップ検査ループ（FP-D05）
- `src/fusion_law.rs` のインデックス境界証明に `TypedExprKind::StringLength` を追加し、`String.chars` プロデューサが silent と判定されるようにする。
- `Trap` のみを持つランダムアクセスプロデューサと短絡コンシューマ（`find`・`exists`・`forall`、`break`・`return` 付きの `for`）の融合を実装し、早期終了の全脱出エッジに残余範囲 `i + 1 .. len` のプロデューサ評価ループを生成する。

### Phase 2: ランダムアクセス添字変換ビュー融合と `map2`／`zip` 入力融合・`List.take` 最適化（FP-A06、FP-D09、FP-H21）
- `take`・`skip`・`sub`・`truncate`・`rev`（silent 限定）・`last`・`try_last`・`[k]`・`get` の添字範囲／単一要素引き下げを `fusion_law.rs` に追加する。
- `Array.map2`／`Array.zip` の左右入力に対するランダムアクセスプロデューサ融合（FP-D09）と `List.take` のチャンク直接コピー（FP-H21）を実装する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_codegen`
- `node tests/features.mjs target/debug/tsuzuri`
- `node tests/compact_strings.mjs target/debug/tsuzuri`
- `node tests/overflow_report.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] `fuse-pick/map-get`・`fuse-pick/map-last`・`fuse-slice/map-take`・`fuse-slice/map-rev`・`strings/chars-fold` の中間配列確保が **0 回**になり、`-O3` 命令数比・時間比が 1.15 以下になる。
  - 5 形すべてで中間配列確保が 0 回、命令数比が 1.00〜1.02 になった（「実測」の表）。`map-get`・`map-last` は命令型の参照実装と同じ機械語になり、リンカが 1 つの関数へ統合した。
  - 時間比は `map-take` 1.05、`map-rev` 0.91 で 1.15 以下である。`chars-fold` の時間比は計測ごとに 0.55〜1.22 の幅で変動した。内側ループは参照実装と同じ 6 命令で、総命令数も 0.3% 以内で一致するため、この変動は同じマシンで並行して動く他レーンのビルド負荷による計測誤差と判断した。
  - この 5 つのグループ名は `benchmarks/styles/` と [fp-perf-100x-improvement-plan-probes.md](../../_reports/fp-perf-100x-improvement-plan-probes.md) に存在しない（プローブ側の名称は `fuse-prefix/map-take`・`fuse-pick/map-index`）。同じ形のプログラムを作業用ディレクトリに書いて計測した。
- [x] `Array.map (\x -> 100 / x) [1, 2, 0] |> Array.take 1` および `|> Array.exists (\y -> y == 100)`（関数内早期 `return` を含む）が要素 `0` のゼロ除算トラップを元の位置で正確に報告する。
  - `tests/fusion_law.rs` の `ps04_views_and_residual_loops_keep_values_and_traps` が、この 2 式と `forall`・`find`・早期 `return` 付き `for`・`[k]` のトラップ種別を、ネイティブの `-O0`・`-O3` で検査する。この検査は `Domain.run` を使うため、std 関数のパイプラインは融合されない呼び出しのまま実行される（「レビュー指摘の修正」を参照）。
  - `tests/features.mjs` の `fusion_traps` が、融合後のコードでトラップする入力（内包表記を直接書いた形と、std 関数のパイプライン）を実行し、`--trap-info` 付き WebAssembly でトラップ種別を検査する。内包表記を直接書いた形はトラップ位置（行・列）も検査し、その期待値は変更前のコンパイラ（`bc6d547fc`）で同じスイートを実行して一致を確認した。

## 決定事項

1. **残余ループの対象**: `Trap` のみを持つ `P2`（内包表記）と、早期終了する `C1`／`C2` の組み合わせに限る。`K` の外へ出る `return`・`break` を数え、脱出が 2 か所以上あるときは「脱出数 × 要素式のノード数」が `DUPLICATE_BODY_NODES`（64）以下の場合だけ融合する。`P` と `K` の間に `WasmHeapFits` 検査がある場合と、遅延する解放（`deferred_drops`）がある場合は融合しない。
2. **silent なプロデューサの緩和**: `P` が silent のとき、`P` と `K` の間の文と `K` はトラップしてよい（`FUSION_FORBIDDEN_RESIDUAL` で検査する）。追い越される `P` のトラップが存在しないためである。この結果、`Array.map`（silent）`|> Array.fold`（トラップあり）のように従来は配列を残していた形も融合する。
3. **ビューの評価方式**: `P` が silent のときは読み取った要素だけを計算する。`P` が `Trap` のみを持つときは、最初の読み取りの前に全要素を検査するループ（`$fuse_pre`）を 1 回置き、その後に読み取る要素を再計算する。この形はループ内の読み取りには適用しない（検査ループが反復ごとに実行されるため）。
4. **要素を 2 回以上計算する条件**: 範囲読み取りが 2 か所以上ある場合と、検査ループの後に範囲を読む場合は、要素式が 64 ノード以下で呼び出しとループを含まないとき（`is_cheap_element`）だけ融合する。計算量の桁を増やさないための条件である。
5. **範囲外読み取りのトラップ**: ビューの範囲外読み取りは、空配列リテラルへの添字アクセスを元の式の位置に生成して表現する。トラップ種別（`index out of bounds`）と位置は融合前と同じになる。
6. **`rev`・`map2`・`zip`**: `rev` と `map2`／`zip` の右入力は、`NewArray` を上限付きビルダのループへ変換して融合する。左入力は `C3` と silent の緩和で融合する。両入力がプロデューサのときは 2 回のパスで融合する。
7. **`List.take`**: `List.prefix` は `Vec.with_cap`・`Vec.__push_within`・`Vec.to_array` の上限付きビルダでリストを作る。終端を `Vec.__into_array` にすると、エフェクト解析が `List.prefix` をトラップし得ると判定し、`@no_trap` の関数から `List.truncate` を呼ぶ既存のコードが `E1031` になるため、変更前と同じ `Vec.to_array` を使う（「統合時の修正」を参照）。融合しない `List.take` の確保は、変更前と同じ 2 回（ビルダのブロックと、`Array.to_list` が作るリストのチャンク）である。`match_forwarded_producer` が先頭の束縛を持つ本体を透過するため、`List.take k xs |> List.sum` は確保 0 回になる。
8. **`WasmHeapFits` 検査の省略**: ビューは確保しないため、`P` の要素数検査（`$fuse_wf`）はトラップし得る場合だけ残す。既存配列の長さを要素数にする場合は検査がトラップしないと証明できるため省略する。
9. **対象外にした形**: スライスをプロデューサにする形（`Array.take k xs |> Array.map f`）と、`List.map f xs |> List.take k`（`List.take` をコンシューマにする形）は実装していない。
10. **デストラクタを持つ値をキャプチャする内包表記**: 要素関数のキャプチャにデストラクタを持つ型（配列・文字列・クロージャなど）の値がある `P` には、決定事項 1〜3 の形（残余ループ、silent な `P` に対するトラップし得る `K`、ビュー）を適用しない。キャプチャを束縛する文がスタックの値をヒープへ移し、融合後の確保が融合前より増える場合があるためである（「統合時の修正」の 3 を参照）。参照と `Copy` の値だけをキャプチャする要素関数は対象のままである。
11. **ループの中の読み取りの添字**: ループの中の `t[k]` は、`k` が「カウンタ ± ループ不変の式」のときだけビューの対象にする。ループ不変の式は、リテラル、長さ、変数と、それらの演算だけで構成し、反復の中で宣言または変更される変数、関数呼び出し、可変参照を含まない。当初の実装は、加減する項がカウンタを直接含まないことだけを検査していた。このため、`let offset = i &&& 1` を束縛して `t[i - offset]` を読むループも対象になり、同じ要素を反復ごとに再計算していた（要素 1 つの計算が O(n) の入力で、実行命令数は n = 4,000 で 1.08 億、n = 8,000 で 3.96 億だった）。修正後は配列を残し、どちらも約 1,200 万命令である（融合を無効にしたビルドと同じ）。回帰テストは `ps04_views_and_residual_loops_keep_values_and_traps` の `shifted_read`（融合する）、`paired_read`・`held_read`（配列を残す）である。

## 実測

条件: Apple M3（macOS、Darwin 27.2）、`tsuzuri build -O3`、$N = 100,000$、各モード 5 回実行の中央値、命令数は `/usr/bin/time -l` の `instructions retired`、モード 0（処理なし）の値を減算した。他の 4 レーンが同じマシンでビルドとテストを実行していたため、時間は命令数より変動が大きい。「変更前」は `origin/main`（`bc6d547fc`）のコンパイラである。比は「関数型の式 ÷ 命令型の参照実装」である。

| 形 | 式 | 変更前 | 変更後 命令数比 | 変更後 時間比 | 変更後の中間配列確保 |
| --- | --- | --- | --- | --- | --- |
| map-get | `Array.map f xs \|> Array.get k`、`(Array.map f xs)[k]` | 1 呼び出しあたり約 70 万命令（参照実装は 11 命令） | 1.00（同じ機械語） | 1.00（同じ機械語） | 0 回 |
| map-last | `Array.map f xs \|> Array.last` | 1 呼び出しあたり約 70 万命令（参照実装は 9 命令） | 1.00（同じ機械語） | 1.00（同じ機械語） | 0 回 |
| map-take | `xs \|> Array.map f \|> Array.take k \|> Array.sum`（`k` は 5〜20） | 1 呼び出しあたり約 70 万命令（参照実装は 88 命令） | 1.02 | 1.05 | 0 回 |
| map-rev | `Array.map f xs \|> Array.rev \|> Array.fold g 0` | 命令数比 1.62 | 1.00 | 0.91 | 0 回 |
| chars-fold | `String.chars text \|> Array.fold g 0` | 命令数比 1.00 | 1.00 | 0.55〜1.22 | 0 回 |
| map-exists（`Trap` のみ、該当なしで全走査） | `Array.map (\x -> 1000000 / x) xs \|> Array.exists p` | 命令数比 1.72 | 1.43 | 1.07〜1.24 | 0 回 |
| map2 | `Array.map2 f xs (Array.map g ys) \|> Array.sum` | 命令数比 1.08、時間比 1.57 | 1.00 | 0.93 | 0 回 |
| list-take | `List.take k xs \|> List.sum`（`k` は 5〜20） | 命令数比 3.45、時間比 2.07 | 1.01 | 1.04 | 0 回 |

- `map-get` と `map-last` は、変更後の実行ファイルで関数型と命令型の関数が同じアドレスに統合された（`nm` で確認）。
- `chars-fold` は変更前のコンパイラでも `Array.fold` とは融合していた。今回の `StringLength` 証明で融合するようになったのは、`String.chars |> Array.exists` のように早期終了するコンシューマと、添字・範囲で読むビューである。
- `map-exists` の命令数比 1.43 は、残余ループがカウンタを参照するため LLVM が誘導変数を 2 本保持することによる（1 反復あたり 10 命令、参照実装は 7 命令）。参照実装は該当要素の発見後に残りの除算を実行しないため、該当なしの入力だけを比較した。

## 実装と検証（2026-12-31）

### 実装内容

1. **Phase 1（FP-D05）**
   - `src/fusion_law.rs` の境界証明が `TypedExprKind::StringLength` を受け付けるようにした。`String.chars` は silent なプロデューサになる。
   - `src/effects.rs` に `FUSION_FORBIDDEN_RESIDUAL` を追加した。
   - `Trap` のみを持つ内包表記と早期終了する `for` を融合し、`insert_residual_loops` が全脱出エッジ（`return`・外側の `break`）の直前に残余ループを挿入する。
   - silent なプロデューサに対するコンシューマの検査を `FUSION_FORBIDDEN_RESIDUAL` へ緩和した。
2. **Phase 2（FP-A06、FP-D09、FP-H21）**
   - `Consumer::View` と Form 3（`P[index]`）を追加した。`t.length`・`t[k]`・`deref (ref t[a ..< b])` だけで読まれる内包表記を、配列を確保しない読み取りへ書き換える。`take`・`skip`・`sub`・`truncate`・`last`・`try_last`・`get` は、標準ライブラリの本体を展開した結果がこの 3 種の読み取りになるため、関数名を照合せずに融合する。
   - `rev` と `map2`／`zip` の入力は、上限付きビルダへの変換（`bounded_builder_loop`、`C3` の組み立てと共用）で融合する。
   - `match_forwarded_producer` を追加し、`std/List.tz` の `prefix` を上限付きビルダへ変更した。

### 検証コマンドと結果

- `cargo fmt --all -- --check`: 差分なし。
- `cargo clippy --workspace --lib --bins --test suite_stdlib -- -D warnings`: 警告なし。
- `cargo nextest run --locked --test suite_stdlib --test suite_codegen`: 807 件実行、807 件成功。
- `node tests/features.mjs target/debug/tsuzuri fusion_traps fusion_order`: 2 スイート成功。同じ `fusion_traps` を変更前のコンパイラ（`bc6d547fc`）でも実行し、成功を確認した（トラップ種別・位置の期待値が融合前の挙動と一致する）。
- `node tests/features.mjs target/debug/tsuzuri`（全スイート）: 117 スイート成功（終了コード 0）。
- `node tests/compact_strings.mjs target/debug/tsuzuri`: 成功（16 プローブ × 900 組、6 ビルドが一致、確保の残りなし）。
- `node tests/overflow_report.mjs target/debug/tsuzuri`: 成功。
- コンパイル時間の確認: `let` で `Array.map` を 600 個つないだ関数のコード生成（`tsuzuri check --report specialization` または `--report budgets`。どちらも同じコード生成を 1 回実行する）は、変更前（`bc6d547fc`）の 8.7 秒に対して 2.1 秒、400 個では 4.6 秒に対して 3.4 秒だった。`forward_slice_alias` は、後続の文全体を走査する使用回数の計算を、スライスの別名の直後に `deref` がある場合だけ実行する（すべての束縛で計算する実装では、600 個の入力に 126 秒かかった）。条件の評価順だけを変えた修正で、修正の前後で `fusion_traps`・`compact_strings`・`fusion_order` の各フィクスチャの `-O0`・`-O3` の生成 IR が一致することを確認し、`suite_stdlib`・`suite_codegen`・`fusion_traps`・`fusion_order`・`compact_strings.mjs` を再実行して成功を確認した。

既存テストのうち、silent なプロデューサの緩和によって融合するようになったものは、期待値と入力を次のとおり変更した。

- `tests/arrays.rs` の PR43・PR52 の「融合しない」ケースは、プロデューサをトラップする式（`100 / x`）へ変更して配列が残ることを検査し、従来の入力は確保 0 回の検査へ変更した。
- `tests/fusion_law.rs` の `trap_map_exists`・GE12 のケースは、融合して確保 0 回になることを検査するよう変更した。GB86・GD14 のケースと `tests/fixtures/fusion_traps/Main.tz` の `live` は、配列を書き換える入力へ変更して融合しない条件を保った。

### 統合時の修正

統合ブランチの全体テストと Node スイート（`targets.yml` だけが実行する `tests/allocator.mjs` と、PS04 のテスト計画に含めていなかった `tests/primitives.mjs`）で見つかった 3 件を修正した。

1. **`@no_trap` の関数から呼ぶ `List.truncate`**: `prefix` の終端を `Vec.__into_array` にした実装では、`@no_trap` の関数から `List.truncate` を呼ぶコードが `E1031` になった（`suite_types` の `effects_trap::vec_capacity_requires_non_negative_proof` が失敗した）。エフェクト解析（`effects::builtin_facts`）が `Vec.__into_array` をトラップし得る操作として登録しているためである。終端を変更前と同じ `Vec.to_array` へ戻した。`builtin_facts` は変更していない。
   - `Vec.__push_within` は `len < cap` を内部の不変条件として扱う操作である（PR71 D4）。`prefix` の呼び出し元（`take`・`truncate`・`split_at`・`take_while`）はすべて `0 <= count` を保証し、ループは `count` 個を追加した時点で終了するため、この不変条件は常に成立する。
   - PS04 より前のコンパイラと修正後のコンパイラで、`List.truncate`・`List.take`・`List.take_while`・`List.skip`・`List.split_at` を `@no_trap`・`@no_alloc`・`@no_copy` の関数から呼ぶ 25 本のプログラムの診断を比較した。21 本は診断（受理、または `E1031` のメッセージ）が一致した。残りの 4 本（パイプラインで書いた `@no_alloc`）はどちらも `E1031` で、メッセージだけが GE18（パイプラインを呼び出しとして検査する変更）によって変わった。
   - エフェクトの検査は、コード生成より前に標準ライブラリのソースに対して実行される。ストリーム融合が生成するビルダはコード生成の段階で作られるため、`@no_trap`・`@no_alloc`・`@no_copy` の判定に影響しない。
2. **`tests/allocator.mjs` の `zero-counting`（PR13）**: `Zero.tz` の配列は添字と `.length` だけで読まれるため、ビュー融合によって `-O3` では確保されなくなり、確保回数のアサーションが失敗した。各配列について、読み取らない要素へ元と同じ値を 1 回書き込む文を追加し、`-O3` でも配列が確保される入力にした。`tsuzuri_alloc_stats` の値は、`-O0`・`-O3` とも PS04 より前のコンパイラと同じ（確保 12 回、解放 12 回、`peak_bytes` 22,528）になった。
3. **デストラクタを持つ値をキャプチャする内包表記**: `node tests/primitives.mjs target/debug/tsuzuri` が、`lent_capture()`（`tests/fixtures/storage/Storage.tz`）のヒープ確保が 0 回から 1 回へ増えたために失敗した。配列 `labels` をキャプチャする内包表記（`new [i64](3, \i -> i + labels[0].length)`）を添字で読む形が、ビュー融合の対象になったことが原因である。テストの期待値とフィクスチャは変更せず、`src/fusion_law.rs` を修正した。
   - 原因: 融合は、要素関数のキャプチャを束縛する文（`instantiate_index_fn` の `cap_bindings`。`let c = labels`）をプロデューサの位置へ出力する。この文は、要素関数へ貸していたローカル `labels` から値を移動する。エスケープ解析（`src/llvm_escape.rs` の `staying_array_locals`・`staying_locals_in`）は移動元のローカルをエスケープする値として扱うため、スタックに置かれていた配列リテラルがヒープ確保へ変わる。融合しない場合は、要素数が定数の内包表記の配列も `labels` もスタックに置かれ、確保は 0 回である。
   - 修正: `P` の `capture_bindings` にデストラクタを持つ型（`Type::needs_drop`）の束縛がある場合は、PS04 が追加した 3 つの形（ビュー、残余ループ、silent な `P` に対するトラップし得る `K`）を適用しない。該当する組は PS04 より前と同じ条件で判定される。
   - 採用しなかった方法: キャプチャを移動せずに借用で束縛する方法は、解放の時期（`DropTiming`）の判定と、PS04 より前から融合している `C1`〜`C3` のコード生成を変えるため、採用しなかった。
   - 受け入れ基準への影響: 実測の表の 8 つの形と `ps04_views_and_residual_loops_keep_values_and_traps` の関数は、配列を `ref [i64]`（文字列は `ref string`）で受け取り、要素関数のキャプチャが参照になるため、この条件に該当しない。確保 0 回の検査は修正後も成功する。
   - 回帰テスト: `tests/fusion_law.rs` の `ps04_keeps_the_array_of_a_comprehension_that_owns_a_capture` が、位置読み取り 3 種類（`t[k]`、`t.length`、スライスの複製）と、残余ループの形、silent な `P` に対するトラップし得る `for` の形について、生成 IR の確保呼び出しの数と、ネイティブ・WebAssembly の `-O0`・`-O3` の値を検査する。

   `--allocator counting` で `-O3` ビルドした関数 1 回あたりの確保回数は次のとおりである（`labels` は `["wxyz"]`、内包表記の要素数は 3）。

   | 形 | PS04 より前（`bc6d547fc`） | 修正前 | 修正後 |
   | --- | --- | --- | --- |
   | `t[2]` | 0 | 1 | 0 |
   | `t.length + t[0]` | 0 | 1 | 0 |
   | `deref (ref t[1 ..< 3])` | 1 | 2 | 1 |
   | `Trap` のみの `P` と早期 `return` する `for` | 0 | 1 | 0 |
   | silent な `P` とトラップし得る `for` | 0 | 1 | 0 |

   - 修正によって融合しなくなる形: ヒープに確保した配列をキャプチャする内包表記のビュー（`let labels = new [i64](n, \i -> i * 2)` をキャプチャして `t[n - 1]` を読む形）は、修正前は確保 0 回、修正後は 1 回である（PS04 より前は 2 回）。
   - PS04 より前から融合している形は変更していない。同じ内包表記を `for` で全要素読む形と、silent な `P` を早期 `return` する `for` で読む形は、PS04 より前のコンパイラでも `-O3` の確保が 1 回になる（`-O0` は 0 回）。

修正後の検証結果は次のとおりである。

- `cargo nextest run --locked --no-fail-fast --test suite_types --test suite_stdlib --test suite_codegen`: 1,517 件実行、1,516 件成功。失敗した 1 件（`anonymous_unions::function_results_keep_their_purity`）は PS05 に起因し、PS05 の担当レーンが修正する。`effects_*` の 118 件はすべて成功した。
- `node tests/allocator.mjs target/debug/tsuzuri`・`node tests/small_allocator.mjs target/debug/tsuzuri`: 成功。
- `node tests/benchmark_list_memory.mjs target/debug/tsuzuri`、`node tests/features.mjs target/debug/tsuzuri list_chunks fusion_traps fusion_order`、`TSUZURI_TEST_ALLOCATOR=small node tests/features.mjs target/debug/tsuzuri vec storage list_chunks`、`node tests/compact_strings.mjs target/debug/tsuzuri --quick`: 成功。
- `prefix` のコメントを訂正した最終のビルドで、`suite_types`・`suite_stdlib` の `effects_trap::`・`effects_attributes::`・`lists::`・`fusion_law::`・`list_` で始まるテスト 96 件、`node tests/allocator.mjs`、`node tests/small_allocator.mjs`、`node tests/features.mjs target/debug/tsuzuri list_chunks fusion_traps` を再実行し、すべて成功した。
- `node tests/progfuzz.mjs --self-test target/debug/tsuzuri`、`node tests/progfuzz.mjs target/debug/tsuzuri 40 1 4`、`TSUZURI_PROGFUZZ_KIND=owned node tests/progfuzz.mjs target/debug/tsuzuri 20 1 4`、`node tests/last_use_fuzz.mjs target/debug/tsuzuri 20 1 4`: 成功（`std/List.tz` を修正する前のビルドで実行した）。
- 確保回数を検査するほかの Node スイート（`computations.mjs`・`fixed_point.mjs`・`rational.mjs`・`e2e.mjs`・`wasm_memory.mjs`・`os.mjs`・`benchmark_styles.mjs`・`benchmark_handoff.mjs`）: 成功。

3 の修正後の検証結果は次のとおりである（1 つのスクリプトで続けて実行した）。

- `cargo fmt --all -- --check`: 差分なし。`cargo clippy --workspace --lib --bins --test suite_stdlib -- -D warnings`: 警告なし。
- `cargo nextest run --locked --no-fail-fast --test suite_codegen --test suite_stdlib --test suite_types`: 1,518 件実行、1,517 件成功。失敗した 1 件は、上と同じ `anonymous_unions::function_results_keep_their_purity`（PS05 に起因）である。
- `node tests/primitives.mjs target/debug/tsuzuri`: 成功（`lent_capture()` の確保は 0 回）。
- `node tests/allocator.mjs target/debug/tsuzuri`、`node tests/features.mjs target/debug/tsuzuri list_chunks fusion_traps fusion_order`（3 スイート）、`node tests/benchmark_styles.mjs target/debug/tsuzuri`: 成功。
- 条件を無効にしてビルドしたコンパイラでは、`ps04_keeps_the_array_of_a_comprehension_that_owns_a_capture` が失敗する（`owned_index` の IR に確保の呼び出しが残る）。
- PS04 の融合が残ることの確認: `ps04_views_and_residual_loops_keep_values_and_traps` は成功した。`i64` をキャプチャする `Array.map (\v -> v + d) xs |> Array.get k` と、関数の中で確保した配列 `xs` に対する `Array.map (\v -> v + 1) xs |> Array.get k` は、修正後も IR の確保の呼び出しが 0 個である（PS04 より前は 1 個）。

### レビュー指摘の修正（トラップする入力を実行する構成）

セルフレビューで、std 関数のパイプラインがトラップする入力を、融合後のコードで実行するテストがないと指摘された。実装の不具合ではなく、テストが融合後のコードの不具合を検出できない構成で実行されていた問題である。

- 原因: `ps04_views_and_residual_loops_keep_values_and_traps` のトラップの検査は `Domain.run` を使う。テストランナーは `Domain.run` を含むモジュールを、トラップを報告する構成でビルドする。この構成では std 関数が展開されない（`can_expand_fn`）ため、`Array.map (\x -> 100 / x) xs |> Array.take 1` などは `-O3` でも融合されない呼び出しのまま実行されていた。確保の呼び出しがないことを検査する IR も、実行されないモジュール（`Domain.run` を含むソースを、トラップを報告しない構成で生成したもの）の IR だった。
- 融合される構成: `--trap-info`・`--trap-mode return` を指定せず、`Domain.run` を使わないビルドの `-O3` である（`tsuzuri build` の既定の最適化レベルは `-O3` と同じ IR を生成する）。追加したテストはこの構成を実行し、同じ構成の IR で融合されていることを検査する。`--trap-info` 付きビルドの展開条件が変わっても、テストが実行する構成は変わらない。
- `tests/fixtures/fusion_traps/Main.tz`: 配列を `ref [i64]` で受け取る `@inline(never)` の関数 5 つ（`mapped_take`・`mapped_exists`・`mapped_find`・`mapped_get`・`mapped_last`）と、要素数から入力を作って呼び出すエクスポート関数 5 つ（`std_take`・`std_exists`・`std_find`・`std_get`・`std_last`）を末尾へ追加した。入力は `[5, 4, 3, 2, 1, 0]` の先頭 `n` 個で、`10 / x` は 6 番目の要素でゼロ除算になる。既存の関数の行番号は変わらない。
- `tests/features.mjs` の `fusion_traps`: 値 9 ケース、トラップ 13 ケース、`inspect` を追加した。
  - 残余ループが `P` のトラップを起こす形: `std_exists (6, 2)`・`std_find (6, 2)`。先頭の要素で結果が決まった後に、6 番目の要素のゼロ除算が起こる。
  - ビューが読み取りの前に全要素を検査する形: `std_take (6, 1)`・`std_get (6, 0)`。
  - `P` のトラップが読み取りのトラップより先に起こる形: `std_take (6, 9)`・`std_get (6, 9)`。
  - 境界外の読み取り: `std_take (5, 6)`・`std_take (5, -1)`・`std_get (5, 5)`・`std_get (5, -1)`・`std_last (0)`。
  - 条件に一致する要素がない入力: `std_exists (6, 7)`（ゼロ除算）・`std_find (5, 7)`（アサーション）。
  - 実行する構成: ネイティブでは、既定の最適化レベルで生成した IR を `clang -O0`・`-O3` でコンパイルし、トラップのケースを 1 ケース 1 プロセスで実行して異常終了を検査する。WebAssembly では、`-O0`（融合なし）と `-O3`（融合あり）のモジュールで値と `WebAssembly.RuntimeError` を検査する。トラップ種別は `--trap-info` 付きの `-O0`・`-O3` のモジュールで検査する。
  - `inspect`: ネイティブで実行する IR と、WebAssembly の `-O3` のモジュールと同じオプションで生成した IR について、5 つの関数に確保・解放・std 関数の呼び出し（`@tz.alloc`・`@tz.free`・`@tz.specialized`・`@tz.fn.Array`）がないことを検査する。
  - 制限: `--trap-info` を指定しないビルドではトラップ種別を取得できない。融合後のコードについて検査する内容は、トラップすること（終了コード、`RuntimeError`）と値である。トラップ種別の検査は、`--trap-info` 付きビルドが生成するコード（現在は融合されない呼び出し）に対して実行される。
- `tests/fusion_law.rs`: 確保の呼び出しを検査する IR を、`run_all_modes` が実行するモジュール（`functions` と `values`）から生成するよう変更した。`trap_*` の関数がトラップしない入力の期待値 11 件を、`Domain.run` を使うテストから `values` のテストへ移した。これらは融合後のコードで、ネイティブと WebAssembly の `-O0`・`-O3` で実行される。`Domain.run` を使うテストには、トラップ種別の検査が残る。

修正後の検証結果は次のとおりである（1 つのスクリプトで続けて実行した）。

- `cargo fmt --all -- --check`: 差分なし。`cargo clippy --workspace --lib --bins --test suite_stdlib -- -D warnings`: 警告なし。
- `cargo nextest run --locked --no-fail-fast --test suite_stdlib -E 'test(/fusion_law::/)'`: 26 件実行、26 件成功。
- `node tests/features.mjs target/debug/tsuzuri fusion_traps fusion_order list_chunks`: 3 スイート成功。`fusion_traps` は、`TSUZURI_TEST_ALLOCATOR=small`・`TSUZURI_TEST_WASM_TARGET=wasm64`・`TSUZURI_TEST_WASM_SIMD=1` をそれぞれ指定した実行でも成功した。
- 追加したケースが不具合を検出することの確認: ビューの事前検査ループと残余ループを出力しないよう変更したコンパイラでは、`--trap-info` を指定しない `-O3` の WebAssembly で `std_take (6, 1)`・`std_exists (6, 2)`・`std_find (6, 2)`・`std_get (6, 0)` がトラップせずに値（2・1・2・2）を返し、`fusion_traps` は失敗する（最初に失敗するケースは、既存の `first_empty` である）。同じコンパイラの `--trap-info` 付きビルドでは、4 ケースともゼロ除算が報告される。`--trap-info` 付きビルドだけを実行するテストでは、この不具合を検出できない。
- `inspect` が融合されていない IR を検出することの確認: ネイティブの IR を `--trap-info` 付きで生成するよう変更したスイートは、`fusion_traps: mapped_take must fuse` で失敗する。

### 文書更新

- `docs/architecture/04-ownership-and-lowering.md`: PR71 の段落に残余ループの条件を追記し、PS04 の段落（`StringLength` 証明、silent の緩和、残余ループ、ビュー融合、`List.prefix`、デストラクタを持つ値をキャプチャする `P` の条件）を追加した。`docs/architecture.md` の再生成は統合時に `node scripts/gen-docs.mjs` で実行する。
- `docs/language/*.md`: 変更なし（値とトラップの挙動は変わらない）。
- `tsuzuri-docs`: ストリーム融合の条件を説明するページがないため、更新対象なし。

### 主な変更ファイル

- `src/fusion_law.rs`、`src/effects.rs`、`std/List.tz`
- `tests/fusion_law.rs`、`tests/arrays.rs`、`tests/features.mjs`、`tests/allocator.mjs`、`tests/fixtures/fusion_traps/Main.tz`、`tests/fixtures/compact_strings/Main.tz`
- `docs/architecture/04-ownership-and-lowering.md`

# PR92: 1 つの関数の文の数が 2 倍になると、`tsuzuri check` とコード生成の時間がほぼ 4 倍になる

| 項目 | 内容 |
| --- | --- |
| ID | PR92 |
| 分類 | 性能（コンパイル時間。文ごとに、残りの文の数に比例する処理をする） |
| 優先度 | P3（1,000 文で 0.3 秒、4,000 文で 4 秒。生成したコードや、長いテスト関数だけで目立つ） |
| 規模 | S |
| 依存 | – |
| 後続 | [PW24](PW24-wave24-p3-frontend-syntax-types-const-and-borrow-refinements.md) |
| 関連 | G39・PR44・A33 |
| 親 | [PW24](PW24-wave24-p3-frontend-syntax-types-const-and-borrow-refinements.md) |
| 状態 | done（2026-12-27、PW24） |
| 起票 | 2026-12-23（1 つの関数の文の数と種類を変えて測って見つけ、別の担当が最初から再現して確かめた。HEAD `53d32133`、`2026.12.22+stable.1`、macOS arm64、LLVM 23.1.8。修正は試していない） |
| 承認 | 不要（受理するプログラムも、生成するコードも変わらない） |
| 影響 | すべてのコマンドの所有権検査と、`build`・`run`・`test` のコード生成。文の多い 1 つの関数（トップレベルのスクリプトも 1 つの関数になる） |
| 主な影響ファイル | `src/ownership/checker_body.rs`（`eval_block`、`retain_live_loans`）, `src/llvm/emitter_expr.rs`（`try_defer_split_loop`） |
| 再現 | 「現状」を参照 |

## 現状

時間は CPU 時間（`user` と `sys` の和）です。ほかの処理が動いているマシンで 1 回ずつ測ったので、桁と増え方だけを見てください。

- 再現プログラム: 次のコマンドで `Main.tz` を作ります。最後の `4000` が文の数 n です。どの文も 1 つ前の値だけを読むので、同時に使われる値は 1 つです。

```sh
node -e '
const n = Number(process.argv[1]);
const lines = Array.from({ length: n }, (_, i) => `    let x${i + 1} = x${i} * 3 + ${i + 1}`);
console.log(`def chain :: i64 -> i64 = \\n ->
    let x0 = n
${lines.join("\n")}
    x${n}

def main :: unit -> i32 = \\() ->
    do! IO.puts (str (chain 1))
    0`);' 4000 > Main.tz
```

- 実際の結果: どれも正しく受理されます。`check` と `build --emit llvm -O0` の結果です。コード生成の列は、2 つの差から求めました。

| n | `check` の命令数 | `check` の時間 | コード生成の命令数 |
| --- | --- | --- | --- |
| 1,000 | 2.79 G | 0.29 秒 | 1.0 G |
| 2,000 | 9.59 G | 0.98 秒 | 2.2 G |
| 4,000 | 38.00 G | 3.82 秒 | 6.8 G |
| 4,000（50 文ずつ 80 個の関数に分ける） | 1.48 G | 0.21 秒 | – |

所有値では、もっと少ない文で遅くなります。`let s0 = str n` … の n 行と `t = t + s0.length` … の n 行を並べた関数の `check` は、n = 1,000 で 0.86 秒（7.92 G）、2,000 で 3.28 秒（31.09 G）です。

- 期待する結果と根拠: 同じ文を多くの関数に分けたときと同じく、ソースの大きさに比例するはずです。仕様は時間を約束していません。完了済みの G39 は、1 つのブロックに 10,000 個の `let` を並べると `tsuzuri check` が 10〜21 秒かかることを「機械が生成した大きなブロックだけの問題で、別に扱う」と記録していますが、扱うチケットはありません。
- 原因（行番号は HEAD `53d32133` のもの）:

### A. 所有権検査

`src/ownership/checker_body.rs` の `eval_block`（8100 行）は、`let` の束縛 1 つごとに、後の文が読むローカル変数の集合を 3 回作り直します。

| 行 | 集合 | 使い方 |
| --- | --- | --- |
| 8155 | `current` | 複合代入の 2 つの分岐だけが読む。ほかの束縛では使われない |
| 8202 | `after` | 初期化式の検査に渡す |
| 8286 | `keep` | 中身は `after` と同じ。`keep_for_drop` が、`Drop` のある型の値を足す |

元になる `future` は、まだ宣言されていないローカル変数も含むので、同時に生きている値が 1 つでも、集合の大きさは残りの文の数になります。`retain_live_loans`（1478 行）も、受け取った集合をもう 1 回複製し、すべてのローカル変数を 2 回走査します。

### B. コード生成

`src/llvm/emitter_expr.rs` の `try_defer_split_loop`（9974 行）は、`String.split` の結果をすぐ `for` で読む形を見つける処理です。`bind_with_next` が、不変の束縛のすべてについて呼びます（1490 行）。
この関数は、先に `count_local_mentions`（9992 行）で後ろの文を全部走査し、その後で、初期化式が `String.split` かどうかを `extract_std_string_split`（9995 行）で調べます。`String.split` でない束縛でも、残りの文の数だけ時間がかかります。

- 見つけ方: 8 種類の文を並べて、数を変えて測りました。原因はソースで直接確かめられるので、付録はありません。

## 進め方

1. **A**: `eval_block` は、ループの前に `after`（`live` と `future` のキーの和）を 1 回だけ作り、使う回数が 0 になって `future` から消したローカル変数を、`live` になければ `after` からも消します。
   - `current` は作りません。複合代入の 2 つの分岐には、更新する前の `after` をそのまま渡します。更新した後に渡すと、右辺が読むローカル変数の借用が早く終わります。
   - `keep` は、`keep_for_drop` が最初に呼ぶ `dropped_later_except`（9426 行）の答えが空なら作らず、`after` を `retain_live_loans` に渡します。空でないときだけ、`after` を複製して値を足します。`module.user_drops` が空かどうかだけで分けると、`Drop` のある型を 1 つ使うプログラムで、束縛ごとの複製が残ります。
2. **A**: `retain_live_loans` は、`live` を複製せず、借用の根から足すローカル変数だけを別の集合に持ちます。先に、`live` になく、借用（`loans` か `through`）を持つローカル変数があるかを調べ、なければ何もせずに返ります。消す借用がないので、結果は同じです。
3. **B**: `try_defer_split_loop` で、`extract_std_string_split(init)?` を `count_local_mentions` の前へ動かします。どちらも状態を変えず、失敗したときに `None` を返すだけなので、結果は同じです。
4. 手順 2 の後も、ローカル変数の表を束縛ごとに 1 回走査するので、増え方は完全な比例にはなりません。残る時間は、集合の複製より小さいはずです【推定】。4,000 文で受け入れ条件を満たさないときは、借用を持つローカル変数の集合を `State` に持ちます。
5. 正しさは既存のテストで確かめます。動作は変わらないので、仕様・アーキテクチャの文書・`tsuzuri-docs` は変えません。

## 受け入れ条件

- [x] n = 4,000 の `tsuzuri check` の命令数が、n = 2,000 のときの 2.5 倍以内で、今の 38.00 G の 4 分の 1 以下である（手元で測る。CI の合否にはしない）。
- [x] 所有値の形（`str n` の行と `t = t + s0.length` の行）の n = 2,000 の `check` の命令数が、今の 31.09 G の半分以下である（同じく手元で測る）。
- [x] n = 4,000 の `build --emit llvm -O0` と `check` の命令数の差が、n = 2,000 のときの 2.5 倍以内である（同じく手元で測る）。
- [x] `examples/` と `benchmarks/` の `Main.tz` の `--emit llvm -O3` の出力が、修正の前後で 1 バイトも変わらない（`String.split` のループの変換が残ることも、これで確かめる）。
- [x] `cargo nextest run --locked --test suite_ownership --test suite_types --test suite_codegen --test suite_stdlib` が、診断の位置を変えずに通る。

## 対象外

- `if` や `match` の分岐ごとに、検査の状態（`State`）を丸ごと複製する時間。
- LLVM の時間。所有値の条件付きのムーブが 700 個ある関数では、`-O0` のビルドが 1.29 秒、既定のビルドが 8.58 秒で、差の大部分は Clang の中です。`eval_block` とは別の原因なので、ここでは扱いません。400 個の関数の `u*.ll` を Clang 23.1.8 の `-ftime-report` で測ると、LLVM の `JumpThreadingPass`（`-flto=thin` の 2.3 秒のうち 1.9 秒）と、機械語の生成の `Register Coalescer`（1.5 秒）が大半でした。関数の終わりまで持ち続ける配列が数百個ある関数でだけ起き、生成する IR の大きさは文の数に比例します。
- 同じ場所の借用が増えること（PR87）。

## 実装と検証（2026-12-27）

- 実装:
  - `src/ownership/checker_body.rs`: `eval_block` で `after` をループ前に 1 回だけ構築し（スコープ内の `self.state.locals` にある変数のみ保持し、束縛時に `local.id` を追加、参照回数 0 で削除、`killed_after` は反復中のみ一時退避）、複合代入分岐以外の `current` 構築を廃止した。`retain_after_part` と `keep_for_drop_from` により `dropped_later_except` が空のときは `after` を複製せず `retain_live_loans` を直接呼ぶようにした。
  - `src/ownership.rs`・`src/ownership/checker_body.rs`: `State.locals` を `LocalsMap` にして借用状態を持つローカル ID の保守的上界集合 `loaned` を自動追跡し、`retain_live_loans` と `active` が非借用ローカルを走査しないようにした（進め方 2・4）。
  - `src/llvm/emitter_expr.rs`: `try_defer_split_loop` で `extract_std_string_split(init)?` を `count_local_mentions` の前へ移動した（進め方 3）。
- 性能測定（macOS arm64、`target/debug/tsuzuri`、`opt-level = 1`、`/usr/bin/time -l` の `user + sys` と `instructions retired`）:

| ワークロード | 修正前（命令数 / CPU 時間） | 修正後（命令数 / CPU 時間） | 倍率 / 改善 |
| --- | --- | --- | --- |
| `check chain_1000` | 14.54 G / 0.89 s | 0.57 G / 0.05 s | 25.4× 削減 |
| `check chain_2000` | 52.26 G / 3.00 s | 0.72 G / 0.05 s | 72.4× 削減 |
| `check chain_4000` | 214.67 G / 11.55 s | 1.04 G / 0.07 s | 206.5× 削減（4000/2000 = 1.44×） |
| `build --no-cache --emit llvm -O0 chain_1000` | 8.55 G / 0.60 s | 1.83 G / 0.18 s | 4.7× 削減 |
| `build --no-cache --emit llvm -O0 chain_2000` | 29.84 G / 1.80 s | 2.10 G / 0.20 s | 14.2× 削減 |
| `build --no-cache --emit llvm -O0 chain_4000` | 117.93 G / 6.35 s | 2.67 G / 0.24 s | 44.2× 削減（4000/2000 = 1.27×、build-check 差 1.37 G → 1.63 G = 1.19×） |
| `check owned_1000` | 56.73 G / 2.92 s | 3.53 G / 0.19 s | 16.1× 削減 |
| `check owned_2000` | 235.82 G / 12.72 s | 12.16 G / 0.61 s | 19.4× 削減 |

- 生成 IR の一致検証:
  - `chain_1000`・`chain_2000`・`chain_4000` の `--emit llvm -O0` 出力: 修正前後で `diff -u` 0 バイト差分。
  - `examples/`・`benchmarks/` 配下の全 62 件の `Main.tz`（診断エラー用の 7 件を除く 55 件が IR 出力）の `--emit llvm -O3` SHA-256: 修正前後で完全一致。
- 検証コマンドと結果:
  - `cargo fmt --all -- --check`: 成功
  - `cargo clippy --workspace --lib --bins -- -D warnings`: 成功
  - `cargo nextest run --locked --test suite_ownership --test suite_types --test suite_codegen --test suite_stdlib`: 1950 passed, 1 skipped, 2 failed（失敗した `fixed_arrays::pb46_fixed_array_init_e2e_boundaries_drops_coverage_and_fast_backend` と `monoid::law_tests_pass_at_o0_and_o3` は `git stash` で PR92 適用前の HEAD でも同一エラーで再現する既存失敗であることを確認済み。`suite_ownership` 520/520・`suite_codegen` 全件通過）
- 変更したファイル:
  - `src/ownership.rs`
  - `src/ownership/checker_body.rs`
  - `src/llvm/emitter_expr.rs`
  - `_perfs/_completed/PR92-quadratic-in-statements.md`

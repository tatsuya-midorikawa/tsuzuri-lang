# PS03: 最終使用所有配列の先頭分解パターン `[v, ..rest]` のゼロコピーオフセット転送

| 項目 | 内容 |
| --- | --- |
| ID | PS03 |
| 分類 | 実行速度（所有配列パターンマッチの $O(N)$ 再確保・コピー除去と $O(N^2)$ 再帰の $O(N)$ 化） |
| 優先度 | P0（所有配列を `match xs with | [v, ..rest] -> loop rest` で走査する再帰が毎回 `len - 1` の新規配列を確保・コピーして $\Theta(N^2)$ になっている罠を解消する） |
| 規模 | M |
| 依存 | – |
| 後続 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md)（FP-A07）・[PR68](PR68-owned-list-cons-pattern-tail-consumes-at-last-use.md)・[PS02](PS02-trmc-associative-accumulator-and-borrowed-list-view-tail-loops.md)・[GE20](../../_features/_completed/GE20-quadratic-accumulation-warnings-and-fp-perf-guides.md) |
| 親 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-A07 |
| 状態 | done |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | **要承認（委任済み）: D9**。`ref [T]` の仮引数を配列パターンで分解した残りを渡す自己末尾呼び出しは、言語仕様がループへ変換しないとしていた形で、規則 6 の対象に加わってループになる。ループになった関数では、ローカルの `Drop` が「呼び出しから戻った後」ではなく「次の反復へ進む前」に実行される（[PS02](PS02-trmc-associative-accumulator-and-borrowed-list-view-tail-loops.md) の D11 と同じ変更）。所有配列の一部を渡す形（規則 8）は承認不要（変更前から自己末尾ループで、解放の時点を変えない。自己末尾ループでの複写の省略と、フレームが配列全体を所有するスロットによる内部最適化） |
| 主な影響ファイル | `src/self_tail.rs`, `src/llvm/emitter_expr.rs`, `src/llvm.rs`, `tests/tail_recursion.rs`（`suite_codegen`）, `tests/ownership.rs`（`suite_ownership`） |

## 実装者向け早見

- 配列パターンの残り `..rest` は、A44 から確保なしの共有スライス `ref [T]` です。所有配列の再帰走査が $\Theta(N^2)$ になる原因は残りの束縛ではなく、`rest` を `own [T]` の仮引数へ渡す位置で行われる暗黙の複写（`deref rest` と同じ）です。この複写は自己呼び出しごとに `len - 1` 要素を確保してコピーします（FP-A07）。
- 自己末尾呼び出しが、仮引数の配列の一部（配列パターンの残り、`ref xs[a..b]` のスライス）を同じ仮引数へ渡すとき、複写せずにその部分をその場で次の反復へ渡します。配列全体はフレームの別スロットが所有し、関数の出口で元の確保の先頭を 1 回だけ解放します。
- 要素が Copy でない配列（`[string]` など）では、`rest` を `own [T]` の仮引数へ渡す式そのものが `E1012` になります。そのため、このチケットの対象は Copy 要素の配列です。

## 目的

1. `def sum (xs: own [i64]) = match xs with | [] -> 0 | [v, ..rest] -> v + sum rest`（およびアキュムレータ付き末尾再帰）の計算量を $\Theta(N^2)$（$N$ 回のヒープ確保）から $\Theta(N)$（確保 0 回）へ改善する。
2. （対象外へ変更）非 Copy 要素の所有配列の先頭分解は、現行の言語仕様では書けない。`[s, ..rest] -> f rest` は `E1012`（参照から非 Copy の値をムーブできない）になる。所有配列から先頭要素をムーブで取り出して残りを所有したまま渡す構文は言語仕様の追加であり、後続の課題として「残る課題」に記録した。

## 現状と計測

- 起票時の本文は「`rest` の型が所有配列 `[T]` で、束縛のたびに新規バッファへコピーする」としていたが、実装は異なる。`src/control.rs` の `PatternKind::ArrayRest` は `rest` を `TypedExprKind::Slice`（型は `ref [T]`）として束縛し、確保しない（A44）。確保は、`rest` を `own [T]` の仮引数へ渡す `Dereference` を `FunctionEmitter::clone_value` が複写するときに起きる。
- `ref [i64]` の仮引数を `[v, ..rest] -> f rest (acc + v)` で走査する再帰は、変更前は `-O0` でループにならず、要素数 1,000,000 でスタックを使い切った（規則 6 がパターンの束縛をたどらなかったため）。
- 変更前後の数値は「実装と検証」の計測に記載した。

## 変えてはいけない意味

- `@tz.free`／`@tz.realloc` には必ず**元の確保先頭ポインタ（base pointer）**を渡すこと（オフセットを進めた内部ポインタを `@tz.free` に渡すと即座にヒープ破壊になる）。
- 仮引数の配列をムーブする関数、配列全体を借用する関数、ラムダが捕捉する関数では、仮引数の値が確保の先頭を指す前提を保つこと（これらの関数は従来どおり複写する）。
- `rest` を別の関数の `own [T]` 仮引数や戻り値・データ構造へ渡す経路では、配列の表現 `{ ptr, len }` の単一コントラクトを壊さないため、従来どおり必要な長さの配列を複写すること。
- トラップはデストラクタを実行しない（既存の規則）。途中のトラップに解放ガードは置かない。

## 進め方

### Phase 1: 自己末尾再帰における所有配列 `[v, ..rest]`／`[..init, v]` のインプレースオフセットループ化
- `src/self_tail.rs` で、不変の所有配列仮引数（要素はデストラクタなし）を関数本体がその場の読み取りだけに使うことを判定し、同じ仮引数の配列の一部を渡す自己末尾呼び出しを `ParamPass::ArrayView`（規則 8）に分類する。
- `src/llvm/emitter_expr.rs` で、該当する仮引数に「反復が読む部分」と「配列全体」の 2 つのスロットを割り当て、ジャンプでは部分を複写せずに渡す。配列全体は、関数の出口と、別の配列を渡すジャンプで解放する。

### Phase 2: 関数内ローカル消費の `rest` スライス
- `rest` を関数内で読み取り専用に使う場合と、さらに分解する場合は、A44 の時点で確保がない（`rest` が共有スライスであるため）。この性質を IR と確保数のテストで固定する。
- 残りをさらに分解した残り（`[a, ..rest]` の `rest` を `[b, ..more]` で分解した `more`）を自己呼び出しへ渡す形も、`Aliases` でたどって Phase 1 の規則に含める。
- `ref [T]` の仮引数を分解した残りを渡す自己末尾呼び出しを、規則 6（切り直したビュー）に含めてループにする。

## テスト計画

- `cargo nextest run --locked --test suite_ownership --test suite_codegen`
- `node tests/allocator.mjs target/debug/tsuzuri`

## 受け入れ条件

- [x] 要素数 $50,000$ の所有配列 `[i64]` を `[v, ..rest]` 末尾再帰で走査した際、追加のヒープ確保回数が **0 回**になり線形時間で完了する（`tests/tail_recursion.rs` の `ps03_parts_of_an_owned_array_run_in_place_and_free_the_array_once`。ネイティブと wasm32 の `-O0`・`-O3` で `Alloc` の確保数 0・解放数 1 を検査し、要素数 1,000,000 の走査も実行する）。
- [ ] `[String]` の所有配列での同じ走査。**対象外**: `[s, ..rest] -> f rest` は `E1012` で、この走査は現行の言語仕様では書けない（`ps03_parts_of_an_owned_array_pass_on_without_a_copy_and_other_uses_copy` が `E1012` を検査する）。
- [ ] 非 `Copy` 要素（`[String]`）の走査途中で意図的にトラップさせたテスト。**対象外**: 上と同じ理由で対象のプログラムが存在しない。Copy 要素の配列では、途中の `return`・検索の成功・配列の差し替えの各出口で配列全体が 1 回だけ解放されることを検査した（同じテストの `every exit frees the whole array once`、`tests/ownership.rs` の `ps03_array_parts_keep_one_owner_beside_round_locals_and_replaced_arrays`）。

## 設計判断

- **D1（複写を省く位置は自己末尾呼び出しの実引数だけ）**: `rest` は共有スライスのままにし、言語上の型と借用検査を変えない。省くのは、同じ仮引数へ渡す `Dereference`（暗黙または `deref`）の複写だけである。別の関数へ渡す複写、ローカル変数へ束縛する複写（`let ys = deref rest`）は変えない。
- **D2（配列全体の所有はフレームの別スロット）**: 仮引数のスロットは反復が読む部分 `{ ptr + offset, len }` を保持し、所有しない（`unowned_slots`）。エントリーブロックが受け取った `{ ptr, len }` を別のスロットへ保存し、仮引数のローカルの所有スロットとして登録する。解放は既存の経路（`drop_all`・`drop_on_jump`・早期 `return`）がこのスロットを通じて行うので、`drop_slot` と解放計画（`llvm_drop_plan.rs`）は変更していない。
- **D3（対象の仮引数は「その場の読み取りだけ」）**: 仮引数と、それを対象にした `match` の対象ローカルの出現が、添字・`length`・スライスの配列か `match` の対象式だけである関数に限る。ムーブ、配列全体の借用、ラムダの捕捉、可変仮引数は対象外で、従来どおり複写する。これにより、部分を指す値が解放関数や別の所有者へ渡ることがない。
- **D4（同じ仮引数の配列の一部だけ）**: 別の仮引数の配列の一部を渡す呼び出し（2 つの配列を入れ替えながら進む再帰）は複写する。配列全体のスロットを仮引数ごとに 1 つに保つためである。
- **D5（別の配列を渡すジャンプ）**: 対象の仮引数へ新しい配列を渡すジャンプは、通常どおり配列全体を解放し、解放の後に新しい配列を配列全体のスロットへ書く。
- **D6（要素はデストラクタなしに限る）**: 言語が複写を許すのは Copy 要素だけで、そのうち解放が必要な要素（入れ子の配列など）は複写が深い複写になる。部分を渡すと要素の所有が二重になるため、対象は要素にデストラクタがない配列に限った。
- **D7（借用配列の残りは規則 6）**: `ref [T]` の仮引数の残りは呼び出し元が貸した配列の一部なので、既存の規則 6 と同じ扱いでループにできる。`is_resliced_shared_view` が `Aliases` でパターンの束縛をたどるようにした。
- **D8（診断は変えない）**: `W1006`（`--warn implicit-copy`）と `@no_copy`・`@no_alloc`（`E1031`）は、この位置を引き続き複写として数える。ワーカーが仮引数を呼び出し元から借りる特殊化など、コード生成がループにしない構成では複写が残り、検査（`copies::sites`）はコード生成より前にこの位置を数えるためである。
- **D9（要承認・委任済み: 借用配列の残りを渡すループの解放の時点は、既存の自己末尾ループと同じにする）**: D7 で規則 6 の対象に加えた形（`ref [T]` の仮引数を `[v, ..rest]`・`[..init, v]`・`[a, ..mid, b]` で分解し、残りを渡す自己末尾呼び出し）は、変更前は通常の呼び出しで、ローカル値は呼び出しから戻った後に解放されていた。ループになると、次の反復へ進む前に解放される。`let held = token log v` を持つ関数を `[1, 2, 3]` に適用したときの `Drop` の実行順は、`[v, ..rest]` の形で変更前が 3・2・1、変更後が 1・2・3、`[..init, v]` の形で変更前が 1・2・3、変更後が 3・2・1 である。扱いと理由は [PS02](PS02-trmc-associative-accumulator-and-borrowed-list-view-tail-loops.md) の D11 と同じで、プログラムが扱う値による条件を付けずにループにする。所有配列の仮引数（規則 8）の自己末尾呼び出しは変更前からループなので、解放の時点は変わらない（`[v, ..rest]` の形で、変更前後とも 1・2・3）。

## 実装と検証（2026-12-31）

### 実装

- **Phase 1**: `src/self_tail.rs` に `ParamPass::ArrayView`（規則 8）、`arrays_read_in_place`・`reads_in_place`（その場の読み取りの判定）、`is_array_part`（実引数が同じ仮引数の配列の一部であることの判定）を追加し、`Plan::passes_list_view` を、渡し方を引数に取る `Plan::passes` へ置き換えた。`src/llvm/emitter_expr.rs` の `bind_array_view` が 2 つのスロットを割り当て、`emit_self_tail_jump` が部分を複写なしで渡す。`src/llvm.rs` に `FunctionEmitter::array_bases` を追加した。
- **Phase 2**: `is_array_part` と `is_resliced_shared_view` が `Aliases` で配列パターンの束縛をたどる。`rest` の読み取りとさらなる分解に確保がないことは、IR と確保数のテストで固定した。
- **文書**: `docs/language/06-numerics-recursion-abi.md`（「所有配列の一部を渡す自己末尾呼び出し」と、切り直したビューの項目）、`docs/architecture/05-llvm-wasm-and-abi.md`（規則 ⑦）。
- **チケット本文の訂正**: (1) `rest` が所有配列として複写されるとしていた前提を、共有スライスの束縛と自己呼び出しの実引数での複写へ書き直した。(2) 非 Copy 要素の目的と受け入れ条件を、`E1012` を理由に対象外へ変更した。(3) Phase 2 を、既に成り立っている性質の固定と、入れ子の残り・借用配列の残りの追加へ書き直した。(4) 主な影響ファイルを実際の変更に合わせた（`src/llvm_control.rs`・`src/llvm_drop_plan.rs` は変更していない）。

### 検証

- `cargo fmt --all -- --check`、`cargo clippy --workspace --lib --bins -- -D warnings`: 警告なし。
- `cargo nextest run --locked --test suite_ownership --test suite_codegen`: 902 件を実行し、すべて合格した。
- `node tests/allocator.mjs target/debug/tsuzuri`: 合格（`allocator: ok`）。
- 追加したテスト: `tests/tail_recursion.rs` の `ps03_parts_of_an_owned_array_pass_on_without_a_copy_and_other_uses_copy`（複写しない 7 つの形、別の配列を渡すジャンプ、複写を保つ 5 つの形、`[string]` の `E1012`、`ref [T]` の残りのループと可変仮引数の非変換の IR）、`ps03_parts_of_an_owned_array_run_in_place_and_free_the_array_once`（ネイティブと wasm32 の `-O0`・`-O3`。要素数 50,000 で確保 0 回、空・1 要素・奇数長の境界、途中の出口での解放 1 回、配列の差し替え、要素数 1,000,000 の走査、複写を保つ形の確保と解放の一致）。`tests/ownership.rs` の `ps03_array_parts_keep_one_owner_beside_round_locals_and_replaced_arrays`（反復ごとの `string` の解放、2 つの配列仮引数、差し替えた配列の解放）。期待値は、定義から閉じた式または Python で独立に計算した。
- 解放の時点（D9）: `tests/tail_recursion.rs` の `ps03_rests_of_a_lent_array_drop_the_values_of_a_round_before_the_next_round` が、`ref [T]` の残りを渡す 2 つの形（`[v, ..rest]`・`[..init, v]`）と所有配列の形の `Drop` の実行順を、ネイティブと wasm32 の `-O0`・`-O3` で検査する（3 つの関数がループであることは IR で検査する）。変更前の `main`（`bc6d547fc` 相当）のコンパイラで同じ関数を実行した結果は、順に 3・2・1、1・2・3、1・2・3 だった。
- 作業用プログラム（上記の形を `--allocator counting` で実行）の結果と確保数が、`-O0`・`-O3`、`TSUZURI_DROP_PLAN=audit`・`off`、`TSUZURI_RANGE_FLAGS=audit`、`-g` で一致した。

### 計測

条件: macOS arm64、命令数（`/usr/bin/time -l` の instructions retired）、各 3 回の中央値。基準は変更前の `origin/main`（`bc6d547fc`）の dev コンパイラ、変更後はこのチケットの dev コンパイラで、どちらも同じソースを `tsuzuri build` で実行形式にした。計測中は他レーンのビルドが同じマシンで動いていた（命令数は負荷の影響を受けにくい）。

`[v, ..rest] -> walk rest (acc + v)`（`own [i64]`、`Array.init n` の生成と結果の表示を含むプログラム全体）:

| 要素数 | 変更前 `-O0` | 変更後 `-O0` | 変更前 `-O3` | 変更後 `-O3` | `for` ループ `-O3`（変更後） |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 25,000 | 520.76 M | 13.14 M | 518.38 M | 11.83 M | 12.09 M |
| 50,000 | 1,971.25 M | 14.74 M | 1,966.95 M | 11.91 M | 12.02 M |
| 100,000 | 7,684.67 M | 17.73 M | 7,675.30 M | 12.16 M | 12.40 M |

- 変更前は要素数が 2 倍になるごとに命令数が約 3.8〜3.9 倍になる（$\Theta(N^2)$）。変更後は要素数に比例し、1 要素あたりの増分は `-O0` で約 61 命令、`-O3` で約 4.4 命令である（`for` ループは `-O3` で約 4.1 命令）。
- 要素数 100,000 の `-O3` では 7,675.30 M から 12.16 M になった（プログラム全体で約 631 分の 1）。
- `[..init, v] -> walk init (acc + v)` も同じ傾向である（要素数 100,000: `-O0` 7,702.57 M → 18.83 M、`-O3` 7,684.06 M → 12.31 M）。

確保数（`--allocator counting`、`-O0` と `-O3` で同じ値）: 要素数 50,000 の `[i64]` を 7 種類の形（先頭・末尾・両端・入れ子・スライス・非末尾・検索）で走査し、配列を 100 回差し替える再帰を 1 回実行するプログラムで、変更前は 305,935 回、変更後は 108 回（走査する配列 8 個と差し替えの 100 個）だった。`TSUZURI_DROP_PLAN=audit`・`off`、`TSUZURI_RANGE_FLAGS=audit`、`-g` でも同じ結果である。

`ref [i64]` の仮引数を `[v, ..rest] -> f rest (acc + v)` で走査する再帰（要素数 1,000,000、`-O0`）: 変更前はスタックを使い切ってトラップし、変更後は完走する（結果 499999500000）。

### 残る課題（起票候補）

- **非 Copy 要素の所有配列の分解**: `[s, ..rest]` で先頭要素をムーブし、残りを所有したまま渡す構文（所有の `..rest`、または所有スライス型）は言語仕様の追加になる。追加する場合は、ムーブ済みの範囲と未消費の範囲を区別して解放する必要がある。
- **`W1006`・`E1031` の精度**: 規則 8 で省かれる複写を `copies::sites` から外すには、コード生成がループにしない構成（借用ワーカー）を検査の時点で判定する必要がある。
- **ローカル変数への読み取り専用の複写**: `let ys = deref rest` は明示の複写として 1 回確保する。`ys` をその場の読み取りだけに使う場合にビューへ置き換える最適化は、このチケットでは扱っていない。

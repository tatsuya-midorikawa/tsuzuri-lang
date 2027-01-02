# PS35: ガード付きアームを持つ `match` を対象式の各分岐へ移す簡約（`src/llvm_simplify.rs` の Rule H の拡張）

| 項目 | 内容 |
| --- | --- |
| ID | PS35 |
| 分類 | 実行速度（型付き AST の簡約パス `src/llvm_simplify.rs`。`Maybe`／`Result` を返す小さなヘルパの結果をガード付きの `match` で受ける関数が対象） |
| 優先度 | P1（FP 版 `deflate/default` と手続き型版の差 `6.9 M` サイクルのうち `4.4 M`（64%）の原因で、FP ソースを変えずに手続き型比 `1.24×` から `1.09×` へ縮まることを、ソース上の等価な書き換えで実測済み） |
| 規模 | M |
| 依存 | [PR70](_completed/PR70-typed-ir-simplifier-inlining-and-case-of-known-constructor.md) |
| 後続 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 関連 | [PB57](_completed/PB57-last-uses-instance-id-for-trap-info-debug-and-overflow-fusion.md)・[PS22](_completed/PS22-decision-tree-switch-lowering-and-last-use-payload-list-tail-moves.md)・[PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) |
| 親 | [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) |
| 状態 | todo |
| 起票 | 2027-01-02（`benchmarks/algorithm/deflate` の FP 版 `walk_chain` の命令単位プロファイルと、ソース上の書き換え 5 種類の計測から起票。`tsuzuri 2027.1.1+stable.4`） |
| 承認 | 不要（評価順序、ガードの評価回数、ドロップ順序、トラップ位置を変えない内部の簡約） |
| 主な影響ファイル | `src/llvm_simplify.rs`, `tests/simplify.rs` |

## 実装者向け早見

- 簡約パスの Rule H（`try_rule_h`）は、`match` の対象式が `if` または `match` で、その各分岐の末尾がコンストラクタ式のとき、外側の `match` を各末尾へ移します。移した先では Rule G が `match` を消去するため、`Maybe` や `Result` を返す小さなヘルパの結果は、共用体の値として組み立てられずに直接の分岐へ変換されます。
- 現在の Rule H は、外側の `match` にガード付きの分岐（アーム）が 1 つでもあると適用されません。`is_simple_union_arm`（`src/llvm_simplify.rs:6652`）が `arm.guard.is_none()` を条件にしているためです。適用されないと共用体の値が残り、LLVM はそのタグとペイロードを条件選択命令（arm64 では `csel`・`ccmp`）の連鎖で計算します。
- 本チケットは Rule H をガード付きアームへ拡張します。コンストラクタ式 `C e` で終わる末尾には、`C` に一致するアームを宣言順に並べた `if ガード then 本体 else 次のアーム` を置きます。
- 計測で確認した例は `benchmarks/algorithm/deflate/tsuzuri_fp/Deflate.tz` の `walk_chain` です。拡張後の Rule H が生成する形へ手で書き換えると、`deflate/default` は 1 反復あたり `35.4 M` サイクルから `31.0 M` サイクルになりました（[現状と計測](#現状と計測)）。

## 目的

1. ガード付きアームで結果を受ける書き方でも、`Maybe`／`Result` を返す小さなヘルパの呼び出しが、ガードなしの書き方と同じ分岐のコードになるようにする。
2. FP 版 `deflate/default` の候補チェーン走査ループから、次の候補位置を求める条件選択命令の連鎖をなくす。FP ソースは変更しない。

## 着手条件と停止条件

- **着手条件**: 先行チケットの完了を待たずに着手できる。[PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) より先に実施する（D1）。
- **停止条件**:
  - **S1**: ガードの評価回数、ガードと本体の評価順序、ドロップの回数と順序、トラップの発生位置のいずれかが、変更前と 1 ケースでも異なる場合はマージしない。
  - **S2**: `benchmarks/styles`・`benchmarks/apps` または手続き型版のアルゴリズムベンチマークで、計測のばらつきを超える速度低下が出た場合、または `benchmarks/run-build.mjs` で計測したビルド時間がばらつきを超えて増えた場合は、ノード数の上限を見直してから再計測する。

## 現状と計測

### 対象のコード

`walk_chain`（`benchmarks/algorithm/deflate/tsuzuri_fp/Deflate.tz:578-601`）は、ハッシュチェーンの次の候補位置を `resolve_cand`（同 `503-507`）で求め、その結果をガード付きアームで受けます。

```text
private pure def resolve_cand :: own i64 -> own i64 -> Maybe<i64> = \pos low ->
    let cand = (pos & (~~~ 0x7fff)) | low
    if cand < pos then Maybe.Some cand
    elif cand >= 0x8000 && pos >= 0x8000 then Maybe.Some (cand - 0x8000)
    else Maybe.None

// walk_chain の末尾
match resolve_cand cand (next_low as i64) with
| Maybe.Some prev_cand when prev_cand != cand ->
    walk_chain src pos limit max_l head4 prev max_chain nice_len (step + 1) prev_cand bl be bd
| _ ->
    if bd > 0 then Maybe.Some (bl, bd) else Maybe.None
```

`walk_chain` は FP 版 `deflate/default` のサンプルの 68.6% を占めます。手続き型版は同じ計算を `while` ループの中の `if` で書いています（`benchmarks/algorithm/deflate/tsuzuri/Deflate.tz:501-535`）。

### 生成コード

候補 1 個を調べて次の候補へ進む経路（先頭 2 バイトが一致しない場合）の arm64 の命令数は、FP 版が 29、手続き型版が 21 です。FP 版では `prev` 表から読んだ値が、次の候補位置になるまでに `csel` を 2 回通ります。

```text
; FP 版（現状）: prev の読み込みから次の反復まで
ldrh  w9, [x6, x9, lsl #1]      ; next_low = prev[cand & 0x7fff]
cmp   x9, x24
b.eq  <終了>
and   x26, x13, #0xffffffffffff8000
orr   x9, x26, x9
sub   x26, x9, #0x8, lsl #12
cmp   x13, #0x8, lsl #12
csel  x26, x26, xzr, ge
cmp   x9, x13
csel  x9, x9, x26, lt           ; 次の候補位置を条件選択で決める
ccmp  x13, x25, #0x0, ge        ; deflate/default の全サンプルの 17.6% がこの命令
ccmp  x9, x13, #0x4, gt
b.eq  <終了>

; 拡張後の Rule H が生成する形へ書き換えた版（df-fp-guardtails）
ldrh  w9, [x6, x9, lsl #1]
cmp   x9, x24
b.eq  <終了>
and   x25, x14, #0xffffffffffff8000
orr   x9, x25, x9
cmp   x9, x14
b.lt  <次の反復>                ; 通常の経路。次の候補位置は orr の結果をそのまま使う
cmp   x14, #0x8, lsl #12
b.lt  <終了>
sub   x9, x9, #0x8, lsl #12
cmp   x9, x14                   ; ガード prev_cand != cand の比較は、この分岐にだけ残る
b.eq  <終了>
```

書き換えた版の同じ経路は 23 命令で、次の候補位置の計算に `csel`・`ccmp` はありません。

### 計測値

計測条件は [PW41](PW41-wave41-fp-algorithm-parity-bulk-collections-unpacking-and-pure-scanners.md) の「試作計測」の節と同じです（Apple M1 Max、`-O3 --cpu generic --no-kg`、`deflate/default` の 1 反復あたり、5 回の中央値と［最小..最大］）。基準の 2 行は 4 回の計測での中央値の範囲です。

| バイナリ | 変更内容 | 命令数（M） | サイクル数（M） | 手続き型比 |
| --- | --- | ---: | ---: | ---: |
| 手続き型版 | – | 83.1 | 28.51〜28.56 | 1.000× |
| FP 版（現状） | – | 113.4 | 35.38〜35.49 | 1.240〜1.243× |
| `df-fp-guardtails` | 拡張後の Rule H が生成する形（ガードの比較を各末尾に残す）へ書き換え | 101.2 | 30.99 ［30.76..31.14］ | 1.086× |
| `df-fp-noguard` | ガード `when prev_cand != cand` だけを削除（現在の Rule H が適用される） | 101.0 | 31.02 ［31.00..31.07］ | 1.088× |
| `df-fp-branchcand` | `resolve_cand` を使わず、分岐ごとに末尾呼び出しを書く | 101.0 | 31.10 ［31.06..31.13］ | 1.089× |
| `df-fp-likelycand` | `resolve_cand` の最初の条件に `Bool.likely` を付けるだけ | 117.3 | 35.73 ［35.44..35.76］ | 1.251× |
| `df-fp-hints-ai-walk2` | `@inline(always)` と `prev` の長さの `assert` を付けたソース（35.39 M）を基準に、`walk_chain` を LLVM IR 上で `alwaysinline` にして呼び出し元へ展開 | 112.7 | 35.39 ［35.36..36.25］ | 1.239× |

- ガードを削除するだけで速度が変わるため、原因は Rule H がガード付きアームを対象外にしていることです。`df-fp-guardtails` は、この箇所に拡張後の Rule H を適用した結果と同じ形です。
- 分岐予測のヒント（`Bool.likely`）と、`walk_chain` の呼び出し元へのインライン展開は、どちらも効果がありませんでした。13 引数の関数呼び出しは原因ではありません。

## 変えてはいけない意味

1. **ガードの評価**: ガードは、パターンが一致して束縛が済んだ後に、そのアームにつき最大 1 回だけ評価される。ガードが偽のときは、後続のアームを宣言順に試す。
2. **対象式の評価**: 対象式は 1 回だけ評価される。対象式の中の束縛、副作用、トラップの順序は変えない。
3. **ドロップ**: ドロップが必要な束縛を持つ対象式やアーム、文の終わりまで生存する一時借用を持つ式は、現在の Rule H と同じく対象外にする（`inspect_rule_h_tails` と `lends_temporary` の条件を緩めない）。
4. **複製した本体の位置情報**: 2 回以上使うアーム本体とガード式は、既存の `remap_outer_match` を通して複製する。トラップ位置、デバッグ位置、カバレッジカウンタ、オーバーフロー検査の位置は `PB57` のインスタンス ID の規約に従う。
5. **コードサイズの上限**: 複製するアーム本体とガード式のノード数は、`DUPLICATE_ARM_NODES`（32）、`LOOP_DUPLICATE_ARM_NODES`（96）、関数ごとの追加ノード予算の範囲に収める。`-Os`／`-Oz` での扱い（`Effort::Size`）は変えない。

## 設計

対象にする `match` の条件は次のとおりです。

- 外側の全アームが、選択肢が 1 つで、パターンの検査がタグの比較だけである（現在の `is_simple_union_arm` からガードの条件だけを除いた形）。
- 対象式の各コンストラクタについて、一致するアームを宣言順にたどると、ガードなしのアームで終わる。
- ガード式が、ドロップの必要な一時値と文の終わりまで生存する一時借用を作らない。

末尾の式ごとの変換は次のとおりです。

| 末尾の式 | 置き換える式 |
| --- | --- |
| コンストラクタ式 `C e` | `C` に一致するアームを宣言順に並べる。ガード付きアームは `if ガード then 本体 else 次のアーム`、ガードなしのアームは本体で打ち切る。パターンの束縛はガードより前に置く |
| それ以外の式（現在と同じく 1 個まで） | 外側の `match` を元の形のまま置く |

先頭の例は次の形になります。LLVM は `raw < cand` の分岐の中で `raw != cand` を定数へ畳み込みます。

```text
let raw = (cand & (~~~ 0x7fff)) | (next_low as i64)
if raw < cand then
    if raw != cand then walk_chain ... (step + 1) raw bl be bd
    else <2 番目のアームの本体>
elif raw >= 0x8000 && cand >= 0x8000 then
    let wrapped = raw - 0x8000
    if wrapped != cand then walk_chain ... (step + 1) wrapped bl be bd
    else <2 番目のアームの本体>
else <2 番目のアームの本体>
```

追加ノード数は、各アーム本体と各ガード式について「使う回数 − 1」回分を数えます。上の例では、1 番目のアームの本体とガードが 2 回、2 番目のアームの本体が 3 回使われます。

`select_simple_union_arm` は Rule G（対象式が既知のコンストラクタのときの消去）からも呼ばれます。Rule G がガード付きアームを扱えるようにするかどうかは、Rule H の実装で共通化できる場合に限って同じ変更に含めます。

## 進め方

### Phase 1: Rule H のガード付きアーム対応

- `try_rule_h` の適用条件、`inspect_rule_h_tails` の集計、`push_match_into_tails` のコンストラクタ式の分岐を、[設計](#設計)の変換に合わせて変更する。
- `src/llvm_simplify.rs` の単体テスト（`rule_h_pushes_match_into_if_and_respects_drop_and_size_guards` と同じ形式）に、次のケースを追加する。
  - ガードが真の経路、偽で後続のワイルドカードアームへ進む経路、偽で同じコンストラクタの後続アームへ進む経路
  - ガードがパターンの束縛を読むケース
  - ドロップが必要な束縛を持つためにそのまま残すケース
  - 複製するノード数が上限を超えるためにそのまま残すケース
- `tests/simplify.rs` に、ガードの評価回数と評価順序を出力で確認する実行テストを追加する。

### Phase 2: 計測と生成コードの確認

- `benchmarks/algorithm/deflate/tsuzuri_fp` のソースを変えずに `deflate/default` を再計測し、`walk_chain` の逆アセンブリを本チケットに記録する。
- `benchmarks/run-styles.mjs`・`benchmarks/run-apps.mjs`・`benchmarks/run-build.mjs` を変更前後で実行し、結果を本チケットに記録する。

## テスト計画

- `cargo fmt --all -- --check`
- `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`
- `node scripts/slot.mjs -- cargo nextest run --locked --lib -E 'test(/rule_g|rule_h/)'`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_codegen -E 'test(/simplify/)'`
- `node scripts/slot.mjs -- cargo nextest run --locked --test suite_ownership`
- `node scripts/slot.mjs -- node tests/benchmark_algorithm.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] ガード付きアームを持つ `match` で、対象式（インライン展開された小関数を含む）の各分岐の末尾がコンストラクタ式のとき、簡約後の AST に外側の `match` が残らない。
- [ ] `benchmarks/algorithm/deflate/tsuzuri_fp` のソースを変えずに、`walk_chain` の次の候補位置の計算から `csel`・`ccmp` がなくなり、`deflate/default` の 1 反復あたりのサイクル数と命令数が減る（変更前後の実測値を本チケットに記録する。書き換えでの計測値は `35.4 M` → `31.0 M` サイクル、`113.4 M` → `101.2 M` 命令）。
- [ ] ガードの評価回数、評価順序、ドロップ回数、トラップ位置を確認する追加テストと、`tests/simplify.rs`・`suite_ownership` の既存テストが通る。
- [ ] 手続き型版のアルゴリズムベンチマーク、`benchmarks/styles`、`benchmarks/apps`、ビルド時間に、計測のばらつきを超える悪化がない。

## 落とし穴

- `select_simple_union_arm` は、一致するアームより前にガード付きアームがあると `None` を返します。Rule G の既存の呼び出しが、ガード付きアームを含む `match` を誤って消去しないことを確認します。
- ガードが偽のときに進む後続アームは、同じコンストラクタに一致するアームのうち宣言順で次のものです。ワイルドカードアームだけを想定すると、同じコンストラクタのアームが 2 つ続く `match` で誤ったアームを選びます。
- `walk_chain` のガード `prev_cand != cand` は常に真です（[PS34](PS34-pure-fp-deflate-and-dijkstra-representation-and-scanner-refinements.md) に理由を記載）。LLVM は 2 番目の分岐の比較を消去できないため、生成コードにはこの比較が 1 個残ります。

## 対象外

- `benchmarks/algorithm/deflate/tsuzuri_fp` のソース変更（D1）。
- 選択肢が複数あるパターン、入れ子のパターン、タグ以外の検査を含むアームへの拡張。
- LLVM が条件選択命令を選ぶ判断そのものの変更。

## 決定事項

- **D1（既定案。FP ソースのこの箇所は変更しない）**: `walk_chain` のガードを FP ソースから削除しても同じ速度になります。ただし、ソース側で直すと本チケットの効果を FP ソース無変更で計測できなくなり、同じ書き方をする他のプログラムは遅いままになります。そのため `PS34` ではこの箇所を変更せず、本チケットを先に実施します。

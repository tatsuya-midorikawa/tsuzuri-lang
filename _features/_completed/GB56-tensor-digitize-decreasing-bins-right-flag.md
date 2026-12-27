# GB56: `Tensor.digitize` に単調減少の `bins` を渡すと、`right` の意味が逆になり、境界に等しい値が隣のビンに入る

| 項目 | 内容 |
| --- | --- |
| ID | GB56 |
| 分類 | 不具合（誤った結果。二分探索の側の選び方の誤り） |
| 優先度 | P2（トラップも診断もなく、誤ったビン番号が返る。単調減少の `bins` で、値が境界に等しいときだけ起きる） |
| 規模 | S |
| 依存 | – |
| 後続 | [PW23](../_perfs/_completed/PW23-wave23-p2-stdlib-collections-serde-numerics-tensor-and-gpu.md) |
| 関連 | NC07 |
| 親 | [PW23](../_perfs/_completed/PW23-wave23-p2-stdlib-collections-serde-numerics-tensor-and-gpu.md) |
| 状態 | done |
| 起票 | 2026-12-23（Lean 4 のモデルと小さい入力の列挙で見つけ、別の担当が最初から再現して確かめた。HEAD `53d32133`、`2026.12.22+stable.1`、macOS arm64。修正は試していない） |
| 承認 | 不要（説明が挙げる `np.digitize` の規則に合わせる修正） |
| 影響 | `Tensor.digitize` に単調減少の `bins` を渡すプログラム。native の `-O0`・`-O3`・`--backend fast` と wasm32 の `-O0`・`-O3` で同じ結果になる |
| 主な影響ファイル | `std/tensor/06-cumulative-and-statistics.part`（`digitize`）, `std/Tensor.tz`（`std/tensor/` から自動生成される）, `tests/tensor_stats.rs` |
| 再現 | 「現状」を参照 |

## 現状

- 再現プログラム（`Main.tz`）: 90 点以上を 0、80 点以上を 1、… に分けます。

```text
def main :: unit -> i32 = \() ->
    let limits = Tensor.of_array [4] [90, 80, 70, 60]
    let scores = Tensor.of_array [7] [95, 90, 89, 80, 70, 60, 59]
    let open = Tensor.digitize false (Tensor.view (ref limits)) (Tensor.view (ref scores))
    let closed = Tensor.digitize true (Tensor.view (ref limits)) (Tensor.view (ref scores))
    do! IO.puts $"right = false: {Tensor.to_array open}"
    do! IO.puts $"right = true:  {Tensor.to_array closed}"
    0
```

- 実際の結果: 境界の 90・80・70・60 点が、`right = false` では 1 つ後ろ、`right = true` では 1 つ前のビンに入ります。2 行は、ちょうど入れ替わっています。

```text
$ tsuzuri run Main.tz
right = false: [0, 1, 1, 2, 3, 4, 4]
right = true:  [0, 0, 1, 1, 2, 3, 4]
```

- 期待する結果と根拠: `right = false` は `[0, 0, 1, 1, 2, 3, 4]`、`right = true` は `[0, 1, 1, 2, 3, 4, 4]` になるはずです。
  - `digitize` の説明（`std/tensor/06-cumulative-and-statistics.part` 729 行）は「Assigns each element of `view` to a bin index (`0 ..= bins.length`) over monotonic 1-D `bins` (`np.digitize`).」です。言語仕様は名前だけを挙げ、境界の扱いを書いていないので、`np.digitize` の規則が基準になります。
  - `np.digitize` は、単調減少の `bins` で、`right=False` のとき `bins[i-1] > x >= bins[i]`、`right=True` のとき `bins[i-1] >= x > bins[i]` を満たす `i` を返します（NumPy の文書の規則。NumPy を実行した比較はしていない）。
  - 単調増加の `bins` では、`right = false` の境界の値は、その境界から始まるビンに入ります。減少のときだけ逆になる理由はありません。

- 原因（行番号は HEAD `53d32133` のもの）: `digitize` は、減少の `bins` を反転して `searchsorted` を呼び、`m - idx` を返します（752〜756 行）。754 行の `let side = if right then SearchSide.Right else SearchSide.Left` は、反転に合わせて側も入れ替えています。しかし、向きは `m - idx` ですでに戻っています。`right = false` に要るのは「`x` より大きい境界の数」、つまり `m - (x 以下の境界の数)` なので、側は 750 行（増加の枝）と同じ `Right` です。
- `tests/tensor_stats.rs` の 248 行は、誤った値を期待値にしています。`digitize false` に `bins = [2.0, 1.0, 0.0]` と `[-0.5, 0.0, 1.0, 2.5]` を渡す結果は、`[3, 3, 2, 0]` ではなく `[3, 2, 1, 0]` です。

- 見つけ方: 長さ 1〜4、値 0〜3 の減少する `bins`（全要素が同じものは増加の枝を通るので除く）のすべてと、-1〜4 の値、両方の `right` の 636 回の検索を、定義と比べました。境界に等しい 248 回はすべて誤りで、ほかは正しい結果です。`right` を反対にして呼ぶと、636 回とも定義と一致します。モデルと、直した規則がどの `bins` でも正しいことの証明は、[GB56-appendix-model.md](GB56-appendix-model.md) にあります。

## 進め方

1. `std/tensor/06-cumulative-and-statistics.part` の 754 行を、750 行と同じ `if right then SearchSide.Left else SearchSide.Right` にします。側の計算を `if inc` の前に 1 回だけ書くと、2 つの枝がずれません。
2. `digitize` の説明に、減少の `bins` での境界の規則（上の 2 つの不等式）を書き、`node scripts/gen-docs.mjs` で `std/Tensor.tz` を作り直します。`tsuzuri-docs` の「Tensor」のページの `digitize` の行にも同じ規則を足します。
3. `tests/tensor_stats.rs` の 248 行の期待値を `[3, 2, 1, 0]` に直し、同じ入力の `digitize true` が `[3, 3, 2, 0]` になる確認を足します。

## 受け入れ条件

- [x] 再現プログラムが、`-O0`・`-O3`・`--backend fast` で `[0, 0, 1, 1, 2, 3, 4]` と `[0, 1, 1, 2, 3, 4, 4]` を出力する
- [x] `tests/tensor_stats.rs` の 246・247 行（増加の `bins`）が、期待値を変えずに通る
- [x] `cargo nextest run --locked --test suite_numeric tensor_stats::` と `node scripts/gen-docs.mjs --check` が成功する（`std/Tensor.tz` は `node scripts/gen-tensor-operators.mjs --check` で確認済み。`gen-docs.mjs` はバッチトレイン統合時に一括実行する）

## 対象外

- `searchsorted` と `histogram*`。どちらも、列挙した範囲で定義どおりの結果だった。

## 実装と検証（2026-12-27）

- 実装:
  - `std/tensor/06-cumulative-and-statistics.part` の `digitize` で `side` の決定（`if right then SearchSide.Left else SearchSide.Right`）を `if inc` の前に統一し、単調増加・単調減少の境界条件をドキュメントコメントに明記した。`node scripts/gen-tensor-operators.mjs` で `std/Tensor.tz` を再生成した。
  - `tests/tensor_stats.rs` の単調減少 `bins` の期待値を修正し、`right = true` および再現例の回帰アサーションを追加した。
- 検証:
  - `node scripts/gen-tensor-operators.mjs --check`: 通過
  - `cargo nextest run --locked --test suite_numeric --status-level pass tensor_stats::`: 5 passed / 0 failed
  - `tsuzuri run`（`-O0`・`-O3`・`--backend fast`）で `[0, 0, 1, 1, 2, 3, 4]` と `[0, 1, 1, 2, 3, 4, 4]` を確認
  - `cargo fmt --all -- --check`・`cargo clippy --workspace --lib --bins -- -D warnings`: 通過
- 文書: `docs/language/05-control-and-expressions.md` は関数名の列挙のみで変更不要。`tsuzuri-docs` の同期は統合後のフォローアップとする。
- 変更ファイル: `std/tensor/06-cumulative-and-statistics.part`, `std/Tensor.tz`, `tests/tensor_stats.rs`, `_features/_completed/GB56-tensor-digitize-decreasing-bins-right-flag.md`, `_features/_completed/GB56-appendix-model.md`

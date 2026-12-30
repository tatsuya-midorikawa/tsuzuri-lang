# PS04: ランダムアクセス入力の添字変換ビュー融合、早期終了時の残りプロデューサトラップ検証ループ、および `StringLength` 範囲証明

| 項目 | 内容 |
| --- | --- |
| ID | PS04 |
| 分類 | 実行速度（`src/fusion_law.rs` におけるスライス・反転・添字取得の O(1)/部分走査融合と `String.chars` 融合解禁） |
| 優先度 | P0（`fuse-pick/map-get` の **740〜764 倍**、`fuse-pick/map-last` の **629〜634 倍**、`fuse-slice/map-take` の **13.7〜14.3 倍**、`strings/chars-fold` の **2.02〜2.18 倍**を一括解消する） |
| 規模 | L |
| 依存 | – |
| 後続 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 関連 | [fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md)（FP-A06、FP-D05、FP-D09、FP-H21）・[PR71](_completed/PR71-single-law-stream-fusion-and-state-machine-seq.md)・[PW32](_completed/PW32-wave32-stream-fusion-element-instance-effects-and-macos-ci-audit.md) |
| 親 | [PW34](PW34-wave34-wasm32-datalayout-quadratic-eliminations-and-stack-safety.md) |
| 担当提案 ID | FP-A06, FP-D05, FP-D09, FP-H21 |
| 状態 | todo |
| 起票 | 2026-12-30（[fp-perf-100x-improvement-plan.md](../_reports/fp-perf-100x-improvement-plan.md) 第 2 版に基づき起票。HEAD `cc81dddd`） |
| 承認 | 不要（未実行プロデューサ要素のトラップ有無・位置を含む正格評価意味論を 100% 保存する融合変換） |
| 主な影響ファイル | `src/fusion_law.rs`, `std/List.tz`, `tests/suite_stdlib.rs`, `tests/features.mjs`, `tests/compact_strings.mjs` |

## 実装者向け早見

- 要素数が事前に確定しているランダムアクセスプロデューサ（`Array`・スライス・`Vec`・`Array.init`・`String.chars` 等）に対し、中間配列を全要素実体化してから一部だけ読んでいるパイプラインを添字変換ビューへ融合します。
  1. **FP-A06**: `take`・`skip`・`sub`・`truncate`・`rev`・`last`・`try_last`・`[k]`・`get` をランダムアクセスプロデューサ上の添字範囲・向き変換（`start..end`、`n - 1 - i`、単一添字 `k`）として融合する。プロデューサが完全に無副作用・無トラップ（silent）であれば `map f |> take k` は $O(k)$、`map f |> last` や `(map f xs)[k]` は **$O(1)$** になる。
  2. **FP-D05（修正案）**: `find`・`any`（`exists`）・`all`（`forall`）・`try_fold`（および上記の `take`／`[k]` でプロデューサが `Trap` のみを持つ場合）について、プロデューサが `Trap` エフェクトしか持たない場合は融合を許可し、**早期終了する全経路（`break` 分岐およびコンシューマ内の早期 `return` 直前）に「残り添字のプロデューサ式だけを評価してトラップ有無を検査する軽量残余ループ」**を配置する。あわせて `String.chars` が融合対象外になっていた原因（`src/fusion_law.rs:2704` の範囲内判定が `ArrayLength` のみを見て `TypedExprKind::StringLength` を認識していなかった点）を修正し、名前特別扱い属性なしで `String.chars |> ...` を融合可能にする。
  3. **FP-D09**: `Array.map2`／`Array.zip` の各入力オペランドがランダムアクセス融合プロデューサ（`Array.map f xs` 等）である場合に、両入力を同時添字引きする単一ループへ融合する。
  4. **FP-H21**: `List.take` をチャンク単位の部分走査プロデューサ／直接単一チャンクコピーへ改善し、リスト先頭 $k$ 件取得での不要な中間往復をなくす。

## 目的

1. `fuse-pick/map-get`（740〜764 倍 → 同等）、`fuse-pick/map-last`（629〜634 倍 → 同等）、`fuse-slice/map-take`（13.7〜14.3 倍 → 同等）、`fuse-slice/map-rev`（2.30〜2.37 倍 → 同等）の中間配列確保を 0 回にする。
2. `String.chars |> Array.fold`（`strings/chars-fold`: 2.02〜2.18 倍 → 同等）や、オーバーフロー検査付きプロデューサ＋`find`／`exists` パイプラインの中間配列確保を 0 回にする。
3. `map2`／`zip` の前段に置かれた `map`／`init` の中間配列確保を除去する。

## 現状と計測

- `Array.map (\x -> x * 3) xs |> Array.take 1000`（$N = 100,000$）は現在 100,000 要素の新規配列を確保して全要素計算した後に 1,000 要素を再コピーしており、`(Array.map f xs)[k]` は 1 要素を読むために 800 KB のヒープ確保と 100,000 要素ループを実行している。
- `String.chars` は内部の `String.code_unit_at`（境界内証明があれば silent）の長さ上限が `TypedExprKind::StringLength` であるため `fusion_law.rs:2704` で `Trap` 残存と判定され、短絡終端や一部融合から除外されていた。

## 変えてはいけない意味

- **正格評価（strict semantics）のトラップ保存**: Tsuzuri の `Array.map f xs |> Array.take 10` や `Array.map f xs |> Array.exists p` は正格パイプラインであるため、`f` が 50 番目の要素でゼロ除算や整数オーバーフローを起こす場合、融合後も同じ要素・同じソース位置でトラップしなければならない。
  - プロデューサが `EffectSummary` 上で完全に無副作用・無トラップと証明されたときは残余ループ自体が空（0 命令）になる。
  - プロデューサが `Trap` のみを持ち `Mutate`／`IO`／`Diverge` を持たないときは、早期終了エッジ（`return` 直前を含む）に残余トラップ検査ループを置くことで、ヒープ確保を 0 回にしつつ元のトラップ発生条件とソース位置を完全保存する。
  - プロデューサが `IO` や外部観測可能な `Mutate` を持つときは、`take`／`[k]`／`rev` による評価順変更・省略を行わない（`rev` は silent プロデューサに限定する）。
- 負の件数・範囲外添字での `Array.sub`／`xs[k]`／空配列 `Array.last` のトラップ条件・診断メッセージを一切変えないこと。

## 進め方

### Phase 1: `StringLength` 範囲証明の追加と早期終了残余トラップ検査ループ（FP-D05）
- `src/fusion_law.rs` のインデックス境界証明（2704 行付近）に `TypedExprKind::StringLength` を追加し、`String.chars` プロデューサが silent と判定されるようにする。
- `Trap` のみを持つランダムアクセスプロデューサと短絡コンシューマ（`find`・`exists`・`forall`・`try_fold`）の融合を実装し、早期終了の全脱出エッジに残余範囲 `i + 1 .. len` のプロデューサ評価ループを生成する。

### Phase 2: ランダムアクセス添字変換ビュー融合と `map2`／`zip` 入力融合・`List.take` 最適化（FP-A06、FP-D09、FP-H21）
- `take`・`skip`・`sub`・`truncate`・`rev`（silent 限定）・`last`・`try_last`・`[k]`・`get` の添字範囲／単一要素引き下げを `fusion_law.rs` に追加する。
- `Array.map2`／`Array.zip` の左右入力に対するランダムアクセスプロデューサ融合（FP-D09）と `List.take` のチャンク直接コピー（FP-H21）を実装する。

## テスト計画

- `cargo nextest run --locked --test suite_stdlib --test suite_codegen`
- `node tests/features.mjs target/debug/tsuzuri`
- `node tests/compact_strings.mjs target/debug/tsuzuri`
- `node tests/overflow_report.mjs target/debug/tsuzuri`

## 受け入れ条件

- [ ] `fuse-pick/map-get`・`fuse-pick/map-last`・`fuse-slice/map-take`・`fuse-slice/map-rev`・`strings/chars-fold` の中間配列確保が **0 回**になり、`-O3` 命令数比・時間比が 1.15 以下になる。
- [ ] `Array.map (\x -> 100 / x) [1, 2, 0] |> Array.take 1` および `|> Array.exists (\y -> y == 100)`（関数内早期 `return` を含む）が要素 `0` のゼロ除算トラップを元の位置で正確に報告する。

---
name: public-copy
description: "Use when writing or updating Tsuzuri introduction pages, GitHub Pages (_pages/**), README overview sections, VS Code Marketplace descriptions, or public feature and benchmark showcases."
applyTo: ["_pages/**", "README.md", "vsc/README.md"]
---
# Public Copy and Showcase Guidelines

GitHub Pages 紹介ページ（`_pages/`）、`README.md` の導入説明、VS Code Marketplace 向け紹介文など、利用者に向けて Tsuzuri の魅力と全体像を伝える文書・ページを作成・更新するときは次のルールに従う。

## 1. 内部実装の解説ではなく「使ってみたい」と思える利用者体験を主軸にする

- コンパイラ内部の最適化手法やバックエンド実装（LLVM・SSA・エイリアス解析・単相化の内部手順・`-O3` フラグなど）を前面に出さない。特に `_pages/` の紹介ページでは LLVM への言及を禁止する（`verify-compiler-release.mjs check-pages` で検査される）。
- 「どうやって最適化しているか」ではなく、「Tsuzuri で書くとどれだけ明快に書け、どんなミスを実行前に防げ、どれほど速く快適に動くか」という利用者視点の価値を中心に構成する。

## 2. Tsuzuri の 3 つの特徴を漏れなく柱に据える

言語全体の紹介では、次の 3 要素を必ず取り上げる。

- **関数型プログラミングスタイルによるシンプルさと表現力**: 不変データ、考えた順番のままつなげる `|>` / `>>` パイプライン、`record` / `union` と分岐漏れをコンパイル時に検出する `match`、失敗の可能性が型でわかり平坦に書ける `Result` + `let!`、`pure def` と同じファイルに 1 行で書ける単体テスト `test`。
- **ネイティブ & WebAssembly の実行速度**: 普段どおりに書いた関数型コードが C / Rust に並ぶ速度・省メモリ・GC 一時停止なしで動作し、1 つのコードから 5 環境向け単一実行ファイルと WebAssembly をビルドできること。
- **AI コーディング時代の Knowledge Graph（`tsuzuri kg` / `tsuzuri mcp`）**: `tsuzuri check` / `test` 時に自動更新される構造化グラフにより、`grep` の反復によるトークン・AI クレジット消費を大幅に削減（[docs/ai-cost.md](../../docs/ai-cost.md) の実測値と連動）しつつ、コンパイラが検証した正確な型・所有権・副作用・影響テストを返して AI のハルシネーションや誤修正を防ぐこと。

## 3. キャッチーで明快な見出しと、言語ごとの自然な書き起こし

- タイトルや見出しは機能名の平板な羅列（「シンプル・高速な関数型言語」「シンプルに書けて、ネイティブで速い〜」のような説明調）にせず、言語名「綴り（Tsuzuri）」の体験が伝わるキャッチーな表現（例: 「考えをそのまま綴り、ネイティブの速さで動く関数型プログラミング言語」）にする。
- 多言語対応ページ（`_pages/` の英語デフォルト `en` および `ja` / `zh` / `ko` / `es`）では英語原文を機械的に直訳せず、各言語の開発者が読んで一読で意味が通る自然な表現で言語ごとに書き起こす。「正直なエラー処理」「我慢いらずの速さ」「隠れた罠」「書き忘れを教えてくれる型」「L0 ブリーフ」のような英語イディオム直訳・擬人化表現を使わない。

## 4. 実戦アルゴリズムの並列コード比較と、省略のない誠実なコード掲載

- パフォーマンス紹介ではマイクロベンチマークの数値表だけで済ませず、[benchmarks/algorithm/](../../benchmarks/algorithm/)（`dijkstra`・`regex`・`deflate` など）の実戦アルゴリズムについて、Tsuzuri（純粋関数型実装など）と他言語（Rust・Go・Python など）のコードおよび実測値（処理時間・最大メモリ・コア SLOC）を横に並べて比較できるようにする。
- **掲載コードの型シグネチャや処理を `:: ...` などで省略しない**（複雑さを隠す不誠実な表記になるため禁止）。引数や戻り値が多い関数定義は、型シグネチャ自体は 1 行ですべて明記し、`=` の直後に改行を入れて 4 スペースインデントで `\args ->` を配置することで可読性を維持する。
- 掲載するすべての Tsuzuri サンプルコード・抜粋コードは、`tsuzuri check` および `tsuzuri fmt --check` を通して構文・型・整形規則との一致を検証する。

## 5. GitHub Pages（`_pages/`）の技術制約とリリーススキル自動同期

- `_pages/` は素の HTML / CSS / JavaScript のみで構成し、外部ライブラリ・外部フォント・CDN を一切使用しない。`/tsuzuri-lang/` サブパス公開で壊れないよう、ローカルアセットやリンクは `./` 相対パスに統一する。
- バージョン・ダウンロード URL・標準ライブラリ規模・アルゴリズムベンチマーク値（[benchmarks/results.md](../../benchmarks/results.md)）・Knowledge Graph AI コスト値（[docs/ai-cost.md](../../docs/ai-cost.md)）は `_pages/spec-data.js` に集約し、`compiler-release` / `vscode-publish` スキル実行時（`sync-pages` / `check-pages`）に最新仕様へ自動同期・検証される状態を維持する。

## 6. 保守・更新時はピンポイント修正に限定し、本文全体を書き換えない

既存ページの更新時（リリース作業やベンチマーク更新時を含む）は、利用者から明示的な全面改稿の依頼がない限り、**確定済みの見出し・キャッチコピー・本文全体を書き換えてはならない**。更新内容は原則として次の 4 点のピンポイントな反映に限定する。

1. **バージョン情報・自動集計データの反映**: `set-version` / `sync-pages` によるコンパイラ版・VS Code 拡張版・ダウンロード URL・標準ライブラリ規模などの自動更新。
2. **ベンチマーク・AI コスト計測結果の更新反映**: [benchmarks/results.md](../../benchmarks/results.md)・`docs/benchmarks-data/summary.json`・[docs/ai-cost.md](../../docs/ai-cost.md) の再計測に伴う `sync-pages` での数値更新。
3. **アルゴリズムベンチマーク（`benchmarks/algorithm/`）追加時の反映**: [benchmarks/algorithm/](../../benchmarks/algorithm/) に新しいベンチマークスイートが追加された場合の、該当スイートの抽出定義・タブ・並列比較コード・1 行概要のみの追加（既存セクションの本文は変更しない）。
4. **コーディング規約や言語仕様の大幅変更に伴うサンプルコード更新**: 構文・標準ライブラリ API・公式コーディングルールが大きく変更され、掲載中のサンプルコードが現行ルールまたは `tsuzuri check` / `tsuzuri fmt --check` に適合しなくなった場合の、該当サンプルコード（およびそのコード行を直接説明している箇所のみ）のピンポイント修正。

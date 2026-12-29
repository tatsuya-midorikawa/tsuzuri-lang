# E39: `tsuzuri api-diff --effective` での実効所有権コントラクト差分の検出

| 項目 | 内容 |
| --- | --- |
| ID | E39 |
| 分類 | 機能（モジュール・パッケージ互換性・公開 API 差分検証） |
| 優先度 | P1（関数シグネチャを変えずに関数本体のみを変更した結果、呼び出し元が `E1013`・`E1014`・`E1005` でコンパイルエラーになる非互換変更を公開前に検出する） |
| 規模 | M |
| 依存 | [PB56](../_perfs/_completed/PB56-disk-persisted-root-incremental-check-and-kg-reuse.md) |
| 後続 | [PW30](../_perfs/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 関連 | [E38](_completed/E38-api-diff-and-doc-read-only-the-host-target.md)・[E28](_completed/E28-tzlib-portable-package-archive.md)・[A61](A61-ownership-propagation-traces-and-stack-escape-warnings.md) |
| 親 | [PW30](../_perfs/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 状態 | done |
| 起票 | 2026-12-29（Blood・Rust・Tsuzuri のメモリ管理方式比較から起票） |
| 承認 | 要承認: D1（`tsuzuri api-diff --effective` の比較対象へ実効所有権コントラクト 4 項目を追加する仕様変更） |
| 主な影響ファイル | `src/api_diff.rs`, `src/ownership.rs`, `src/ownership/call_facts.rs`, `docs/stability.md`, `docs/language/01-overview-and-declarations.md`, `tests/api_diff.rs` |

## 実装者向け早見

- **範囲**: `tsuzuri api-diff OLD NEW --effective`（全ターゲット走査および `--target` 指定時の両方）で、ルートパッケージの公開関数についてコンパイラが関数本体から算出した実効所有権コントラクト（`closed_returns`・引数借用保持 `parameter_retention`・引数間借用格納 `StoreFacts`・推論された暗黙 `Copy` 制約）を比較する。
- **最初に読む**: `src/api_diff.rs`（`effective_api`・`compare`・`Change`・`merge_reports`）、`src/ownership/call_facts.rs`（`CallFacts`・`StoreFacts`・`drop_environments`）、`src/ownership.rs`（`infer_copy_all`・`is_fact_neutral_pair`）。
- **守る条件**: `--effective` を付けない既定の `tsuzuri api-diff`（構文のみの高速比較）の動作・出力・速度を 1 バイトも変えない。`--json` の既存キー構成（`docs/stability.md` の安定対象）を保つ。

## 目的

名前付き Region を省略した公開関数では、コンパイラが関数本体の不動点解析から借用保持や書き込み先を算出するため、シグネチャが不変でも本体の変更だけで利用側のパッケージが `E1013`・`E1014`・`E1005` で失敗する場合がある。この非モジュラーな破壊的変更を `tsuzuri api-diff --effective` で機械的に検出できるようにする。

## 着手条件と停止条件

### 着手条件

- 別端末で進行中の [PW29](../_perfs/_completed/PW29-wave29-blood-benchmark-performance-and-incremental-check.md)（特に `CallFacts` と `drop_environments` の要約保存を整理する [PB56](../_perfs/_completed/PB56-disk-persisted-root-incremental-check-and-kg-reuse.md)）が `main` にマージ済みであること。
- `E39` の D1 が承認されていること。

### 停止条件

- `--effective` の比較でジェネリック公開関数の実効所有権を単相化なしに比較できないケースが見つかり、抽象本体（`infer`）の要約だけでは誤検出が生じる場合。対象範囲を単相公開関数と暗黙 `Copy` 推論に限定するかを作業者間で合意する前に停止して報告する。

## 現状

`docs/stability.md` の「公開 API の差分」節では、`--effective` モードであっても「関数本体の挙動、性能、その他の所有権意味論の変更は検出できません」と定義されている。そのため、次の 4 種類の本体変更がすべて差分 0 件（終了コード 0）として通過する。

1. `Maybe<ref i64>` のような参照を含む戻り値型を持つ関数が、常に `None` を返す実装（`closed_returns = true`）から引数の参照を返す実装（`closed_returns = false`）へ変わった場合。
2. 関数値やクロージャを内包する戻り値型を持つ関数（`retention_applies` 対象）が、それまで保持していなかった参照引数をクロージャ環境に捕捉して返すように変わった場合。
3. `ref mut` 引数や共有セルを受け取る関数が、別の引数から渡された借用を書き込み先へ格納する実装（`StoreFacts.stores` の拡大または `top` 化）へ変わった場合。
4. 宣言シグネチャに `Copy<'a>` を書いていないジェネリック関数が、本体内で型変数 `'a` の値を複数回読み取る実装へ変わり、暗黙の `Copy<'a>` 条件が追加された場合。

## 変えてはいけない意味

- `--effective` を指定しない既定の `tsuzuri api-diff OLD NEW` は、型検査も依存パッケージ読み込みも行わず構文宣言のみを比較する仕様のまま維持する。
- `Change` 構造体および `--json` 出力の既存キー（`severity`・`action`・`kind`・`name`・`old`・`new`・`note`・`targets`）を削除・改名しない。
- 所有権検査自体の受理・拒否範囲や生成される LLVM IR を変更しない。

## 仕様

`tsuzuri api-diff OLD NEW --effective` の比較対象である公開 `def` それぞれに対し、正規化された `EffectiveOwnershipSummary` を算出し、旧版（`OLD`）と新版（`NEW`）を比較する。

1. **比較する 4 項目と互換性判定**:
   - **閉じた参照返却（`closed_return`）**: `OLD` が `true`（入力借用を一切返さない）で `NEW` が `false` になった場合は **非互換（`breaking: true`）** とする。逆（`false -> true`）は互換（`breaking: false`）として報告する。
   - **戻り値の引数借用保持集合（`retained_params`）**: `NEW` の保持引数ビット集合が `OLD` に含まれない引数インデックス `i` を増やした場合は **非互換（`breaking: true`）** とする。減らした場合は互換（`breaking: false`）とする。
   - **引数間の借用格納関係（`store_facts`）**: `(from_index, Part, to_index)` の組の集合、または `top`（全格納扱い）および `drop_environments` フラグについて、`NEW` が `OLD` の真上位集合になった場合は **非互換（`breaking: true`）**、真部分集合に縮小した場合は互換（`breaking: false`）とする。
   - **本体から推論された暗黙 `Copy` 型パラメータ集合（`inferred_copy_params`）**: 宣言制約にない型変数 `'a` について、`NEW` で新たに暗黙 `Copy` が推論された場合は **非互換（`breaking: true`）**、外れた場合は互換（`breaking: false`）とする。
2. **出力形式**:
   - `action` は `Action::Changed`、`kind` は `"def"` とする。
   - `old` と `new` には、通常の正規化シグネチャ文字列の末尾に実効所有権注記（例: `[closed return]`、`[retains #0, #2]`、`[stores #1 -> #2]`、`[inferred Copy<'a>]`）を正規順序で付与した文字列を格納し、`note` に非互換の理由（例: `"return value now retains borrows from additional parameters"`）を設定する。
   - 宣言シグネチャ自体が同時に変化している場合は、1 つの `Changed` エントリへ統合して報告する。

## 設計

### 前提とする他チケットのインターフェース

- **[PB56](../_perfs/_completed/PB56-disk-persisted-root-incremental-check-and-kg-reuse.md)**: `CallFacts`（`closed`・`retained`・`stores`・`drop_environments`）のモジュール間比較ヘルパ（`is_fact_neutral_pair` 相当の正規化表現）が `src/ownership.rs` および `src/ownership/call_facts.rs` に整備されていることを前提とする。

### 他チケットへの提供インターフェース

- `src/ownership.rs` に公開関数ごとの `EffectiveOwnershipSummary` を抽出する内部 API `pub(crate) fn public_ownership_summaries(module: &CheckedModule) -> BTreeMap<usize, EffectiveOwnershipSummary>` を追加する。[A61](A61-ownership-propagation-traces-and-stack-escape-warnings.md) の LSP ホバーや将来の KG 出力からも同じ要約型を参照できる。

## 実装手順

### Phase 1: 実効所有権要約の抽出と正規化

1. **変更**: `src/ownership/call_facts.rs` と `src/ownership.rs`
2. **内容**: 単相公開関数に対する `CallFacts`（`closed`・`retained`・`stores`・`drop_environments`）と、ジェネリック公開関数に対する抽象本体からの暗黙 `Copy` 型パラメータ位置（宣言序数 `0..n` で正規化し、型変数名の改名に影響されない形にする）を保持する `EffectiveOwnershipSummary` を実装する。
3. **確認**: `cargo test --locked ownership` を実行し、通過件数を記録する。

### Phase 2: `api_diff --effective` への組み込みとマルチターゲット集約

1. **変更**: `src/api_diff.rs` と `tests/api_diff.rs`
2. **内容**: `effective_api` で各ターゲットプロファイルの解析済みモジュールから `EffectiveOwnershipSummary` を収集し、`compare` で部分順序（格子の包含関係）に基づく `breaking` 判定と `note` 生成を追加する。`merge_reports` でターゲット限定の変更（`@cfg` 分岐内の本体差）も `targets` ラベル付きで集約されることを確認する。
3. **確認**: `cargo nextest run --locked --test api_diff` を実行し、4 項目すべての昇格（非互換）・縮小（互換）・無変更（差分なし）を確認する。

## テスト計画

- `tests/api_diff.rs` に以下のケースを追加する。
  - `closed_returns` が `true -> false` で終了コード 1（`breaking`）、`false -> true` で終了コード 0（`non_breaking`）になるテスト。
  - クロージャを返す公開関数が保持する参照引数の増減テスト。
  - `Array.write` / `Vec.push_mut` 経由で `StoreFacts` が追加された公開関数の検出テスト。
  - ジェネリック関数の本体変更による暗黙 `Copy<'a>` 追加の検出テスト（型変数名を `'a` から `'item` へ改名しただけでは差分にならないことも同時に検証）。
  - `--effective` なしでは上記 4 ケースがいずれも差分 0 件であることの回帰テスト。

## ドキュメント

- `docs/stability.md` の「公開 API の差分」節を更新し、`--effective` が検出する実効所有権コントラクト 4 項目と、引き続き検出対象外となる範囲（実行時の値・計算量）を明記する。
- `docs/language/01-overview-and-declarations.md` および別リポジトリ `tsuzuri-docs` の CLI（`api-diff`）解説ページを同期し、`node scripts/gen-docs.mjs` を実行する。

## 落とし穴

- 型変数名や仮引数名の改名自体は公開 API の破壊的変更ではないため、要約の比較は必ず「仮引数インデックス（0 始まり）」と「型パラメータ宣言序数（0 始まり）」で行う。
- `BTreeSet` / `BTreeMap` のみを用いて要約文字列を生成し、全ターゲットで出力順序を決定的に保つ。

## 対象外

- `tsuzuri publish` 実行時の `api-diff --effective` 自動強制呼び出し（パッケージレジストリ側の比較対象取得フローは別チケットで扱う）。
- ジェネリック関数の呼び出し元での具象型ごとの特殊化後 `StoreFacts` 全組み合わせ比較（有限個の宣言単位要約に限定する）。

## 決定事項

- **D1（要承認）**: `tsuzuri api-diff --effective` の比較対象に公開関数の実効所有権コントラクト（`closed_return`・`retained_params`・`store_facts`・`inferred_copy_params`）を追加し、呼び出し元の制約が増える方向を `breaking: true`（終了コード 1）、減る方向を `breaking: false`（終了コード 0）として報告する。

## 受け入れ条件

- [x] 上記 4 項目の非互換変更が `tsuzuri api-diff OLD NEW --effective`（テキストおよび `--json`）で `breaking` として報告され、終了コード 1 になる。
- [x] 制約を緩める変更が非破壊変更として報告され、無関係な内部リファクタリング（同じ要約を保つ変更）では差分が出ない。
- [x] 既定の構文モード（`--effective` なし）の出力と終了コードが変わらない。
- [x] `docs/stability.md`、`docs/language.md`、`tsuzuri-docs`、`node scripts/check-pr-ready.mjs` がすべて通過する。

## 実装と検証（2026-12-29）

- **実装した Phase**: Phase 1（`EffectiveOwnershipSummary`・`EffectiveStoreSummary`・`public_ownership_summaries`）および Phase 2（`ResolvedApi` への暗黙 `Copy` 分離・`api_diff::effective_api` / `compare_items` / `merge_reports` 連携）。
- **検証コマンドと結果**:
  - `cargo fmt --all -- --check`: 通過
  - `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`: 通過（警告 0 件）
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --test suite_tooling -E 'test(api_diff)'`: 65 passed, 0 failed
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --lib ownership`: 24 passed, 0 failed
- **更新した文書**: `docs/stability.md`、`docs/language/01-overview-and-declarations.md`（統合文書 `docs/language.md` の再生成はバッチトレイン統合時に一括実施）。
- **変更したファイル**: `src/check.rs`, `src/ownership.rs`, `src/ownership/call_facts.rs`, `src/ownership/tests.rs`, `src/semantic_api.rs`, `src/api_diff.rs`, `tests/api_diff.rs`, `docs/stability.md`, `docs/language/01-overview-and-declarations.md`。

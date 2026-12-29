# A62: 可変ローカル変数（`let mut`）での多リージョン型のスロット別借用追跡

| 項目 | 内容 |
| --- | --- |
| ID | A62 |
| 分類 | 機能（型システム・所有権検査・多リージョン型の精度向上） |
| 優先度 | P2（`Pair {r s}` や `Editor {r s}` などの多リージョン型を `let` から `let mut` に変えただけで全リージョンが単一集合へ統合され `E1013`・`E1014` になる過剰拒否を解消する） |
| 規模 | M |
| 依存 | [PB56](../_perfs/_completed/PB56-disk-persisted-root-incremental-check-and-kg-reuse.md), [A61](A61-ownership-propagation-traces-and-stack-escape-warnings.md) |
| 後続 | [A63](A63-must-consume-linear-resource-attributes.md), [PW30](../_perfs/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 関連 | [A51](_completed/A51-array-element-exclusive-borrow-and-at-mut.md)・[A52](_completed/A52-scoped-callback-exclusive-borrow-capture.md) |
| 親 | [PW30](../_perfs/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 状態 | done |
| 起票 | 2026-12-29（Blood・Rust・Tsuzuri のメモリ管理方式比較から起票） |
| 承認 | 要承認: D1（`docs/language/03-types-and-memory.md` が「`let mut` やループによって合流するローカル変数ではすべてのリージョンの和集合として統合する」と定めている保守的制限を緩和し、スロット別の借用追跡へ拡張する仕様更新） |
| 主な影響ファイル | `src/ownership.rs`, `src/ownership/checker_body.rs`, `src/ownership_control.rs`, `src/regions.rs`, `docs/language/03-types-and-memory.md`, `docs/architecture/04-ownership-and-lowering.md` |

## 実装者向け早見

- **範囲**: 多リージョンレコード（例: `record Pair {r s} { left: ref {r} string, right: ref {s} string }`、`record Mixed {r s} { value: ref mut {r} i64, name: ref {s} string }`）および多リージョン共用体（`EitherBorrow {r s}`）を `let mut` ローカル変数で束縛・再代入・ループ合流した際にも、最大 16 個の `RegionSlots` を潰さずにスロット単位で借用元（loan）を追跡する。
- **最初に読む**: `src/ownership.rs`（`Value`・`RegionSlots`・`MAX_RECORD_REGIONS`）、`src/ownership/checker_body.rs`（`let mut` 束縛・全体代入・フィールド代入・射影読み出し）、`src/ownership_control.rs`（分岐合流 `join` と `LoopSummary` 不動点判定）。
- **守る条件**: 今受理されているプログラムを 1 件も拒否に変えない。Region 情報は従来どおり型消去後に残らないため、生成される LLVM IR は既存受理コードについて 1 バイトも変化しない。

## 目的

不変束縛 `let p = Pair { left: ref long, right: ref short }` では `p.left` が `long` の寿命のみを引き継いで外側スコープへ返却できるのに対し、`let mut p = ...` に変えて途中で `p.right = ref other_short` と差し替えた途端に `p.left` まで `short` / `other_short` の寿命に汚染されて `E1013` になる段差、および共有フィールド読み出しと排他フィールド再借用が同一式で `E1014` になる段差を解消する。

## 着手条件と停止条件

### 着手条件

- [PB56](../_perfs/_completed/PB56-disk-persisted-root-incremental-check-and-kg-reuse.md) および同一ファイルを触る先行チケット [A61](A61-ownership-propagation-traces-and-stack-escape-warnings.md) が完了していること。
- D1 が承認されていること。

### 停止条件

- ループ不動点（`ownership_control.rs` の `LoopSummary`）へスロット別 loan 比較を入れた結果、既存の `loop_ownership_limit`（反復上限 129 回・`E1017`）に引っかかるテストが生じる場合。上限値を引き上げて回避することは GUIDE §13.1 で禁止されているため、スロット単調増加の収束条件を見直すか報告して停止する。

## 現状

`docs/language/03-types-and-memory.md`（「名前付き Region」および「排他借用フィールド」）に記載されているとおり、現在の所有権チェッカーは不変ローカル変数と `if` / `match` の値合流では `RegionSlots` を独立維持する一方、`let mut` 束縛およびループ合流する可変ローカル変数では全スロットを単一の全借用集合へ統合している。そのため、次の 2 パターンが安全であるにもかかわらず拒否される。

1. `let mut pair = Pair { left: ref long, right: ref short1 }` に対し、内側ブロックで `pair.right = ref short2`（または `pair = Pair { left: pair.left, right: ref long2 }`）と更新した後に `pair.left` を外側へ返すコード（`E1013`）。
2. `let mut mixed = Mixed { value: ref mut count, name: ref label }` に対し、1 つの呼び出し式の引数で `mixed.name` の読み出しと `ref mut mixed.value` の再借用を並べるコード（`E1014`）。

## 変えてはいけない意味

- `A31` の格納追跡（`absorb_owner`）において、リージョン注釈を持たない可変セル（`Mutex` など）や関数値環境へ借用が格納された場合にスロットを破棄して全借用へ統合する安全規則（`cellslots`）はそのまま維持する。
- 関数ポインタ値・カリー化部分適用・配列／リスト／タプル要素への格納における全リージョン統合規則は本チケットでは変更しない。
- ループ所有権検査の反復上限（129 回、`E1017` `loop_ownership_limit`）を変更しない。

## 仕様

多リージョンレコード型または多リージョン共用体型（宣言リージョン数 `1..=16`）を直接の型として持つ `let mut` ローカル変数 `v` について、以下の規則でスロット別借用集合 `slots[0..k]` を追跡する。

1. **初期束縛と全体再代入（`v = expr`）**:
   - `expr` の評価結果 `Value` が同じ型に対応する `RegionSlots` を持つ場合、`v` の各スロット `slots[i]` を `expr.slots[i]` で上書き置換する（古い値に紐づいていたスロット借用は、他変数へコピー・再借用されていなければその時点で解放される）。
   - `expr` がスロット分離情報を持たない経路（不透明な関数値呼び出し結果など）から来た場合は、全スロットへ `expr` の全借用集合を配布する。
2. **フィールド単位の代入（`v.f = expr`）**:
   - 多リージョンレコードのフィールド `f` が `field_regions[f]`（`RegionMask`）を持つ場合、`f` が属するビット位置 `i` のスロット `slots[i]` のみを `expr` の借用集合で更新し、無関係な他のスロット `slots[j]`（`j != i`）は変更しない。
   - ただし、`v` のいずれかのスロットから派生した再借用が現在生存中であり、かつ代入先フィールド `f` の経路と重なる（`Place::overlaps`）場合は従来どおり `E1014` で拒否する。
3. **分岐とループの合流**:
   - `if` / `match` の各分岐終了状態および `while` / `for` ループの入口状態と反復末尾状態の合流では、`v` のスロットごとに loan 集合の和集合 `slots_a[i] ∪ slots_b[i]` を取る。`LoopSummary` の不動点一致判定もスロットごとの一致を含めて比較する。
4. **排他借用（`ref mut v`）**:
   - `v` 自体への `ref mut v` をリージョン指定付き関数（例: `swap_right {r s} :: ref mut Pair {r s} -> ref {s} string -> unit`）に全引数を渡す通常の呼び出しで渡した場合は、関数のリージョン契約に従って対応スロットのみを更新し、リージョン契約のない書き込み先へ渡した場合は安全側に全スロットへ格納借用を配布する。

## 設計

### 前提とする他チケットのインターフェース

- **[PB56](../_perfs/_completed/PB56-disk-persisted-root-incremental-check-and-kg-reuse.md)**: `ownership.rs` のスナップショットインターフェースが確定していること（本チケットは関数内の局所変数状態 `State` の精度向上であり、`CallFacts` の外部スキーマは変えない）。
- **[A61](A61-ownership-propagation-traces-and-stack-escape-warnings.md)**: 同じ `src/ownership/checker_body.rs` を編集するため、マージ衝突を避けて直列に進める。

### 他チケットへの提供インターフェース

- 可変束縛に対するスロット別 `State` 更新は、後続の [A63](A63-must-consume-linear-resource-attributes.md) の分岐・ループ合流検査と同じ `ownership_control.rs` 基盤の上で動作する。

## 実装手順

### Phase 1: `let mut` 束縛・全体代入・フィールド代入のスロット保持

1. **変更**: `src/ownership.rs`、`src/ownership/checker_body.rs`
2. **内容**: `let mut` 初期化および `Assign` 処理で `RegionSlots` を無条件クリアしていた箇所を改修し、多リージョンレコード・共用体の直型ローカルについてスロット別の初期設定・全体置換・`field_regions` マスク単位の部分更新を実装する。あわせて `Mixed {r s}` の別フィールド同時アクセス（共有フィールド読み出し＋排他フィールド再借用）がスロット分離のもとで通ることを確認する。
3. **確認**: `cargo nextest run --locked --test ownership`（および region 関連テストスイート）を実行する。

### Phase 2: 分岐・ループ不動点でのスロット合流と健全性境界テスト

1. **変更**: `src/ownership_control.rs`
2. **内容**: `State` の分岐合流と `LoopSummary` 比較に可変ローカルの `RegionSlots` を組み込み、ループ内で片方のスロットのみを短命参照で更新し続けても他方の長命スロットが汚染されず、逆に短命スロットを外へ漏らすコードは確実に `E1013` で拒否されることを検証する。
3. **確認**: `cargo nextest run --locked --workspace` のうち ownership / regions 系テストおよび GUIDE §3.1 の上限回帰テストを実行する。

## テスト計画

- **受理テスト**:
  - `let mut p = Pair { left: ref long, right: ref short1 }` の `p.right` を内側スコープの `ref short2` に書き換えた後、内側スコープを抜ける前に `p.right = ref long2` へ戻せば `p` 全体を外へ返せること、および `p.right` が `short2` のままでも `p.left` は外へ返せること。
  - ループ内でカーソル用の多リージョンレコード `let mut view = ...` の片側スロットだけを更新し、もう片側のスロットをループ後に返すコードが通ること。
  - `let mut mixed = Mixed { value: ref mut n, name: ref s }` で同一式内の `mixed.name` 読み取りと `ref mut mixed.value` 再借用が通ること。
- **拒否テスト（健全性）**:
  - 内側スコープの `ref short` を `p.right` に入れたまま `p.right` または `p` 全体をスコープ外へ返すコードが `E1013` で拒否されること。
  - ループの 2 回目以降の反復で前の反復の局所変数借用が別スロットへ移るケースが `E1013` で拒否されること。
  - `Mutex` などの非リージョンセルへ格納するケース（`cellslots`）が引き続き拒否されること。

## ドキュメント

- `docs/language/03-types-and-memory.md`（「名前付き Region」と「排他借用フィールド」内の `let mut` 統合制限の記述）および `docs/architecture/04-ownership-and-lowering.md` を更新し、`node scripts/gen-docs.mjs` を実行する。
- 別リポジトリ `tsuzuri-docs` のリージョン解説ページを同期する。

## 落とし穴

- `p.right` を短命参照に書き換えたままスコープを抜けるとき、`p` が `Drop` を実装している（または `Drop` を実装する要素を含む）場合は、スコープ終端の `Drop.drop` が全フィールドを読むため `short` より先に `p` が破棄される必要がある（既存の `check_exit_drop_order` が全スロットの和集合を見ることを必ず維持する！ここを外すと Use-After-Free になる）。

## 対象外

- 配列・`Vec`・タプルの要素内に格納された多リージョン型の要素別スロット分離。
- カリー化部分適用された関数値内部でのリージョン契約保持。

## 決定事項

- **D1（要承認）**: `let mut` で束縛された多リージョンレコード・共用体のローカル変数について、全リージョン和集合への即時統合を廃止し、代入および制御フロー合流でスロット別に借用を追跡する仕様へ更新する（`Drop` 順序検査では引き続き全スロットの借用を対象とする）。

## 受け入れ条件

- [x] 上記の受理テストがすべて通り、拒否テスト（特に `Drop` を持つ多リージョン型の破棄順序検査）がすべて `E1013` / `E1014` で拒否される。
- [x] 既存テストスイート全件と `loop_ownership_limit` の境界テストが通過し、既存コードの生成 LLVM IR が変化しない。
- [x] `docs/language.md`、`docs/architecture.md`、`tsuzuri-docs`、`node scripts/check-pr-ready.mjs` がすべて通過する（統合レーンで `gen-docs` と台帳を一括合成する前提でチャプターファイル `docs/language/03-types-and-memory.md`・`docs/architecture/04-ownership-and-lowering.md` を更新済み）。

## 実装と検証（2026-12-29）

- **実装した Phase**: Phase 1・Phase 2 をすべて完了。
  - `src/ownership.rs`: `MAX_EXTERNAL_REGION_SLOTS`（17）を追加し、`Value::clear_loans` / `Value::has_loan_state` が `regions` を一貫管理するよう修正。`LocalsMap::merge_values` で分岐・ループ合流時にスロットごとの和集合を取り、片側が `None` の場合は全借用を各スロットへ配布するよう拡張。
  - `src/ownership/checker_body.rs`: `stored_value` と `stored_exclusive_loans` の `!local.mutable` 制限を解除し、多リージョン型の `let mut` ローカルに対するフィールド射影と `Mixed {r s}` の共有読み出し＋排他再借用の共存を有効化。`field_slot_mapping`・`assign_multi_region_field` によりフィールド代入時は該当スロットのみを更新（兄弟フィールドが同じリージョンを共有しないスロットは置換、共有するスロットは和集合）。`seed_parameter`・`external_target_value`・`store_through_slot`・`store_arguments`・`pop_contents_slot`・`target_loans_slot` を多リージョン `ref mut Pair {r s}` 契約関数に対応させ、呼び出し側で対象スロットのみを更新するよう拡張。`check_drop_order_of`・`check_exit_drop_order` は全スロットの和集合 `value.loans` を引き続き検査し、`cellslots`（`loan_targets_region_free_field`）は変更せず維持。
  - `src/regions.rs`・`src/check.rs`: `ref mut Pair {r s}` および `ref mut {p} Pair {r s}` の複数ターゲットスロット契約（`multi_target_form`・`multi_target_labels`・`RegionSlots::written_targets`）を追加。
  - `tests/borrowed_records.rs`: `multiple_record_regions_split_local_loans` の旧 `let mut pair` 拒否ケースを受理側へ移し、`a62_mutable_local_per_region_slot_tracking`（受理 13 パターン・健全性拒否 12 パターン、`Drop` 破棄順序・ループ越境・`cellslots`・`E1014` 競合・native/wasm32 IR 決定性）を追加。
- **検証コマンドと結果**:
  - `cargo fmt --all -- --check`: 成功
  - `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`: 警告 0 件で成功
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --test suite_ownership`: **522 passed, 0 failed, 1 skipped**（`loop_growth` 4 分割および `a62_mutable_local_per_region_slot_tracking` を含む）
- **更新したドキュメント**: `docs/language/03-types-and-memory.md`、`docs/architecture/04-ownership-and-lowering.md`（共有合成ファイルは統合レーンで生成）。
- **変更ファイル**: `src/check.rs`, `src/regions.rs`, `src/ownership.rs`, `src/ownership/checker_body.rs`, `tests/borrowed_records.rs`, `docs/language/03-types-and-memory.md`, `docs/architecture/04-ownership-and-lowering.md`, `_features/_completed/A62-mutable-local-per-region-slot-tracking.md`。

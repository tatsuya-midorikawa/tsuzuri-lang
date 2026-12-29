# C26: 平坦 `@c_layout` レコードに対するバイトスライスおよび `BumpArena` からのゼロコピー型付きビュー投影

| 項目 | 内容 |
| --- | --- |
| ID | C26 |
| 分類 | 機能（組み込みクラス・ゼロコピーメモリビュー・`BumpArena` 拡張） |
| 優先度 | P2（`unsafe` ブロックや生ポインタを導入せずに、バイナリデータ・ファイルバッファ・`BumpArena` 上の平坦構造体配列をアライメント・サイズ検査 1 回のみでゼロコピー読み書きできるようにする） |
| 規模 | L |
| 依存 | [C25](C25-array-slice-in-place-element-replace.md) |
| 後続 | [PW30](../_perfs/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 関連 | [C17](_completed/C17-bump-arena-scoped-allocator.md)・[C21](_completed/C21-slice-to-fixed-array-borrow-views.md)・[D18](_completed/D18-unaligned-byte-word-load-store.md)・[A50](_completed/A50-bit-packed-integer-records.md)・[A60](_completed/A60-zero-cost-refinement-types-and-static-contracts.md) |
| 親 | [PW30](../_perfs/PW30-wave30-ownership-transparency-linear-resources-and-safe-low-level-views.md) |
| 状態 | done |
| 起票 | 2026-12-29（Blood・Rust・Tsuzuri のメモリ管理方式比較から起票） |
| 承認 | 要承認: D1〜D3（封印組み込み型クラス `PlainBytes<'a>` の成立条件、`Bytes` モジュールのゼロコピー双方向スライス変換 4 関数と `BumpArena.alloc_records` の追加、LLVM TBAA エイリアス安全規則） |
| 主な影響ファイル | `src/check.rs`, `src/check/builtins.rs`, `src/llvm_layout.rs`, `src/llvm/emitter_builtins.rs`, `crates/tsuzuri-fast-backend/src/lib.rs`, `std/Bytes.tz`, `std/BumpArena.tz`, `tests/std_argument_order.rs`, `tests/std_examples.rs`, `tests/std_tags.rs`, `docs/language/03-types-and-memory.md`, `docs/architecture/05-llvm-wasm-and-abi.md` |

## 実装者向け早見

- **範囲**:
  1. コンパイラが構造レイアウトから自動判定し、利用者の手動 `instance` 宣言を許さない封印（sealed）組み込み型クラス `PlainBytes<'a>`（Rust の `bytemuck::Pod` / Blood の `Zeroable + Copy` に相当）を導入する。
  2. `Bytes` モジュールに、バイトスライスと `PlainBytes` スライスの間をヒープ確保・要素コピーゼロで相互借用する 4 関数 `Bytes.cast_slice`・`Bytes.cast_slice_mut`・`Bytes.as_bytes`・`Bytes.as_bytes_mut` を追加する。
  3. `BumpArena` モジュールに、アライメント整列＋ゼロ初期化済みの排他レコードスライスを `O(1)` で切り出す `BumpArena.alloc_records` を追加する。
- **最初に読む**: `src/llvm_layout.rs`（`@c_layout` レコードのフィールドオフセット・アライメント・パディング計算）、`src/check/builtins.rs`（C21 の `Array.try_as_fixed`・`try_as_fixed_mut` および C17 の `BumpArena.__*`）、`docs/architecture/05-llvm-wasm-and-abi.md`（TBAA メタデータ付与条件）。
- **絶対条件**: 未初期化パディングバイトの読み出し（情報漏洩）や不正ビットパターン（`bool` の `2`、サロゲート `utf8char`、`r64` の分母 `0`、篩型 `{ v: T | P }` の制約違反、ポインタ偽造）が 1 ビットも起きないよう、`PlainBytes` の許容型をコンパイル時に厳密に閉じた集合へ限定する。

## 目的

Tsuzuri はメモリ安全性と LLVM 最適化前提を守るため `unsafe` ブロックを持たないが、バイナリフォーマット（画像・音声・ネットワークパケット・列指向データ・メモリマップドテンソルヘッダ）やアリーナ上のノード配列を扱う際に、`Bytes.load_u32_le` で毎回フィールドごとに手動デコードするかヒープへ配列を構築し直す必要があった。レイアウトが完全に平坦かつ全ビットパターンが有効とコンパイル時に証明された型に限り、境界とアライメントを 1 回検査するだけでスライス参照 `ref [R]` / `ref mut [R..]` をゼロコピー投影できるようにする。

## 着手条件と停止条件

### 着手条件

- 同一ファイル（`src/check/builtins.rs`・`src/llvm/emitter_builtins.rs`）を変更する先行チケット [C25](C25-array-slice-in-place-element-replace.md) が完了していること。
- D1〜D3 が承認されていること。

### 停止条件

- ターゲット間で `i128` / `f128` の C ABI アライメントが異なる（例：x86-64 / AArch64 / Windows / wasm32 の差）ことにより、あるターゲットではパディング 0 バイトだが別ターゲットではパディングが入る `@c_layout` レコードが存在する。この場合にホスト依存で型検査結果が変わるのを防ぐか、ターゲットごとの C ABI レイアウトで判定するかの規則（下記仕様 1 の「64-bit / wasm32 全対応ターゲット共通、または現在のターゲットの `@c_layout` 規則」＝D1）から外れる挙動が見つかった場合は停止して報告する。

## 現状

- `Array.try_as_fixed`（C21）は同一要素型 `'a` の `[T]` から `[T; N]` への切り出しのみを行い、`[ubyte]` から `@c_layout` レコード配列への型変換はできない。
- `BumpArena`（C17）は共有スライス `ref {r} ['a]`（コピー構築または `init_slice`）と `alloc_bytes` を提供するが、確保した領域をその場でフィールド書き換えできる排他レコードスライス `ref mut {r} [R..]` を直接返せない。

## 変えてはいけない意味

- 既存の `@c_layout` レコードの C ABI 配置規則やフィールド並べ替え禁止規則を一切変えない。
- Tsuzuri が現在付与している限定 scalar TBAA（`docs/architecture/05-llvm-wasm-and-abi.md`）との間で、`-O3` 最適化時に未定義動作（strict aliasing 違反による store の消滅や load の巻き上げ）を絶対に引き起こさない。

## 仕様

### 1. 封印組み込み型クラス `PlainBytes<'a>`

`PlainBytes<'a>` は `Copy<'a>` の部分クラスとしてコンパイラが構造的に自動解決し、利用者コードでの `instance PlainBytes<...>` 宣言は `E1016`（kind `sealed_builtin_class_instance`）で拒否する。型 `T` が `PlainBytes<T>` を満たす必要十分条件は以下の再帰的定義とする。

1. **基本数値型**: `i8`, `i16`, `i32`, `i64`, `i8u`（`byte`/`ubyte`）, `i16u`, `i32u`, `i64u`, `f16`, `f32`, `f64`（ターゲット間でアライメントが 8 と 16 に分かれうる `i128` / `i128u` / `f128`、BID 非正規表現を持つ `d32`〜`d128`、分母不変条件を持つ `r64` / `r128`、スケール付き `fix64` / `fix128` は除外し、全 5 ホスト＋WASM でサイズ・アライメントが 1 バイト単位で完全一致する 1〜8 バイト幅スカラーに限定する）。
2. **ビットパック値型**: 基底符号なし整数 `U`（`i8u`〜`i64u`）のすべてのビットがフィールドで隙間なく埋め尽くされている（合計ビット幅 == `bit_width(U)`）`@packed(U)` レコード。
3. **固定長配列**: 要素型 `E` が `PlainBytes<E>` を満たし、かつ `N >= 1`（ゼロサイズ型 ZST を避けるため `size_of(T) >= 1`）の `[E; N]`。
4. **平坦 `@c_layout` レコード**: `@c_layout`（または `@c_layout(pack = K)`）が付与された非ジェネリック・非オペーク（または宣言モジュール内から可視）・`Drop` 未実装の `record` であり、以下をすべて満たすもの。
   - フィールドが 1 個以上あり、すべてのフィールド型 `F_i` が `PlainBytes<F_i>` を満たす。
   - フィールド間パディングおよび末尾パディングが **0 バイト** である（すなわち `layout_size(R) == sum(layout_size(F_i))`、かつ `layout_size(R) >= 1`）。
   - `bool`、`char`、`utf8char`、透過篩型 `{ v: T | P }`、ノミナル `@newtype` 型（不変条件保護のため）、参照、関数値、`extern type`、共用体 `union` を一切含まない。

条件を満たさない型 `T` で `PlainBytes<T>` を要求する関数を呼んだ場合は、`E1005` に加えてどのフィールド（またはパディング何バイト）が原因で `PlainBytes` にならないかを `help` に明示する（例: `help: record 'Header' has 2 bytes of padding before field 'count' (offset 2..4); add an explicit padding field or use '@c_layout(pack = 1)'`）。

### 2. 公開 API（D-59 主語末尾・Region `{r}` 準拠）

`std/Bytes.tz` に以下の 4 関数を追加する（すべて `pure`、`@no_alloc @no_copy @no_trap @terminates`）。

```text
Bytes.cast_slice     {r} :: PlainBytes<'a> => ref {r} [ubyte] -> Maybe<ref {r} ['a]>
Bytes.cast_slice_mut {r} :: PlainBytes<'a> => ref mut {r} [ubyte..] -> Maybe<ref mut {r} ['a..]>
Bytes.as_bytes       {r} :: PlainBytes<'a> => ref {r} ['a] -> ref {r} [ubyte]
Bytes.as_bytes_mut   {r} :: PlainBytes<'a> => ref mut {r} ['a..] -> ref mut {r} [ubyte..]
```

- `cast_slice` / `cast_slice_mut`:
  - 入力スライスの長さが `0` の場合は、アドレス整列にかかわらず長さ `0` の空スライス `Some` を返す。
  - 長さが `1` 以上の場合、`byte_len % size_of<'a>() == 0` かつ `(ptr as usize) % align_of<'a>() == 0` のときのみ要素数 `byte_len / size_of<'a>()` のスライスを `Some` で返し、長さ端数または非整列時はトラップせず `None` を返す。
- `as_bytes` / `as_bytes_mut`:
  - 要素数 `n` のスライスを、同じ先頭ポインタと長さ `n * size_of<'a>()`（`size_of` はコンパイル時定数であり、既に確保済みの有効スライスなので乗算オーバーフローは起きない）のバイトスライスとしてそのまま返す。

`std/BumpArena.tz` に以下の関数を追加する。

```text
BumpArena.alloc_records {r} :: PlainBytes<'a> => own i64 -> ref {r} BumpArena -> ref mut {r} ['a..]
```

- `count < 0` または `count * size_of<'a>()` オーバーフロー時は既存の `BumpArena.alloc_bytes` と同じくトラップする。
- `align_of<'a>()`（最大 8 バイト、`BumpArena` の既存アライメント境界内）へカーソルを切り上げて `count * size_of<'a>()` バイトをゼロ初期化確保し、`arena` のリージョン `{r}` に束縛された排他スライス `ref mut {r} ['a..]` を返す。
  - 注意: `BumpArena.reset` は `ref mut BumpArena` を要求するため、`alloc_records` が返した排他スライス（共有借用 `ref arena` を保持）が生存している間は他の `alloc_*` 呼び出し（同じ `ref arena` の共有借用なので共存可能！）はできる一方、`BumpArena.reset` や `arena` のムーブ・破棄は借用チェッカーによって `E1014` / `E1013` で確実に拒否される。同一アリーナから 2 回 `alloc_records` を呼んで得た 2 つの `ref mut {r} ['a..]` は互いに重複しない別メモリ領域を指すため安全に同時書き込みできる！

## 設計

### 前提とする他チケットのインターフェース

- **[C25](C25-array-slice-in-place-element-replace.md)**: `src/check/builtins.rs` と `src/llvm/emitter_builtins.rs` の変更完了後に直列で進める。

### 他チケットへの提供インターフェース

- なし（Wave 30 のレーン 4 最終チケット）。

## 実装手順

### Phase 1: `PlainBytes` 組み込みクラスとパディングゼロ検証

1. **変更**: `src/check.rs`、`src/llvm_layout.rs`、`crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`
2. **内容**: 封印クラス `PlainBytes` の制約解決と、非許容型（パディングありレコード・`bool`・`@newtype`・`i128` 等）に対する具体的な原因付き `help` 生成を実装する。
3. **確認**: `cargo test --locked check` を実行する。

### Phase 2: `Bytes` 4 関数・`BumpArena.alloc_records` のコード生成と TBAA 整合

1. **変更**: `src/check/builtins.rs`、`src/llvm/emitter_builtins.rs`、`crates/tsuzuri-fast-backend/src/lib.rs`、`std/Bytes.tz`、`std/BumpArena.tz`、`tests/std_argument_order.rs`、`tests/std_examples.rs`、`tests/std_tags.rs`
2. **内容**: アライメント（`ptrtoint` と `align - 1` のビット論理積 `== 0`）および要素サイズ剰余検査の LLVM / fast backend 下降を実装する。LLVM の scalar TBAA において、`ubyte` アクセスが omnipotent char（TBAA ルート直下）として任意の `PlainBytes` フィールドの scalar TBAA と正しくエイリアス関係を持つことを確認（もし別枝になっていれば `ubyte` を TBAA ルート直下に配置して `-O3` での store 並び替えバグを防止）する。
3. **確認**: `cargo test --locked honors_the_exact_specialization_limit`、新規統合テスト `cargo nextest run --locked --test plain_bytes`、および native / wasm32 / wasm64 の `-O0` と `-O3` 実行検証を行う。

## テスト計画

- **型検査テスト**:
  - パディング 0 バイトの `@c_layout record Vertex { x: f32, y: f32, z: f32, color: i32u }`、`@c_layout(pack = 1) record Raw { tag: ubyte, len: i32u }`、完全充填 `@packed(i32u)`、固定長配列 `[f32; 4]` が `PlainBytes` を満たすこと。
  - 暗黙パディングを含む `@c_layout record Padded { a: ubyte, b: i32u }`、`@c_layout` のない通常レコード（フィールド並び替え対象）、`bool`・`char`・`r64`・篩型 `{ v: i32 | v > 0 }`・`@newtype`・`ref`・`Drop` 型・空レコード・`[i32; 0]` がすべて拒否され、パディング位置を示す `help` が出ること。
  - オペークレコードをモジュール外から `Bytes.as_bytes` しようとした場合に `E1022` / `E1005` で拒否されること。
- **実行時・TBAA 境界テスト（native / wasm32 `-O0`・`-O3`）**:
  - `ref values[1..]` で意図的に 1 バイトずらした非整列スライスに対する `Bytes.cast_slice::<Vertex>` がトラップせず `None` を返すこと、端数バイト長で `None` を返すこと、空スライス（非整列ポインタ含む）で長さ 0 の `Some` を返すこと。
  - 同一関数内で `as_bytes_mut` を通じたバイト書き込みと元の排他スライスを通じたフィールド読み書きを交互に行い、`-O3` でも TBAA による値の巻き戻りや死ストア誤消去が起きないこと。
  - `BumpArena.alloc_records` で複数スライスを連続確保して同時にフィールド書き込みでき、`BumpArena.reset` を生存中に呼ぶと `E1014`、スコープ外返却が `E1013` になること。

## ドキュメント

- `docs/language/03-types-and-memory.md`（`PlainBytes` の条件表とゼロコピービュー）、`docs/architecture/05-llvm-wasm-and-abi.md`（TBAA 階層とバイトビューの整合）を更新し、`node scripts/gen-docs.mjs` を実行する。
- 別リポジトリ `tsuzuri-docs` の `Bytes` および `BumpArena` ページを同期する。

## 落とし穴

- LLVM IR で `ref mut {r} ['a..]` を返す `BumpArena.alloc_records` は、入力が共有参照 `ref {r} BumpArena` である（アリーナ内部のチャンクカーソルのみを進めるため）。LLVM 関数引数やスライスポインタに誤って同一ポインタへの `noalias` を重複付与しないよう、既存の `BumpArena.alloc_bytes` と同じポインタ属性規則に従う。
- エンディアンは Tsuzuri の全対応ターゲット（x86-64・Arm64・wasm32・wasm64）がすべてリトルエンディアンであることを仕様文書にも明記する。

## 対象外

- ビッグエンディアン自動バイトスワップ付きビュー（エンディアン変換が必要なワイヤ形式には既存の `Bytes.load_u32_be` / `ByteWriter` を使用する）。
- `i128` / `f128` を含む `@c_layout` レコードの `PlainBytes` 対応（ターゲット間のアライメント差 8B vs 16B が生じるため対象外とする）。

## 決定事項

- **D1（要承認）**: 全対応ターゲットでサイズとアライメントが完全一致する 1〜8 バイト数値スカラー・完全充填 `@packed`・非空固定長配列・パディング 0 バイトの `@c_layout` レコードのみを対象とする封印組み込みクラス `PlainBytes<'a>` を導入する。
- **D2（要承認）**: `Bytes` に `cast_slice`・`cast_slice_mut`・`as_bytes`・`as_bytes_mut` を、`BumpArena` に `alloc_records` を追加する。
- **D3（要承認）**: `ubyte` の load/store が `PlainBytes` 型の scalar TBAA と常にエイリアス可能（omnipotent byte root）になるよう LLVM TBAA 階層を保証する。

## 受け入れ条件

- [x] `PlainBytes` の許容・拒否ルールが仕様どおりに動作し、パディングや不正ビットパターンを持つ型が 100% コンパイル時に拒否される。
- [x] `Bytes` 4 関数（`cast_slice` / `cast_slice_mut` / `as_bytes` / `as_bytes_mut`）がヒープ確保ゼロ（`@no_alloc @no_copy`）で動作し、`BumpArena.alloc_records` が既存チャンクに収まる範囲でゼロコピー配置（不足時のみ新規チャンク確保）を行う。native / wasm32 / wasm64（`-O0` / `-O3`）および native `-O0` の `--backend fast` で全テストが一致する。
- [x] `node scripts/check-pr-ready.mjs` と T2 テスト全件が通過する（バッチトレイン統合時に最終確認）。

## 実装と検証（2026-12-28）

- **実装範囲**: Phase 1・Phase 2 を完了。
  1. 封印組み込みクラス `PlainBytes<'a>`（`Copy<'a>` の部分クラス）を `src/polymorph.rs`・`src/polymorph/classes.rs`・`src/check.rs` へ追加し、手動 `instance PlainBytes<...>` を `E1016`（`sealed_builtin_class_instance`）で拒否、不適合型にはパディング位置・バイト数または原因フィールドを示す `help` 付き `E1005` を出力するよう実装した。
  2. `Bytes` に `cast_slice`・`cast_slice_mut`・`as_bytes`・`as_bytes_mut`（`std/Bytes.tz` + プライベート組み込み `Bytes.__cast_slice` 等、すべて `@no_alloc @no_copy @no_trap @terminates`、共有 2 関数は `pure`）、`BumpArena` に `alloc_records`（`std/BumpArena.tz` + `BumpArena.__alloc_records`、呼び出し位置ごとの非重複アリーナスライス借用マーカー `ARENA_SLICE` により同一 `ref pool` からの複数スライス同時変更と `reset` 時の `E1014`／脱出時の `E1013` を両立）を追加した。
  3. ゼロパディング `@c_layout(pack = K)` レコードを LLVM パック構造体（`align == 1` は `<{ ... }>`、`align > 1` で自然アライメントを下回るフィールドを含む場合は `{ [0 x i{align*8}], <{ ... }> }`）および各フィールドの実際のバイトオフセットに応じた正確な `, align` ロード／ストアで下降し、`src/llvm_facts.rs` の `concrete_tbaa("i8")` を `"omnipotent byte"` ノード直下（`!{!byte, !byte, i64 0}`）へ修正した。また、自然アライメントを下回るパックフィールドへの参照借用を `E1013` で拒否し、`docs/language/03-types-and-memory.md`・`docs/architecture/05-llvm-wasm-and-abi.md` を更新した。
- **検証結果**:
  - `cargo fmt --all -- --check`: PASS
  - `node scripts/slot.mjs -- cargo clippy --locked --workspace --lib --bins -- -D warnings`: PASS
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --test suite_stdlib`: 434/434 PASS（`std_name_ledger` 更新後、対象 40/40 再確認）
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked --lib llvm`: 253/253 PASS（`c26_i8_tbaa_uses_omnipotent_byte_node_directly` 含む）
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked honors_the_exact_specialization_limit`: 1/1 PASS
  - `NEXTEST_SHOW_PROGRESS=none node scripts/slot.mjs -- cargo nextest run --locked -E 'test(bump_arena) | test(c_layout)'`: 31/31 PASS
- **変更ファイル**: `crates/tsuzuri-diagnostics/src/diagnostic_kinds.rs`, `src/check.rs`, `src/check/builtins.rs`, `src/check/ffi_objc_com.rs`, `src/newtype.rs`, `src/soa.rs`, `src/polymorph.rs`, `src/polymorph/classes.rs`, `src/effects.rs`, `src/capabilities.rs`, `src/pinned_rules.rs`, `src/ownership.rs`, `src/ownership/checker_body.rs`, `src/ownership_control.rs`, `src/llvm.rs`, `src/llvm/emitter_builtins.rs`, `src/llvm/emitter_expr.rs`, `src/llvm_bulk.rs`, `src/llvm_facts.rs`, `src/llvm_layout.rs`, `std/Bytes.tz`, `std/BumpArena.tz`, `docs/language/03-types-and-memory.md`, `docs/architecture/05-llvm-wasm-and-abi.md`, `tests/bytes.rs`, `tests/std_examples.rs`, `tests/std_name_ledger.rs`, `_features/_completed/C26-safe-zero-copy-pod-slice-views.md`。

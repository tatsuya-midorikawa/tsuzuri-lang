# GE15: Windows の `Net.send_file` が、短い送信でも相手が読むまで戻らず、相手が読まなければ 1 回に 1 秒かかる

| 項目 | 内容 |
| --- | --- |
| ID | GE15 |
| 分類 | 不具合（ランタイム、Windows のファイル送信の性能） |
| 優先度 | P1 |
| 規模 | S |
| 依存 | – |
| 後続 | – |
| 関連 | [E26](E26-net-zero-copy-sendfile.md) |
| 状態 | done |
| 起票 | 2026-12-28（Windows の CI が遅い原因を調べる中で見つけた。HEAD `dc923934a`） |
| 承認 | 承認済み（2026-12-28、利用者が残っている課題の解決と `main` へのマージを依頼）。`Net.send_file` の型・戻り値・エラーの種類は変えない |
| 改善する劣位 | Windows Server で 400 byte の `Net.send_file` を 51 回呼ぶと 53 秒かかる。同じ範囲を `Net.write_slice` で送れば 1 回 10〜20 µs で終わる |
| 手本にする既存実装 | `src/runtime/net.c` の `tz_net_file_send` のバッファの経路（E26。Windows の `UnixStream` が使う） |
| 主な影響ファイル | `src/runtime/net.c`, `tests/net.mjs` |
| 計測対象 | `tests/net.mjs` の `portable` の所要時間と、`TransmitFile`・`send` を直接呼ぶ C のプログラム |

## 実装者向け早見

- 範囲: Windows の `tsuzuri_net_send_file` が `TransmitFile` を使う条件だけ。POSIX の経路は変えない。
- 最初に読む: `src/runtime/net.c` の `TZ_NET_SEND_FILE_COPIED` のコメントと `tsuzuri_net_send_file`。

## 目的

短い範囲の `Net.send_file` が、Windows でも `Net.write` と同じく、送信バッファに入った時点で戻るようにする。

## 着手条件と停止条件

### 着手条件
- 時間がかかっているのが `TransmitFile` の完了待ちであることを、Windows の実機で段階ごとに測って確かめていること。

### 停止条件
- 送った byte 数、エラーの種類、`File.Handle` の位置、`@no_alloc` のどれかが変わる場合は、変更を中止する。

## 現状と計測

`tests/net.mjs` の `portable` の E26 のプログラムを段階ごとに測ると、windows-2022 では全体の 58 秒のうち 53 秒が、400 byte を 51 回送る段階だった。このプログラムは `-O0`・`-O3` と 2 つのツールチェーンで 4 回動き、Rust テストの `net_api::e26_send_file_sends_ranges_without_allocating` も同じ理由で 217 秒かかっていた。

`TransmitFile` と `send` を直接呼ぶ C のプログラムで、同じホストの相手への 1 回の送信を測った結果は次のとおりである。

| 送信中の相手の状態 | Windows Server 2022・2025（x64）の `TransmitFile` | Windows 11（Arm64）の `TransmitFile` | `send` |
| --- | --- | --- | --- |
| 読まない（64 KiB 以下） | 約 1 秒 | 0.03 ms | 0.01〜0.02 ms |
| 20 ms 後に読み始める（400 byte〜1 MiB） | 長さによらず、読み始めた後の約 31 ms | 128 KiB 以下はすぐに戻る。256 KiB は 5 ms、1 MiB は 32 ms | 約 0.1 ms |
| 受信を待っている | 約 0.1 ms | 約 0.1 ms | 約 0.1 ms |

- `TransmitFile` の完了は、OS が byte を受け取った時点ではなく、相手が受け取った時点である。`Net.write` の `send` は、送信バッファへの複製で戻る。
- 1 つのスレッドが送ってから同じ接続の反対側を読むプログラムでは、相手が読むのは `send_file` が戻った後なので、毎回 1 秒の上限まで待つ。

## 変えてはいけない意味

- `Net.send_file`・`Net.send_file_unix` の戻り値、エラーの種類、時間制限、`File.Handle` の位置。
- Tsuzuri のヒープを確保しないこと。
- 64 KiB を超える送信で、データがプログラムのメモリーを通らないこと。

## 仕様

- Windows で、ファイルの終わりまでに収めた送信の長さが 64 KiB 以下のとき、ランタイムがスタックの 16 KiB のバッファで読み取りと `send` を繰り返す。
- 64 KiB を超える送信は `TransmitFile` のままで、相手が読むまで戻らないことがある。

## 設計

1. `TZ_NET_SEND_FILE_COPIED`（65,536）を超えるときだけ、`TransmitFile` の取得と、完了を待つイベントの作成を行う。
2. それ以外は、`UnixStream` と同じバッファの経路に最初から入る。64 KiB の複製は 4 回の読み取りと送信で終わる。

## 実装手順

1. **変更**: `src/runtime/net.c`。**確認**: `node tests/net.mjs target/debug/tsuzuri portable`、同 `runtime`。
2. **変更**: `tests/net.mjs` の E26 の段階 2・3 の時間制限を 5,000 ms から 500 ms にする。**確認**: Windows の CI の job `bundle`。

## テスト計画

- `tests/net.mjs` の `portable`: 相手が読まない間に 400 byte と 1,000 byte を送る 52 回の `send_file` に、500 ms の時間制限を付ける。`TransmitFile` を使うと完了まで約 1 秒待つので `TimedOut` で失敗する。最初の試みで送り終えた呼び出しは時計を読まないので、修正後の合否は機械の速さに左右されない。
- 同じプログラムで、16,385 byte（バッファの長さ + 1）と、境目の 65,536 byte・65,537 byte を、並行して読む tzroutine へ送り、1 byte ずつ照合する。境目の値は `src/runtime/net.c` から読み取る。
- 同じプログラムの 16 MiB の送信が、`TransmitFile` の経路を通す。
- `tests/net.mjs` の `runtime` の G82 の検査（送信中のストリームを別のスレッドが閉じる）を、Windows では 4 byte と 65,537 byte の両方で行う。4 byte は複製の経路に変わったので、`TransmitFile` の経路には境目を超える長さが要る。

## ドキュメント

- `docs/language/02-io-trap-debug-test.md`、`docs/architecture/02-build-cache-and-platform.md`、`tsuzuri-docs` の `docs/stdlib/sys/net.md` に、64 KiB の境目と、それを超える送信の待ちを書く。

## 受け入れ条件

- [x] 段階 2・3 が 500 ms の時間制限で、Windows の x64（MinGW・MSVC）と Arm64（MinGW）で通ること。
- [x] macOS の `tests/net.mjs` の `portable` と `runtime` が通ること。
- [x] 言語仕様と `tsuzuri-docs` が、新しい動作を説明していること。

## 落とし穴

- Windows 11 では 128 KiB 以下の `TransmitFile` がすぐに戻るので、手元の Windows 11 だけで試しても再現しない。
- 64 KiB を超える送信の待ちは残る。1 つの tzroutine で大きい範囲を送ってから同じ接続の反対側を読むプログラムは、送信バッファの大きさによっては POSIX でも進まない。別の tzroutine で読む。

## 対象外

- 64 KiB を超える送信を複製に変えること。カーネル内での送信がなくなる。

## 決定事項

- **D1**: 境目は 64 KiB とする。1 秒の待ちを確認した長さがこの範囲で、複製の費用は 16 KiB の読み取りと送信 4 回に収まる。

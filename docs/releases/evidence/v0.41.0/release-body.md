## Summary
- FlistWalker `v0.41.0`（公開日 2026-12-28）
- **Adaptive Walker を高速化しました。** FileList を使わずにフォルダーを直接走査するとき、大量のファイルを一覧に取り込む時間を短縮しました。設定の変更は不要です。
- 検索結果が多いときも、名前順で上位の候補をより早く取り出せます。
- [v0.40.0 からの全変更](https://github.com/ShinjiKawamura255/flist-walker/compare/v0.40.0...v0.41.0)

**Adaptive Walker の実測値**（[改善ごとの比較](https://github.com/ShinjiKawamura255/flist-walker/pull/351)）

| 環境と件数 | 測定区間 | 改善前 → 改善後の中央値 | 短縮率 |
| --- | --- | ---: | ---: |
| Mac（Apple シリコン）10万件 | 索引の更新要求から検索結果の確定まで | 346.4 → 145.2 ms | **58.1%** |
| Mac（Apple シリコン）50万件 | 索引の更新要求から検索結果の確定まで | 1,960.3 → 765.7 ms | **60.9%** |
| Windows 実機の GUI 10万件 | 再走査の開始から最後の候補を GUI に送信するまで | 294.0 → 182.5 ms | **37.9%** |

- Mac では v0.40.0 公開直後の基準版と、Walker の共通処理を改善した版を比較しました。実ファイルを使い、検索欄を空にしてプレビューと除外をオフにし、画面を描画せずに測定しました。各版で10万件は15回、50万件は9回の中央値です。
- Windows では共通処理の改善後に、Windows 専用の改修を加える前後で比較しました。走査中に検索語を入力し、両版を交互に各4回測定しました。送信後の表示時間は含みません。キー入力への応答時間に改善は見られませんでした。

## Downloads
Windows で CLI / TUI を使う場合は `fw-0.41.0-windows-x86_64.exe` を個別にダウンロードしてください。GUI 用 ZIP には含まれません。

- [FlistWalker-0.41.0-linux-x86_64](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-linux-x86_64)
- [FlistWalker-0.41.0-linux-x86_64.tar.gz](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-linux-x86_64.tar.gz)
- [FlistWalker-0.41.0-linux-x86_64.README.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-linux-x86_64.README.txt)
- [FlistWalker-0.41.0-linux-x86_64.LICENSE.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-linux-x86_64.LICENSE.txt)
- [FlistWalker-0.41.0-linux-x86_64.THIRD_PARTY_NOTICES.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-linux-x86_64.THIRD_PARTY_NOTICES.txt)
- [fw-0.41.0-linux-x86_64](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/fw-0.41.0-linux-x86_64)
- [FlistWalker-0.41.0-windows-x86_64.exe](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-windows-x86_64.exe)
- [FlistWalker-0.41.0-windows-x86_64.zip](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-windows-x86_64.zip)
- [FlistWalker-0.41.0-windows-x86_64.README.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-windows-x86_64.README.txt)
- [FlistWalker-0.41.0-windows-x86_64.LICENSE.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-windows-x86_64.LICENSE.txt)
- [FlistWalker-0.41.0-windows-x86_64.THIRD_PARTY_NOTICES.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-windows-x86_64.THIRD_PARTY_NOTICES.txt)
- [fw-0.41.0-windows-x86_64.exe](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/fw-0.41.0-windows-x86_64.exe)
- [FlistWalker-0.41.0-macos-x86_64](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-macos-x86_64)
- [FlistWalker-0.41.0-macos-x86_64-app.zip](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-macos-x86_64-app.zip)
- [FlistWalker-0.41.0-macos-x86_64.tar.gz](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-macos-x86_64.tar.gz)
- [FlistWalker-0.41.0-macos-x86_64.README.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-macos-x86_64.README.txt)
- [FlistWalker-0.41.0-macos-x86_64.LICENSE.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-macos-x86_64.LICENSE.txt)
- [FlistWalker-0.41.0-macos-x86_64.THIRD_PARTY_NOTICES.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-macos-x86_64.THIRD_PARTY_NOTICES.txt)
- [fw-0.41.0-macos-x86_64](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/fw-0.41.0-macos-x86_64)
- [FlistWalker-0.41.0-macos-arm64](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-macos-arm64)
- [FlistWalker-0.41.0-macos-arm64-app.zip](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-macos-arm64-app.zip)
- [FlistWalker-0.41.0-macos-arm64.tar.gz](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-macos-arm64.tar.gz)
- [FlistWalker-0.41.0-macos-arm64.README.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-macos-arm64.README.txt)
- [FlistWalker-0.41.0-macos-arm64.LICENSE.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-macos-arm64.LICENSE.txt)
- [FlistWalker-0.41.0-macos-arm64.THIRD_PARTY_NOTICES.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/FlistWalker-0.41.0-macos-arm64.THIRD_PARTY_NOTICES.txt)
- [fw-0.41.0-macos-arm64](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/fw-0.41.0-macos-arm64)
- [SHA256SUMS](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/SHA256SUMS)
- [SHA256SUMS.sig](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.41.0/SHA256SUMS.sig)

## Added
- なし。

## Changed
- フォルダーを直接走査するとき、一度に受け渡す件数を調整して一覧への取り込みを高速化しました。Windows ではパスの処理も効率化しました。
- フォルダーの読み取り待ちに必要な処理を減らし、ファイル種別の判定を待つ間の不要な再描画も減らしました。
- `All matches` で名前順を選んだとき、表示上限に収まる候補を先に選んで並べます。名前順・パス順で検索語を変更すると、古い検索の処理を早めに打ち切ります。
- CLI で50万件すべてが一致するテスト用 FileList から名前の昇順で100件を返す検索は、Mac で **90 → 48 ms**、Windows で **430 → 291 ms** に短縮しました。Walker 改善後の版と、さらに[名前順を高速化した版](https://github.com/ShinjiKawamura255/flist-walker/pull/352)を事前実行後に交互に各5回測った中央値で、索引作成は除いています。
- 検索結果の強調表示にかかる処理を減らしました。テキストプレビューでは、文字コードの判定に使ったデータを先頭ページにも使い、同じ範囲の読み直しを省きました。

## Fixed
- Walker の再走査を停止したとき、検索欄が空でも直前に確定した一覧の `FILE`・`DIR` 表示が保たれるようにしました。
- 停止後の再開案内が重複したり、他の通知を上書きしたりする問題を修正しました。`Stop All Indexing` で全タブを停止した後は、`Refresh Index` で現在のタブだけが再開することを案内します。

## Breaking
- なし。

## Deprecated
- なし。

## Security
- 検索履歴は既定で平文で保存されます。保存を止めるには実行時設定で `history_persist_disabled=true` を指定してください。
- 自動更新では、埋め込み公開鍵で `SHA256SUMS.sig` の署名を検証してから、`SHA256SUMS` とダウンロードしたファイルのハッシュ値を照合します。

## Known issues
- Windows でウィンドウに 5 ms 間隔でキーイベントを自動送信すると、検索語の一部が欠けることがあります。実際のキーボードでの再現は未確認です。開く前や実行する前に、検索語と選択したファイルを確認してください。文字が欠けていたら通常の速さで入力し直し、選択対象を再確認してください。
- macOS 向け配布物は Apple の公証を受けていません。
- v0.24.3 では自動更新できません。FlistWalker と `fw` を終了し、利用中と同じ種類の実行ファイルと `SHA256SUMS` を取得してください。ハッシュ値を照合し、旧版をバックアップしてから手動で置き換え、起動後にバージョンを確認してください。v0.24.4 以降では通常の自動更新を利用できます。

## Verify checksum
同じリリースの `SHA256SUMS` と、ダウンロードしたファイルの SHA-256 を照合してください。

PowerShell

```powershell
Get-FileHash -Algorithm SHA256 .\FlistWalker-0.41.0-windows-x86_64.exe
Get-FileHash -Algorithm SHA256 .\FlistWalker-0.41.0-windows-x86_64.zip
```

Bash（一覧にある全ファイルを同じディレクトリに取得した場合）

```bash
sha256sum -c SHA256SUMS
```

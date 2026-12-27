## Summary
- FlistWalker `v0.40.0`（公開日 2026-12-27）
- 大きな一覧の読み込み中でも、検索語を変えながら結果を確認しやすくなりました。検索に使うスレッド数を変えても、同じ一覧と検索条件で同じ順位が得られます。
- 新しい保存方法 `Cache only` では、`FileList.cache` が一覧本体です。削除すると一覧の再作成が必要です。既存のテキスト一覧は引き続き優先されます。
- [FileList の保存方法](https://github.com/ShinjiKawamura255/flist-walker/blob/v0.40.0/README-ja.md#filelist-の保存方法) ・ [v0.39.0 からの全変更](https://github.com/ShinjiKawamura255/flist-walker/compare/v0.39.0...v0.40.0)

## Downloads
Windows で CLI / TUI を使う場合は `fw-0.40.0-windows-x86_64.exe` を個別にダウンロードしてください。GUI 用 ZIP には含まれません。

- [FlistWalker-0.40.0-linux-x86_64](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-linux-x86_64)
- [FlistWalker-0.40.0-linux-x86_64.tar.gz](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-linux-x86_64.tar.gz)
- [FlistWalker-0.40.0-linux-x86_64.README.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-linux-x86_64.README.txt)
- [FlistWalker-0.40.0-linux-x86_64.LICENSE.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-linux-x86_64.LICENSE.txt)
- [FlistWalker-0.40.0-linux-x86_64.THIRD_PARTY_NOTICES.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-linux-x86_64.THIRD_PARTY_NOTICES.txt)
- [fw-0.40.0-linux-x86_64](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/fw-0.40.0-linux-x86_64)
- [FlistWalker-0.40.0-windows-x86_64.exe](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-windows-x86_64.exe)
- [FlistWalker-0.40.0-windows-x86_64.zip](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-windows-x86_64.zip)
- [FlistWalker-0.40.0-windows-x86_64.README.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-windows-x86_64.README.txt)
- [FlistWalker-0.40.0-windows-x86_64.LICENSE.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-windows-x86_64.LICENSE.txt)
- [FlistWalker-0.40.0-windows-x86_64.THIRD_PARTY_NOTICES.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-windows-x86_64.THIRD_PARTY_NOTICES.txt)
- [fw-0.40.0-windows-x86_64.exe](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/fw-0.40.0-windows-x86_64.exe)
- [FlistWalker-0.40.0-macos-x86_64](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-macos-x86_64)
- [FlistWalker-0.40.0-macos-x86_64-app.zip](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-macos-x86_64-app.zip)
- [FlistWalker-0.40.0-macos-x86_64.tar.gz](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-macos-x86_64.tar.gz)
- [FlistWalker-0.40.0-macos-x86_64.README.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-macos-x86_64.README.txt)
- [FlistWalker-0.40.0-macos-x86_64.LICENSE.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-macos-x86_64.LICENSE.txt)
- [FlistWalker-0.40.0-macos-x86_64.THIRD_PARTY_NOTICES.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-macos-x86_64.THIRD_PARTY_NOTICES.txt)
- [fw-0.40.0-macos-x86_64](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/fw-0.40.0-macos-x86_64)
- [FlistWalker-0.40.0-macos-arm64](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-macos-arm64)
- [FlistWalker-0.40.0-macos-arm64-app.zip](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-macos-arm64-app.zip)
- [FlistWalker-0.40.0-macos-arm64.tar.gz](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-macos-arm64.tar.gz)
- [FlistWalker-0.40.0-macos-arm64.README.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-macos-arm64.README.txt)
- [FlistWalker-0.40.0-macos-arm64.LICENSE.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-macos-arm64.LICENSE.txt)
- [FlistWalker-0.40.0-macos-arm64.THIRD_PARTY_NOTICES.txt](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/FlistWalker-0.40.0-macos-arm64.THIRD_PARTY_NOTICES.txt)
- [fw-0.40.0-macos-arm64](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/fw-0.40.0-macos-arm64)
- [SHA256SUMS](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/SHA256SUMS)
- [SHA256SUMS.sig](https://github.com/ShinjiKawamura255/flist-walker/releases/download/v0.40.0/SHA256SUMS.sig)

## Added
- タブ名をダブルクリックして名前を変更できる。Enter で確定し、空欄で確定するとフォルダー名に戻る。タブを復元すると指定した名前も戻る。
- テキスト一覧がないフォルダーで `File List...` → `Create File List` → `Cache only` を選ぶと、`FileList.txt` を作らずに一覧を保存できる。自動更新や親一覧からの参照には `Include FileList.txt` を選ぶ。

## Changed
- 大きな `FileList.cache` の読み込みと途中検索を高速化した。読み込み中も `Entries` を滑らかに更新し、同じ検索条件で全件の順位を確定するまで、途中の検索結果と一致件数を表示する。
- キャッシュから一覧を読み込んだとき、画面に `Source: FileList (FileList.cache)` と表示する。

## Fixed
- 同じ候補を同じ順序で検索しても、スレッド数や絞り込みの過程によって検索順位が変わる問題を修正した。同点の場合は元の一覧で先にある候補を優先する。
- 一覧の読み込み中にタブを切り替えて戻ると、検索結果の順序や選択位置が失われることがある問題を修正した。
- FileList の読み込み中に検索語を消すと、結果の件数が正しく表示されないことがある問題を修正した。
- 一覧の再読み込み中に、末尾に区切り文字があるフォルダーの検索語の強調位置がずれる問題を修正した。

## Breaking
- なし。

## Deprecated
- なし。

## Security
- 検索履歴は既定で平文で保存されます。保存を止めるには実行時設定で `history_persist_disabled=true` を指定してください。
- 自動更新では、埋め込み公開鍵で `SHA256SUMS.sig` の署名を検証してから、`SHA256SUMS` とダウンロードしたファイルのハッシュ値を照合します。

## Known issues
- macOS 向け配布物は Apple の公証を受けていません。
- v0.24.3 では自動更新できません。FlistWalker と `fw` を終了し、利用中と同じ種類の実行ファイルと `SHA256SUMS` を取得してください。ハッシュ値を照合し、旧版をバックアップしてから手動で置き換え、起動後にバージョンを確認してください。v0.24.4 以降では通常の自動更新を利用できます。

## Verify checksum
同じリリースの `SHA256SUMS` と、ダウンロードしたファイルの SHA-256 を照合してください。

PowerShell

```powershell
Get-FileHash -Algorithm SHA256 .\FlistWalker-0.40.0-windows-x86_64.exe
Get-FileHash -Algorithm SHA256 .\FlistWalker-0.40.0-windows-x86_64.zip
```

Bash（一覧にある全ファイルを同じディレクトリに取得した場合）

```bash
sha256sum -c SHA256SUMS
```

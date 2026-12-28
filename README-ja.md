# FlistWalker

`README.md` の英語版は [README.md](README.md) を参照してください。

`fzf --walker` 相当の体験で、ファイル/フォルダを高速にファジー検索し、選択結果を実行またはオープンできる Rust ツールです。

- 表示名: `FlistWalker`
- GitHub リポジトリ名: `flist-walker`
- GUI 実行コマンド: `flistwalker`（Windows 成果物は `FlistWalker.exe`）
- CLI/TUI 実行コマンド: `fw`（Windows 成果物は別配布の `fw.exe`）
- ドキュメント索引: [docs/INDEX.md](docs/INDEX.md)
- 保守者向けの現状入口: [docs/CURRENT_STATUS.md](docs/CURRENT_STATUS.md)

GUIのResultsではCtrl＋クリック（macOSはCommand＋クリック）でTabと同じPINを切り替え、クリックした行に留まります。既定ONです。Settingsの`modifier_click_pins_enabled`をOFFにして保存すると従来のクリック動作に戻ります。Shift付き操作は従来どおりです。

## 主要機能

- マルチタブ
- `FileList.txt` / `filelist.txt` 優先読み込み（ルート直下のみ）
- 通常検索では、かなの濁点・半濁点が別の文字として保存されていても一致します。正規表現は元の表記に対して照合します。
- File / Folder の高速インデックスと検索
- 検索演算子: `'`（完全一致）, `!`（除外）, `^`（先頭）, `$`（末尾）
- 結果ハイライト、非一致非表示、ピン留め複数選択
- プレビュー（オンデマンドファイルは自動スキップ）。テキストは行番号付きで段階的に表示し、本文だけを選択・コピーできます。`Load more` で追加、`Reload preview` で先頭から再読込、`Color: on/off` で当該GUIセッションの色分けを切り替えます。Rust、Python、JavaScript、TypeScript、JSON、TOML、YAML、Markdown、shell、PowerShell、C、C++、HTMLに対応します。
- Root の保存、既定 root 設定
- 検索履歴（全タブ共通）
- `File List...` → `Create File List` で現在の Root の一覧を作成
- 共通・検索ルート別の Ignore List
- Windows では `%LocalAppData%\flistwalker\`、Linux/macOS では `~/.flistwalker/` による runtime config / session files

GUI の `Source` に一覧を取得してからの経過時間を表示します。ポインターを置くと取得元、UTC 取得時刻、確認範囲が分かります。既定ではアプリとタブがアクティブな間、約 5 秒ごとに読み込んだ一覧の変更と、ルート直下に優先度の高い一覧が現れたかを確認します。通知から `Refresh Index` を選ぶと、検索語・フィルター・並び順と、残っている項目の選択を維持して読み直します。子の一覧やフォルダー内の増減は監視しません。変更確認は `Settings` → `Search` で無効にできます（`filelist_auto_check_enabled`）。

GUI の `Index...` メニューで、`Refresh Index` は現在のタブを再試行します。応答待ちの探索を止めるには `Stop Indexing`、全タブを止めるには `Stop All Indexing` を使います。停止後も直前の確定結果は残り、明示的なRefreshで対象タブだけを再開できます。全停止後は新規タブも自動で探索を始めません。サーバ停止中は読み取りに失敗します。OSが子処理を終了できず資源上限に達した場合は、理由を表示して再試行を停止します。

作成中も元の一覧を検索でき、上書きを取り消せば元の一覧が残ります。GUI ではアクセスを拒否された子フォルダーがあっても、読めた範囲を保存します。再作成・更新時は読めなかった範囲の前回の行を残し、ほかの範囲では追加・削除を反映します。`File List...` → `View details` で対象パスと理由を確認・コピーできます。アクセスが戻ると次の走査で差分が反映されます。

### FileList の保存方法

GUI の `File List...` → `Create File List` で保存方法を選びます。

- `Include FileList.txt` はテキスト一覧とキャッシュを保存します。
- `Cache only` は `FileList.cache` と検索用の `FileList.heatmap` だけを保存します。一覧本体は `FileList.cache` です。`FileList.heatmap` がなくても検索・更新できます。

テキスト一覧があれば優先します。`Source: FileList.txt (cached)` はテキスト一覧を照合済みのキャッシュから読み込んだ場合、`Source: FileList.txt` は原文を直接読み込んだ場合です。テキスト一覧がなく、キャッシュ自体を一覧として使う場合は `Source: FileList.cache` と表示します。

**テキスト一覧を削除してキャッシュだけに切り替えるには**、上書き画面で `Cache only...` を選び、削除対象のパスを確認して `Save cache and delete text` を押します。キャッシュの保存が完了してからテキスト一覧を削除します。親一覧の既存の参照はそのまま使えます。走査に警告がある場合やテキスト一覧が複数ある場合は切り替えられません。

### FileList の自動更新

どちらの保存方法でも、自動更新のオン・オフ（`AutoUpdate`）と更新間隔（`UpdateInterval`）を一覧に保存します。同じ一覧を使うすべての PC に適用されます。

GUI の選択中のタブで一覧を開き、書き込み権限があれば、どの PC でも更新できます。期限になると、一覧の検証に成功した 1 台が走査・更新します。

**旧版で作った `AutoUpdate=true` の一覧も対象になります。** 以前の PC ごとの許可や更新間隔は使いません。旧版は引き続き端末ごとの設定を使うため、同じ一覧を使うすべての PC でアプリを更新してください。

`Use FileList` で一覧を読み込み、`File List...` で `Enable auto-update` をオンにします。設定が表示されなければ `Check FileList settings`、原文の確認を求められたら `Review FileList before enabling updates` を選びます。有効化の時点では一覧のパスを変更しません。ここでオフにすると、更新間隔を残して全 PC で自動更新を停止します。

新しく作るときは `Create File List` の保存方法を選ぶ画面で `Enable auto-update on creation` をオンにします。初期値はオフです。`Cache only` なら、定期更新も `Update Now` も `FileList.cache` と `FileList.heatmap` を更新し、`FileList.txt` は作りません。

作り直すときは自動更新の設定を引き継ぎ、有効なら最初からチェック済みです。テキスト一覧の上書き画面では `Enable auto-update` と表示されます。チェックを外して保存すると、更新間隔は残り、保存した一覧の自動更新はすべての PC でオフになります。キャンセルすると一覧も設定も変わりません。

`Cache only` から `Include FileList.txt` に切り替えた時点で、両方の内容と設定がそろいます。その後も自動更新の設定保存、上書き、定期更新、`Update Now`、`Full update...` でテキスト一覧に合わせてキャッシュを同期します。走査で変更が見つからない場合も同様です。既存のキャッシュを安全に同期できないときは保存を中止します。

テキスト一覧を手で変更した後、古いキャッシュだけが残ると、以前の一覧や設定に戻ることがあります。設定確認で両者の違いを検出した PC は、そのキャッシュだけを開いたときに警告し、定期更新と手動更新を止めます。違いを確認していない PC では検出できません。

- テキスト一覧を使い続ける場合は、元の場所に戻して `Refresh Index` を選びます。
- キャッシュの内容で続ける場合は、`File List...` で `Use cached FileList and resume`（自動更新オン）または `Use cached FileList`（オフ）を選びます。共有のオン・オフと更新間隔は変わりません。

**共有前に除外ルールを確認してください。** GUI で作成・再作成すると、有効な共通・ルート別の [Ignore List](#ignore-list) のルールと大文字・小文字の区別を一覧に保存します。共通ルールに含まれる名前やパスも一覧の共有相手に伝わります。別の PC で更新しても、再起動後も、保存した条件を使います。更新時の除外条件を変えるには、設定を変えて一覧を作り直してください。

自動更新がオフでも `Update Now` で今回だけ更新できます。原文の確認が必要な場合は、最初のクリックで確認し、完了後に同じメニューで `Update Now` をもう一度押すと走査を始めます。自動更新はオフのままです。読めなかった範囲の旧行は残ります。保存した除外条件でフォルダーを走査するため、手作業で項目を選んだ一覧では使わないでください。

未確認の旧行も一覧から外すには、`Update Now` の隣の `Full update...` を選び、`Confirm full update` で確定します。`Create File List` で既存のテキスト一覧を再作成する場合も、警告があれば上書き画面で `Full update` を選べます。`Cache only` で作り直すときに走査の警告が出た場合は、既存の単独キャッシュを残します。`Full update` 自体は実ファイルや自動更新の設定を変更しません。共有先では全員の一覧が変わります。大量削除のため更新が止まった場合は、対象を確認してから再作成してください。

`Source` 横の警告を開くと、原因ごとの件数とパスを確認できます。9 件以上では見たい原因を選んで展開します。OS のエラーは見出しに英語で表示します。`Copy details` は折りたたんだ分も含め、パスと OS のエラー原文・番号を全件コピーします。警告は 10 万件かつ換算 32 MiB まで扱い、超えた場合は保存を見送ります。

選択中のタブでは、別のアプリを使用中も最小化中も定期更新が続きます。別のタブに切り替えると対象が変わり、アプリ終了で止まります。`Settings` → `Search` の `Check root FileList for changes` は外部変更の通知を切り替える独立した設定です。

自動更新がオンのとき、`File List...` の `Last checked` は最終確認日時、`Next update` は次回予定です。オフのときは `Next update` に `Off` と表示します。確認記録がない場合は `No record`、記録を読み取れない場合は `Unavailable`、保存の方が新しい場合は `Last saved` も表示します。次回予定は保存と確認の新しい方を基準にします。入力・検索中や他の PC の更新中は開始が遅れることがあります。

他の PC が先に確認したため `Update Now` が走査を見送ったときは、`Check FileList settings` で再確認してからもう一度実行します。走査が停止した場合も、原因を解消して同じメニューで再確認します。設定変更に失敗した場合も、同じメニューで保存状態を確認できます。`Change check delayed` は別の確認が長引いている状態です。併記した日時はこのタブで最後に確認できた時刻です。

安全に更新できないエラーで停止したタブは、別のタブに移って戻っても自動で再開しません。共有先の確認記録を読めない場合も更新を止めます。この場合も、一覧に書き込めれば自動更新をオフにできます。アクセス権や確認記録の修復後に `Check FileList settings` でもう一度確認してください。

自動更新は毎回全フォルダーを並列で確認します。自動更新付きの作成・更新は、保持する旧行を含めて最大 500 万件、設定行込みで 512 MiB までです。上限を超えた場合やルートを読み取れない場合は、前回の一覧を保持します。走査中にファイルを確認済みの場所へ移動した場合は、移動が終わってから `Update Now` で再確認できます。一部を読めなかった PC は次の間隔まで待ちます。他の PC の完全な確認は延期しません。

自動更新がオンのときに `File List...` の `Interval (hours)` に 1〜8760 の整数を入力し、`Apply` で更新間隔を一覧に保存します。未指定なら **ローカルは 1 時間、リモートまたは判定できない場所は 24 時間**です。

ほかの更新が進行中で間隔を保存できなかった場合、一覧が変わっていなければ入力値は残ります。更新が終わったら、もう一度 `Apply` を押してください。

FlistWalker は本文を検証するために `BodySHA256` も記録します。テキスト一覧で本文を手で編集した場合や、次の 2 行だけを手で追加して本文を検証できない場合は、自動更新を一時停止します。内容を確認し、次回から全件走査で置き換えてよい場合だけ `Accept edits and resume` を選びます。手で項目を選別した一覧は、その一覧の自動更新をオフにしてください。

```text
#@FlistWalker AutoUpdate=true
#@FlistWalker UpdateInterval=24h
```

変更確認が有効なら、表示中のタブに保存した設定が自動で反映されます。`UpdateInterval = 6H` のように大文字・小文字や `=` 前後の空白は問いません。`Source` 横の黄色い三角は、未知の設定を保持したまま読み飛ばしたことを示します。赤い × は、値の不正や設定の重複などで自動更新が停止している印です。マウスを合わせると原因が、クリックすると詳細と修正方法が表示されます。修正して保存したら `Recheck` ですぐに再確認できます。

別の PC で変更した設定は、開いている画面にすぐに反映されないことがあります。メニューを開いたまま最新の設定を読み込むには `Check FileList settings` を押します。確認中・更新中の表示と処理結果は画面下部のステータスバーに表示します。

走査中は約 1 分ごとに `.filelist-auto.lock` を更新します。最終更新から **15 分**経つと、書き込み権限のある別の PC が次の更新機会に引き継げます。書き込みの確定中は排他が解けるまで待ちます。全件を確認できて変更がない場合の確認時刻は `.filelist-auto.checked` で共有します。

テキストとキャッシュのどちらの形式でも、親子の一覧を組み合わせて使えます。手動作成時に `Update Ancestor FileLists?` が表示されたら、`Continue` で手動管理の親一覧に子一覧への参照を追記します。親一覧にキャッシュがあれば一緒に更新します。親を変更しない場合は `Current Root Only` を選びます。

親と子の FileList はそれぞれ独立して更新できます。定期更新と `Update Now` が書き換えるのは選んだフォルダーの一覧だけです。親が参照する子の一覧が親の基準時刻より新しければ、そのフォルダーの検索結果には子の一覧を使います。親を更新しても基準時刻は変わりません。`Create File List` で親を作り直すと、その保存時刻が新しい基準になります。

優先する子の一覧を読めない場合、定期更新と手動の部分更新は警告を表示し、そのフォルダーの親一覧に残っていた行を維持します。ほかのフォルダーの変更は反映されます。復旧後は次の更新で再確認します。

複数の PC から同じ一覧を更新するときは、更新担当の PC をすべて同じ版にそろえてください。旧版は新しい管理ファイルを一覧に含めることがあります。旧名のロックと確認記録は自動削除しません。

共有先では PC 間のファイルロックと原子的なファイル置換が機能し、各 PC とサーバーの時計が合っている必要があります。Windows では保存先が対応していれば、更新時に `.filelist-auto.guard`、`.filelist-auto.lock`、`.filelist-auto.checked` を隠しファイルにします。排他用の空ファイル `.filelist-auto.guard` は削除せず、更新担当の全 PC から読み書きできるようにしてください。旧版の空のロックディレクトリには期限がないため、残っている場合は全端末の更新停止を確認してから管理者が取り除いてください。共有キャッシュは一覧と同じフォルダーに保存し、照合結果は各 PC に記録します。共有先で変更を確実に識別できない場合は、毎回原文全体を読み込みます。

## クイックスタート（GUI）

```bash
cd rust
source ~/.cargo/env
cargo run -- --root ..
```

1. 検索窓に入力して候補を絞り込み
2. `Enter` で開く/実行
3. `Shift+Enter` で選択項目の格納フォルダを開く（同じフォルダは1回だけ開く）
4. `Tab` / `Shift+Tab` でピン留め複数選択
5. `Ctrl+Shift+C` で選択パスをコピー（macOS は `Cmd+Shift+C`）
6. `Ctrl+R` で検索履歴をファジー検索し、`Enter` / `Ctrl+J` / `Ctrl+M` で検索欄へ展開

検索語の編集直後に確定しても、古い結果は開きません。新しい結果を確認して、もう一度押してください。確定キーを長押ししても実行は繰り返しません。

Shift+Enter / Shift+ダブルクリックは Explorer / Finder で元ファイルを選択表示します。Linux は FileManager1 対応時に選択し、非対応時は親フォルダを開きます。フォルダを選んだ場合は従来どおりその中を開き、同じ親の複数ファイルはまとめて選択表示します。

`Depth` の編集は `Apply` で反映し、`Cancel` で破棄します。検索・絞り込み・並べ替えが未確定または失敗した場合、結果行は開きません。結果が確定したら強調行を確認して再操作してください。PIN があれば Enter とツールバーはその選択を優先します。ダブルクリックは指定した行だけを開きます。タブごとにプレビューの読書位置を保持し、再表示すると現在行の内容を確認できます。

### 主なショートカット

- `F1`: キーボードショートカットと query 構文のアプリ内 help を開閉（`Help` からも利用可能）
- `Ctrl+Shift+P`: `Presets...` button と同じ preset picker を開き、preset 名または任意の検索用文字列を fuzzy filter して `Enter` で適用、`Add`で現在の検索を追加、`F2`で編集、`Delete`で削除（macOS は `Cmd+Shift+P`）
- `Up` / `Down` または `Ctrl+P` / `Ctrl+N`: 現在行を移動
- `Ctrl+V` / `Alt+V`: ページ移動
- `Enter` / `Ctrl+J` / `Ctrl+M`: 開く / 実行
- `Shift+Enter`: 格納フォルダを開く
- `Tab` / `Shift+Tab` / `Ctrl+I`: 現在行のピン留め切り替え
- `Ctrl+Shift+C`: 選択パスをコピー
  - プレビュー操作中もパスをコピーします。選択中の本文をコピーするには通常のコピー操作を使います。並べ替えなどで対象が入れ替わった場合は、表示を確認してからもう一度パスをコピーしてください。
- `Esc` / `Ctrl+G`: query とピン留めをクリア
- `Ctrl+L`: 検索欄の focus 切り替え。プレビュー操作中は検索欄へ戻る
- `Ctrl+T`: 新規タブ
- `Ctrl+W`: 現在タブを閉じる
- `Ctrl+Tab` / `Ctrl+Shift+Tab`: タブ切り替え
- タブのドラッグ&ドロップ: タブの並び替え

### プレビューのキーボード操作（GUI）

`Ctrl+Shift+L`（macOS は `Cmd+Shift+L`）で検索欄とプレビュー操作欄を切り替えます。`Left` / `Right` で `Color`・`Load more`・`Reload preview` を選択し、`Enter` / `Space` で実行します。Emacs ショートカットが有効なら `Ctrl+J` / `Ctrl+M` でも実行できます。`PageUp` / `PageDown` はプレビュー本文をスクロールし、`Esc` または `Ctrl+L`（macOS は `Cmd+L`）で検索語やピン留めを消さず検索欄へ戻ります。focus の切替で現在行とピン留めは変わりません。`Tab` / `Shift+Tab` は従来どおり現在行のピン留めを切り替え、設定に応じて次の行へ移動します。

選択中の操作は枠で強調し、切替キーをプレビュー内とボタンのツールチップにも表示します。操作には表示中のテキスト文書が必要で、ダイアログ・履歴検索・IME 変換中は背後のプレビューを操作しません。プレーン本文では `Color` を無効にし、読込中・終端・表示上限・続行できない追加読込エラーでは `Load more` を無効にします。`Reload preview` も読込中は無効です。実行キーや切替キーを長押ししても操作を繰り返しません。

## ショートカット差分（Windows/Linux と macOS）

macOS では次の「主要ショートカット」を `Ctrl` から `Cmd` に切り替えています。

- `Ctrl+T` / `Ctrl+W`
- `Ctrl+L` / `Ctrl+Shift+L`
- `Ctrl+Shift+C`
- `Ctrl+Shift+P`

タブ切り替えだけはブラウザなどと同様に、macOS でも `Ctrl+Tab` / `Ctrl+Shift+Tab` を使います。

### 入力履歴

- 検索履歴は全タブ共通で最大100件まで保持され、通常終了時の UI state へ永続化されます。
- 永続化先は Windows では `%LocalAppData%\flistwalker\`、Linux/macOS では `~/.flistwalker/` のセッションファイルです。検索語やパスに機微情報を含める運用では注意してください。
- 既存の GUI では Settings の `Save search history` をオフにして保存すると、次回起動時から検索履歴を読み込まず、終了時にも保存しません。
- `Ctrl+R` で履歴検索モードに入り、同じ検索欄で履歴をファジー検索できます。
- 履歴検索中は `Enter` / `Ctrl+J` / `Ctrl+M` で選択中の履歴を検索欄へ展開し、`Esc` / `Ctrl+G` でキャンセルして元の query に戻れます。
- 履歴は打鍵ごとには保存されず、入力が少し止まった時点、または結果移動を始めた時点で確定します。
- IME の未確定文字列は履歴に保存されず、確定後の検索語だけが残ります。

**履歴とタブの最終入力は別に保存されます。** `Save search history` をオフにしても既存の履歴は削除されません。`Restore search queries` をオフにすると、復元時の検索欄は空になります。両方オフでも、各タブの最終入力はセッションファイルの `tabs[].query` に残り得ます。

### セッション復元（opt-in）

- Settings で `Restore previous tabs` をオンにして保存すると、終了時のタブ状態を次回起動時に復元できます。
- 復元対象は `root`、`query`、`Use FileList`、`Regex`、`Files`、`Folders`、active tab です。
- 起動時に `--root` や query を明示した場合は、復元よりそちらを優先します。
- この機能が有効な間は、起動 root がタブ復元で決まるため `Set as default` は無効化されます。

`FLISTWALKER_DISABLE_HISTORY_PERSIST=1` と `FLISTWALKER_RESTORE_TABS=1` は、引き継ぐ設定がない初回の設定作成時に使えます。作成済みの値は起動時に環境変数で変更できません。GUI と CLI の設定は別々に確認してください。

### runtime config

CLI の `--check-update` と `--update` も保存済みの `disable_self_update=true` を尊重します。これらのコマンドだけでは設定ファイルを作成・書き換えしません。更新後に画面が戻らない場合や復旧状態が不明な場合は、[復旧手順](docs/UPDATER_RECOVERY.md)に従ってください。

- タブ名をダブルクリックし、名前を入力して Enter で確定します。Esc で取り消し、空欄で確定するとフォルダー名に戻ります。タブを復元すると名前も戻ります。
- タブを右クリックすると「Tab Color」で8色から選べます。現在の選択にはチェックと太枠が付きます。「No color」で色だけを解除でき、タブの保護は変わりません。
- タブを右クリックして「Protect tab」を選ぶと、× が鍵に変わり、中クリックや Ctrl+W（macOS は Cmd+W）でも閉じなくなります。解除は同じメニューの「Unprotect tab」です。再起動後も保護したタブを使うには、設定の「Restore previous tabs」をオンにしてください。
- 「Restore previous tabs」の子設定「Restore search queries」（`restore_queries_enabled`、既定オン）をオフにすると、検索欄を空にしてタブを復元します。テーマは「System / Dark / Light」（`theme`: `system` / `dark` / `light`、既定 `system`）から選べます。テーマは保存後すぐに反映し、クエリ復元設定は次回のタブ復元に使います。
- GUI ではタブバーの歯車から主な設定を編集できます。保存した変更は再起動せず反映され、キャンセルでは JSON を変更しません。設定画面から従来どおり JSON を開け、外部で編集した後は明示的に再読み込みできます。直接編集だけの場合は再起動後に反映します。
- runtime settings は Windows では `%LocalAppData%\flistwalker\`、Linux/macOS では `~/.flistwalker/` とその関連ファイルに保存されます。
- GUI は `.flistwalker_config.json`、CLI/TUI（`fw`、`flistwalker --cli`、対話モード）は同じ保存先の `.flistwalker_cli_config.json` を使います。GUI の設定画面は GUI 側だけを編集します。CLI 側は JSON を直接編集し、次回コマンド起動から反映します。
- CLI 側が未作成なら、初回 CLI/TUI 起動時に既存の GUI 設定を詳細項目・未知のキーも含めて複製し、元ファイルは変更しません。以後は独立した設定になります。引き継ぐ設定も無い場合は、現在の `FLISTWALKER_*` 環境変数を seed にして自動生成します。
- 初回生成時は、一般利用者向けの既定項目を書き込み、詳細項目は実際に環境変数で設定されている値だけを書き込みます。
- 設定ファイルの作成後は保存値を優先します。ただし、起動元で更新を無効にした場合は、保存値を変更せずにその起動中の更新を停止します。
- この Windows / home の保存先ルールは UI state、saved roots、window trace にも適用されます。これらのファイル、検索履歴、プリセットは引き続き共有し、runtime config だけを分離します。
- 旧バージョンから更新した場合は、新しいファイルがまだ無いときに限って、実行ファイル横や home 直下の旧ファイルを新しい platform-specific 保存先へ自動移行します。
- このファイルは JSON なので直接編集できます。
- ここでは一般的に使う項目だけを案内しています。高度な項目は意図的に記載していません。
- CLI ファイルを削除すると、次回 CLI/TUI 起動時に現在の GUI 設定から再度引き継ぎます。GUI ファイルを削除した場合は従来の旧配置移行または環境変数からの生成を行い、CLI 設定からは引き継ぎません。破損・読込不能なファイルは変更しません。GUI 元ファイルの複製に失敗した CLI は、CLI ファイルを生成せず環境変数・既定値で起動を続けます。
- GUI・TUI の走査件数の上限 **Walker entry limit**（`walker_max_entries`）の初期値は 1,000,000 件です。保存済みの値は維持されます。以前の 500,000 件から増やす場合は Settings で変更してください。
- `emacs_keybindings_enabled` を `false` にすると、`Ctrl+N`、`Ctrl+P`、`Ctrl+V`、`Alt+V`、`Ctrl+J`、`Ctrl+M`、text-editing chord などの Emacs 風操作を無効化できます。既定は有効で、有効時の移動・確定・キャンセル chord は、対応する矢印キー・`Enter`・`Esc` 操作がある結果一覧、履歴、root 選択、preset/Named Root 画面、overlay、modal 全体へ適用されます。`Ctrl+A/E/B/F/H/D/K/Y/U` は通常検索・履歴だけでなく、preset と root 管理を含む application-owned の全単一行入力へ適用されます。GUI の `Ctrl+W` はタブ終了と競合するため、従来どおり `ctrl_w_deletes_word_in_query` で別途制御します。

例:

```json
{
  "walker_max_entries": 1000000,
  "history_persist_disabled": false,
  "restore_tabs_enabled": false,
  "restore_queries_enabled": true,
  "theme": "system",
  "emacs_keybindings_enabled": true
}
```

- boolean 系の値は `true` / `false` で書きます。

### 環境変数の公開区分

- runtime settings は Windows では `%LocalAppData%\flistwalker\` の config file、Linux/macOS では `~/.flistwalker/` と関連する session file に集約され、環境変数は初期設定に使います。起動元の更新停止指定は既存設定がある場合も有効です。
- signing / release build 用の環境変数は `docs/RELEASE.md` の build/release 用セクションだけで扱います。

## Rust 実装

```bash
cd rust
source ~/.cargo/env
cargo run -- --root ..
```

CLI モード:

```bash
# release の短い CLI 専用コマンド（推奨）
fw "main" --root .. --limit 1000
```

`fw` は GUI 起動経路を含めない CLI 専用 executable で、短い一回検索向けに起動を軽量化しています。Windows では release の `fw-<version>-windows-x86_64.exe` を別途ダウンロードし、必要に応じて `fw.exe` へ rename します。従来の universal ZIP には含まれません。`FlistWalker.exe` は GUI subsystem で起動するため terminal が一瞬表示されず、PowerShell/cmd での同期実行・標準入出力・更新・help/version は `fw.exe` を正式入口とします。Windows universal の旧 CLI 引数は direct process caller 向けの best-effort です。Linux/macOS では `flistwalker --cli ...` も引き続き利用できます。

CLI では:

- query 未指定時は候補一覧を `limit` 件まで表示します。
- query 指定時は一致したパスを1行ずつ表示します。
- `--limit` は内部で 1000 件に丸めず、そのまま上限件数として扱います。
- `--max-depth N` は root 直下を深さ `1` として候補を `N` 階層までに制限します。深さ `N` の folder 自体は候補に含めますが、その配下へは降りません。省略時は無制限で、`0` は拒否します。Walker / FileList、batch CLI、TUI 起動、GUI 起動に共通で適用し、FileList 作成だけは常に完全・無制限です。
- 既定出力は root 相対・改行区切り・スコア/ANSIなしです。スクリプトでは `--absolute` と `--print0` を利用できます。
- 互換性: query 指定時も、旧来の `[score] absolute-path` ではなく空query時と同じpath専用形式になりました。旧出力の絶対pathを利用していた場合は `--absolute` へ移行してください。score文字列は出力しません。
- `--type all|file|folder`、`--regex`、`--case-sensitive` で検索対象と照合方法を指定できます。
- `--source auto|filelist|walker` でインデックス元を指定できます。`filelist` は root FileList がなければ失敗し、`auto` は FileList 優先で walker へフォールバックします。
- `--ignore-file PATH` は指定ファイルだけを使い、`--no-ignore` は ignore を無効化します。両者は同時指定できません。指定ファイルは既定で V1 です。V2 は `--ignore-file PATH --ignore-format v2` で指定します。
- プリセットには独自の除外ファイルを保存できません。`--ignore-file` を使う検索は毎回そのパスを指定してください。`--save-preset` との併用と、独自の除外が有効な間の TUI での保存はできません。
- ignore fileはUTF-8で、先頭UTF-8 BOMとCRLFを許容します。rule内の `/` と `\\` は同じpath separatorとして扱います。自動検出するファイルがなければ、その分のルールは空になります。読み込み失敗や不正な UTF-8 は CLI/TUI でエラーになります。
- batch モードの `--progress` は indexing 開始、候補件数と時間、一致/返却件数と時間だけを標準エラー出力へ表示します。`--limit` が一致結果を切り詰めた場合は返却件数と全一致件数をwarningとして明示し、`--progress` なしの既定実行は静かなままです。batch 専用の `--fail-no-match` は上限適用後の結果が空なら exit 1 を返します。`--limit 0` では一致があっても exit 1 です。存在確認には `--limit 1` を使ってください。interactive モードでは両 option を拒否します。キャンセルは exit 130 です。
- 保存済みルートの読込エラーが出たら、表示された一覧ファイルのアクセス権と UTF-8 の内容を確認し、修復してから再起動してください。一覧が壊れている間は上書きを防ぐため、管理画面から保存できません。
- `--sort score|name-asc|name-desc|path-asc|path-desc|modified-desc|modified-asc|created-desc|created-asc|size-desc|size-asc` は `--limit` より先にソートします。nameは末尾のfile/folder名、pathは正規化済みの完全pathをキーにします。`--type` は `all` に加えて `file|files|f` と `folder|folders|directory|directories|dir|d` を受理します。保存済み root は `--use-default-root`、`--saved-root INDEX`、`--list-saved-roots` で明示的に利用でき、一覧は `--print0` に対応します。
- 名前付き root と純粋な検索 preset は CLI/TUI と GUI picker 内で管理・適用できます。作成から適用までの手順は[名前付き root と検索 preset](#名前付き-root-と検索-preset)を参照してください。
- termごとに `name:`、`path:`、`dir:`、`ext:` で対象fieldを限定できます。fieldなしtermは従来どおりvisible path全体を検索します。fieldは `!`、`'`、`^`、`$`、token内 `|`、regex modeと併用できます。shell解釈を安定させるため、1 tokenだけでもQUERY全体を引用してください。対話型Bash/Zshで `!` を含む場合は、履歴展開がFlistWalker起動前に行われるため、QUERY全体をシングルクォートで囲みます（例: `fw '!.git'`）。ダブルクォートではBashの履歴展開を抑止できません。
- `--action print|open|reveal` の既定は `print` です。open/reveal は診断だけを標準エラーへ出し、複数対象には `--action-all` が必要です。これらの action で `--absolute` と `--print0` は使えません。
- `-x` / `--exec` は以後の引数を command template として受け取り、独立した `{}` 引数1個を post-limit の全結果へ展開します。各パスは正規化済み絶対パスの独立 argv とし、実行環境の command-line 上限まで貪欲にまとめて直列実行します。`--exec-max-args N` で1 batch のパス数をさらに制限でき、`--dry-run` は command を起動せず件数だけを表示します。結果0件では command を起動しません。shell は暗黙起動せず、FlistWalker 側の option はすべて `-x` より前に指定します。
- child process は FlistWalker のユーザ権限、環境変数、標準 stream を継承します。Windows では暗黙の shell 起動を防ぐため `.bat` / `.cmd` の直接指定を拒否します。shell interpreter と batch script は独自の引数解釈を持つため、`sh -c`、`cmd.exe /C script.cmd`、PowerShell command string の指定はその解釈への明示的な opt-in です。
- `Create File List` は小さな一覧でもキャッシュを保存します。上限は 512 MiB、500 万行です。キャッシュがまだなく、上限超過などで作成できない場合は、手動管理のテキスト一覧だけを保存できます。完了通知で保存結果と見送り理由を確認できます。
- 作成・更新した一覧と同じフォルダーに、圧縮した相対パスと走査時の種類を `FileList.cache`、検索用ヒートマップを `FileList.heatmap` として保存します。同じ共有フォルダーを使う別の PC でも利用できます。GUI は保存された FILE・DIR・LINK を先に表示し、表示中の項目を確認して実際の種類に更新します。種類のない旧キャッシュでも、表示中の項目から確認して種類を表示します。`Update Now` で種類だけが更新された場合も自動で読み直します。
- `Use FileList` がオンでも、保存した種類を使える一覧の読み込みが終わると `Files` と `Folders` を切り替えられます。再走査は行いません。LINK は保存されたリンク先の種類で絞り込みます。種類やリンク先が不明な行を見るには両方をオンにします。保存した種類を使えない一覧では、プリセットで指定した場合を除き、両方がオンで固定されます。
- テキスト一覧がある場合、初めて使う PC は原文と照合します。ファイルの変更を識別できる共有先なら、次回からは変更がない限り原文全体の読み込みを省きます。識別できない場合や破損時は原文を確認します。検索に必要なときだけヒートマップを読みます。
- `FileList.cache` だけでも、検索や自動更新の設定確認に前回の検証結果を再利用できます。内容が変わった場合や検証記録がない場合は再検証します。
- 端末側の保存先は Windows では `%LOCALAPPDATA%\flistwalker\filelist-cache`、macOS と Linux では `~/.flistwalker/filelist-cache` です。最大 8 件の圧縮索引と 256 件の検証記録を再利用します。共有・端末のキャッシュは一覧を削除しても残ることがあり、相対パスを含むため共有範囲に注意してください。正本の `FileList.txt` を残せば、生成したキャッシュは削除できます。
- `--create-filelist` は prompt を出さず walker ベースで root の FileList を作成し、標準出力には書き込みません。ルートに `FileList.cache` だけがある場合も、一覧の作り直しには `--overwrite-filelist` が必要です。既存の親一覧を更新するには `--propagate-ancestors` を指定します。作成時は query/search/output/action の指定を拒否し、成功は exit 0、完全 rollback を伴う clean cancel は 130、read/write/rollback failure は 1 です。

### 名前付き root と検索 preset

Source が `FileList` のプリセットはルート直下の一覧を必須とします。GUI で `FileList required` を外すと Walker、再びオンにすると一覧優先の Auto になります。一覧を使う場合も、プリセットで指定したファイル限定・フォルダー限定をそのタブで維持します。手動で一覧利用をオンにすると両方を対象に開始します。プリセットの Ignore 設定は適用したタブだけで有効です。手動で切り替えると、そのタブの上書きを解除して共通の既定値を更新します。他のタブの上書きは維持します。再起動後は通常の一覧優先と共通の既定値に戻るため、必須指定や個別設定が必要なら再適用してください。

名前付き root は検索 root に安定した名前を付けます。preset は名前付き root または root の snapshot と、query、対象種別、source、regex、case、ignore、sort、最大深さ、リンク追跡の設定を保存します。action や外部 command は保存しません。GUI では `Presets...` button または `Ctrl+Shift+P`（macOS は `Cmd+Shift+P`）で同じpickerを開き、preset 名または任意の検索用文字列を fuzzy filter して `Up` / `Down` で選択し、`Enter` で現在 tab へ適用するか `Esc` で現在の検索状態を変えず閉じます。preset 適用で変わるのは active tab だけで、深さは2行目の `Depth: All` / `Depth: ≤ N` control または別 preset で変更するまで維持されます。他 tab へは波及せず、新規 tab は `All` で始まり、session 復元でも tab ごとに保持されます。depth control は `Folders` の後、`Preview` の前です。`Add`は現在tabのpure-search stateから新規draftを作ります。追加・編集画面の任意欄 `Search text` に `syashin` を登録すると、表示名が「写真」のままでも `syashin` で見つけられます。名前の一致を検索用文字列だけの一致より優先し、同じ検索用文字列の重複登録を許可します。自動ローマ字変換は行わず、保存 query や表示名も変更しません。選択中に `F2` または `Edit` を使うと draft editor が開き、名前、root/query/type/source/regex/case/ignore/sort/max depth/follow links を編集でき、`Delete`から確認付きで削除できます。`Ctrl+Enter`（macOS は `Cmd+Enter`）または `Save` は catalog だけを更新し、現在 tab へ適用しません。picker 見出しの `Manage named roots...` または preset editor の `Manage...` から名前付き root の一覧、追加、名称・path編集、削除を行えます。名称変更は参照中presetも追従し、削除後は各presetの保存済みpath snapshotを利用します。`Esc` / `Cancel` は未保存 draft または削除確認を破棄します。GUI picker は検索結果を開く／実行せず、メインpanelにはlauncher buttonだけを置いてpresetの選択・管理をmodal内に保ちます。
名前付きルートがプリセットの保存中に削除されたり別のパスへ変更されたりすると、保存を中止します。登録を読み直し、対象を確認してから保存してください。

`名前=パス` 全体を引用符で囲んでください。パス末尾の空白もディレクトリ名の一部です。登録済みのパスは FileList 作成前に確認してください。正規表現に誤りがある場合は保存を中止し、元の preset を残します。

```bash
# 名前付き root を登録する。path に空白が含まれる場合も NAME=PATH 全体を引用する。
fw --add-named-root "work=./my-project"

# 現在の純粋な検索条件を保存し、検索は実行せず終了する。
fw 'dir:src ext:rs !dir:target' --named-root work --type file --source walker --sort name-asc --save-preset rust-src

# 保存済みの名前を確認する。
fw --list-named-roots
fw --list-presets

# batch モードで適用するか、適用した状態で TUI を起動する。
fw --preset rust-src
fw --interactive --preset rust-src

# 不要になった catalog entry を削除する。
fw --remove-preset rust-src
fw --remove-named-root work
```

`--preset NAME` は検索用文字列ではなく従来どおり名前で指定します。`--save-preset NAME` で同名presetを再保存しても、検索用文字列とunknown metadataを保持します。検索用文字列のない既存catalogも読み込めます。ただし旧CLIで上書きすると、このmetadataが失われることがあります。

query が1 termだけの場合も、query 引数全体を引用してください。Bash/Zshで `!` を含むqueryを直接渡す場合は、ダブルクォートではなくシングルクォートを使用します。`--preset` は値を preset から復元するため、明示した query（空文字列 `""` を含む）や root、対象種別、source、regex、case、ignore、sort、`--max-depth`、`--follow-links` の指定とは併用できません。`--limit`、出力形式、明示 action など invocation 固有の option は適用時にも指定できます。

例:

```bash
# 新規 root FileList を作成する。既存ファイルの置換には明示指定が必要。
fw --root . --create-filelist
fw --root . --create-filelist --overwrite-filelist

# post-limit の全一致を明示して開く（標準出力は空）。
fw "report" --root . --limit 10 --action open --action-all

# src配下のRustファイルを検索し、generated directoryを除外する。
fw 'dir:src ext:rs !dir:generated' --root .

# post-limit の全一致を実行環境の上限までまとめて外部 command へ渡す。
fw "report" --root . --exec-max-args 100 -x archive-tool -- {}

# command を起動せず、対象数と batch 数だけを確認する。
fw "report" --root . --dry-run -x archive-tool -- {}
```

PowerShell では placeholder が script block と解釈されないよう、`'{}'` と引用してください。

パスを安全にシェル連携する例:

```bash
fw --root . --type file --print0 | xargs -0 -n1 printf '%s\n'
```

インタラクティブ CLI モード:

```bash
fw --interactive --root ..
```

`--max-depth` は起動時または preset の深さとして TUI session 中固定され、F2 options overlay からは変更しません。

PIN があると、画面上部に Enter で渡す合計と、現在の結果にない件数（hidden）が表示されます。入力を変更したら、新しい結果を確認してから現在行を確定してください。F6 の存在確認中も Ctrl+C が出力予約より優先されます。
F6 の存在確認中や作成中に Enter を押すと、その時点の PIN または現在行が処理終了まで保持されます。後でカーソルを動かしても出力対象は変わりません。候補も PIN もなければ Enter では終了しません。

上限で9件中2件だけを返す場合は `2 of 9 result(s)` と表示します。長いパスが同じ省略表示になるときは、違いがある箇所と末尾を表示します。出力には省略前のパスを使います。

軽量な TUI が起動します。`--root`、`--use-default-root`、`--saved-root` で起動 root を選択でき、`--sort` は初期並び順、`--no-ignore` は Ignore が無効と表示される初期状態へ反映されます。`--color auto|always|never` で CLI の色を制御できます。未指定時は `never` です。値なしの `--color` は `auto` と同じです。batch の `auto` は stdout が TTY のときだけ色を出し、空でない `NO_COLOR` 環境変数を尊重するため、pipe/redirect のパス出力はそのままです。`←` / `→` / `Home` / `End` / `Backspace` / `Delete` と貼り付けで query を編集し、`↑` / `↓` / `PageUp` / `PageDown` で移動します。`Tab` は選択項目を出力順に pin し、`Enter` は選択結果を確定します。`F2` は Files、Folders、Regex、Ignore Case、現在の Ignore List、Source（`Auto` / `FileList` / `Walker`）を確定/取消できる options overlay を開きます。Source と Files/Folders の変更は再インデックスし、検索だけに関わる変更は現在の snapshot を再利用します。`F3` は Score、名前、更新日時、作成日時、サイズの並び順（該当する昇順/降順）を選択し、Score 以外は limit 適用前に全 match を並べ替えます。`F4` は保存済みrootを開いて強調行へ切り替え、`F5` は現在のルートを更新し、選択したパスが残っていれば再選択します。更新中に別の行へ移動した場合は、その選択を優先します。`F6` は root のみ／ancestor までの作成範囲を選んで FileList を作成し、既存の一覧があれば上書きを確認します。`FileList.cache` だけがある場合はキャッシュの置換と `FileList.txt` の作成を確認します。確認中に対象が変わると保存を中止します。作成はバックグラウンドで行われ、選択・終了・root 切替の要求は commit/cancel/rollback の完了後にだけ反映されます。root切替では旧選択とpinを消去しますが、query・履歴・optionsは維持し、更新時はpinを維持します。`Ctrl+O` は現在行だけを開く/実行し、`Shift+Enter` は現在行の格納フォルダだけを開きます。pin された行がこれらの副作用操作に含まれることはありません。`Ctrl+G` は query と pin をクリアし、`Alt+P` は幅に応じて表示される preview を切り替え、履歴永続化が有効なときの `Ctrl+R` は query 履歴検索を開き、長い結果は途中を省略してパスの末尾を表示します。`F1` のヘルプは端末幅に合わせて折り返し、上下キーや `PageUp` / `PageDown` でスクロールできます。履歴、help、options、sort、root、FileList の overlay 中は、`Enter` / `Esc` / `Ctrl+G` はその overlay だけを確定または閉じ、`Ctrl-C` は常に TUI 全体をキャンセルします。通常状態の `Esc` / `Ctrl-C` は端末を復旧して何も出力せず exit 130 で終了します。標準入力と標準エラー出力には TTY が必要ですが、標準出力はリダイレクトできるため、`fw --interactive > selection.txt` を利用できます。画面・status は標準エラー出力だけを使い、端末復旧後に選択パスを標準出力へ書くか、明示した `-x` command へ渡します。

候補を表示できないときは、端末を5列×5行以上に広げてください。一覧が再表示されたら、行移動、PIN、確定、実行を再開できます。

`F3` の並び順には、上記に加えて正規化済みの完全pathによる昇順・降順も含まれます。

## 挙動

- `FileList.txt` または `filelist.txt` がルート直下にある場合はそれを優先して読み込みます。
- ルート直下の一覧がシンボリックリンクでも、相対パスの起点は検索ルートです。リンク先と同じ場所の項目を指定するには、検索ルートからのパスか絶対パスを使います。
- 一覧の作成確認中や走査中にルートの入れ替えを検出した場合は保存を中止します。保存先を確認し、索引を更新してから作成し直してください。
- 子一覧への参照には `FileList.txt`、`filelist.txt`、`FileList.cache` を使えます。保存形式が変わっても同じ子フォルダーの一覧を使い、テキスト一覧があれば優先します。`FILELIST.TXT` などはルート直下で使えても、親一覧からは展開されません。
- リストがない場合は walker で再帰走査します。
- ファイル選択時は実行または既定アプリでオープン、フォルダ選択時はファイルマネージャでオープンします。
- GUI の `Create File List` は、同じタブの直前の Walker がファイルとフォルダを深さ無制限で最後まで走査していれば、その結果を使います。走査後の追加・削除も反映したい場合は、先に `Refresh Index` を実行してください。件数上限で打ち切られた場合や `Follow links` を変更した場合などは、同じタブで改めて走査します。
- 先頭の `#` や前後の空白を含むパスは、作成時に二重引用符で囲んで保存します。改行など一覧で表現できない文字が名前に含まれる場合は、既存の一覧を残して作成を中止します。表示された項目の名前を変更してから再試行してください。

### オプションチェックボックス

- `Use FileList`: ONで `FileList.txt` / `filelist.txt` を優先利用
- `Files`: ファイル表示のON/OFF
- `Folders`: フォルダ表示のON/OFF
- `Follow links`: Root配下のdirectory symlink／Windows junctionの先も検索します。既定はOFFで、tab・session・presetごとに保持します。Root外のリンク先もリンク経由の相対パスで表示し、循環は打ち切ります。FileList読込時は追加走査せず、Create File Listの新規走査には適用します。CLIでは `fw --root PATH --source walker --follow-links`、TUIではさらに `--interactive` を指定します。Linux/macOS では universal の `flistwalker --cli` 形式も利用できます。

Root自体がsymlink／junctionの場合も、相対表示のResultsはRootからの相対パスになります。WindowsのHidden＋System属性を持つ互換用junction、`.lnk`、Finder aliasの展開は対象外です。

- `Regex`: 正規表現検索を有効化
- `Preview`: プレビューペインの表示切り替え
- `Use Ignore List`: 共通・検索ルート別の除外ルールを有効化/無効化する。既定は ON。

### Ignore List

検索ルート直下に `.flistwalkerignore`（V2）を置くと、そのルートを開いたときだけ適用されます。親や子のフォルダーの設定は読みません。すべてのルートに適用する設定は実行ファイルの横に置きます。

```text
# ディレクトリ自身とその配下
.git/
src/generated/
/target/
My Build/

# 名前の完全一致とワイルドカード
.DS_Store
*.tmp
ログ?.txt
```

- 先頭の `/` だけがルート起点を指定します。`src/generated/` は `a/src/generated/` にも一致します。`/src/generated/` はルート直下からのパスだけに一致します。
- 末尾の `/` はディレクトリ自身と配下全体に一致します。`.git/` は `.github`、`.gitignore`、通常ファイルの `.git` を残します。末尾の `/` がなければ、その項目だけが対象です。`old` は `folder` や `old/data.txt` に一致しません。
- UTF-8 で1行に1ルールを書きます。1ファイルの上限は 1 MiB、4,096 ルールです。空行と `#` で始まる行はコメントです。前後の空白は除き、途中の空白は保持します。`*` は0文字以上、`?` は1文字に一致し、どちらもパス区切りを越えません。大文字・小文字は Ignore Case に従います。
- `**` と先頭の `!` は未対応です。`"#資料"` や `"file?"` のように行全体を二重引用符で囲むと、予約文字やワイルドカードを文字どおりに扱います。パス区切りは `/` と `\` のどちらも使えます。
- 実行ファイル横の旧形式 `flistwalker.ignore.txt`（V1）と V2、ルート直下の V2 のいずれかに一致すれば除外します。ルート固有の設定だけを使うには、ルート側の最初のルールの前に `@inherit off` と書きます。共通 V1 に `.git` が残っていると、共通設定の継承中は `.github` も引き続き除外されます。
- 編集後は GUI の `Refresh Index` または TUI の `F5` で読み直します。GUI の `Use Ignore List` にポインターを置くと、読み込んだルール数を確認できます。除外を解除しても、作成時に省いた項目は一覧に戻りません。再び含めるには、GUI で `Use Ignore List` をオフにして一覧を作り直します。CLI・TUI の新規作成は全件を対象とし、上書き時は一覧に保存済みの除外条件を維持します。
- FileList の設定欄は圧縮した除外ルール（`IgnoreRules`）を含めて合計 4 KiB までです。収まらない場合は保存を中止します。ルールを減らして作り直してください。

**既存の V1** は空白区切りの非 fuzzy 部分一致と `^`・`$`・`|` を維持します。例えば `old ~` は検索の `!old !~` に相当します。起動時に実行ファイル横へ生成される [V1 サンプル](flistwalker.ignore.txt.example) を使うには `flistwalker.ignore.txt` にリネームします。

### Root 操作

- `Browse...`: Root を変更
- `Set as default`: 次回起動時の既定 root を保存
- `Manage list`: 保存済み root のネイティブ管理ウィンドウを非ブロッキングで開きます。パスを直接入力するか `Browse...` でフォルダを選んで追加し、チェックした項目を draft list から削除できます。反映は `Apply` または `OK` のタイミングで行い、`Cancel` では保存済みリストを変更しません。

### アプリの更新案内

`Update Available` は `Esc` で閉じられます。検索語と PIN はそのまま残ります。署名、マニフェスト、チェックサムの検証に失敗した場合は、実行ファイルを手動で置き換えず、時間をおいて再試行してください。

## テスト

```bash
cd rust
source ~/.cargo/env
cargo test
```

Windows PowerShell では、配布用 Windows build と同じ GNU target 系を日常開発の第一候補にします:

```powershell
.\scripts\dev-check-windows.ps1
```

このスクリプトは `rustup`、`rustc`、`cargo`、`x86_64-pc-windows-gnu` target、
mingw-w64 tools を確認し、`rust/` で `cargo test --target x86_64-pc-windows-gnu`
を実行します。format check や clippy も確認したい場合は `-IncludeFmt` や
`-IncludeClippy` を指定します。GNU toolchain が未導入の環境で一時的に確認する場合だけ
`-Toolchain msvc` を使います。

初回だけ以下を準備します:

```powershell
rustup target add x86_64-pc-windows-gnu
```

MSYS2 を `C:\msys64` へインストールし、MSYS2 shell から MINGW64 GCC package を入れます:

```bash
pacman -S mingw-w64-x86_64-gcc
```

`scripts/dev-check-windows.ps1` は `C:\msys64\mingw64\bin` が存在する場合、現在のチェック用 PATH に自動追加します。

PowerShell から release 相当の Windows build を行う場合:

```powershell
.\scripts\build-rust-win.ps1
# clean build
.\scripts\build-rust-win-clean.ps1
```

不足している Rustup、GNU Rust target、MSYS2、MinGW tools は内容を表示し、
通常モードでは導入単位ごとに確認してからインストールします。
検出だけ行う場合は `-CheckOnly`、prompt せず手動コマンドを表示して終了する場合は
`-NoInstall`、不足依存の導入を明示的に一括承認する場合は `-InstallMissing` を使います。

## サポート / 不具合報告

不具合報告や機能要望は GitHub Issues のテンプレートを利用してください。報告前に [docs/SUPPORT.md](docs/SUPPORT.md) を確認し、ユーザー名、プロジェクト名、フルパス、トークンなどの機微情報は必ず伏せてください。

## Windows 向けビルド

Windows 上の日常開発は、配布用 Windows 成果物との差分を減らすため GNU target を優先します:

```powershell
cd rust
cargo test --target x86_64-pc-windows-gnu
cargo build --target x86_64-pc-windows-gnu
```

MSVC host target は GNU toolchain が未導入の環境での一時的な確認や Windows UI smoke には使えますが、release-equivalent build ではありません。

Windows PowerShell から:

```powershell
.\scripts\build-rust-win.ps1
```

WSL / Linux シェルから:

```bash
./scripts/build-rust-win.sh
```

どちらの経路も `x86_64-pc-windows-gnu` をビルドし、Explorer アイコンと
`asInvoker` manifest を維持します。PowerShell 版は明示承認後に不足する
Rustup / MSYS2 依存の導入を案内できます。
必要なツール:

- `x86_64-w64-mingw32-gcc`
- `x86_64-w64-mingw32-g++`
- `x86_64-w64-mingw32-ar`
- `x86_64-w64-mingw32-ranlib`
- `x86_64-w64-mingw32-windres`
- `x86_64-w64-mingw32-strip`

Ubuntu / Debian 系では `sudo apt install -y gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64 binutils-mingw-w64-x86-64` で揃います。

release profile では `lto = "thin"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"` を適用し、さらにビルド後に `x86_64-w64-mingw32-strip` を実行して Windows GNU バイナリサイズを抑えます。

クリーンビルド:

```bash
./scripts/build-rust-win-clean.sh
```

PowerShell からは次を実行します:

```powershell
.\scripts\build-rust-win-clean.ps1
```

成果物:

`rust/target/x86_64-pc-windows-gnu/release/FlistWalker.exe`

PowerShell 版は `FlistWalker.exe` と `fw.exe` の実際の出力先を最後に表示します。Cargo の既定の出力先を変更した場合は、検査・配布準備でも同じ `CARGO_TARGET_DIR` を指定してください。

## macOS 向けビルド

通常ビルド:

```bash
./scripts/build-rust-macos.sh
```

クリーンビルド:

```bash
./scripts/build-rust-macos-clean.sh
```

成果物（ホストターゲット）:

`rust/target/release/flistwalker`

## ライセンスと配布 notices

- `LICENSE`
- `THIRD_PARTY_NOTICES.txt`
- 配布ルール: [docs/RELEASE.md](docs/RELEASE.md)

# GUI Behavior Specification

## SP-010 GUI 操作仕様

- Enter 系、ツールバー、ダブルクリックは、検索・絞り込み・並べ替えの完了と表示済み対象を確認してから結果行を開く。失敗、タブや対象の不一致、モーダル操作中、IME 変換中は実行しない。保留中の結果行に対する操作は再生しない。同じフレームで複数の確定操作があっても送信は最大1回とする。実行ボタンの Space 長押しは反復しない。対象の種類や範囲を変更した後は、再索引が延期・失敗・取消となっても変更前の行は開かない。
- Enter 系とツールバーは明示した PIN を優先し、結果の更新中も PIN を実行できる。キーは押した時点の選択を使い、ボタンを押してから離すまでに PIN が変われば見送る。ダブルクリックは PIN と独立して、両方のクリックで一致した確定済みの行だけを使う。
- 履歴の絞り込みと確定が重なったときは編集後の候補を適用する。ヘルプを開いたフレームの貼り付けは検索欄に反映しない。

### Requirements
- MUST: Results の種別ラベル・一致文字・現在行マーカーはテーマ別の配色を使い、通常行と選択行の背景に対するコントラスト比を4.5:1以上とする。Dark の既存色は維持し、Light では背景に合わせて濃い色を使う。
- MUST: Light では一覧・入力欄・Preview の背景と本文を無彩色のグレーで揃え、入力欄と Preview は一覧より明るくする。現在行は淡い青で示す。結果行の本文・PIN、Preview の構文色、補助文字、警告・エラー文字はそれぞれの表示背景で4.5:1以上を確保する。System がライト表示のときも同じ配色を使う。
- Light の GUI 文字は字幅と行高を保ち、細い線を追いやすいよう輪郭をわずかに濃く描画する。
- Light・Dark とも、タブ名と閉じる・追加記号をそれぞれ枠の中央に置く。横に並ぶ単行ボタンとドロップダウンは文字のベースラインを揃え、チェック記号は対応するラベルと同じ高さに置く。単行入力欄では文字・カーソル・選択範囲が同じ描画位置に従う。
- Light の有効な標準ボタンは、通常時に角を丸めた無彩色の面と濃い文字で示す。通常のボタンの面は周囲および無効なボタンの面に対して1.3:1以上、文字はボタンの面に対して4.5:1以上とする。ホバー・押下・キーボードフォーカス時は面を濃くし、ボタンの面と周囲の面の両方に対して3:1以上の枠を表示する。無効なボタンは周囲に近い面色と薄い文字で表示し、周囲に対して1.3:1以上の細い輪郭で形を示す。
- Light の Preview 下部では、無効なボタンの文字もボタンの面に対して4.5:1以上とする。
- MUST: ダイアログの確定・取消操作はスクロール領域外の右下へまとめ、左から確定（Save / OK / Continue / Delete等）、取消（Cancel / Later / Close等）の順に並べる。閉じる操作だけの場合も右下へ置く。項目内の編集・ページ移動などの補助操作は対応する内容の近くに置く。
- MUST: GUI は `Ctrl+Q` / `Cmd+Q` によって終了してはならない。検索欄の focus、modal 表示、Emacs 設定、key repeat に関係なくこの契約を適用する。ウィンドウの閉じる操作、Windows の `Alt+F4`、macOS のメニューから明示的に選ぶ終了操作は維持しなければならない。
- MUST: Root自体がsymlink/junctionでも、相対表示のResultsは要求されたRootを基準とする。workerの実体Root解決で表示を絶対pathへ変えてはならない。Walker/FileListのBatch/ReplaceAllとも同じ投影を使い、query/highlight/ignoreと候補pathを揃える。Root外の独立した絶対FileList行はそのまま保持し、表示中にcanonicalize等のfilesystem I/Oを行ってはならない。
- MUST: 検索入力、結果リスト、プレビューペイン、実行/オープンを提供する。
- MUST: Source（FileList/Walker）と Root を画面表示する。
- MUST: Results 見出しと表示件数は結果一覧領域の左に、Sorted by と Scope の操作群は同領域の右端（Preview の左）に置く。件数・操作ラベル・選択値の文字ベースラインを揃え、フォントと DPI に固定の縦オフセットを用いない。幅が足りない場合は操作群を下の行へ折り返し、領域外や Preview へはみ出させない。
- MUST: Root 欄と Root 由来のタブ見出しは改行（CR/LF/NEL/Unicode line・paragraph separator）を表示時にエスケープして単一行を保ち、検索欄や後続操作を画面外へ押し出してはならない。実際の Root path、検索・操作・保存値は表示用エスケープで変更しない。保存 Root・preset・Named Root の共通一覧行はフォントに応じた安定した行高を使い、不可視ラベルの文字レイアウトを計算してはならない。
- MUST: フッター右端に現在 version を常時表示する。
- MUST: 非マッチは非表示とし、一致箇所ハイライトを提供する。
- MUST: ハイライトは search と同じ query interpretation を用い、検索結果と表示が一致するようにする。
- MUST: 表示中の Results が空なら current row は `None`、1件以上なら常に範囲内の `Some(row)` とする。検索・sort・filter・preset・tab/session restore・非同期応答による結果再適用では、従来の行番号を結果末尾へ丸め、従来行がなければ0行目を選択する。非active tabで結果配列をcompactionした間だけ、再表示用のbase resultsに対するselection保持を許す。
- MUST: GUI 起動直後および `Ctrl+G` / `Esc` による検索キャンセル後も、上記 Results/current row invariantを次の描画までに満たす。
- MUST: 複数選択と一括アクションを提供する。
- MUST: ResultsのWindows/Linux Ctrl＋クリック、macOS Command＋クリックはTabと同じPIN集合のクリック対象だけを固定/解除する。`modifier_click_pins_enabled`は既定true、SettingsでOFFにでき次回起動から反映する。カーソルはクリック行に留まり、Tabの次行移動設定は適用しない。修飾キーは押下・解放の各pointer eventの値で判定し、同じframe内で後続のキー変更があってもclick時点の意味を変えない。Shift+double clickの格納フォルダ操作も解放eventのShiftを使う。修飾double clickの2回目は再切替・実行せず、押下から解放までに別path/tabへ変化した対象をPINしてはならない。通常クリック、Tab/Emacs、Shift付き既存操作を維持し、Shift範囲選択は追加しない。
- MUST: 修飾PIN操作を除き、Results の double click は PIN の有無に関わらずクリックした行だけを開く/実行し、Shift+double click はその行の格納フォルダを開く。Enter、Shift+Enter、top action、選択パスコピーは従来の PIN 優先を維持する。PIN があるときの action 表示は対象件数を示し、Clear Selected を明暗テーマ別の控えめなアンバー背景・枠線・読みやすい文字色で強調し、件数付き `Pinned (n)...` ボタンでも PIN の保持を明示する。強調表示の切替や Clear Selected へのホバーで、Results を含む周辺レイアウトの位置・高さを変化させてはならない。全解除で通常表示へ戻す。検索条件により非表示になった PIN を含む一覧で個別解除できる。選択一覧の表示は件数上限付きページで行い、全 PIN の clone/sort/scan を UI frame に追加してはならない。
- MUST: 検索欄直下に query に対応する検索エラーまたは入力補助を示す。`name:` / `path:` / `dir:` / `ext:` の値が空なら入力待ちとして示す。未知の接頭辞のうち既知フィールドに近い綴りは、単語先頭のコロンを契機に任意の修正候補を示す。入力、貼付け、編集で再評価し、IME 合成中は指摘・修正しない。修正は提案した接頭辞だけを置換し、他の検索語と演算子を維持し、検索欄へ focus を戻す。
- MUST: 補助は query 解釈を変更せず、未知の接頭辞を通常語とする共通契約を維持する。drive path、URL、引用された通常語、regex 内のコロンを一律に誤記と見なしてはならない。補助解析は最大4096 byteの入力に限定し、それを超える入力でも検索自体は制限してはならない。
- MUST: 綴りの修正候補と、そのqueryに対応する確定済み検索エラーが同時にある場合は、検索欄直下に両方を表示する。候補によって別の検索語の構文エラーやworker障害の理由を隠してはならない。既知fieldの値が空の場合は入力待ち案内を表示し、空fieldの検索エラーを重複表示しない。
- MUST: search workerの応答channel切断または要求送信失敗を検知したら、受信済みの完了応答を先に適用し、残る全tabのsearch待機・要求routing・取消tokenを解放する。query、PIN、直前のResultsとcurrent rowを保持し、検索欄直下にworker利用不可とアプリ再起動による復旧案内を継続表示する。この障害表示は空field入力待ち、IME合成、履歴表示、queryクリア、tab切替、汎用noticeの更新によって隠してはならない。切断したworkerへの追加要求や自動再実行は行わない。
- MUST: Results が0件のとき、進行中の index/search、入力待ち/検索失敗、index失敗、確定した一致なしを区別する。一致なしの表示と条件緩和は query 入力が300ms以上静止し、その query の検索・index・sortが完了した後にだけ表示する。stale response または別 tab の response のエラーを現在 query のエラーとして表示してはならない。
- MUST: 一致なしの場合、有効な種別・深さ・case・regex・Ignore List 条件を示して個別に緩和できる。除外原因は断定しない。変更は通常controlと同じ適用範囲・保存・非同期再検索経路に従い、Esc/Ctrl+GでqueryとPINをクリアしても維持する。直近の緩和は結果の有無に関わらず明示的に取り消せるが、同じ設定への後続変更、root/tab切替、preset適用では古い取消を無効にする。取消は対象条件だけを戻し、queryや無関係な設定を巻き戻してはならない。
- MUST: Windows では on-demand placeholder と判定できるファイルの本文プレビューを行わず、取得系 I/O による意図しないダウンロードを避ける。
- MUST: 本文プレビューは拡張子で制限せず、UTF-8、BOM 付き UTF-16、および主要 OS で一般的なレガシー文字コードを順に解釈して、テキストとして安全に復号できた内容を表示する。
- MUST: ファイルの本文プレビューには byte size を `Size:` として人間可読単位で表示する。サイズ取得を含む preview I/O は worker で実行し、UI thread をブロックしてはならない。フォルダサイズの再帰計算は行わない。
- MUST: directory previewは直接の子の先頭4096項目と最大1項目のlookaheadに列挙を制限し、sample内を名前順にして最大24行を表示する。上限超過は件数の下限とlisting truncatedを表示し、読取errorはpartial listingとして空directoryと区別する。GUI/TUIの新しいpreview要求と終了要求はfilesystem呼出し間で古い処理を中断し、古い本文を公開しない。GUIの取消・drain破棄は要求ID付きterminalでownerのbusy/routingを解放し、非active tabは必要なpreviewを復帰時に再要求する。
- MUST: Preview は取得できる場合に `Updated:`（filesystem の `modified()`）を表示し、`Created:` は filesystem の `created()` が利用できる場合に表示する。日時は実行環境のシステムタイムゾーンで `YYYY-MM-DD HH:mm UTC±HH:mm` と表示し、対象日時に適用される夏時間・過去の規則と日付境界を反映する。秒単位の歴史的offsetには `:ss` を付ける。タイムゾーン取得・変換失敗時は `YYYY-MM-DD HH:mm UTC` へfallbackし、取得不能な日時の既存扱いは維持する。Previewの新規取得・Reloadで時刻表示を取得し直し、日時の保存・比較・ソートは変更しない。
- SHOULD: Preview は `Read-only` / Windows の `Hidden` 属性を `Attributes:` に表示し、シンボリックリンクにはリンク先を `Target:` として表示する。属性またはリンク先を取得できない場合も本文プレビュー全体を失敗させてはならない。
- MUST: シンボリックリンクでは、本文・`Target Size:`・`Target Created:`・`Target Updated:` はリンク先を対象とし、`Attributes:` はリンク自身を対象とする。リンク先 metadata を取得できない行は省略する。
- `Use FileList` を手動でオンにした場合、一覧は `Files` と `Folders` の両方から開始する。一覧の読み込み中は変更できない。完了した一覧に検証済みキャッシュから分類できる行が 1 件以上あれば両方のチェックボックスを操作できる。種類を絞ったプリセットは指定を維持し、Walker は従来の操作を維持する。
- `Files` は FILE とファイルへの LINK、`Folders` は DIR とフォルダーへの LINK を対象にする。種類不明の行、リンク先不明の LINK（旧形式を含む）は両方を選んだときだけ含める。両方を外すと `Files` がオンになる。表示行の再確認で絞り込み結果は変えない。
- 切り替え時は読み込んだ全行を使い、現在の検索条件を再適用する。再走査、一覧の再読込、絞り込みのための実体確認は行わない。新規タブへの一覧の引き継ぎ、再作成の取消、再読込失敗では確定済み一覧の選択と操作可否を保つ。再作成用の走査は絞り込みにかかわらず両方を対象にし、走査中も[検索中の一覧の分類を維持する](../../rust/src/app/tests/index_pipeline/kind_resolution.rs)（`tc_237_creation_scan_cannot_refilter_saved_links`）。再読込・タブ復元時は選択を維持し、新たに読み込んだ一覧に分類できる行がなければ両方をオンにして固定する。`Update Now` でリンク先の種類だけが変わっても反映する（[TC-241](../../rust/src/app/filelist/shared.rs) の `tc_241_update_now_reloads_cache_kinds_without_refresh`、[TC-237](../../rust/src/app/tests/index_pipeline/kind_resolution.rs) の `tc_237_cached_filters_coalesce_and_search_the_last_snapshot`）。
- 種類を含む FileList キャッシュから読み込んだ結果行は、最初の描画で走査時の FILE / DIR / LINK を表示する。画面内の行をバックグラウンドで確認し、実際の種類を優先する。種類が保存されていない未解決の行は従来どおり `....` とする（[TC-237 描画と再確認](../../rust/src/app/render_panels.rs) の `tc_237_filelist_hints_paint_before_visible_rows_are_checked`）。深さ制限時も対象行に種類を表示する。旧キャッシュやテキストだけの一覧では、表示した行から非同期で確認する。種類だけが更新されたときも手動の Refresh を必要としない（TC-237、TC-241）。
- FileList の表示用の種類確認は、新規タブへの引き継ぎ時も未送信のまま保持する件数を最大512件とし、選択行のプレビューを優先する（[TC-229](../../rust/src/app/tests/index_pipeline/kind_resolution.rs) の `tc_229_inherited_filelist_limits_display_checks_and_prioritizes_preview`）。タブの切り替えが成立したら、[画面表示用の未送信の種類確認](../../rust/src/app/render_panels.rs) は取り消し、戻った時点で表示する行を再確認する（`tc_229_filelist_row_checks_follow_the_visible_tab`）。送信済みの応答は元のタブと世代が一致するときだけ反映する。[絞り込みに必要な実体確認](../../rust/src/app/tests/index_pipeline/kind_resolution.rs) はタブに保持する（`tc_229_hiding_a_filelist_keeps_live_filter_work`）。
- MUST: runtime config の `emacs_keybindings_enabled` が `true` のとき、`Ctrl+N` / `Ctrl+P` / `Ctrl+G` / `Esc` は検索窓フォーカス中でも有効である。
- MUST: `emacs_keybindings_enabled=true` のとき、GUI application command の `次へ` / `前へ` / `確定` / `キャンセル` は共有 semantic mapping でそれぞれ `Ctrl+N` / `Ctrl+P` / `Ctrl+J` または `Ctrl+M` / `Ctrl+G` を受理しなければならない。この mapping はメイン結果一覧、履歴、root dropdown、preset picker、Named Root manager、および通常の `Enter` / `Esc` を持つ確認・通知 modal に適用し、新しい modal/overlay が feature ごとの Emacs 判定を追加しなければ利用できない構成にしてはならない。対話面が対応する通常 command を提供しない場合は、新しい command を Emacs chord だけに追加してはならない。
- MUST: `emacs_keybindings_enabled=true` のとき、GUI が所有する全単一行入力は共有 text-editing adapter を使用し、`Ctrl+A` / `Ctrl+E` の先頭・末尾移動、`Ctrl+B` / `Ctrl+F` の1文字移動、`Ctrl+H` / `Ctrl+D` の前方・後方1文字削除、`Ctrl+K` / `Ctrl+U` の末尾・先頭までのkill、`Ctrl+Y` のyankを Unicode character index で処理しなければならない。対象には通常検索、履歴フィルター、preset filter、preset editor の name/root/query、Named Root editor の name/path、保存 root 管理の追加・編集欄、および設定モーダルの Walker 上限欄を含む。`Ctrl+H` が backend で Backspace に変換済みの場合は二重削除してはならず、IME composition 中は独自 reducer を適用してはならない。`Ctrl+A` は TextEdit の描画前に先頭移動へ変換し、同じ frame に全選択のハイライトを描画したり、後続入力を全選択に適用したりしてはならない。`Ctrl+W` は `ctrl_w_deletes_word_in_query` の既存契約に従う。
- MUST: runtime config の `emacs_keybindings_enabled` が `false` のとき、Emacs 風の `Ctrl+N` / `Ctrl+P` / `Ctrl+V` / `Alt+V` / `Ctrl+G` / `Ctrl+R` / `Ctrl+I` / `Ctrl+J` / `Ctrl+M` および検索欄編集用 `Ctrl+E` / `Ctrl+B` / `Ctrl+F` / `Ctrl+H` / `Ctrl+D` / `Ctrl+W` / `Ctrl+K` / `Ctrl+Y` / `Ctrl+U` はアプリ固有 command / reducer を起動してはならず、GUI backend が同 chord を既定編集として持つ場合も application-owned input を変化させてはならない。例外として GUI の単一行入力では `Ctrl+A` の全選択を維持し、macOS の primary `Cmd+A` も有効・無効にかかわらず全選択として利用できる。
- MUST: runtime config の `ctrl_w_deletes_word_in_query` は既定 `false` とする。GUI は `emacs_keybindings_enabled=true` かつ同設定が `true` で、通常検索欄または履歴検索フィルターへフォーカス中の場合、IME 合成中を除いて `Ctrl+W` を Unicode character index に基づく直前単語の削除として描画前に一度だけ処理し、タブ終了へ流してはならない。直前が `:`、`\\`、`/` などの非空白・非単語文字の場合も少なくともその1文字を削除し、繰り返し操作が同じ位置で停止してはならない。IME 合成中の `Ctrl+W` は単語削除にも Windows/Linux のタブ終了にも流してはならない。検索欄外、Emacs 無効時、または同設定が `false` の場合は Windows/Linux の `Ctrl+W` と macOS の `Cmd+W` による従来のタブ終了を維持する。macOS では設定有効時も `Cmd+W` をタブ終了として維持する。TUI の `Ctrl+W` 単語削除はタブ競合がないため同設定へ依存させてはならない。
- MUST: GUI は top action の `Help` と `F1` の両方から、キーボードショートカットと query syntax を示すモーダルヘルプを開き、`F1` / `Esc` / `Close`、および Emacs 設定有効時の `Ctrl+G` で閉じられなければならない。
- MUST: GUI ヘルプは macOS では primary modifier を `Cmd`、その他の OS では `Ctrl` と表示し、runtime config の `emacs_keybindings_enabled` に応じて Emacs 風ショートカット一覧または無効状態を表示しなければならない。query syntax は非field term、`name:`、`path:`、`dir:`、`ext:` の対象と、fieldへ適用できる `'`、`!`、`^`、`$`、`|` および複合例を表示しなければならない。
- MUST: GUI ヘルプ表示中は背後の検索入力、選択、PIN、コピー、実行などを起動するキーイベントを消費し、現在の検索状態を変更してはならない。
- MUST: 選択パスコピーは Windows/Linux では `Ctrl+Shift+C`、macOS では `Cmd+Shift+C` を受理する。GUI backend がこの chord を `Event::Copy` として通知し、`Key::C` が来ない場合も同じ選択パスコピーとして扱う。
- MUST: query 履歴は全タブ共通で最大 100 件まで保持し、空文字は保存しない。同一 query を再登録すると既存項目を除去して最新位置へ移動する。
- MUST: query 履歴はセッション復元ファイルへ永続化し、後方互換を保ったまま復元できる。
- MUST: runtime config の `history_persist_disabled` が有効なとき、query 履歴は読み込み・保存の両方を行わない。
- MUST: 設定画面で履歴とタブの保存範囲を区別する。`Save search history` をオフにすると、既存の `query_history` を残して新しい履歴の追加を止める。`Restore search queries` をオフにすると復元したタブの検索欄は空になる。両方をオフにしても各タブの最終入力はセッションファイルの `tabs[].query` に残り得る。[TC-216](../../rust/src/app/tests/settings_dialog.rs) の `tc_216_gui_history_checkbox_inverts_persist_disabled` と `tc_216_history_and_query_restore_are_independent_of_tab_snapshot` で画面表示・保存内容・復元結果を確認する。
- MUST: `Ctrl+R` で履歴検索モードを開始し、同じ検索欄で query history をファジー検索できる。
- MUST: 履歴検索モード中は履歴検索中であることがわかる表記を行い、結果一覧は履歴候補一覧へ切り替える。
- MUST: 履歴、preset picker、Named Root一覧はkeyboardで選択が変わるたびに選択行をviewportへ最小scrollで可視化する。同じ選択のままの手動scrollを打ち消してはならない。
- MUST: 履歴検索モード中は `Enter` / `Ctrl+J` / `Ctrl+M` で選択中の履歴を検索欄へ展開し、`Esc` / `Ctrl+G` でキャンセルして開始前 query へ戻す。
- MUST: preset適用、履歴検索の確定・キャンセルなどがquery文字列をprogrammaticに置換した場合、検索欄へfocusを戻し、TextEditのcursorを置換後query末尾へ移動する。
- MUST: Windows/Linux の `Ctrl+L` と macOS の `Cmd+L` は、通常画面で検索欄の focus を toggle する。同じ shortcut を繰り返すと unfocused → focused → unfocused と遷移しなければならない。
- MUST: 検索オプションに `Ignore Case` チェックボックスを表示し、既定で有効にする。無効化時は検索結果とハイライトの両方を case-sensitive に切り替える。
- SHOULD: query 履歴は打鍵ごとではなく、一定時間の無入力または結果移動開始を契機に確定する。
- SHOULD: IME 合成中の未確定文字列は query 履歴へ保存せず、変換確定後の query のみ履歴対象とする。
- MUST: 検索窓フォーカス中でも `ArrowUp` / `ArrowDown` で `Results` の current row を移動できる。
- MUST: `ArrowUp` / `ArrowDown` および有効な `Ctrl+P` / `Ctrl+N` による current row 移動では、移動先が現在の viewport 内にある限り Results の scroll offset を維持する。移動先の行全体が viewport の上端または下端を越える場合だけ、その行全体が見える最小量を scroll する。下移動から上移動への反転時も上端までは offset を維持し、current row を毎回 viewport の先頭または末尾へ固定してはならない。この契約は key repeat と、手動 scroll や resize 後の keyboard 移動にも適用する。
- MUST: runtime config の `emacs_keybindings_enabled` が `true` のとき、`Ctrl+J` / `Ctrl+M` は検索窓フォーカス有無に関わらず `Enter` と同等に実行/オープンを起動する。
- MUST: `Tab` / `Shift+Tab` はフォーカス位置に依存せず現在行の PIN 固定/解除を実行する。runtime config の `tab_pin_moves_to_next_row` が `false` または未指定のときは選択行移動を行わず、`true` のときは PIN 固定/解除後に選択行を次行へ進める。
- MUST: runtime config の `emacs_keybindings_enabled` が `true` のとき、`Ctrl+I` は検索窓フォーカス有無に関わらず `Tab` と同等に現在行の PIN 固定/解除を実行する。
- MUST: search / index の非同期応答は、active request_id または request-tab routing で結び付いた background tab に対してのみ適用し、stale 応答で現在の root / tab / result state を巻き戻してはならない。
- MUST: background tab の search/sort 応答で選択中 path が変わった場合は、`None`から`Some(path)`への遷移も含め、その tab の旧 preview と pending preview routing を無効化する。非compactionのinactive化で完了済みpreview本文を破棄する場合もtab scoped reload pendingを記録する。tab activation時はcompaction復元または明示reload pendingの場合だけ、新しいcurrent pathのpreviewを既存の非同期/cache worker経路へ要求し、通常activationで無条件要求してはならず、無効化前の遅延`PreviewResponse`も採用してはならない。session restoreのlazy index refreshとreloadが重なる場合は、preview request ownershipをrefreshで消さないようrefreshを先にdispatchし、必要ならkind resolutionを経てpreviewを要求する。
- MUST: tab は `Dormant` / `Loading` / `Ready` / `Refreshing` / `Failed` / `Evicted` の lifecycle と committed snapshot の有無を別々に所有する。request_id は tab generation として扱い、generation が一致する `Finished` だけが building snapshot を committed snapshot へ ownership swap できる。stale terminal は自身の job/mailbox tracking だけを解放し、後続 generation を settle してはならない。
- MUST: 通常・session restore・closed-tab restore のタブ遷移では、active tab の committed/building index、kind resolution collections、base results、results、entry-kind cache を要素単位で複製、同期破棄、capacity 縮小、または全件再構築してはならない。Ready tab の activation は保持 snapshot を即時表示し無条件 reindex してはならない。Refreshing または Failed tab は last-good Results を保持し、新 generation が成功した時だけ置換する。
- MUST: active から open-inactive へ遷移する tab は、その active tenure が2秒以上、またはその tenure 中に query、programmatic query replacement、root、source/filter、depth、result selection/PIN、sort、明示 index refresh のいずれかを変更した場合に限り Recent Inactive 候補になれる。2秒未満かつ該当操作のない瞬間遷移は、既存の Recent Inactive を置換してはならない。候補と直前の active engagement はタブ遷移の単一 transaction として保持し、切替成功時だけ候補を確定する。hard 上限を通常候補だけで満たせない場合は、reclaimer の必要枠を先に予約して既存 Recent Inactive と未確定候補の必要分を単一 batch に退避し、遷移成功時だけ一括 transfer する。予約または transfer に失敗した場合は batch、既存 Recent Inactive、active engagement を一括 rollback する。active tab close の成功時は候補を確定せず、既存 Recent Inactive が hard 回収されなかった場合は維持する。
- MUST: committed snapshot を持つ Recent Inactive は最大1件とし、最終 active 時点から30秒間は通常の inactive cache の soft 上限（count 2、deterministic weight 1,000,000 entry-unit）による eviction 対象外にする。猶予満了は timer 起因の即時 eviction を要求せず、次の cache pressure 判定から通常候補へ戻す。active と sole Warm を除く全 heavy snapshot の hard 上限は count 3、weight 4,000,000 entry-unit とし、超過時は猶予中の Recent Inactive も回収できる。Recent Inactive は scheduler の Warm role と同一視してはならない。
- MUST: Dormant/Evicted tab を activate した場合、Query の空/非空および FileList/Walker 設定にかかわらず、同じ tab transition 内で `Loading` と `Indexing...` を設定して最新 generation を scheduler へ登録しなければならない。root 解決、FileList discovery、結果再構築、allocator compaction を UI thread 上で待ってはならない。既存 Warm generation の activation は同じ request を Active へ promote し、重複 request を作ってはならない。
- MUST: index 中に閉じた tab は closed-tab restore 時に新しい index request を確立しなければならない。search/sort も中断していた場合は、保持済み entries/results から同種 request を新しい tab ID で直ちに再発行し、replacement index 成功後の最終 snapshot に保持した sort mode/scope を再適用しなければならない。replacement index が失敗しても先行する result request を旧 tab ID へ戻してはならない。preview request ownership を破棄した場合は選択中 path の preview reload を再発行し、旧 request ID と response routing は復元後の tab ID へ引き継いではならない。
- MUST: index scheduler は Active 1件と Warm 最大1件を役割・世代・選択 sequence で決定論的に追跡する。A と B が worker を使用中に C を activate した場合、選択対象または直前 Active を Warm として残し、最古/低優先の Warm 1件だけを cancel する。全 background job の一括 preempt、`HashSet` 列挙順による victim 選択、cancel 済み generation の再 activation は禁止する。scheduler cancel は committed snapshot があれば Ready、なければ Dormant へ戻す。
- MUST: 各 index request は data 8 batch 上限の request-scoped mailbox と固定 `Started` / `Truncated` / terminal control slot を持つ。全 publication は generation と別の mailbox-local sequence を持ち、coordinator は `Started`、data、`Truncated`、terminal の順序を維持する。data Full の producer は latest/cancel/mailbox close/shutdown を再確認しながら non-blocking retry し、terminal は data capacity に依存せず最終 sequence と preceding-data count を固定する。Active mailbox を先に drain し、Warm は固定小 quota とし、shared response queue や UI-owned unbounded deferred queue を設けてはならない。
- MUST: 索引作成中に新規タブを開く場合も、直前のタブを Warm としてキャッシュの退避対象から外す。タブ追加に失敗した場合は元の Warm を維持する。追加後に届いた末尾だけを全件として確定してはならない。新規タブは再索引途中の検索候補を引き継がず、確定済みの全行から検索対象を復元する（[TC-207](../../rust/src/app/tests/tab_background_responses.rs)）。
- MUST: 同一 index request の Active/Warm 切替をまたぐ候補は、mailbox の受信順を最終 snapshot まで保持する。切替前の pending と Warm で受信済みの remainder を既存 frame budget 内で先に取り込み、後続の同 request の data/control/terminal を追い越させてはならない。remainder の残容量を既存 reclaimer に渡せない場合は同じ request owner を保持して再試行し、全件の同期結合・並べ替えや追加の無制限 queue で順序を補正してはならない。
- MUST: active tab の root、検索オプション、query/history、result/selection/preview、notice、pending request、index/search/sort/action/preview の進行状態は、切替、並べ替え、新規作成、close、closed-tab restore、session restore の前後で tab identity と対応し続けなければならない。新規タブ生成前に未確定の共有 query history を確定し、active request の応答は live state、background request の応答は対応する inactive tab state だけを更新しなければならない。request routing が active tab ID を返しても live pending request_id と一致しない応答を active slot の scratch payload へ適用してはならない。
- MUST: session 保存は active tab の live persisted fields と inactive tab の persisted fields だけを射影し、保存のために tab の index/result payload 全体を複製してはならない。
- MUST: supersede または cancel された非同期 flow は、pending / in_progress / deferred action 状態を解放し、現在の UI state を壊さずに継続操作可能でなければならない。
- MUST: action、kind resolution、indexing の worker dispatch は上限付き channel への non-blocking `try_send` 相当で行い、UI thread は空き待ちしてはならない。`Full` と `Disconnected` は通常の制御結果として処理し、要求と UI state を未確定のまま残してはならない。
- MUST: action request は request_id を採番して dispatch を試み、受理された場合にだけ pending action、request-tab routing、in-progress 表示をその request_id へ更新しなければならない。`Full` の場合は直前に受理済みの action state を変更せず、今回の要求を未受理として通知する。`Disconnected` の場合は今回の要求を失敗として終端し、pending/routing/in-progress を新設してはならない。
- MUST: kind resolution request が `Full` になった場合は対象を pending queue の先頭へ戻して後続 frame で再試行し、重複する in-flight 状態を作ってはならない。worker は filesystem metadata I/O より前に tab identity と epoch の最新性を判定し、stale、tab 消失、共有状態の poison のいずれでも filesystem I/O を行わず `kind=None` の terminal response を返して pending/in-flight を解放しなければならない。`Disconnected` でも同じ terminal settlement を行う。
- MUST: index request が `Full` になった場合は UI 側の bounded pending scheduler へ戻し、tab ごとの最新要求だけを再試行対象として保持しなければならない。worker は root の canonicalize、FileList 読み込み、walker 開始より前に supersede/cancel を判定し、stale request を `Canceled` response で終端しなければならない。`Disconnected` でも request routing と pending/in-progress を失敗状態へ収束させなければならない。
- MUST: worker shutdown は新規要求の受理停止、保留要求の drain または cancel、固定 worker の join、response endpoint の close の順で行い、UI 終了を無期限に待たせてはならない。
- MUST: indexing の `Finished` 応答時に未反映の index entries が残っている場合、GUI はそれらを単一フレームで全件吸収してはならない。frame budget 内で分割反映し、全件反映後に terminal state へ遷移しなければならない。
- MUST: `Finished` 応答後の内部後処理 drain は、探索中の表示更新より小さい件数上限を用い、完了速度より入力応答性を優先しなければならない。
- MUST: Walker が上限打ち切り（`Truncated`）に到達した場合でも、GUI は終端直前の大きな batch backlog を過小な固定件数で長時間 drain し続けてはならない。frame budget を応答性の上限として維持しつつ、`Indexing...` の終端尾を短く保てる件数を 1 frame 内で吸収しなければならない。
- MUST: index worker が GUI の反映速度を上回る場合、request mailbox の 8 batch 上限で producer に backpressure を掛けなければならない。GUI は mailbox 外へ未反映 batch を無制限に移さず、active pending entry の 32,768 entry high-water mark と frame budget を併用する。FileList hierarchy replacement も 1 batch 1,024 entry 以下へ分割する。
- MUST: 前面の FileList を読み込む間、`Entries` には GUI が受け取った実件数（取り込み待ちを含む）を表示する。初回と完了の通知で描画を要求し、途中の新着は短い間隔でまとめて反映する。受信枠が埋まる前に描画を前倒しし、種別ヒントの追加で全件をまとめて再ハッシュしない。バックグラウンド再読み込み中は確定済みの件数を保つ（[受信と再描画](../../rust/src/app/tests/render_tests.rs)、[種別ヒント](../../rust/src/app/cache.rs) の `tc_151_filelist_progress_`、`tc_151_filelist_coalesces_`）。
- MUST: 前面の空検索で先頭の一覧を表示した後にワーカーが索引を組み立てる場合も、GUI は受信した組み立て済みの実件数だけを進捗に含める。途中検索には表示済みの件数までの行を含めて最新の検索条件を適用する。タブ切替後に別の一覧へ進捗や候補を反映してはならない（[TC-151 の `tc_151_prepared_filelist_assembly_`](../../rust/src/app/tests/index_pipeline/filelist_assembly.rs)）。
- MUST: indexing 中の空クエリ・フィルタなし表示では、表示更新のたびに全候補の表示用スナップショットを複製してはならない。表示に必要な上位件数だけを更新し、全件 snapshot は terminal state で確定させなければならない。
- MUST: Results描画はviewport内の行だけをwidget化し、offscreen pathのclone、highlight/layout、widget allocationを行ってはならない。offscreen current rowへのscroll、click/double-clickの絶対index、横方向layout、highlight、preview要求は維持する。描画回帰計測はprocess-global stateを使わずthread-localかつ1描画呼出し単位で隔離し、外部actionを起動せず絶対indexだけを記録する。
- MUST: active indexing 中に空クエリ・フィルタなし状態へ戻す場合、表示更新のために蓄積済み index entries を `runtime.entries` へ全件 clone してはならない。
- MUST: 索引作成中に検索語を再入力したときは、前回の検索後に取り込んだ候補も現在の絞り込み条件に従って検索対象に含める。自動再検索の件数・時間の閾値は明示的な入力には適用しない。検索中も候補の順序と重複を維持し、古い結果で新しい検索結果を上書きしない（[TC-151](../../rust/src/app/tests/empty_query_progress.rs)）。
- 前面の FileList で取り込み済みの範囲を検索し、スコア順の結果が表示されているときは、同じ条件で全件を再検索する間も行と一致件数を表示する。検索結果を待つ間は表示行を実行できない。別の一覧への置き換えや検索条件の変更にはこの表示を引き継がない（[TC-151 の途中検索](../../rust/src/app/tests/empty_query_progress.rs)）。
- MUST: indexing 中にフィルタ適用済みの増分 snapshot を保持している場合、`Finished` 後の terminal state 確定はその snapshot を再利用し、全候補を UI thread で再フィルタしてはならない。
- MUST: kind filter 用の unknown path queue 構築は、対象 entry 全件の `PathBuf` 中間配列を UI thread 上で作ってはならない。entry 自体または cache で kind が既知の path と、既存 queue / in-flight の path を除外しながら直接 queue へ積まなければならない。
- MUST: Walker の `Finished` 応答を受信した後、GUI は残り entry drain や terminal snapshot 確定を内部後処理として継続してよいが、status line の `Indexing...` 表示は停止しなければならない。
- MUST: terminal 後処理の完了時に、大規模 indexing で使用した pending entry queue の容量解放を UI thread 上で同期的に実行してはならない。
- MUST: notice の更新/消去や通常の status line 再計算は、OS メモリ使用量の同期サンプリングを伴ってはならない。メモリ表示更新は専用の定期サンプリング経路で行わなければならない。
- MUST: Root 変更時は旧 Root 由来の選択状態（current row / pinned / preview）を破棄し、誤操作を防止する。
- MUST: Root 変更時は旧 Root 向けに保留中の FileList 上書き確認、祖先追記確認、Walker 利用確認、deferred-after-index を破棄する。
- MUST: Root 変更時は query 履歴の参照位置のみリセットし、履歴本体は保持する。
- MUST: IME のスペース/変換確定フォールバック挿入はクエリ末尾固定ではなくカーソル位置へ挿入し、カーソル位置を挿入後位置へ更新する。
- SHOULD: runtime config の `restore_tabs_enabled` が `true` のときのみ、前回終了時のタブ状態（root/filter active tab と、クエリ復元が有効な場合の query）を起動時に復元できる。
- SHOULD: 保存済み `last_root` / `default_root` / tab root は native window 初期表示前に存在確認しない。存在しない root は初回 index refresh の失敗/空結果として UI 上で扱い、切断済みドライブや遅いパスで window 表示を遅延させない。
- MUST: GUI起動時のwindow復元はWindows/macOS/Linuxで実monitor矩形を使い、画面間の隙間や切断済み画面の保存位置を有効な画面内へ補正する。保存scaleを使って座標系を変換し、有効な負座標は維持する。保存位置なし、または旧形式でscale不明でも、monitor列挙とposition操作が可能なら現在の実monitor（取得不能なら列挙先頭）内へ明示配置し、OS/WM既定位置へ委ねてはならない。monitor列挙不可またはposition操作不可の場合だけ保存位置を適用せずWM配置へ委ね、有限で上限付きのサイズを復元する。
- SHOULD: タブは任意の accent color を持てる。
- Light のタブバーは明るいグレーを地色とし、色指定のない active tab は淡いブルーグレーで示す。
- MUST: 非 active tab に accent color が設定されている場合、タブ下部にその色の装飾を表示する。
- MUST: active tab に accent color が設定されている場合、タブ全面をその色で装飾する。
- MUST: タブ accent color は保存対象のタブ状態に含め、タブ復元時に保持する。
- MUST: タブ復元が無効、または `--root` / 起動時 query / 起動時 depth が明示された場合は saved session 全体を復元しない。明示 root がなければ `Set as default`、`last_root`、通常 root の順で選び、saved-session root を default より優先してはならない。Restore Tabs が有効で明示値がなく有効な saved session がある場合だけ active saved-tab root を優先し、有効な session がない場合は `last_root`、default、通常 root の順とする。
- MUST: runtime config の `restore_tabs_enabled` が有効な間は `Set as default` 操作を UI で無効化し、起動 root と競合する永続設定を追加できないようにする。
- MUST: 保存済み root list の追加・編集・削除は `Manage list` へ統合し、メインウィンドウへ埋め込まれない独立した非ブロッキング native 管理ウィンドウで操作できなければならない。
- MUST: `Manage list` は FlistWalker メインウィンドウの外枠を基準に中央配置し、メインウィンドウが負座標を含む別ディスプレイ上にある場合も同じ仮想デスクトップ座標系で配置しなければならない。メインウィンドウの geometry を取得できない場合は OS の既定配置へフォールバックしてよい。
- MUST: `Manage list` では直接入力したフォルダパス、または `Browse...` で選択したフォルダを draft list へ追加できなければならない。
- MUST: `Manage list` の追加・編集時の folder 種別判定、canonicalize、draft snapshot との重複判定は専用 worker で実行し、UI frame 上で filesystem I/O を行ってはならない。要求は request_id、dialog generation、Add/Edit intent、edit index を相関し、close/reopen または後続操作より古い success/error を draft へ反映してはならない。
- MUST: root 検証中は処理中であることを表示し、worker 切断は対象入力欄のエラーとして終端させなければならない。検証結果は入力時点の状態であり、その後も folder が存在し続けることは保証しない。
- MUST: root・保存root管理・preset・Named Root のBrowse開始位置探索はUI threadでfilesystem I/Oを行わず、既存ancestorへのfallbackを維持する。準備は最大1要求とし、連打でworkerや待機要求を増やさない。tab/root変更、editorのclose/reopen、入力変更後の古い準備応答からpickerを開いたりdraftを変更してはならない。OS標準pickerの既存modal動作と、選択・取消・失敗時のdraft契約は維持する。
- MUST: `Manage list` の通常状態ではチェックボックスを表示せず、単一の draft list 項目を行選択し、`Edit` でその行だけをテキスト編集へ切り替えられなければならない。
- MUST: `Manage list` の通常状態にある draft list 項目は、パス文字列部分だけでなく一覧の利用可能な横幅全体をクリックして行選択できなければならない。
- MUST: `Manage list` で編集中の入力が元のパスから変更されていない場合、別の行をクリックすると現在の編集を解除してその行を選択し、別の行をダブルクリックすると編集対象をその行へ切り替えなければならない。入力が変更済みの場合は、`Save` または `Cancel` が実行されるまで別の行へ切り替えてはならず、必要な操作を通知しなければならない。
- MUST: 編集値は空文字、フォルダではないパス、または自分以外の draft 項目と重複するパスの場合は反映せず、編集状態を維持して理由を通知しなければならない。
- MUST: `Manage list` の追加または編集に失敗した場合、対象入力欄を赤系の枠と背景でエラー表示し、操作名を含む理由を入力欄の直下へ表示しなければならない。失敗後は対象入力欄へフォーカスを戻して入力値を全選択し、入力値が変更された時点でその欄のエラー表示を解除しなければならない。
- MUST: default root に対応する draft 項目を編集した場合、`Apply` または `OK` による確定時に default root も編集後のパスへ追従しなければならない。
- MUST: `Manage list` は `Remove...` により明示的な削除モードへ移行し、削除モード中だけ複数選択用チェックボックスと `Remove selected` / `Cancel` を表示しなければならない。
- MUST: 削除モードの `Cancel` は選択状態だけを破棄して通常状態へ戻り、draft list を変更してはならない。
- MUST: `Manage list` の draft 変更は `Apply` または `OK` を押したタイミングでのみ保存済み root list へ反映し、`Cancel` またはウィンドウ close では反映してはならない。
- MUST: `Apply` / `OK` と `Set as default` は filesystem write と path canonicalize を persistence worker へ委譲し、UI frame は完了を待ってはならない。保存成功を受信してから live saved-root/default-root state と成功 notice を更新し、保存失敗または request identity 不一致では live state を維持して理由を表示する。`Manage list` の draft と管理ウィンドウは失敗後も再試行できる状態で保持する。
- SHOULD: タブ復元時は active tab のみ起動直後に Loading とし、background tab は Dormant のまま初回 activate 時に遅延 load する。
- MUST: 起動時復元された background tab は初回 activate まで index/search 候補を構築しない。初回 activate した generation は Active mailbox として Warm より先に処理し、Warm の Full data lane や stale terminal によって開始・応答適用を待たせてはならない。
- タブ名のダブルクリックで名前を編集する。Enter または `Save` で前後の空白を除いて確定し、空欄ならフォルダー名に戻す。Esc または `Cancel` で破棄する。改名は検索語とルートに影響せず、同じタブでルートを変えても指定した名前を保つ。[操作試験](../../rust/src/app/tests/ux_contracts.rs) の `double_click_tab_renames_only_its_title_and_empty_restores_root` と TC-040 で確認する。
- タブのドラッグでは、押した時点のタイトルで移動元を決め、解放位置で並べ替える。押下・移動・解放が同じ描画フレームにまとまっても、処理を複数のフレームに分けても、結果は同じにする。押した位置まで戻って解放した場合は並べ替えない。解放後のポインター移動で移動先を変えない。操作中にフォーカスを失った場合や、同じフレームで[タブのショートカットを受理した場合](../../rust/src/app/tests/ux_contracts.rs)は並べ替えを取り消す（[短いドラッグの回帰試験](../../rust/src/app/tests/text_geometry.rs)、GSM-007）。
- 右クリックしたタブのメニュー上段には、閉じた鍵と「Protect tab」または開いた鍵と「Unprotect tab」を全幅のボタンに表示する。下段の「Tab Color」は既存8色と右下の「No color」を等寸の3列×3行に並べ、現在の選択にチェックと太枠を表示する。選択すると対象タブだけに反映して閉じる。色の変更・解除と保護は独立し、非アクティブなタブを編集してもタブを切り替えない（[メニュー描画・操作試験](../../rust/src/app/tests/text_geometry.rs)、GSM-007）。
- MUST: タブの右クリックメニューで `Protect tab` を選ぶと × を鍵に替え、`Unprotect tab` を選ぶまで中クリックや閉じるショートカットでも閉じない。保護を解除すると、そのタブの保護案内だけを消し、別の通知は残す（[回帰テスト](../../rust/src/app/tests/session_restore.rs)）。保護はタブごとに設定し、並べ替えやセッション復元で維持する。新規タブと旧形式のタブは未保護とする。ウィンドウの終了、タブ復元設定、検索結果の PIN 操作には影響しない（TC-040）。
- タブ復元が無効のとき、未保護のタブを保護する操作ごとに一度、保護は今回の起動中に限られることと設定名 `Restore previous tabs` を案内する。復元設定は変更しない（[保護通知の試験](../../rust/src/app/tests/session_restore.rs)）。
- MUST: 現在のプロセス中に閉じた GUI タブは in-memory の直近順スタックとして保持し、`Ctrl+Shift+T`（macOS では `Cmd+Shift+T`）で最後に閉じたタブから active tab として復元できなければならない。
- MUST: 閉じたタブを復元する際は、閉じた時点の tab index を優先し、現在の tab 数を超える場合のみ末尾へ復元しなければならない。
- MUST: 閉じたタブ復元スタックは直近 25 件の lightweight intent（root/query/history、filter/source/depth、accent、元位置、sort mode/scope、PIN、選択 path）を保持する。closed heavy snapshot と Recent Inactive 以外の open-inactive heavy snapshot は共通の LRU soft cache（count 2、deterministic weight 1,000,000 entry-unit）内だけで保持し、active、sole Warm、猶予中の Recent Inactive は soft cache 外とする。hard 上限はこれらを含む inactive/closed owner 全体へ適用する。heavy snapshot が Evicted の closed tab は intent を即時表示して Loading を開始し、旧 request/routing を引き継いではならない。退避されたタブを再表示するときは、開いたままのタブと閉じたタブの両方で、[確定済みの並べ替え方法と範囲を再索引後も維持する](../../rust/src/app/tests/tab_lifecycle.rs)（TC-207）。復元する選択パスが途中の一覧にない場合は、絞り込みと並べ替え後の一覧まで待つ。その間に利用者が別の行を選んだ場合は新しい選択を優先する。検索語を変更した場合はパスの復元を取り消し、通常の行番号の扱いに戻す。
- MUST: heavy snapshot の最終 drop は `WorkerRuntime` が所有する固定 reclaimer worker で行う。queue は4件を上限とし、Full 時の対象は cache count/weight 内で eviction-pending のまま保持する。retirement が必要な terminal commit は固定 terminal-pending slot で ownership swap を待ち、同 tab の後続 generation と新しい heavy cache admission を止める。close/restore は未上限 side queue を作らず、UI は操作可能なまま reclaim pending status を表示する。
- MUST: background Finished の partial/continuation 結合、file/dir filter、Walker の未確定 kind queue、Create File List 用 path snapshot は request-owned finalization として frame budget 内で増分処理し、候補件数に比例する全件 clone/scan/drop を単一 UI frame で行ってはならない。finalization は index worker 数と同じ最大2件に固定し、terminal publish 時点で worker inflight slot を解放して active request を優先する。finalization Full 時の terminal は request mailbox の固定 terminal slot に留め、background state を tab-local side queue へ移してはならない。その tab の activation は finalizer admission まで latest-only で保留し、activation 後に terminal を受けた demoted generation も background state を結合する finalization barrier を通す。最終化中に Ignore List、Ignore Case、Files、Folders が変わった場合は旧 filter/kind 出力を reclaimer へ ownership transfer してから最新 policy で増分 filter をやり直し、reclaimer Full では旧 policy/output を rollback して再試行する。close/root change/shutdown は未完了 finalization も同じ request resource として回収する。
- MUST: 閉じたタブ復元は前回セッションの閉じたタブ履歴を読み書きしてはならず、復元対象がない場合はタブ構成を変更してはならない。
- MUST: 閉じたタブを復元する際は新しい tab id を割り当て、閉じる前の pending search/index/preview/action/sort request_id を復元してはならない。
- MUST: タブの close ボタンにマウスが重なった場合、close ボタンの押下領域をタブ本体の押下領域と視覚的に区別できなければならない。
- MUST: タブ追加ボタンは一番右のタブの直後に置き、タブ領域と一緒に横スクロールする。設定ボタンは右端に固定する。active tab変更時に対象を可視化し、末尾タブへの変更時は追加ボタンも可視化する。同一active tabでの手動scrollは維持する。tab tooltipは省略しないrootを表示する。
- MUST: 新規タブが検索結果を引き継いだ場合、追加入力を待たず表示結果の種別解決と選択行のプレビュー取得を非同期で開始する。種別解決の対象は表示結果に限定し、プレビュー無効時・結果が空の場合はプレビュー要求を発行しない。応答は要求元タブと世代に対応させる。
- MUST: タブバーはドラッグアンドドロップで並び替え可能でなければならず、ドロップ先は既存タブ領域内に限定する。
- MUST: タブ並び替え時は active tab を index ではなく同一タブ実体として維持し、root/query/filter/進行中状態を他タブへ取り違えてはならない。
- SHOULD: 入力デバウンスで連続打鍵時の再描画負荷を抑える。
- MUST: 結果ペインは `Sort` セレクタを持ち、`Score` / `Name (A-Z)` / `Name (Z-A)` / `Path (A-Z)` / `Path (Z-A)` / `Modified (New)` / `Modified (Old)` / `Created (New)` / `Created (Old)` / `Size (Large)` / `Size (Small)` を選択できる。
- MUST: 結果ペインは表示件数と limit 前の全マッチ件数を区別できる表示を持ち、limit により一部だけを表示している場合は `shown of total` 相当の情報を示す。
- MUST: 結果ペインは sort scope として `Shown results` / `All matches` を選択でき、初期の Score は `Shown results` とする。GUIで別のModified/Created/Sizeモードを選んだときは `All matches` を選び、limit前の全一致へ適用する。利用者はその後 `Shown results` を明示選択でき、表示中の件数内だけの並べ替えであることを結果欄へ明示する。preset/sessionの明示scopeとCLI/TUIの既存契約は維持する。

### Preconditions / Postconditions
- Preconditions: GUI モードで起動しインデックス構築可能。
- Postconditions: 利用者がプレビュー確認後に安全に実行/オープンできる。

### Regression Guard
- 発生条件: restore tab の体感改善を shared response queue の先送り、全 background request の一括 preempt、activation ごとの unconditional reindex、または closed tab の full payload 常時保持で実現する。
- 期待動作: saved session は intent だけを復元し、active だけ Loading、background は Dormant で開始する。scheduler は Active + sole Warm、response は順序付き bounded request mailbox、snapshot は committed/building 分離、inactive/closed は共通 LRU、最終 drop は bounded reclaimer とする。Refresh failure は last-good を保持し、Ready activation は同じ snapshot を即時表示する。
- 非対象範囲: 単一 active FileList snapshot 自体の hard byte cap、process restart をまたぐ full snapshot 永続化、検索意味論の変更。
- 関連テストID: TC-203, TC-204, TC-205, TC-206, TC-207, TC-208。
- 発生条件: 新しい picker/modal が `ArrowDown` / `ArrowUp` / `Enter` / `Escape` を feature 内で直接処理し、共有 Emacs command mapping を通さないため、その画面だけ `Ctrl+N` / `Ctrl+P` / `Ctrl+J` / `Ctrl+M` / `Ctrl+G` が無効になる。
- 期待動作: Emacs 設定が有効なら preset picker を含む全対応対話面で通常キーと同じ application command が動作し、全 application-owned 単一行入力で同じ Emacs text-editing reducer が動作する。無効なら chord をアプリ独自操作として処理しない。
- 非対象範囲: 対応する通常 command が存在しない画面への新規操作追加、OS/IME が所有する text composition、`ctrl_w_deletes_word_in_query` が別途制御する `Ctrl+W`。
- 関連テストID: TC-201。
- 発生条件: GUI が application shortcut を TextEdit より先に処理する構成で、検索欄フォーカス中の `Ctrl+W` が Emacs 単語削除へ到達する前にタブ終了として消費される。または同じイベントを TextEdit と独自 reducer の双方が処理して2語削除する。
- 期待動作: `emacs_keybindings_enabled=true` かつ `ctrl_w_deletes_word_in_query=true` の検索欄・履歴検索フィルターでは `Ctrl+W` を一度だけ直前単語削除として処理し、タブ数を変えない。設定無効、Emacs 無効、検索欄外では従来どおりタブを閉じ、IME 合成中はどちらも起動しない。
- 非対象範囲: TUI の既存 `Ctrl+W`、`Ctrl+K` など他の Emacs 編集 chord、タブ close ボタン、macOS の `Cmd+W`。
- 関連テストID: TC-199。
- 発生条件: GUI backend が `Ctrl+Shift+C` / `Cmd+Shift+C` を通常の `Key::C` ではなく `Event::Copy` に変換し、検索窓フォーカス中に TextEdit 側のコピー経路だけが動く。
- 期待動作: Shift 付き primary copy chord は選択中または PIN 済み path のコピーを優先し、Shift なしの通常コピーは path copy shortcut として扱わない。
- 非対象範囲: TextEdit 内の通常 `Ctrl+C` / `Cmd+C` による query text コピー。
- 関連テストID: TC-018.

### 確定操作の対象と入力順
- クリックを離した後、同じフレームに届いた確定キーは見送る。行や PIN の表示を確認してから押し直す。実行・パスコピーのボタンを押してから離すまでに PIN を操作した場合も、同じ件数への入れ替えを含めて見送る。PIN を維持したまま行を移動した場合は PIN を使う。[入力順の試験](../../rust/src/app/tests/ux_contracts.rs)
- 検索欄で `Ctrl+Tab` と `Ctrl+Shift+Tab` を連続で押した場合も、切替の間の入力はその時点のタブだけに反映する。[連続切替の試験](../../rust/src/app/tests/ux_contracts.rs) `input_ownership_multiple_tab_switches`。
- 検索欄の文字入力・貼付け・削除の後にタブを切り替えたら、編集は元のタブに反映する。先に切り替えた場合は移動先を編集する。
- 結果のページ移動と先頭・末尾への移動を上下移動と同じく入力順に処理する。移動前の行を実行・PIN せず、実行には移動先の選択が表示されてから改めて確定を求める。Emacs キーが有効で、検索欄の外で貼付けとページ移動を区別できない入力が届いた場合も、同じフレームで続く確定・PIN を見送る。選択パスのコピー対象はショートカットを受けた時点の PIN、PIN がなければその時点の行とする。[入力順の試験](../../rust/src/app/tests/ux_contracts.rs)
- 前回の更新失敗、更新確認失敗、インストール失敗のダイアログでは、通常のコピー操作で選択した詳細を取得できる。背後の検索欄や結果にコピー操作を渡さない。[TC-200](../../rust/src/app/tests/ux_contracts.rs)
- 検索欄で文字入力・貼付け・削除の直後に同じ描画フレームで確定キーが届いた場合は実行を見送り、予約もしない。PIN がない場合、検索・候補の絞り込み・検索結果の並べ替えが未確定の間、現在の検索語にエラーがある場合、並べ替えに失敗した場合も古い行を確定しない。検索語をクリアしたり並べ替え方法を変えたりして結果が確定すれば、再び実行できる。新しい結果の表示を確認して押し直す。明示した PIN は検索中も実行対象として維持する。[入力順と検索応答の試験](../../rust/src/app/tests/ux_contracts.rs) `input_ownership_edit_cannot_accept_the_previous_row`、`input_ownership_emacs_edit_before_accept_cannot_run_old_query`、`input_ownership_clear_stale_error_restores_enter`、`input_ownership_metadata_wait_and_disconnect_block_old_row`。
- 結果の実行キーに追加の修飾キーがある場合は実行しない。たとえば `Alt+Enter`、`Ctrl+Shift+J` は PIN の有無にかかわらず実行要求を送らない。
- タブの巡回・番号指定・新規作成・復元・終了が同じフレームに届いても入力順に処理する。間に入った文字はその時点のタブの検索欄へ渡す。検索欄での単語削除に割り当てた `Ctrl+W` はタブを閉じない。
- プリセットの絞り込み入力や貼り付けに続けて確定した場合、更新後の候補を適用する。IME 変換の確定時には選択画面を保ち、次の確定で適用する。
- 結果の実行は `Enter`、`Shift+Enter`、有効な `Ctrl+J`・`Ctrl+M` の新しい押下だけで受け付ける。長押しの自動反復では再実行しない。行移動の反復は維持する。[長押しと押し直しの試験](../../rust/src/app/tests/ux_contracts.rs) `input_ownership_held_accept_requires_a_new_press`。
- 並べ替え、対象範囲、`File List...`、`Index...`、`Depth` のポップアップを開いている間は、閉じるフレームも含めて背後の結果の移動・実行、PIN 操作、検索のクリアを行わない。`Tab` によるフォーカス移動と `Enter` による決定はポップアップ内で行う。[入力試験](../../rust/src/app/tests/ux_contracts.rs) の `input_ownership_popup_blocks_background_actions_until_closed`、`input_ownership_popup_tab_cannot_activate_background_toolbar` で確認する。
- 検索欄で IME 変換中の確定キーは結果を実行しない。変換開始・確定と同じフレームに届く `Enter`、`Shift+Enter`、Emacs 設定有効時の `Ctrl+J`・`Ctrl+M` も同様とする。[input_ownership_ime_preedit_and_commit_do_not_activate_results](../../rust/src/app/tests/ux_contracts.rs)
- ポップアップや IME で使った確定キーを押し続けても結果を実行しない。キーを離してから再度押すと、通常の操作に戻る。変換途中で検索欄からフォーカスが外れたら未確定の文字を破棄し、変換前の検索語に戻す。別の編集や別タブの検索語は上書きしない。[フォーカス喪失と再編集の試験](../../rust/src/app/tests/ux_contracts.rs) `input_ownership_ime_focus_loss_resumes_shortcuts_without_a_commit`、`input_ownership_abandoned_preedit_never_replaces_another_query`。
- 同じフレームで文字の確定と次の変換が続いた場合も、離脱時に破棄するのは未確定の部分だけとする。タブ移動と確定が重なったら、確定文字を元のタブに反映して移動する。[複合入力の試験](../../rust/src/app/tests/ux_contracts.rs) `input_ownership_ime_keeps_committed_part_before_next_preedit`、`input_ownership_ime_tab_switch_keeps_text_on_the_source_tab`。
- `Depth` で数値を入力している間は `Enter` で数値を確定する。深さは `Apply` で変更があった場合だけ適用し、`Cancel` は編集を破棄する。[depth_popup_owns_numeric_editor_keys_until_closed](../../rust/src/app/tests/text_geometry.rs)
- PIN がない場合、並べ替えなどで現在行のタブまたはパスが直前の描画から変わったときは確定を見送り、表示を確認してからもう一度操作する。[ツールバーでの実行](../../rust/src/app/tests/text_geometry.rs) も、ボタンを押してから離すまでに対象が変わった場合は見送る（`toolbar_execute_rejects_a_row_repainted_while_pressed`）。PIN があれば引き続き PIN を優先する。行のダブルクリックは両クリックの押下・解放時に同じタブの同じパスを指した場合に限る。[gui_metadata_sort_enter_uses_only_the_last_painted_selection_or_pins](../../rust/src/app/tests/cache_tests.rs)・[double_click_rejects_a_row_replaced_during_the_gesture](../../rust/src/app/tests/render_tests.rs)
- パスコピーも直前の描画と照合し、PIN がなければ未表示の差し替え先をコピーしない。ボタンを押してから離すまでに対象が変わった場合も見送る。上下移動とコピーを続けて入力したときは、移動先の行に直前と同じパスが表示されていればコピーできる。[並べ替え試験](../../rust/src/app/tests/cache_tests.rs) の `input_ownership_metadata_sort_copy_requires_painted_selection_or_pins`、[入力試験](../../rust/src/app/tests/ux_contracts.rs) の `input_ownership_copy_button_checks_press_and_release_across_repaints`、`input_ownership_copy_after_movement_checks_the_painted_destination` で確認する。
- 結果の上下移動と PIN 切替は同じフレームに届いても入力順に処理する。↓ の後に Tab を押すと移動先、Tab の後に ↓ を押すと移動前の項目を固定する。Emacs 風の同等キーにも同じ規則を適用する。[movement_and_pin_follow_event_order_across_frames](../../rust/src/app/tests/shortcut_pin_focus.rs)
- クリックを離した後や検索欄を編集した後、同じフレームで届いた PIN キーは直前の行に適用せず、次のフレームにも持ち越さない。クリック自体による選択や修飾クリックによる PIN は有効。プレビュー操作中に再読込の失敗やワーカーの切断で操作先が失われるフレームでは、確定操作を結果行や PIN の実行へ転用しない。
- 実行と PIN の変更・解除もキーの入力順に扱う。たとえば `Enter` の直後の `Tab` や `Esc` が同じフレームで届いても、実行対象は確定時点の PIN とする。まとめて操作する場合、キューに受け付けた段階では起動済みと表示しない。[確定順と受付通知の試験](../../rust/src/app/tests/ux_contracts.rs) `input_ownership_accept_uses_pins_at_the_time_of_the_key`、`input_ownership_pending_batch_is_not_reported_as_launched`。
- 履歴検索を開く `Ctrl+R` と同時に入力が届いた場合も、それ以降の移動・確定・取消は履歴検索が受け取る。確定キーの長押しや PIN 操作を背後の結果へ渡さない。[履歴開始時の入力試験](../../rust/src/app/tests/ux_contracts.rs) `input_ownership_history_open_blocks_later_result_commands`。
- キーによる PIN 切替には、入力開始時のタブと選択パスが直前の表示と一致し、固定・解除するパスも直前に同じ行に表示されていたことが必要。並べ替えで移動先だけが差し替わった場合も、切替を見送り、既存の PIN を維持する。[gui_metadata_sort_move_pin_checks_the_last_painted_destination](../../rust/src/app/tests/cache_tests.rs)

## SP-011 GUI 回帰テスト計画
### Requirements
- MUST: GUI の主要フロー（起動、検索、選択、実行/オープン、再読込）を手順化する。
- MUST: 仕様IDに対応するテストIDで結果を記録する。
- SHOULD: 主要OS差分（Windows/macOS/Linux）で確認観点を持つ。

### Preconditions / Postconditions
- Preconditions: 対象ビルドが実行可能。
- Postconditions: 回帰実施可否を判定できる記録が残る。
## SP-013 検索結果ソート
### Requirements
- MUST: `Shown results` scope では、ソートは現在の検索結果スナップショットにのみ適用し、インデックス構築や FileList 解析の経路へ属性取得を追加してはならない。GUIで日時・サイズmodeを新しく選択した場合のscopeはSP-010に従う。
- MUST: 検索応答は表示上限適用前の全マッチ件数を返し、GUI は表示中件数と全マッチ件数を区別して扱わなければならない。
- MUST: `All matches` scope では、現在の query / File・Folder filter / Ignore List / regex / case-sensitivity 条件を満たす全マッチ集合から選択 sort key の上位 `limit` 件を作り直さなければならない。
- MUST: GUI、batch CLI、TUI は `Path` を含む同じ sort mode vocabulary を使用し、batch CLI/TUIおよびGUIのAll matchesではnon-score sortをlimitより先に適用しなければならない。GUIの明示Shown resultsは表示中集合だけを対象とする。score sort は既存 ranking/tie behavior を維持する。
- MUST: GUI の候補収集深度 control、tab-local ownership、preset 表示と適用後の持続性は SP-021 に従う。
- MUST: `All matches` scope であっても、GUI は全マッチを一覧へ全件描画せず、表示対象は `limit` 件以内に抑えなければならない。
- MUST: `Score` は検索エンジンが返した元の順位へ戻せる。All matchesの非Score結果から戻す場合も、全候補中のScore上位集合を復元する。mode/scope切替中の旧応答は破棄し、保留queryは最新設定で完了させる。
- MUST: `Name` ソートはファイル/ディレクトリ名を主キー、正規化済みフルパスを副キーとして即時に並び替える。
- MUST: `Path` ソートは separator と platform の case semantics を正規化した完全な path を主キーとして即時に並び替える。
- MUST: `Shown results`の`Modified` / `Created` / `Size` ソートは結果スナップショットに含まれる path だけを対象に、別ワーカーで `metadata` を遅延取得して適用する。All matchesでは検索workerが全一致のsort keyを取得してlimit前に選ぶ。
- MUST: `All matches` scope の非 `Score` ソートは UI thread ではなく worker で実行し、検索応答の request_id / tab routing により古い応答を破棄できなければならない。
- MUST: `Modified` / `Created` / `Size` の取得中も UI 入力と一覧操作を維持する。
- MUST: query が 1 文字でも変化した場合、適用済みソートと保留中ソート要求を破棄し、表示順を `Score` に戻す。
- MUST: root 変更、index refresh、filter 変更、tab 切替で結果スナップショットが変化した場合も、保留中ソート要求は破棄できる。
- MUST: 属性キャッシュは上限付きで保持し、上限超過時は古い項目から破棄する。
- MUST: `created()` が取得できない OS/ファイルは `None` として扱い、`Created` ソート時は末尾へ送る。
- MUST: `Size` ソートは通常ファイルの byte size を使う。フォルダ、または size を取得できない項目は `None` として扱い、昇順・降順のどちらでも末尾へ送る。フォルダサイズを再帰計算してはならない。
- SHOULD: 既にキャッシュ済みの属性だけで並び替え可能な場合、日付ソートも同期的に完了できる。

### Preconditions / Postconditions
- Preconditions: 検索結果が 1 件以上ある。
- Postconditions: `Score` は元の検索順位、他ソートは選択したキー順で結果が表示される。

### Edge / Error
- 検索結果が空のときはソート要求を無視する。
- path が削除済み・権限不足などで属性取得に失敗した場合はその項目だけ `None` 扱いで継続する。
- 保留中ソート応答が古い query / root / tab に属する場合は破棄する。

## SP-022 Stateful endurance 検証仕様
### Requirements
- MUST: app-level endurance test は同じ seed と profile から同じ論理 event 列を生成し、wall-clock sleep や host 固有 path 表現を順序決定へ使用してはならない。
- MUST: event 列は tab create/close/restore/switch/reorder、query/root 変更、index/search dispatch、batch/replace/finish/fail/cancel、stale または out-of-order completion を含められなければならない。
- MUST: 各 event 後に tab が1件以上、tab ID が一意、active index が範囲内、request routing が live tab だけを参照、`results.len() <= total_match_count`、current row が結果範囲内または空結果の既定位置、index pending queue が4以下、coordinator in-flight が2以下であることを検証しなければならない。
- MUST: closed tab または stale request の応答は、active tab と別の live tab の root/query/result/noticeを巻き戻してはならない。
- MUST: quiescence phase は既知 request を terminal response へ進め、規定 step 以内に search/index/preview/action/sort/FileList の pending、routing、in-flight、progress state が解放されることを検証しなければならない。
- MUST: required PR profile は固定 regression corpus と複数の固定 seed を通常の `cargo test` で3 OS継続実行し、失敗時に seed、step、event、state digest と再生コマンドを表示しなければならない。
- SHOULD: non-required scheduled profile は大きな seed/event budget と一時 root 上の実 worker soak を実行し、ログを artifact として保持する。

## SP-025 段階的テキストプレビューと色分け

- 追加ページの 256 KiB は前ページから持ち越した未消費バイトを含む。境界より先の異常は次の追加時に扱う。行コメントと Python の三重引用符の終端がページ境界をまたいでも、次行の色は一括読込と一致させる。

- 先頭ページが ASCII のみで、取得した範囲にファイル末尾まで収まり、その続きに非 ASCII の UTF-8 と未完の末尾文字がある場合は UTF-8 を維持する。追加読込で復号失敗を示し、確定済みページを保つ。
- YAML の引用符なしの単語中にあるアポストロフィは文字列を開始しない。単一引用符で囲んだ値の中では連続した二つの単一引用符を値の一部として扱う。後続行のキーは通常どおり色分けする。
- 先頭の行だけで Shift-JIS と EUC-JP を区別できない場合は、取得済みの先頭最大 64 KiB も判定に使う。追加読込と同一パスの再確認では、時刻とサイズが変わらなくても文字コード判定の先読みを含む既読部分が変わっていれば変更として扱う。[TC-219](../../rust/src/ui_model/paged_preview.rs)
- Rust の `&'static str` などのライフタイムは文字リテラルとして色付けしない。コメント開始記号 `/*` やエスケープした引用符がページ境界をまたいでも後続の色を維持する。[字句の試験](../../rust/src/ui_model/syntax_preview.rs)

- 追加読込の境界で CRLF やコメント終端が分かれても、次の行の列番号とコメント終了後の色を連続読込と一致させる。[TC-219](../../rust/src/ui_model/paged_preview.rs)
### Requirements
- MUST: GUIのファイル情報は初回本文成否と独立し、binary・empty・本文権限エラー・削除・リンク切れでも取得可能な `Size:` / `Created:` / `Updated:` と本文の理由を表示する。取得不能は `<unavailable>` とし、作成日時へ ctime を代用しない。リンクには既存の `Target ` 接頭辞と `Target:` を維持する。日時は SP-010 のシステムタイムゾーン表示を共用する。初回失敗にも明示Reloadを提供し、情報を再取得する。同じタブ・パスの初回失敗表示を自動で再確認する間は、[Reload を同じ位置に表示したまま無効にする](../../rust/src/app/tests/paged_preview.rs)（`initial_error_reload_stays_visible_but_disabled_during_same_path_refresh`）。メタデータだけを既存preview workerで取得し、本文と同じrequest/tab/path identityで反映する。情報表示のためにon-demand本文を開かず、UI I/O・再帰サイズ計算・独立cacheを追加しない。
- MUST: GUI のファイルプレビューは最初に100論理行または64 KiBの先着上限まで読み、利用者が `Load more` を選ぶたびに最大500追加行または256 KiBを読み込む。累計は5,000行または1 MiBの先着上限とし、終端と上限を区別する。全体行数の事前走査は行わない。
- MUST: 本文、行番号、ファイル情報、追加操作を別の表示要素とする。本文は読み取り専用で選択可能とし、コピーに行番号・色分け・省略記号を含めない。長い行の画面表示は先頭4,096文字で省略を明示し、元データの表示範囲を誤認させない。
- MUST: Index/search/sortの結果再適用で同じtab/pathに留まる場合は、確定済みPreviewと既読ページ・scroll identityを維持して既存workerで再確認する。file ID・size・mtime、表示メタデータ、既読バイトがすべて同じなら文書を再構築しない。実変更・削除は反映し、directory/error表示も更新確認する。対象変更・空結果・preview非表示で旧応答を採用せず、読込中の再確認は最後の要求を読込完了後に1回へまとめる。UI threadでfilesystem確認しない。
- タブごとに表示中の文書と読書位置を関連付ける。別タブで別の文書を読んだ後やタブを並べ替えた後も、元のタブで同じ本文を保持していれば元の位置へ戻る。背景で検索・並べ替えが完了した場合は、選択パスが同じでも復帰時に再確認する。Preview をオフにすると表示中の要求を無効化し、オンに戻すとその時点の現在行を表示する。[描画・非同期回帰試験](../../rust/src/app/tests/paged_preview.rs) の `preview_reading_position_is_per_tab_and_document`、`background_search_rechecks_retained_preview_on_return`、`preview_checkbox_reopens_current_row_and_discards_hidden_response` で確認する。
- MUST: 更新中も確定済み本文を維持する。追加読込に失敗した場合は背景タブでも本文を変更せず、理由をそのタブだけに表示し、binary/復号失敗/ファイル変更/上限到達後の続行は停止する。明示的な再読込は先頭から開始する。空ファイル、権限不足、削除、on-demand、I/O失敗を区別する。
- MUST: UTF-8、BOM付きUTF-16 LE/BE、Shift-JIS、EUC-JP、Windows-1252を既存の優先順位で扱い、後続ページで最初に選んだ復号方式を変更しない。UTF-8 判定試料の末尾が未完の文字なら最大3 byte の有効な継続を先読みしてから方式を確定し、不正な継続は legacy 候補へ戻す。文字・CRLF・行途中のページ境界で重複や欠落を生じさせない。
- 行末やファイル終端で判定用の末尾を切り捨てない。バイト上限が文字の途中に来たときだけ、その文字を検証するための続きも使う。[文字コードの境界試験](../../rust/src/ui_model/paged_preview.rs) `legacy_detection_keeps_the_entire_sample_at_eof_and_line_limits`、`legacy_sample_boundary_validates_only_the_split_character`。
- 初回表示範囲が ASCII だけなら、既に読み込んだ先頭 64 KiB 内の後続行も判定に使う。日本語の候補に該当せず、最初の非 ASCII バイトが UTF-8 として不正で、英字に隣接する Windows-1252 のラテン文字なら同方式で読む。孤立した不正バイトや有効な UTF-8 の後の破損では切り替えない。[TC-219](../../rust/src/ui_model/paged_preview.rs) `windows_1252_after_ascii_page_uses_bounded_sample`、`valid_utf8_word_does_not_authorize_late_invalid_bytes`。
- Unix ではプレビュー対象が名前付きパイプに差し替わっても、初回・追加読込・同一性の再確認で書き手の接続を待たない。[差し替え試験](../../rust/src/ui_model/paged_preview.rs) `fifo_replacement_does_not_wait_for_a_writer_on_any_reopen`。
- MUST: 追加要求は実行中1件と最新待機1件までとし、古い要求や別タブの応答を本文へ混入させない。ファイルの取得可能なID、size、mtimeの変化は `Changed` として拒否する。Windows の on-demand 判定は初回と追加時の両方で行う。
- MUST: 拡張子に応じて Rust、Python、JavaScript、TypeScript、JSON、TOML、YAML、Markdown、shell、PowerShell、C、C++、HTML、CSV、TSV を色分けする。`.h` は C、正確な `.C` は C++ とする。CSV/TSV は表形式へ整形せず、セルの値の種類によらず同じ列を同じ色で本文上に色分けし、区切り文字は中立色で表示する。色数を超える列は8色の列色を循環して使う。空セルも列位置に数える。引用フィールド内の区切り文字と改行、および `""` による引用符エスケープを正しく扱い、引用フィールド内の改行では列位置を維持する。未対応形式、分類上限超過、解析失敗ではプレーン本文を維持する。HTML を実行・資源取得しない。
- MUST: 色分けは初期ONとし、プレビュー内の切替は全タブ共通の当該GUIセッションにだけ適用する。OFFでも本文、行番号、コピー結果を変えない。色だけを状態の唯一の手掛かりにしない。
- MUST: Windows/Linux の `Ctrl+Shift+L` と macOS の `Cmd+Shift+L` は検索欄とpreview操作欄を切り替える。preview操作欄では `Left` / `Right` で `Color`・`Load more`・`Reload preview` を循環選択し、`Enter` / `Space`（Emacs shortcut有効時は `Ctrl+J` / `Ctrl+M` も）で選択した操作を実行する。`PageUp` / `PageDown` はpreview本文だけをスクロールする。`Esc`（Emacs有効時は `Ctrl+G` も）またはprimary `L` はqueryとPINを消さず検索欄へ戻り、通常画面のprimary `L` の検索欄focus toggleは維持する。
- プレビュー操作欄にフォーカスがあるときも `Ctrl+Shift+C`（macOS は `Cmd+Shift+C`）はパスだけをコピーし、本文の選択とフォーカスを維持する。Shift なしの通常コピーは選択した本文をコピーする。[input_ownership_preview_path_copy_preserves_body_selection_and_focus](../../rust/src/app/tests/paged_preview.rs)
- MUST: 見出しと本文の選択範囲はタブと表示中の文書に属する。他のタブや再読込後の文書を選択せずに通常コピーしても、前の選択範囲からコピー要求を発行しない（TC-219）。
- MUST: focus切替とpreview操作自体はquery・現在行・PINを変えない。`Tab` / `Shift+Tab` は従来のPIN固定/解除と設定済みの次行移動を維持し、preview controlへのfocus traversalに使わない。選択controlを枠で識別できるようにし、切替・操作方法をhelpとpreview内の表示・tooltipに載せる。
- MUST: pointerとkeyboardは同じ操作の利用可能条件とapplication-owned commandを使う。`Color` は非プレーンのsyntax文書だけで有効とし、`Load more` は読込中・終端・表示上限・恒久的page errorで無効、`Reload preview` は読込中に無効とする。新しいfocus移動には表示中の確定済みテキスト文書を必要とするが、明示reload中の同じtab/pathでは操作focusを維持する。preview非表示や文書なし、modal・履歴検索・IME変換中から背後のpreviewへ操作を漏らさず、押し続けた実行・切替キーのrepeatを新規操作として受け付けない。
- MUST: TUIは20行/64 KiBの先頭表示と既存操作を維持し、GUIの追加ボタンを設けない。フォルダは従来の直接の子4096件と24行の表示上限を維持する。

### Preconditions / Postconditions
- Preconditions: GUIでファイルの結果行が選ばれ、プレビューが有効である。追加読込には続きのある確定済み文書が必要である。
- Postconditions: 成功したページだけが既存本文の後ろへ一度だけ追加され、読み込んだ範囲と続行可否が表示される。

### Edge / Error
- 読込途中でファイルが置換・更新された場合は旧本文を保持して再読込を案内する。同一ID、同一size、同一mtimeを維持するin-place変更の完全検知は保証しない。
- 長い1行、UTF-16 surrogate、マルチバイト文字、改行直前のbyte上限でも次ページに正しく継続する。外部コマンド・構文検査・リモート資源取得は行わない。

## SP-026 Snapshotの取得情報とroot FileListの変更確認
- 検索欄の下には選択操作、`File List...`、`Index...`、`Presets...`、`Help`の順に並べる。PIN 一覧は選択解除の隣に置く。履歴検索では適用・取消・ヘルプだけを表示する。[描画試験](../../rust/src/app/tests/text_geometry.rs) の `top_toolbar_geometry_preserves_order_baselines_and_query_space` と `toolbar_menus_share_baseline_even_with_font_offset` で表示順と文字位置を確認する。
- `File List...` に `Create File List` と自動更新の設定をまとめる。既存の一覧を読み込んだ場合は `Enable auto-update` で本文を再生成せず有効化する。確認が必要なら `Review FileList before enabling updates` で原文を検証し、同じメニューで有効化に進める。確認中も入力を受け付け、確認後に原文が変わった場合は書き込まない（TC-238）。
- 作成時の自動更新は保存方法または上書きの確認画面で一度だけ選ぶ。保存方法を選ぶ画面の `Enable auto-update on creation` は `Include FileList.txt` と `Cache only` の両方に適用する。新規作成はオフで始め、再作成ではどちらの保存方法でも既存の自動更新設定を引き継ぐ。有効な除外ルールがあれば、共通ルールも含めて保存し、すべての PC で更新時に使うことを説明する。テキスト一覧の上書き画面では `Enable auto-update` と表示する。どちらの画面も既存の一覧が `AutoUpdate=true` ならチェック済みで開く。`Tab` や左右キーで移動し、`Space` で切り替えられる。選択に応じて上書き後の状態と共有範囲を説明する。チェックを外して上書きすると `AutoUpdate=false` を保存し、全 PC で自動更新がオフになる。更新間隔は維持する。設定は一覧と一緒に保存し、取消・書き込み失敗では変更しない（[TC-238 作成と上書き](../../rust/src/app/tests/index_pipeline/filelist_creation.rs) の `tc_238_overwrite_reflects_shared_settings_even_from_walker`、[切替時の説明](../../rust/src/app/filelist/shared.rs) の `tc_238_overwrite_explains_the_shared_setting_before_and_after_toggling`、[一覧と設定の保存](../../rust/src/app/worker/tasks.rs) の `tc_238_overwrite_publishes_shared_settings_with_list`）。
- テキスト一覧の上書き画面で `Cache only...` を選ぶと、削除対象のパス、キャッシュ保存後の削除、親一覧の既存の参照が引き続き使えることを示す。`Save cache and delete text` でのみ確定し、初期選択の `Cancel` または `Esc` で中止する。走査に警告があれば切替を提示せず理由を示す（TC-052、TC-165）。
- 新たに親一覧への追記が必要な場合、子の保存形式を問わず `Update Ancestor FileLists?` で `Continue`、`Current Root Only`、`Cancel` を選べる。保存形式と自動更新の選択は作成要求に結び付け、取消時に破棄する（TC-052）。
- `File List...` と `Index...` の操作はツールバーと同じボタンで表示する。無効なボタンは Dark では面と文字を薄くし、Light では周囲に近い面色と薄い文字に細い輪郭を付ける（[停止ボタンの描画・操作試験](../../rust/src/app/tests/index_recovery.rs) の `tc_236_stop_buttons_render_and_pointer_follow_availability`）。見出しや説明文にボタンの背景や枠線は付けない。無効な `Update Now` と `Apply` にマウスを重ねると、使えない理由や必要な操作を示す（TC-238、下記のメニュー描画試験）。
- `Enable auto-update` のチェックは一覧に保存された自動更新の設定を示す。有効・無効と更新間隔が一覧を使うすべての PC に適用されることをツールチップで説明する。メニューの操作と説明文は左揃えにし、折り返した行も単語間を引き伸ばさない。チェックボックスの中心はラベル1行目の字形の中央に揃える。選択中のタブのルート FileList 読込が成功し、入力・検索終了から 3 秒経過後に期限を確認する。定期更新はウィンドウが非アクティブ・最小化・他のウィンドウの背面でも継続し、非選択タブや終了後には実行しない。変更検出時は管理対象の検証済み一覧だけを自動再読込する。更新には通知からの再読込と同じ状態保持を使う。外部変更の通知設定は定期更新に影響しない。`Update Now` は自動更新がオフで未確認の一覧でも選べる。この場合、初回は非同期で原文を検証し、同じメニューで再度 `Update Now` を選んだときに走査する。確認済みなら 1 回で実行する。自動更新の設定は変えず、排他・正本・確認記録と走査の安全性を検査する。`Check FileList settings` はメニューを開いたまま設定を再確認する。確認・更新の進行状況やエラーは既存のステータスバーに表示し、検索欄の上に行を追加しない。タブ変更・停止・終了で取消を要求し、失効した応答を破棄する（TC-238）。
- 定期更新後と管理対象の変更検出による自動再読込では、ステータスバーに `Reloading FileList in background...` と表示する。完了までは直前の一覧の件数と検索結果を使い、検索、選択、PIN、プレビュー、利用可能な種類の絞り込みを続けられる。途中の行や子一覧による置換は表示しない。構築が完了したら最新の絞り込み、検索語、並び順で切り替え、同じパスが残れば選択とプレビューを引き継いで再確認する。再検索中も直前の結果を表示し、実行可否は通常の検索と同じとする。取消・失敗時は旧一覧を維持し、再読込時に FileList が消えていても Walker に切り替えない。手動の `Refresh Index` は従来の再検出と途中表示を使う（[TC-238 自動再読込](../../rust/src/app/tests/freshness.rs)）。
- 自動更新が有効な一覧では、`File List...` に `Last checked` と `Next update` を現地日時と UTC オフセットで表示する。時差が取得できない場合は UTC を明記する。確認日時は同一本文の確認記録または直近にこのアプリで完全に走査して置換した一覧の保存日時を使う。確認記録を読み取れないときは `Unavailable`、記録がないときは `No record`、保存日時の方が新しければ `Last saved` も示す。次回予定は保存・確認の新しい方に更新間隔を加えた日時とし、一覧の自動更新がオフなら `Off`、問題で停止中なら `Paused`、期限到来時は `Due` とする（TC-238）。
- 変更通知中も次の保存を検出し、一覧の検証状態と更新間隔を再確認する。自動更新が有効な検証済み一覧では `Interval (hours)` と `Apply` で一覧の更新間隔を保存できる（TC-239）。
- `Apply` 時に他の更新がロックを保持していて、同じタブの同じ一覧・保存済み間隔が変わっていない場合は、未保存の入力を残す。ロック解放後にもう一度 `Apply` で保存する。自動で再送せず、別の一覧や変更後の設定へ入力を持ち越さない。[TC-238](../../rust/src/app/filelist/shared.rs) `tc_238_interval_draft_survives_lock_contention_until_retry`。
- 更新間隔のラベル、数値、`Apply` の文字の基準線を揃える。`Enable auto-update` にマウスを重ねるかキーボードでフォーカスすると、対象と更新範囲を示す。[メニュー描画試験](../../rust/src/app/filelist/shared.rs) の `auto_update_menu_keeps_wrapped_text_and_actions_left_aligned` で確認する。
- 自動更新を切り替えたら、保存後に再確認した状態を表示する。定期更新と `Update Now` は部分更新とし、追加の確認なしで未確認の旧行を保持する。隣の `Full update...` は未確認の旧行を共有一覧から外す影響と実ファイルが残ることを示し、`Confirm full update` で今回だけ全更新する。既存テキスト一覧の再作成では警告がある場合に上書き画面で `Full update` を選べる。既定は部分更新とし、全更新の確認は上書きの確定と兼ねる。`Tab` や左右キーでチェック欄に移動し、`Space` で切り替えられる。チェックを切り替えただけでは書き込まない。取消時は一覧を変えない（TC-165、TC-238）。
- `Source` 横の警告は本文の描画中心に揃えた小さな輪郭の三角形とする。操作領域は維持し、暗色テーマでは黄土色で、ホバー・フォーカス時に強調する。停止エラーは赤い印で区別する。警告だけでは定期更新を止めない。
- `Source` の警告と `File List...` の `View details` で、総件数、旧行の扱い、理由ごとの件数とパスを確認できる。8 件までは展開し、9 件以上は折りたたみ、選んだ理由の表示範囲だけ描画する。省略した行はホバーで全文を示す。OS が返した走査エラーの見出しは英語で表示する。アクセス拒否は `Access denied`、消失は `File not found` とし、件数を添える。保存済みの警告にも適用する。`Copy details` は全グループのパスと理由を OS の原文・エラー番号を含めてコピーする（[TC-239、TC-241](../../rust/src/app/filelist/issues.rs)）。
- 設定の問題は `Source` 横のアイコンで示す。未知キーは黄色い三角に !、記法エラーや本文の変更による停止は赤い丸に × とし、停止を優先する。ホバーで概要、クリックで正本パス、該当する行番号と原文、理由、修正方法を英語で示す。利用者のパス・原文はそのまま表示する。`Recheck` で再確認し、問題解消後はアイコンを消す。変更通知と停止が重なる場合は詳細内に `Refresh Index` を置く（TC-239）。
### Requirements
- MUST: 成功したsnapshotがない初回index要求では、受付からsnapshot公開までSource欄に `Indexing...` を表示する。source確定前は `Detecting...`、workerのStarted応答後は選択されたFileList名またはWalkerを表示し、取得成功前のLoaded/Indexedや取得時刻は表示しない。未取得かつindex要求がない場合は `None · Not loaded` とする。
- `Source` は正本のファイル名を示す。テキスト一覧をキャッシュから復元したときだけ `FileList.txt (cached)` のように末尾に `(cached)` を添える。テキストを直接読み込んだときはその一覧名だけ、キャッシュ単独なら `FileList.cache` を表示する。変更確認とツールチップは正本のパスを使う（[TC-237](../../rust/src/app/tests/freshness_refresh.rs) の `tc_237_freshness_reports_the_cache_hit_and_then_text_fallback`）。
- MUST: 成功して公開したindex snapshotにsource、root、request generation、取得時刻を保持する。FileListは Loaded、Walkerは Indexed と相対経過時間を表示し、tooltipでpathとUTC取得時刻を示す。取得情報は独立した幅制約付きrowへ配置し、長い更新・失敗表示も折り返して表示する。更新中・失敗時は直前の取得情報を維持し、起動間の永続化は行わない。
- MUST: 読込に選ばれたroot直下のFileListについて、取得時のfile ID・size・mtimeをworkerで記録し、foregroundのactive tabで約5秒間隔に比較する。同じルートでより優先される一覧の出現も確認する。子一覧や配下の項目の増減は監視しない。
- 優先度の高い一覧の出現を監視または書き込み時の再検証で検出したら、旧一覧の更新を止めて `Refresh Index` を案内する。書き込み時の検査は監視の有効・無効にかかわらず行う（TC-238）。
- テキスト一覧との不一致を設定確認で検出したキャッシュだけが残った場合、その端末では警告し、定期・即時更新を止める。テキスト一覧を復元して `Refresh Index` するか、キャッシュを確認して `Use cached FileList and resume`（オン）または `Use cached FileList`（オフ）を選ぶ。後者の確認操作は一覧に保存した設定を変えない。オンのときは共有の自動更新をオフにもできる（TC-238）。
- MUST: 変更・置換・削除は変更通知を一度表示して保持する。確認失敗は確認不能と表示する。通知はmodalを開かず、手動管理ではRefresh Indexからだけ更新する。通知からの更新ではquery・filters・sortを保持し、同じpathが残る場合は選択を復元する。
- MUST: workerは1本、request/resultは各1件までとする。tab/root/index generation/path/確認request IDを照合し、旧応答は破棄する。確認が2秒を超えたsnapshotは確認不能として監視を停止し、遅れて届いた応答は採用しない。OS I/O自体の強制中断は保証せず、占有workerに追加要求を積まない。
- MUST: `filelist_auto_check_enabled`は既定trueとし、SettingsのSearchで無効にできる。GUI での保存成功応答を受け取った時点で、ウィンドウが非表示でも有効・無効を反映する（[設定の保存](operations-release-config.md)、[TC-238](../../rust/src/app/tests/settings_dialog.rs) の `tc_238_hidden_window_applies_saved_check_setting_in_both_directions`）。
### Edge / Error
- 初回fingerprintを取得できない場合、後続の成功だけで未変更とは判定しない。同一ID・size・mtimeを保つ書換えの完全検知は保証しない。
- 更新中は監視応答を適用せず、成功した次のsnapshotから新しい基準を使う。失敗は旧取得時刻を保つ。

## SP-027: 障害インデクシングの隔離と復旧
- Related: FR-049, NFR-008, NFR-015; AC-050.
- MUST: GUI の read-only indexing は、root 解決、FileList 検出・読込、Walker、取得時点の FileList 情報確認を含め、停止・再生成できる独立実行単位へ隔離する。停止した要求の I/O 応答を正常タブの開始条件にしてはならない。
- MUST: 明示的な `Refresh Index` は対象タブの旧要求を無効化して新世代を再試行する。旧世代の遅延 data/terminal は新世代の表示、snapshot 確定、後続処理を変更してはならない。FileList 変更通知からの更新は既存の sort/選択保持契約を維持する。
- MUST: `Stop Indexing` は現在タブ、`Stop All Indexing` は全タブの要求と遅延更新を無効化する。停止対象は明示更新まで自動再開せず、全停止後に作成するタブも停止対象とする。明示更新はそのタブだけを再開する。通常 scheduler の自動 preempt 規則と、利用者の明示全停止を区別する。
- MUST: 停止・再開の案内で他の通知を上書きせず、ステータスバーに `Refresh Index` での再開方法を一度だけ表示する。直前の確定結果があれば、保持していることも併記する。全停止時は全タブを停止したことと、現在のタブだけが再開することを明記する。再開時にこの案内を消す（[TC-236 の停止案内](../../rust/src/app/tests/index_recovery.rs)）。
- MUST: `Index...` メニューには `Refresh Index` と両停止項目を常に表示し、`Stop Indexing` は現在タブ、`Stop All Indexing` はいずれかのタブに停止可能な処理中・実行待ち・完了確定待ち・遅延更新がある場合だけ有効にする。完了済み・停止済み・失敗済みで停止対象がない場合はグレーアウトし、操作実行時にも同じ条件を再確認する。対象がなくなった操作は停止状態や通知を変更しない。停止後の物理終了・資源回収待ちだけでは有効にしない。
- MUST: 停止・再試行時も直前の確定 snapshot を保持する。Walker の再走査を開始通知の前や途中結果の受信後に停止しても、空検索では直前に確定した行とそのファイル・フォルダー種別を表示する（[TC-151 の `tc_151_stopping_` テスト](../../rust/src/app/tests/index_pipeline/kind_resolution.rs)）。途中結果を完了済みへ昇格しない。停止は index 待ちの Create File List intent を取消すが、開始済み書込み transaction の cancel/rollback/settlement 契約を変更しない。
- MUST: root が存在しない、directory でない、または Walker の root を開けない場合は空の成功 snapshot にせず失敗とする。FileList の読込失敗も失敗とし、配下の個別アクセス不能項目をスキップする従来契約は維持する。ファイルアクセス失敗後の自動再試行を抑止し、停止・失敗・実行待ちを区別して明示更新へ案内する。phase と経過時間を表示でき、出力が無いことだけを理由に遅い正常処理を強制終了してはならない。
- MUST: 停止要求の反映と物理終了確認を分離し、親の UI と supervisor を blocking read/wait/join や親側の対象 filesystem probe で停止させない。回収未完了の子も物理資源上限へ算入する。OS が終了・起動を完了できない場合は無期限の更新中表示や無制限な再生成ではなく、理由付き失敗へ収束する。サーバ停止中の読取り成功や任意回数の OS 回収不能からの再試行成功は保証しない。
- Verification: DES-029 / TC-235, TC-236。本番の子プロセス経路、停止した2要求からの正常タブ復帰、同一タブ再試行、全停止後の再始動防止、回収不能上限、非Unicodeパス、遅延応答を検証する。Windows/Linux/macOS の実共有フォルダ切断・復帰は platform evidence を別途記録する。

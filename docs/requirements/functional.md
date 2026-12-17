# Functional Requirements

### Functional (FR)
- FR-001: ツールは FileList 優先モード有効時、検索ルート直下の `FileList.txt` / `filelist.txt`（および `filelist.txt` の大文字小文字違い）を優先して候補集合を構築しなければならない。
  - GUI は共有設定とその PC のフォルダー別許可が揃った場合に、表示中の一覧を利用しながら、一台だけが走査と更新を行えるようにする。間隔は一覧の設定を優先し、既定はローカル 1 時間、リモート・判定不能時は 24 時間とする。手編集した設定を画面に反映し、誤記の原因と修正方法を示す。更新担当が停止した場合は期限切れ後に別の端末が引き継げるようにし、復帰した旧担当による上書きを防ぐ。未設定の既存一覧は手動管理とし、手編集・取消・不完全な走査で正本を上書きしない。
  - 共有 FileList の自動更新では毎回全フォルダーを列挙し、更新日時が同じ場合も追加・削除・改名・移動を照合する。最大 300 万件・128 MiB の範囲で既存の行順を保ち、変更のない区間の圧縮索引を再利用できるようにする。
  - FileList の作成成功後に検索用キャッシュを保存できる。正本は従来のテキストとし、キャッシュの有無・更新失敗・破損で候補や検索結果を変えてはならない。
- FR-002: ツールはリスト未存在時、walker 方式で再帰走査して候補を構築しなければならない。
- FR-003: ツールは fzf 互換クエリ（`'`、`!`、`^`、`$`、token 内 `|`）に基づく検索を提供し、関連度順の結果と同じ解釈によるハイライトを返さなければならない。
- FR-004: ツールは選択対象がファイルの場合、実行可能なら実行し、非実行ファイルは既定アプリでオープンしなければならない。
- FR-005: ツールは選択対象がフォルダの場合、OS 既定の方法でオープンしなければならない。ファイルの格納フォルダ表示では Windows / macOS と対応 Linux ファイルマネージャーで元ファイルを選択表示し、Linux 非対応環境では親フォルダ表示へフォールバックしなければならない。
- FR-006: ツールは CLI モード（`--cli`）で GUI を起動せず、batch 検索結果を機械処理可能な形式で出力し、明示的な root・type・sort・action・FileList 操作、および全結果を argv として渡す外部 command 実行を安全に受理しなければならない。type は file/folder の一般的な同義語と短縮形を受理し、sort は名前だけでなく完全な path の昇順・降順を選択できなければならない。外部 command は実行環境の引数上限まで結果をまとめ、結果0件では起動してはならない。`--color[=auto|always|never]` は、未指定時の機械処理可能な出力を維持し、明示した場合だけ一致文字列の ANSI ハイライトを制御できなければならない。`--progress` は limit により一致結果を切り詰めた場合に全一致件数と返却件数を警告として示さなければならない。`--interactive` では検索・複数 pin・選択結果出力または端末復旧後の外部 command 実行を提供し、描画を結果用 stdout と分離しなければならない。
- FR-007: GUI では誤って閉じないようにタブを個別に保護でき、セッション復元後も保護が続く。ツールは GUI モードで検索入力、結果リスト、プレビュー、複数選択、一括実行/オープン、および保存済み root list の追加・編集・削除を提供しなければならない。GUI は `Ctrl+Q` / `Cmd+Q` による意図しないアプリ終了を防ぎ、ウィンドウの閉じる操作と macOS の明示的な終了メニュー操作を維持しなければならない。
- FR-008: ツールは FileList 由来の候補を表示する際に追加の root 配下判定を要求してはならず、インデクシング速度を維持しなければならない。
- FR-009: ツールは実行/オープン直前に、選択パスが字句上の現在 root 配下、またはその解決先が現在 root の解決先配下であることを検証し、どちらにも属さないパスのアクションを拒否しなければならない。現在 root 自体またはその配下に symlink、Windows junction、その他の filesystem link が含まれる場合は、そのリンク先が物理的な root 外にあっても、root 配下として選択されたリンク経由のアクションを許可しなければならない。UNC root を使用する場合も同じ規則を適用する。
- FR-010: GUI の Create File List は、同じルートとリンク追跡条件で直前に完了したファイル・フォルダ両方の深さ無制限の Walker 全件結果を再利用する。ツールは Create File List 実行時、既存 root FileList の置換および祖先ディレクトリ直下の既存 FileList への追記が発生しうる場合、その前に利用者確認を要求し、部分失敗または取消時に完了済み変更の復旧を試みなければならない。
- FR-011: ツールは query history 永続化を既定で有効にしつつ、明示設定で無効化でき、同時 writer によって異なる履歴追加を失ってはならない。
- FR-012: ツールは検索結果に対して `Score` / `Name` / `Path` / `Modified` / `Created` / `Size` のソートを提供しなければならない。
- FR-013: ツールはソート対象を現在の検索結果スナップショットのみに限定し、インデクシング経路へ追加の属性取得を導入してはならない。
- FR-014: ツールは query が 1 文字でも変化した場合、適用済みの結果ソートを破棄して `Score` 順へ戻さなければならない。
- FR-015: ツールは日付ソートで利用する属性キャッシュを上限付きで保持し、長時間セッションでもメモリを無制限に増やしてはならない。
- FR-016: ツールは GUI タブをドラッグアンドドロップで並び替えでき、移動後も同じタブ内容を active のまま維持しなければならない。
- FR-017: ツールは GUI の検索オプションに `Ignore Case` チェックボックスを提供し、既定で有効にしなければならない。
- FR-018: ツールは GUI 起動直後および検索キャンセル後に、候補が存在する場合は 1 行目を既定選択として表示しなければならない。
- FR-019: ツールは GUI 起動時に GitHub Releases 上の最新 version を非同期確認し、現在 version より新しい配布版がある場合は利用者へ通知しなければならない。
- FR-020: ツールは利用者承認後、Windows/Linux の現在実行中バイナリに対応する release asset と `SHA256SUMS` およびその detached signature をダウンロードし、署名検証と整合性確認後に自己更新を適用しなければならない。
- FR-021: ツールは Windows では実行中 EXE の直接上書きを避け、一時配置した補助 updater で旧バイナリ置換と再起動を行わなければならない。
- FR-022: ツールは検索結果で選択した一般 `.ps1` を既定で直接実行してはならず、少なくとも実行ポリシー迂回なしの経路へ分離しなければならない。
- FR-023: ツールは macOS では新しい version を検知しても自動置換を試みず、手動更新が必要であることを示さなければならない。
- FR-024: ツールは更新ダイアログに、現在提示中の target version を次の version が出るまで再表示しない選択肢を提供し、その抑止状態を起動間で保持しなければならない。
- FR-025: ツールは GUI/CLI で、実行中 binary と同じフォルダにある ignore list ファイルを候補除外ルールとして適用でき、GUI では有効/無効を切り替えるチェックボックスを提供しなければならない。既定では有効でなければならない。
- FR-026: GUI と CLI/TUI は runtime config を独立して保持し、GUI は `.flistwalker_config.json`、CLI/TUI は `.flistwalker_cli_config.json` を使う。CLI 側が未作成なら既存 GUI 設定（旧配置を含む）を原本を変えずに複製し、以後は各 file の値を優先する。UI state、履歴、saved roots、preset catalog は共有を維持する。ツールは起動時に runtime config file を読み込み、Windows では `%LocalAppData%\flistwalker\`、Linux/macOS では `~/.flistwalker/` を保存先として使わなければならない。これは UI state、saved roots、window trace などの永続化ファイルにも適用しなければならない。Windows の旧バージョンで実行ファイル横または home directory に残っている同名ファイル、Linux/macOS の旧バージョンで home directory 直下に残っている同名ファイルは、新しい保存先に同名ファイルが存在しなければ自動移行しなければならない。移行と初回 seed は current path の sidecar lock で協調 writer を直列化し、lock 取得後に current の有無を再確認して、先に確定した current を legacy で上書きしてはならない。cross-filesystem fallback は同一ディレクトリの同期済み temporary file から atomic replace し、昇格失敗時は legacy を残さなければならない。runtime config file が存在せず引継ぎ元も無い場合は現在の `FLISTWALKER_*` 環境変数を seed にして自動生成しなければならない。自動生成時は、一般利用者向けの既定項目を含め、環境変数で明示された詳細項目だけを追加しなければならない。runtime config file が存在する場合は、その内容を runtime settings の source of truth として適用し、同名環境変数は seed としてのみ扱わなければならない。
- FR-027: ツールは ignore list サンプルを埋め込み、起動時に実行中 binary と同じフォルダへ `flistwalker.ignore.txt.example` が存在しない場合は sample を自動生成しなければならない。sample は `flistwalker.ignore.txt` へリネームして live ignore list として使えることを利用者へ示さなければならない。
- FR-028: ツールは GUI から runtime config file を開く導線を提供し、既定アプリケーションで開けない場合は OS の標準的なテキストエディタ相当へフォールバックしなければならない。
- FR-029: ツールは保存済みウィンドウ位置が現在の表示範囲外にある場合、GUI 起動時に表示範囲内へ補正しなければならない。
- FR-030: ツールはタブの close 操作領域にマウスがある場合、close 操作として押下されることを視覚的に示さなければならない。
- FR-031: ツールは GUI で現在のプロセス中に閉じたタブを `Ctrl+Shift+T`（macOS では `Cmd+Shift+T`）で直近順に復元できなければならない。閉じたタブ履歴は前回セッションから復元してはならない。
- FR-032: Windows 開発者は PowerShell から `x86_64-pc-windows-gnu` release build と clean release build を実行できなければならない。不足する Rustup、Rust target、MSYS2、GNU build package は明示され、利用者の個別承認または明示的な一括承認がある場合だけ導入され、再検出後に build を継続しなければならない。
- FR-033: Windows/Linux の自己更新は、検証済み bundle を同一ディレクトリの準備領域から sidecar 優先・binary 最後の transaction として適用し、binary commit 前または再起動生成失敗時は旧 bundle へ復元しなければならない。中断後は永続 marker と hash から一意に回復できない限り更新を継続せず、証跡を保持しなければならない。
- FR-034: ツールは root および階層 FileList を UTF-8（先頭の UTF-8 BOM は任意）として決定論的に読み込み、UTF-16、NUL、UTF-8 不正、または上限超過行を置換文字や locale 推測で解釈せず、対象 FileList を特定できるエラーとして拒否しなければならない。
- FR-035: ツールは TUI で新しい配布版を非同期検知した場合に英語の通知と終了後に実行する手動更新コマンドを表示し、通知だけで更新を開始してはならない。また、GUI を起動せず更新確認または明示的な更新開始を行う CLI 操作を提供しなければならない。CLI alias のモード指定と有効な色設定は更新操作を妨げてはならず、更新時は無効な互換オプションとして扱う。
- FR-036: ツールは GUI で現在利用可能なキーボードショートカットと query のフィールド指定を確認できるヘルプを提供し、OS の primary modifier と runtime config による Emacs 風ショートカットの有効状態を正しく反映しなければならない。
- FR-037: ツールは path に安定した名前を付ける named root と、root/query/type/source/regex/case/ignore/sort/max-depth/follow-links だけを保存する検索 preset を管理・適用できなければならない。GUI はショートカットを知らない利用者もメイン画面から preset picker を開ける入口を提供し、modal picker 内で preset の検索・適用、現在 tab の pure-search state からの追加、編集、確認付き削除と、named root の追加・編集・削除を提供しなければならない。preset は表示名と独立した任意の検索用文字列を持て、GUI picker は名前またはその文字列で検索でき、名前一致を優先しなければならない。検索用文字列の重複を許可し、自動ローマ字変換は行わない。preset の一覧・選択・編集 UI はメイン画面へ埋め込まず、preset は action、外部 command、更新、FileList 変更を保存または暗黙実行してはならない。
- FR-038: ツールは従来の path 全体を対象とする query を変更せず、各 query term を filename、root 相対 path、親 directory、最終 extension のいずれかへ限定できなければならない。
- FR-039: ツールは検索 root からの候補収集深度に上限を指定でき、Walker、FileList、batch CLI、interactive CLI、GUI のいずれでも同じ候補範囲を使用しなければならない。GUI の上限はタブ単位で保持し、preset から適用しても他タブへ波及してはならない。
- FR-040: ツールは Linux/macOS の GUI/CLI 両対応 `flistwalker` を維持しつつ、同じ CLI/TUI 契約を `--cli` なしで利用できる CLI 専用 executable `fw` を提供しなければならない。Windows は terminal flash を生じない GUI-subsystem `FlistWalker.exe` と、shell-synchronous な CLI/TUI/update/help/version 用 console-subsystem `fw.exe` へ役割を分けなければならない。自己更新は起動した executable variant と同じ release asset だけを選択しなければならない。
- FR-041: ツールは runtime config の `emacs_keybindings_enabled` が有効な場合、GUI/TUI のメイン一覧、検索履歴、root/preset/Named Root の選択画面、overlay、modal、および application-owned text field を含む全対話面で、通常キーに対応する Emacs 風 application command と text-editing chord を一貫して提供しなければならない。新しい対話面と単一行入力は feature ごとの個別 opt-in ではなく共有 command mapping / text-editing adapter を継承し、単語削除は query field prefix や path separator 上で停止してはならず、同設定が無効な場合は Emacs 風 chord をアプリ操作として処理してはならない。

- FR-042: ツールは利用者が有効にした場合、Root 配下の directory symlink と Windows junction のリンク先を検索対象へ含めなければならない。物理 Root 外のリンク先と同じ実体への複数の別名を扱い、循環で走査が終わらなくなってはならない。
- FR-043: Root 自体が symlink または Windows junction の場合も、相対表示ではその Root 配下の Results を通常の Root と同様の相対パスで表示しなければならない。
- FR-044: GUI は一般利用者向けの起動・履歴・外観・キー操作・Walker 上限設定を画面で編集し、保存成功した値は再起動せず適用しなければならない。設定ファイルの直接編集は再起動後の適用でよい。タブ復元の子設定としてクエリ復元の有無を選択でき、テーマはシステム追従・ダーク・ライトを選択できなければならない。設定画面から従来の runtime config JSON を開く操作を維持し、未知の設定を失わず、外部編集と競合した保存を拒否しなければならない。
- FR-045: GUI は検索結果のテキストファイルを行番号とともに段階的にプレビューし、表示済み本文の選択・コピー、明示的な追加読込と再読込を提供しなければならない。対応するソース形式には色分けを提供し、C、C++、HTML を含めなければならない。色分けできない場合も本文を表示しなければならない。色分けの切替は pointer と到達可能な application-owned keyboard 操作の両方で提供しなければならない。 共通のファイル情報は本文成否と独立して表示し、binary・empty・本文読取失敗でも取得可能なサイズ・作成日時・更新日時と理由を確認できなければならない。Previewの作成日時・更新日時はPCのタイムゾーンに合わせて表示し、変換不能時はUTCであることを明示しなければならない。
- FR-046: GUI は単一項目への操作と複数選択への一括操作の対象を区別でき、画面外の選択も確認・解除できなければならない。日時・サイズによる検索では表示上限に隠れた候補を含めて目的の項目を探せなければならない。
- FR-047: GUI は検索途中、検索式の問題、対象の読込失敗、検索完了後の一致なしを区別し、入力間違いの任意修正と検索条件の個別緩和・取消を提供しなければならない。入力の自動補正や検索対象操作の暗黙実行を行わず、検索語のクリアでは変更したフィルターを維持しなければならない。

- FR-048: GUI は表示中の検索snapshotの取得元と取得時刻をタブごとに示し、更新中・失敗時に旧snapshotの取得情報を維持しなければならない。利用したroot直下のFileListだけを有界workerで変更確認し、変更または確認不能を非modal表示と手動更新で案内する。全treeの最新性を保証せず、監視を設定で無効化できなければならない。

- FR-049: GUI はファイルサーバ等への応答しないインデクシングを他タブから隔離し、現在タブの明示的な再試行、現在タブの停止、全タブの停止を提供しなければならない。停止や失敗後に自動再開せず、明示的な更新で対象タブだけを再開できなければならない。直前の確定結果を保持し、OS が処理終了を完了しない場合も資源を無制限に増やさず、復旧できない理由を表示しなければならない。

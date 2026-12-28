# Flows, Data Model, and API Contract

See the [contract map](../requirements/traceability.md) for the requirements and cases associated with each design ID.

## Main flows
- Flow-001: 起動 -> （FileList 優先モード有効時）FileList 検出 -> 読み込み -> 検索 -> 選択 -> アクション。
- Flow-002: 起動 -> FileList なし -> walker 走査 -> 検索 -> 選択 -> アクション。
- Flow-003: アクション失敗 -> エラー整形 -> 表示 -> 非ゼロ終了（CLI）/エラー通知（GUI）。
- Flow-004: GUI 起動 -> 非同期インデックス -> 最新要求優先検索（古い要求を破棄） -> プレビュー -> 実行/オープン。
- Flow-005: GUI 起動 -> update worker が上限付きで GitHub Releases を確認 -> 新版あり -> 利用者承認 -> `SHA256SUMS` / `SHA256SUMS.sig` を先行取得 -> strict parse と署名検証 -> binary/sidecar を private create-new file へ上限付き streaming download/hash 検証 -> `VerifiedUpdateBundle` -> executable parent 内へ同一 directory 準備 -> durable parent/helper registration と acknowledgement -> 本体終了 -> sidecar 適用 -> binary-last atomic commit -> bounded restart。Windows の hidden helper/restart command は stdio を `NUL` へ固定し、helper と restart は最大3ラウンド・100ms間隔、verbatim path時の非verbatim代替を適用する。更新後processはmode別internal flagでterminal handoffを先行し、helper終了後のmarker/hash再検証を終えてからGUI続行またはHeadless終了へ進む。GUI restart はchildの500ms startup graceも適用する。precommit/restart failure は旧 bundle へ rollback し、旧GUIも同じbounded restart契約で起動する。新版・旧版の両起動失敗は両診断を保持し、中断は起動時 marker/hash recovery へ収束する。ignore list sample は別途起動時初期化で補完する。
  `FLISTWALKER_DISABLE_SELF_UPDATE=1`、または実行中バイナリと同一ディレクトリに `FLISTWALKER_DISABLE_SELF_UPDATE` ファイルがある場合は update flow を起動せず、通常起動のみ行う。
- Flow-006: batch CLI -> root selection -> type alias normalization -> index（`--progress` では開始と候補件数/時間を stderr）-> search/full-match name/path/metadata sort -> limit（`--progress` では全一致件数・返却件数/時間と、切り詰め時のwarningを stderr）-> `BufWriter` による逐次 print、preauthorized action、または external command executor。external executor は全 target を lexical root または canonical root 配下として事前認可し、OS の argv budget と optional path cap で stable greedy batch を作り、各 batch 直前の再認可後に direct argv で直列起動する。target 0 件は no-spawn、failure/cancel は残 batch を停止する。
- Flow-007: FileList create -> deterministic write plan/content precompute -> 下位祖先から上位祖先への replacement（既存 permissions と必要な時刻 metadata を一時ファイルへ先行適用）-> root を最後に commit -> success report、または通常の failure/cancel/panic では rollback attempt -> terminal settlement report。replace 後の directory sync failure は current target も committed/rollback 対象へ入れ、durability error を報告する。root commit 前の process abort では旧 root と単調な祖先参照を残し、再実行時の重複除去で完了状態へ収束する。rollback は rename 前の準備済み object から保持した fingerprint と committed bytes・親 identity を再照合し、変更済みまたは所有不明の target は保全して rollback-failed とする。TUI は settlement 後にのみ pending output/root/exit intent を解決する。
- Flow-008: GUI/TUI frame -> `UiStatePatch + history_delta` enqueue -> persistence worker bounded lock -> latest JSON read/merge -> atomic write -> committed generations only clear。利用者が確定する saved-root/default-root は `request_id + SettingsCommitRequest` として同 worker へ送り、canonicalize と UI state / saved roots write を完了してから結果を UI へ返す。observed commit の pending 中は通常 UI-state snapshot を dirty のまま保留し、旧 live state の snapshot が commit 後に新設定を上書きしないようにする。失敗は live state を更新せず draft を保持し、複数ファイル commit の途中失敗は変更済みファイルを rollback する。履歴の失敗は同一 coalesced payload を retry queue に残す。
- Flow-009: interactive CLI -> startup root selector 解決 -> index worker で root metadata 検証 -> immutable candidate batch を event loop へ送信 -> 1 iteration 最大 64 応答を append -> batch snapshot を search worker と共有。root error は `IndexFailed`、backlog があれば次 iteration の poll timeout を 0 にする。
- Flow-009A: interactive selection -> FileList settlement / worker join -> terminal guard の逆順復旧 -> selected path/root を main adapter へ返却 -> print または Flow-006 と同じ external command executor。terminal 復旧前に stdout write または child spawn を行わない。

## Data model
- Candidate
- `path: PathBuf` 正規化済み絶対パス
- `display: String` 画面表示用パス
- `CandidateBatches`: `Arc<Vec<Arc<[PathBuf]>>>` と総件数。増分 append は batch reference のみを copy-on-write し、既存 path allocation を共有する。
- SearchResult
- `candidate: Candidate`
- `score: f64`
- `SortMode`: score/name/path/modified/created/size の方向付き enum。shared sort は full match set と mode を受け、adapter がその後に limit を適用する。
- `AuthorizedActionRequest`: trusted root、current-row snapshot、request identity、cancellation token、action kind。GUI adapter は同じ request identity/root を request-scoped freshness registry へ enqueue 前に登録し、root/tab lifecycle と worker terminal の双方で冪等に失効させる。現在 tab の precheck rejection はその tab の routing/freshness/state だけを消去し、別 tab の background request を維持する。worker disconnect のみ全 action request を消去する。shared report の raw backend detail は内部 trace 専用とし、CLI/GUI の利用者向け通知へ転記しない。
- `FileListWritePlan`: root commit point より前に下位から上位へ並ぶ ancestor targets と最後の root target、expected prior logical contents/metadata、new contents、consent scope。`FileListTransactionReport` は committed/failed/rolled-back/rollback-failed display paths と settlement reason を保持する。
- `UiStatePatch`: named non-history JSON leaf patch と ordered history deltas。worker generation は commit に含めた enqueue range を記録する。
- `MaxDepth`: 無制限または 1 以上の上限。Walker queue は root からの depth を path と一緒に保持し、FileList は filesystem I/O を行わない root 相対 lexical depth helper を共有する。

## API contract (Rust)
- `build_index(root, use_filelist, include_files, include_dirs)`
- `build_index_with_metadata(...)`
- `find_filelist(root)`
- `parse_filelist(filelist_path, root)`
- `search_entries(query, entries, limit, use_regex)`
- `execute_or_open(path)`
- `stage_update_assets(candidate, transport, limits) -> VerifiedUpdateBundle`
- `prepare_update_transaction(bundle, current_executable) -> PreparedUpdateTransaction`
- `recover_update_transaction(marker, filesystem) -> RecoveryOutcome`
- Universal CLI: Linux/macOS の `flistwalker --cli [query] [--root PATH] [--limit N]`（Windows は direct-process best-effort）
- Dedicated CLI: `fw [query] [--root PATH] [--limit N]`
- `sort_all_matches(matches, mode) -> sorted matches`
- `execute_authorized_action(request, backend) -> ActionReport`

## DES-020 Named-root and preset catalog

保存要求には編集用の代替パスとは別に、名前の参照先を保持する。CLI と GUI の更新処理は、ロック下で再読込した登録を `check_preset_root` で照合してから変更する。
- `.flistwalker_search_catalog.json` は legacy `.flistwalker_roots.txt` と分離した version 1 document とし、named roots、pure search presets、unknown fields を保持する。
- mutation は sidecar lock 内で同一の raw bytes を復元元と parse 元として read/validate/mutate/atomic-write する。replace 後の durability error では同じ lock 内で旧 bytes または未存在へ復元を試み、復元失敗時は元 error と復元 error、および再読込が必要な変更不確実性を報告する。newer/malformed document は read-only failure とし、同時 writer の lost update と downgrade 時の legacy data loss を防ぐ。
- `SearchPreset.search_text` はpicker専用metadataの文字列で、Serde defaultは空、空fieldは省略する。GUI editor stateとAdd/Replace要求で往復し、表示名・pure-search runtime transitionへ混ぜない。pickerは名前scoreがあれば優先group、なければsearch text scoreを使い、score同値はcatalog indexで安定化する。CLI再保存は最新catalogの同名entryからsearch textとunknown metadataをlock内で引き継ぐ。
- CLI adapter は共通 name validator で名前の引数契約を bootstrap 前に検証し、storage/lookup failure と分類を分ける。明示 catalog option を先に処理し、`--preset` を effective search args へ変換して既存 batch/TUI pipeline へ渡す。
- GUI は `PresetManagerState` に worker から受理した catalog snapshot と ephemeral picker/preset editor/preset削除確認/named-root manager state を保持する。picker open ごとに catalog load request を送り、request-id freshness を満たす response だけで snapshot を置換する。name/search-text filter は UI memory 上で行い、適用は既存 root/index/search/sort/tab state transition を再利用する。新規preset draftは現在tabのpure-search stateから構築する。
- GUI の`Presets...` top actionと`Primary+Shift+P`は同じpicker open transitionを呼ぶ。picker/editor/Named Root manager は同じ modal 内で背景 input を遮断し、メイン panel にはlauncher以外のpreset controlを追加しない。presetとNamed Rootのmutationは追加draft、元entry名付き編集draft、または削除対象名をworkerへ渡し、最新catalogをlock内で再読込してin-place mutation/atomic-writeする。named-root renameは参照presetを新名称へ追従させ、deleteは参照を解除してsnapshot fallbackを維持する。collisionやwrite failureではcatalogを上書きせずdraftまたは確認状態を維持し、保存時点のentry unknown fieldsとversion 1 documentのunknown fieldsを保持する。
- GUIのpreset適用はcontroller内の単一transitionでpreset所有stateを先に確定し、root/source/type変更時はindex refresh、それ以外はentry filter再構築と最新search requestのどちらか一方へ進む。sort scopeはtab所有stateとして維持する。picker/editor/Named Root managerの複数領域とworker/catalog境界を同時変更しなければ新機能をテストできない状態になった場合を、controller再分割の判断点とする。
- root、保存root管理、preset root、Named Root path のBrowseは、既存ancestorを求めるfilesystem探索を単一の遅延起動workerへ送る。要求と応答はそれぞれ容量1で、受付枠は応答消費まで保持する。UIは要求IDとtab/rootまたはdialog generation・編集入力を照合し、close/reopen・tab/root変更後の応答を破棄してから既存のUI-owned native modal pickerを開く。準備中はstatusと16ms repaintを維持し、shutdownでは受付を切断して共通の有限join budgetに従う。選択結果は表示用に正規化して対象 editor draft だけへ反映し、cancel は no-op、dialog failure は対象 editor の error として保持する。
- `plan_filelist_write(options, filesystem) -> FileListWritePlan`; `settle_filelist_plan(plan, cancel) -> FileListTransactionReport`
- `enqueue_persistence(patch, history_delta)`; `flush_persistence_bounded() -> CommitOutcome`

## DES-021 Field-scoped compiled query
- parserは各termを `QueryField + value` に正規化し、fieldなしと未知prefixを `Any` として既存matcherへ渡す。
- `PreparedCandidate` はbasename、root相対field path、parent directory、最終extensionの正規化viewとvisible文字offsetを検索request内で一度だけ構築する。known Entry kindがdirectoryならextension viewを空にする。
- 絶対表示時はroot相対fieldのbyte/character開始offsetを保持し、matchingにroot prefixを含めずhighlightを表示位置へ写像する。path/dirのliteral値は候補側と同じseparator正規化を行う。
- compiled exact/include/exclude/regex/bonus matcherは同じfield selectorを共有し、highlightだけがfield-local positionをvisible path positionへ変換する。
- field queryはscopeが変わるprefix拡張を避けるためprefix cache対象外とする。非field queryのcache、matching、rankingは既存経路を維持する。

## DES-022 Shared max-depth indexing scope
- Windows depth comparison removes drive/UNC verbatim namespaces lexically and losslessly before root-prefix comparison; it never probes each candidate on the filesystem.
- `MaxDepth` は index domain が所有し、既存 public index/FileList/Walker API は無制限 wrapper を維持しつつ、depth-aware API を batch、GUI、TUI adapter へ提供する。
- recursive walker と adaptive walker は directory queue/再帰 frame に depth を保持し、depth上限のdirectoryをemitした後は子directoryをqueueへ入れない。FileList parser と nested hierarchy は resolved lexical candidate を callbackまたはoverride discoveryへ渡す前に同じ `MaxDepth` で除外する。
- GUI `AppRuntimeState`、`AppTabState`、`SavedTabState`、GUI/TUI `IndexRequest`、`SearchPreset` は同じ値を伝播する。active tab preset transition は max depth を他の preset-owned state と同時に確定し、値が変われば1回だけ reindexする。
- main panel は `Folders` と `Preview` の間に現在値buttonを描画し、popup draft と live値を分離する。`Apply` は live値更新、active-tab同期、session dirty化、request-id付きreindexを順に行い、`Cancel` は no-op とする。
- preset catalog と saved tab は欠落 field を無制限として deserializeし、既存versionを維持する。新規tabは無制限とし、FileList作成workerは表示indexのmax depthを再利用しない。

## DES-024 Dual executable entrypoints and one-shot fast path
- `src/main.rs` と `src/bin/fw.rs` は最小 entrypoint とし、両方が `process_entry::initialize_process_entry` で optional tracing と hidden updater restart を argument parsing より先に処理する。Windows universal だけは compile-time GUI subsystem とし、runtime console detach は行わない。universal は GUI/internal restart と共有 CLI dispatch 実装、`fw` は console subsystem から `cli::run_dedicated` へ進む。
- `cli::run_dedicated` は `BinaryVariant::Cli` を process-global entry context へ設定し、`args::parse_dedicated_args` が先頭へ `--cli` を注入して共有 Clap command を `fw` 名で解析する。実行・TUI・query・action の実装は複製しない。
- batch indexing は `build_index_with_metadata_cancellable_and_max_depth` の `Entry` を直接 filter/search へ渡す。一回検索用 `rank_search_results_uncached` は共有 ranking evaluator を使い、prefix cache の lookup/store と cache population 用の clone/full-sort だけを省く。
- updater asset resolver は `BinaryVariant` を platform target へ明示し、binary stem だけを `FlistWalker-*` / `fw-*` に分ける。remote sidecar stem と署名済み checksum は共有し、対象 variant asset の欠落を別 variant で補完しない。transaction marker は実行ファイル名から推測せず CLI variant に `fw.` sidecar prefix を記録し、version 付き/rename 済み executable と helper process をまたいで universal sidecar と競合しないローカル target を復元する。旧 marker は prefix 欠落を universal として読む。
- build/resource/release scripts は両 executable を生成する。既存 archive と `.app` は universal のみ、`fw` は standalone のみとし、release bundle validator が 28 asset / 26 checksum entry を fail closed で確認する。
## DES-025 GUI settings persistence boundary

- 設定描画は JSON 操作と最下段のリセット／確定操作を分離する。DES-009 の共通フッターに Save → Cancel を表示し、表示項目の既定値リセットは同じ行の左側へ置く。

- 起動時の `bootstrap` は実効configの `restore_queries_enabled` を復元intentのsanitizeに渡す。`gui_launch` は初回描画前に `render_theme` で `ThemeMode` を egui の System/Dark/Light preference に対応付け、OS追従はeguiへ委ねる。
- `settings_dialog` は保存済み設定の snapshot、草稿、数値入力、reload 確認、状態（closed/loading/editing/saving/failed）を所有する。Walker 上限の単一行入力は現在の process の Emacs 設定で共有 text-editing adapter を使い、未保存の草稿値をその場で適用しない。画面の操作は worker request を発行し、既存 `config_open` service だけを JSON open に再利用する。
- `runtime_config` は raw JSON bytes を snapshot として読み、保存時に sidecar lock を取得して最新 bytes と比較し、10個の利用者キーだけを patch して atomic replace する。GUI設定workerは raw JSON を64 KiB+1 byteまでの有界読込で検査し、保存前の再読込と生成JSONも64 KiB以下へ制限する。これによりUI側のsnapshot cloneと破棄の最大サイズを固定し、超過時は原本を維持して理由を返す。起動時の欠落キー正規化も同じ lock 下で最新 JSON を再読込してから行う。legacy 移行からの呼出しは取得済み lock を再取得しない。未知キーは残す。worker自体は実効configを変更せず、成功応答を受けたsettings_dialogが10項目だけをprocess内configとUIコピーへ反映する。envを書き換えず、非表示設定は保持する。
- `config_settings` worker は active 1、queued request 1、response 1 に制限し、modal generation で応答を照合する。UI frame は read、lock、write、opener を実行しない。成功は保存・適用済みの通知をstatus lineの先頭へ置いてからモーダルを閉じ、フッターが省略されても通知を優先する。失敗は草稿を保持して再試行を許す。

- DES-025 の設定描画は render_panels/widgets の共通choice部品を使用し、galleyの最初の行のink中心へ記号を配置する。描画領域と論理行領域の双方を確保し、折返しと空白ラベルを扱う。themeは成功後の次描画でclient/native両方へ反映する。history registry writerは起動時policyを固定せず、enqueue側でfilter済みのdeltaを順序どおり処理する。

## DES-026 段階的プレビューの所有権と色分け

見出しと本文の仮想行を囲む UI ID にタブ ID と表示世代を含める。別文書に選択を引き継がず、同じ文書への追加読み込みでは識別子を維持する。
- `PreviewHeader` は本文を必要としない共通整形を所有する。初回本文失敗後に既存preview workerが `symlink_metadata`、リンク対象のmetadata、`read_link` のみをcancel確認間で取得し、共通情報を既存 `PreviewResponse.preview` に載せる。前面・背景の同じrequest/tab/path照合後だけ理由と一緒に反映し、初回失敗の文字列をcacheしない。追加失敗では旧文書の本文・情報を維持する。リンクの対象情報が取得不能でもリンク情報は残し、link自体のsize/日時で代用しない。on-demandの本文判定・skipを維持する。workerは未解決リンクのdirectory対象を既存のdirectory previewへ渡し、readerはbody open前にregular fileを確認してFIFO/device等を開かない。
- `ui_model::paged_preview` は確定済み本文、行範囲、固定復号方式、raw offset、最大4 KiBの先読みbuffer、最初の64 KiB試料のUTF-8境界を確定する最大3 byteの先読み、行途中状態、取得可能なファイルID・size・mtimeを文書として所有する。追加ページは旧文書を複製したworker内の暫定文書へ構築し、復号・binary・identity確認後だけ新しい `Arc` を公開する。失敗ページの本文とcursorは採用しない。
- `PreviewWorkerBus` は全タブ共通で実行中1件と最新待機1件を所有し、より新しいrequest IDをatomic freshnessとしてworkerへ伝える。UI dispatchは待機要求を置き換え、前の待機要求のroutingを解放する。terminal受信後に次の待機要求を送る。応答channel切断または送信失敗ではinflight・最新待機・routing・busyを終端し、既存の確定本文を残して利用不能を表示する。UI threadはファイルI/Oを行わない。
- active文書はcommitted tab payloadへ格納し、background応答はrequest-tab routingと選択pathを照合する。既存のinactive/closed heavy snapshot LRUは文書容量もweightへ算入する。選択変更、再読込、tab restoreでは旧requestの本文を採用しない。
- `ui_model::syntax_preview` は対応拡張子を限定した軽量字句分類器とページ継続状態を持つ。CSV/TSV は値の種類ではなく0始まりの列番号を8色の `Column` spanへ割り当て、空セルを数え、非引用改行で列位置を戻す。引用フィールド内の改行とページ境界では列位置を保つ。workerが増分でspanを作り、65,536 span/1 MiBを超えたらspanを破棄しプレーン表示へ戻す。元の本文を変更しない。GUIは可視行だけ `LayoutJob` を構築し、行番号を選択できない独立ラベルにする。
- 旧文書の退役は既存のbounded tab reclaimerへ渡し、満杯時は旧所有者または単一保留応答に保持して新規採用を遅延する。active/inactive/closed/待機参照の共有 `Arc` は一意に計上し、resident 32 MiBを越える際は非active文書をLRU順で退役する。worker構築8 MiB、応答8 MiB、退役40 MiB、描画一時8 MiBと合わせたaccounted上限は96 MiBとする。背景追加失敗の理由はタブ単位で保持し、本文を残す。
- raw本文は1 MiB、復号後本文は4 MiB、行表は5,000件、単一文書のcapacity合計は8 MiB以内とする。UIの色切替はセッション状態であり設定JSONへ保存しない。追加依存・grammar assetは用いない。
- `PagedPreviewView` はsession-scopedな色ON/OFFに加え、preview操作focus、選択control、scroll要求と表示世代ごとのoffsetを所有する。`PreviewAction` の共通availabilityと `apply_preview_action` をpointer・keyboardの両方から使用し、busy/終端/上限/恒久error/plain fallbackの判定を重複させない。
- main shortcut dispatchはTextEdit描画前にprimary `Shift+L` を処理してquery focus要求を切り替える。preview操作中は左右で選択controlを変更し、Enter/Spaceと有効時のEmacs acceptを同じcommandへ渡す。fresh pressだけを実行し、repeat eventは消費する。preview退出に使った押下はreleaseまで同じkeyのrepeatを通常cancel/focus操作から隔離する。eguiのEscape focus破棄は保持した退出keyによるものだけを復元し、modal/IMEや別focusには干渉しない。PageUp/DownはScrollAreaのoffsetへ一画面分を加減し、確定済み文書の表示世代変更時はoffsetを先頭へ戻す。Esc/primary `L`はquery focusだけを復帰させ、Tab/Shift+Tabは既存のPIN commandへ渡す。
- modal dispatcherをpreviewより先に処理し、履歴/IME/ルートselectorにはpreview操作を渡さない。preview非表示・対象文書消失時は操作focusを終了し、同じtab/pathへの明示reloadがbusyの間は維持する。renderは選択枠・無効button・切替hint・tooltipを描画し、helpは同じplatform primary labelを使う。通常 `run_ui_frame` へkey/pointer eventを与えるテストでfocus・共通command・scroll・入力境界を検証し、backend任せのTab focus traversalには依存しない。
- TUIは共有readerの20行head policyを利用し、従来のmetadata表示とエラー表示を維持する。rollbackはGUIの新reader/highlighter接続を戻し、永続形式は変更しない。

## DES-027 GUI action scope and search assistance
- Results activation supplies exactly the clicked row to the existing validated action dispatch; keyboard/top actions retain the PIN-first batch selector. Ordered PIN storage supports bounded cursor pages and individual removal without a full display snapshot.
- GUI metadata-sort selection sets AllMatches before the search request; restoration/programmatic sort assignment retains explicit scope. A shown-scope description makes local subset sorting visible.
- GUI query advice is a bounded lexical layer; it never changes shared parsing or compiles regex on the UI thread. Worker search errors remain correlated with the tab/query. Known empty fields are input-pending and near-known prefixes offer explicit byte-range replacement, preserving Unicode outside that range.
- Spelling advice and settled query errors render independently below the query; input-pending for an empty known field suppresses the redundant empty-field error. GUI contract tests drive pointer/key events through normal rendering into captured action/search channels, without intercepting the callback under test.
- `PipelineOwner` distinguishes empty and disconnected search response channels, drains completed responses before failure settlement, and handles send failure through the same terminal path. `SearchCoordinator` owns process-local worker health separately from query/tab state, cancels outstanding tokens, and clears routing/pending ownership. Active and background tab request snapshots are cleared without replacing committed results, selection, PINs, or queries. Failure settlement is idempotent; subsequent dispatch is rejected locally. The GUI paints a persistent restart instruction independently of query advice and notices. A new application runtime recreates the worker; no automatic replay or new thread/join/lock is introduced.
- Empty-result guidance waits for idle input and settled workers. Relaxation delegates to ordinary filter transitions; a context-bound single undo stores only the affected condition. Esc keeps filter state; subsequent edits of that condition and root/tab/preset changes invalidate undo. No filesystem probes run during rendering.

## DES-028 Snapshot freshnessとbounded FileList checker
- Source表示はcommitted freshnessを優先する。未取得時だけactive index要求の進行状態とbuild sourceを参照し、Started前の `Detecting...` からFileList/Walkerの `Indexing...` へ切り替える。worker完了後もfinalization中は処理中表示を維持し、取得時刻は成功commitまで公開しない。描画でfilesystem I/Oは行わない。
- `TabCommittedPayload::freshness`が小さな取得情報を所有し、active/inactive移動に追従する。index workerのrequest mailboxに開始時fingerprintと完了時比較を記録し、成功したcommitだけが取得情報を公開する。root FileListの取得metadata pathは要求されたlexical rootへ投影し、resolved root aliasの違いで監視を拒否しない。UI threadはmetadataを読まない。
- `FreshnessMonitor`は1本のworkerとbounded request/result channelを所有する。tab/root/snapshot request ID/source path/check IDで照合し、focus・active・index settlementを確認して応答を採用する。Changedは次の取得まで保持し、通常のUnavailableは再試行できる。timeoutはそのsnapshotを停止し、物理pendingを完了まで保持する。shutdownは既存WorkerRuntimeへ登録する。
- 監視ワーカーは標準名の優先順位も確認する。同じファイルの別表記は正本の交代とみなさない。大文字・小文字を区別する場所や区別の有無が不明な場所でキャッシュや非標準名を使用している場合は、初回、親ディレクトリの更新日時変更時、前回から 60 秒経過時に表記違いの一覧を列挙する（SP-026、TC-227）。
- [設定確認](../../rust/src/indexer/filelist_writer/auto/inspection.rs)では開始時と結果の確定時に優先名を再確認する。原文とキャッシュの自動更新設定や本文の相違を検出した場合、その端末の設定領域の `filelist-writers/<ルートのハッシュ>.conflict` にキャッシュの内容のダイジェスト（32 バイト）を記録する。同じ内容のキャッシュが単独で選ばれたときだけ更新を停止する。相違を観測していない端末に記録は伝わらない。確認による解除も端末内で完結し、更新の有効・無効と間隔は引き続き一覧から取得する（SP-026、TC-238）。
- 自動更新がオフで原文が 4,100 バイトを超え、サイズ上限内の場合、通常の設定確認では[プロセス内の直近 16 件の照合結果または端末の有効な検証記録](../../rust/src/indexer/filelist_cache/mod.rs)を使える。パス、原文の変更世代、キャッシュのディレクトリタグが一致する場合だけ原文の再読を省く。この判定で検索や書き込み時の検証は省略しない（SP-026、TC-238）。
- FileList 作成ワーカーはルートのテキスト一覧、なければ単独保存した `FileList.cache` のヘッダーから自動更新の初期値を返す。`Maintenance` は準備要求 ID ごとに初期値と選択値を保持する。書き込みワーカーは選択した形式のヘッダーに変更を反映し、一覧の保存と同時に確定する。管理中の一覧をオフにすると `AutoUpdate=false` と既存の更新間隔を保存する（SP-026、TC-238）。
- 共有キャッシュはテキスト一覧と同じ行と設定を持つ。テキスト一覧を追加するときも、上書き、設定保存、定期・即時更新のときも、ワーカーは正本の内容にキャッシュとヒートマップを同期する。既存の単独利用可能なキャッシュとの同期は正本の行が変わらない場合も必要となる。キャッシュだけに切り替えるときは作成要求 ID と削除確認を照合し、両ファイルの保存後にテキスト一覧を再検証して削除する（SP-001、SP-026、TC-165、TC-238）。
- [除外ルールの保存と復元](../../rust/src/indexer/filelist_writer/auto/ignore.rs)では、GUI 作成時の大文字・小文字の条件、V1 語と V2 パターンを JSON にまとめ、LZ4 で圧縮し、バージョンと検査値を付けた 16 進表記で `IgnoreRules` に格納する。設定欄全体は 4 KiB、圧縮前の JSON は 64 KiB、V1 語と V2 パターンは合計 4,096 個を上限とする。原文の確認では検査値を照合し、走査するワーカーで復元・コンパイルする。保存済みのルールが不正なら更新を中止する（SP-001、TC-238）。
- 定期更新は選択タブの `Maintenance` が管理する。通常の描画が省略される間は eframe の `logic` で読込・検索の結果を受け取り、表示中と同じ期限判定と単一の更新ワーカーを使う。タブ、ルート、パス、読込世代が変われば旧要求を取り消す。日時はワーカーで現地時刻に変換する。変更を確定したときのパス・保存日時・本文ハッシュをタブごとにメモリ上で保持し、再読込後も一致する間だけ確認日時に使う。非表示中も設定保存の応答を先に処理してから更新の要否を判断する。設定の保存だけでは走査完了として扱わない。
- 自動再読込は FileList 必須の要求を既存の索引ワーカーに渡す。`TabBuildPayload::filelist_reload` はタブと共に移動する。選択中も要求 ID ごとの `background_states` に行を蓄積し、子一覧の置換は未公開の行だけを回収する。読込後の種類判定と絞り込みは既存の分割処理で完了させる。旧一覧とその種類キャッシュを一緒に回収キューへ渡せた時点で新一覧を公開し、満杯なら両方を戻して再試行する。表示中の結果とプレビューは次の検索結果の反映まで保持する（SP-026、TC-238）。
- 変更通知のrefreshはPreserveSortと既存selected-path復元intentを利用し、query/filter/PINは維持する。取得情報はsession保存schemaに含めない。追加依存はない。
- rollbackは監視・設定と取得情報接続を独立して戻せる。

## DES-029 Index process supervision and recovery controls
- `index_worker` の既存 source/stream algorithm を自己 executable の内部子 entrypoint で共有する。公開 CLI/TUI、FileList root-only/encoding/hierarchy、Walker 上限、root projection は維持する。内部 entrypoint は tracing/updater/bootstrap より前に分岐し、stdout を versioned IPC 専用とする。有効設定の snapshot と native root 引数を引き継ぎ、Unix bytes / Windows UTF-16 の path を損失なく転送する。
- 親の固定 supervisor 2件が request-scoped mailbox へ順序付き応答を渡す。子 stdout は pollable に読み、frame byte/entry/identity/order を検証する。取得時点の FileList observation も子から転送し、親 sink はファイルへ再アクセスしない。mailbox Full 時も latest/shutdown を確認し、受信の背圧を filesystem 停滞と同一視しない。
- 全深度・全種別のキャッシュヒット時、内部 v1 の `report_cache_capacity` を指定した GUI だけが最初の batch の前に `CacheCapacity` を 1 回受け取れる。子プロセスが検証したルートの行数を要求専用の mailbox に記録し、前面で空の配列に限り領域を予約する。上限はキャッシュの行数上限と共通。予約失敗時は通常の配列拡張を続ける。表示・完了判定・子リストによる置き換えには実際の応答を使う（[TC-235](../../rust/src/app/index_worker/process/tests.rs)、[TC-206](../../rust/src/app/tests/index_pipeline/mailbox_arbitration.rs)）。
- GUI は内部 v1 要求で `binary_entries: true` を指定する。候補を渡す `Batch` / `ReplaceAll` だけを [バイナリ形式](../../rust/src/app/index_worker/process/wire/binary.rs) で送り、制御応答と要求は JSON を使う。指定のない要求は従来の JSON 応答を保つ。どちらもフレーム長、要求 ID、タブ ID、連番を検証してから同じ mailbox に渡す。
- 候補フレームは `FWB1`、置換フラグ、要求 ID、タブ ID、連番、件数に続けて、各行のパスのバイト長、種類、種類の確定フラグ、パス本体を送る。整数と Windows の UTF-16 はリトルエンディアン、Unix のパスは元のバイト列を保つ。1 フレームの候補は最大 1,024 件かつ行データ合計 1 MiB まで。置換を分割したときは先頭だけが置換で、残りは追加とする。行の途中で切れたデータや不正な種類を含むフレームは全体を拒否する。
- Windows の GUI は `utf8_entries` も指定する。共通部分をまとめない場合でも、バッチ内の全パスを UTF-8 で損失なく表せて各パスが65,536バイト以下なら、パス本体を UTF-8 にした `FWB2` を使う。親で UTF-8 と NUL の有無を検査し、文字列をそのままパスとして引き継ぐ。単独サロゲートなどを含むバッチや指定のないバイナリ要求は `FWB1` のまま転送する。両形式で同じ件数・バイト数・連番の制約を守る（[TC-235 の実プロセス試験](../../rust/tests/index_process.rs)、[分割・不正入力・フォールバック](../../rust/src/app/index_worker/process/wire/binary.rs)）。
- GUI が内部要求で `prefix_entries` を指定した場合、`CacheCapacity` から始まるルートキャッシュの行は `FWB3` で共通のルート名をフレームごとに1回だけ送れる。件数の直後に共通部分のバイト長と本体を置き、各行には残りの長さと種別情報、残りのバイト列を入れる。パスの結合や正規化は行わない。Unix は元のバイト列、Windows は `utf8_entries` が有効な場合のみ UTF-8 を使う。ドライブ直下など共通部分が16バイト未満のときは1,024件のフレームだけに適用する。共通部分が空の場合、32件未満の場合、元のバイト列の先頭が揃わない場合、または1フレームに収まらない場合は従来の転送へ戻す。親は復元後の合計が1 MiB以下であることを配列確保前に確認し、1件65,536バイト以下のパスを復元する。受信時には要求したルートのバイト列と比較し、通知済みのキャッシュ件数の範囲外や置換以降のフレームは[バッチ全体を拒否する](../../rust/src/app/index_worker/process/tests.rs)（[TC-235 の境界・非Unicode・復元テスト](../../rust/src/app/index_worker/process/wire/binary.rs)）。
- 子の出力は macOS / Linux では非ブロッキングのパイプを `poll` で、Windows ではローカル専用の名前付きパイプを使い `ReadFile` の完了イベントで待つ。データ到着時はすぐに読み、無通信時は待機のタイムアウトを 5 ms に設定して要求世代・終了を再確認する。タイムアウトは EOF と区別し、切断時も残りのデータを読み切る。EOF の時点でまだ子が終了していなければ、Windows はプロセスの終了通知を最長 5 ms 待つ。macOS / Linux は最初の再確認だけ 100 µs 後に行い、以降は 5 ms ごとに確認する。どちらも [正常終了を確認してから結果を確定する](../../rust/src/app/index_worker/process/tests.rs)（TC-235）。
- Windows は未完了の読み取りを 1 件に限り、タイムアウトをまたいで同じ操作を監視する。取消時は `CancelIoEx` を要求し、完了通知と子の終了を両方確認するまで回収側がバッファ、ハンドル、physical lease を保持する。
- physical lease は spawn 前に予約し、exit 確認後だけ解放する。稼働中と回収待ちを含む子の合計上限4、同時 indexing は2とし、固定 reaper へ終了待ち ownership を移す。キャンセルは論理終端を先行し、kill/try_wait と bounded polling で回収する。空き枯渇は明示失敗とし、要求ごとの reader/join/reaper thread を追加しない。
- `index_recovery` と coordinator が停止対象と admission を所有し、明示更新だけで対象タブを再開する。停止時は最新世代、待機 queue、遅延 finish/refresh、index 待ちの FileList intent を失効する。build/mailbox/finalization payload は既存 bounded reclaimer を利用し、Full 時も所有権を保持する。確定 snapshot と write transaction は別責務として保護する。
- render の共通有効条件が、admission、queue/inflight、active shell または inactive tab の要求・完了確定・遅延更新を参照する。active tab の保存 slot や停止後の資源回収待ちは停止対象に数えない。`Index...` 内の停止項目のグレーアウトと command dispatch の再確認に同じ条件を使い、surface snapshot に無効な action を記録する。
- rollback は task commit 全体の revert、永続形式の移行なし。

### DES-026: Preview revalidation on result replacement

- `result_reducer`とkind解決完了は`refresh_preview_for_current`でtab/pathの表示identityを比較する。同じ対象はLoadingへ置換せず、既存bounded preview workerに`revalidate`を渡す。readerはfile ID・size・mtimeと`PreviewHeader`を照合し、一致なら同じArcを返す。本文・syntax・既読ページをUIで比較・cloneしない。 index終端で旧committed索引を回収するときもPreview文書・error・stale状態はtab/pathの表示としてmoveで保持する。結果配列の保持方針とは分離し、回収backpressureでは索引と表示をまとめて復元する。 背景完了は復帰時の再検証intentを残し、退役前の選択pathをsearch/sortまで引き継ぐ。 保持文書の表示identityはinflight要求やreload intentの有無によらず、tab復帰直後、activation refreshや復帰後の結果再適用より前に復元する。非表示・stale・現在と異なるpathの文書は復元対象にしない。 再検証の取消応答が復帰後に届いても、同一tab/pathの有効な確定文書を消さず再検証をやり直す。追読取消は表示identityと保留中の再検証を保持し、新しい再検証要求がそれ以前の集約intentを消費する。 文書退役がpark/defer中の保持文書付き再検証も、Moreと同じく小さなintentで待ち、容量回復後に現在のtab/pathを確認して送る。 待機中のtab非active化では既存tab-scoped reload intentへ引き継ぎ、復帰時に現在の文書を再確認する。同一pathの保持文書へ復帰する場合は初回reloadせずworkerで再確認する。変更時は先頭文書または新しいエラー情報へ置換する。directoryもworkerで再取得する。
- 読込中の結果更新は同じviewのboolean pendingへ集約し、pollの終端後に1回再確認する。target変更・empty・hideではviewとpendingを破棄する。request/tab/path照合と既存reclaimer・予算上限を維持し、再利用Arcの不要な退役を避ける。

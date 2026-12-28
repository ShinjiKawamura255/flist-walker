# Indexing and Performance Specification

## SP-001 FileList 優先読み込み

- 下位一覧の展開は参照元のディレクトリより下に限る。参照元からの相対部分に `..` がある行は展開しない。行自体の検索可否は従来の深さ指定に従う。
- 自動更新では下位の `FileList.txt` が通常のディレクトリなら子を走査する。ロックの時刻だけでは所有者を断定せず、15分後の再試行を案内する。
### Requirements
- MUST: FileList 優先モード有効時のみ、検索ルート直下で `FileList.txt` と `filelist.txt` を検出する。
- GUI の `Create File List` では、ルートにテキスト一覧がなければ `Include FileList.txt`、`Cache only`、`Cancel` を提示する。選択は今回限り。既存の `FileList.cache` があれば、どちらの保存方法でも自動更新の設定と間隔を引き継ぎ、保存時にオン・オフを変更できる（TC-052、TC-238）。
- 既存テキスト一覧から `Cache only` に切り替えるには、警告のない完全走査、対象のテキスト一覧がルートに 1 つだけであること、明示的な削除確認を要する。親からの既存参照を維持し、この切替では親一覧に追記しない。キャッシュとヒートマップを保存し、対象と保存先に競合がないことを再確認してから、最後に確認済みのテキスト一覧だけを削除する。取消や競合時はテキスト一覧を残し、置換済みのファイルの復旧を試みる（TC-052、TC-165）。
- `Cache only` ではルート直下に `FileList.cache` と `FileList.heatmap` を保存する。空の一覧から 500 万件・512 MiB までを対象とし、キャッシュ形式で表現できない場合は保存せずに知らせる。既存の単独一覧を `Cache only` で手動再作成する際に走査に警告が出た場合は旧一覧を保持する。作成の取消、ルート・保存先の変更、確認後のテキスト一覧の出現を検出した場合、単独一覧を置換しない。
- GUI・CLI・TUI は FileList 優先時、大小文字違いを含むルートのテキスト一覧を優先し、照合済みの `FileList.cache` を読み込みに利用できる。テキスト一覧がなければ、同時に保存したものを含め、`FileList.cache` を単独で利用できる。単独利用では候補の公開前に全パスブロックのハッシュを毎回照合する。初回は全行を復元し、重複、設定を含む原文全体、検索用ヒートマップも照合する。同じ一覧の同じ内容を再検索するときや自動更新がオンの設定を再確認するときは、この照合結果を再利用できる。書き込み前は全行を再検証する。記録が使えなければ初回と同じ検証を行い、破損した一覧からは候補を返さない（TC-237 [再利用・破損・取消](../../rust/src/indexer/tests/filelist_cache.rs)）。
- 定期更新・`Update Now`・設定変更も同じ優先順位を使う。テキスト一覧がなければ `FileList.cache` を正本とし、変更時は `FileList.heatmap` とともに置換する。`FileList.txt` は生成しない。ヒートマップがなくても正本だけで検索・設定確認・更新できる。取消、検証失敗、別の PC による変更、テキスト一覧の出現を検出したら、古い要求で両ファイルを上書きしない（TC-165、TC-238）。
- テキスト一覧があればそれを正本とする。新規作成、キャッシュ単独からの切替、上書き、自動更新の設定保存、定期更新、`Update Now`、`Full update...` で、正本の行と設定を `FileList.cache` に反映し、`FileList.heatmap` も同期する。走査で正本に変更がなくても同期する。既存の単独利用可能なキャッシュを安全に置換できなければ保存を中止し、置換済みのファイルは他の変更を上書きしない範囲で元に戻す。テキスト一覧の削除後はキャッシュに保存された行と設定を使う（TC-165、TC-238）。
- MUST: `FileList.txt` と `filelist.txt` が両方ある場合は `FileList.txt` を優先する。
- 親一覧に改名前の表記が残っていても、大小文字の異なるフォルダーが同じ実体だと確認できれば新しい子一覧で置換する。大小文字を区別する別のフォルダーや、リンク経由の別名はまとめない（TC-161）。
- 一覧中の別名一覧は同じ階層の候補を置換しない。明示参照された下位フォルダーの新しい一覧だけがその配下を置換できる（[TC-161](../../rust/src/indexer/tests/mod.rs) の `tc_161_same_directory_list_is_never_a_subtree_override`）。
- MUST: 上記2名が無い場合、`filelist.txt` と大文字小文字のみ異なるファイル名（例: `FILELIST.TXT`）をルート直下から検出対象に含める。
- MUST: 上記の非canonical名が複数存在できるfilesystemでは、case-sensitiveなファイル名の辞書順で最初の候補を選ぶ。`read_dir` の列挙順へ依存してはならず、読み込みとFileList作成の既存target選択は同じ `FileList.txt`、`filelist.txt`、非canonical辞書順の優先規則を使う。
- MUST: FileList 検出中に同一 tab の新しい request_id が発行された場合、root 直下の discovery は次の候補確認前に中断し、旧 request は `Canceled` として終端しなければならない。
- MUST: 空行と `#` コメント行を無視する。
- 一覧ごとの自動更新設定（TC-238）は連続する `#@FlistWalker ` コメント（最大 4096 バイト）で指定する。テキスト一覧では UTF-8 BOM 直後またはファイル先頭に、キャッシュでは `FileList.cache` 内の設定領域に同じ形式で保存する。`AutoUpdate=true` で本文の検証に成功した一覧だけを定期更新し、未指定・false・既知キーの重複・不正値は更新しない。設定の接頭辞・キー・真偽値・時間単位は ASCII の大小文字を区別せず、`=` 前後の空白を許容する。未知キーは警告して行を保持し、他の有効な設定を適用する。検索では全設定行をコメントとして扱う。
- `UpdateInterval` は 1〜8760 の整数に h を付ける。未指定なら正本の保存先がローカルのとき 1h、リモートまたは判定不能のとき 24h とし、自動更新付きの作成・有効化時に書き込む。間隔変更は共有ロック取得後に正本と設定を照合し、一覧の本文を維持してヘッダーの設定を更新する（TC-239）。
- 有効化時に本文の SHA-256 を `BodySHA256` に記録する。欠落・不一致なら再承認まで自動更新を停止する。有効化・再承認では確認した原文全体のハッシュを排他取得後に照合する。原文が変わった場合や生成する設定行が上限を超える場合は書き込まない。CLI/TUI は自動走査しない。
- 共有先で端末間のファイルロック、変更の一貫した可視性、原子的な置換、端末間の時刻同期を前提とする。走査前に排他し、選択した正本と設定、最終確認時刻を再確認する。正本の更新時刻と同一本文の確認記録の新しい方から間隔を測る。全件確認できて正本の内容が変わらなければ確認記録を更新する。単独一覧では保存された種類も比較する。手動再作成も管理中のルートでは同じ排他と間隔を維持する。
- 自動更新は `.filelist-auto.lock`、`.filelist-auto.guard`、`.filelist-auto.checked` を使う。Windows ではこの3ファイルに隠し属性を付ける。既存のガードは排他取得時、既存の確認記録は更新時に対象とし、読み取りだけの設定確認では変更しない。リンクや不正な記録の属性は変更しない。属性を設定できない場合も更新と排他制御を継続する（[TC-238 隠し属性](../../rust/src/indexer/filelist_writer/auto/tests.rs)・[更新権の延長](../../rust/src/indexer/filelist_writer/auto/lease.rs)）。旧名の `.flistwalker-auto.*` は新規作成せず、旧版の有効なロックと同一本文の確認時刻を尊重する。新旧の管理ファイルと所定形式の一時ファイルは管理ルートの一覧から除く（TC-238）。
- 管理ルート直下の管理ファイルは、大小文字が違っても同じファイルを指す場合に作成・更新の対象から除外する。大小文字を区別する場所の別ファイルやサブフォルダー内の同名ファイルは残す。[TC-238・TC-241](../../rust/src/indexer/filelist_writer/auto/tests.rs)
- ロックの期限は `UpdateInterval` と独立に最終更新から 15 分。走査と差分計算が進んでいる間は約 1 分ごとに延長する。期限切れ後の更新要求で 1 台だけが引き継ぎ、期限切れの処理は延長・新規の書き込み・後継ロックの解除を行わない。確定・ロールバック中は共有先の排他を優先する。旧形式のディレクトリや不明な形式は自動削除しない（TC-238）。
- GUI で一覧を作成・再作成する際に、継承設定を反映した共通 V1・V2 とルート V2 の有効な除外ルールと `Ignore Case` を `IgnoreRules` として保存する。`Use Ignore List` をオフにして作り直すと保存済みの除外条件を解除する。定期・即時更新には一覧に保存した条件を使う。現在の検索条件や更新端末の設定を使わない。CLI・TUI は新規作成では全件を対象にし、上書きでは保存済みの除外条件を維持する。設定欄の上限を超えれば保存を中止し、保存済みの除外条件が不正なら更新を止める（TC-238）。
- 自動走査は保存した除外条件を適用してファイル・フォルダーを含み、リンクをたどらない。既存順を維持して新規行を末尾に足す。正本・管理ファイルを除外する。下記の部分更新ができない走査エラー、1 万件以上の削除、100 件以上から半数以上の削除は自動確定しない。管理対象の祖先への追記は拒否する。自動更新付きの作成・有効化・更新は最大 500 万件かつ設定行込みで 512 MiB まで。走査件数と、保持する旧行を含む更新結果の両方に上限を適用し、超過時は正本を変更しない。キャッシュも 500 万行・512 MiB までとする。手動管理のテキスト一覧はこれを超えても作成できる（TC-241）。
- 定期更新と `Update Now`（部分・全更新）は選択ルートのみに書き込む。祖先の列挙や一覧の有無を条件にしない。途中で祖先に一覧ができても追記しない。選択ルートの優先名や正本が変われば、正本も確認記録も確定しない（TC-238）。
- 子の実際の保存時刻が、最も近い採用済みの親の基準時刻より新しいときだけ、その範囲の検索結果を子の行に置き換える。同時刻は親を使う。子フォルダーに階層展開に対応するテキスト一覧（`FileList.txt` または `filelist.txt`）とキャッシュが両方あれば、キャッシュの方が新しくてもテキスト一覧を使う。管理する親から同じフォルダーのテキスト一覧の両表記を参照するときは、実際の保存時刻が新しい方を採用し、同時刻なら `FileList.txt` を優先する。親の本文には実際に列挙した行と子一覧への参照を残し、子の行を転記しない。親の本文に差分がない場合も子を参照する一覧は更新後に再読込する。
- 基準時刻は既定で正本の保存時刻。子参照がある一覧を定期更新、`Update Now` または自動更新の設定で書き換える際に、従来の基準を先頭の `#@FlistWalker HierarchyBase=` に記録する（Unix エポックからのナノ秒、符号なし64ビット整数）。保存時刻より後の値は保存時刻に切り詰める。再起動やキャッシュの有無で判定を変えない。手動再作成で基準をリセットする。更新予定と、一覧自身を上位から採用する判定には実際の保存時刻を使う。
- 採用対象の子の読取・文字コード検証が失敗した場合や、リンク等で安全に確認できない場合は、子フォルダーを警告対象とする。部分更新はその範囲の親の旧行を保持し、全更新は未確認行を除く。管理中または基準記録済みの親を検索するときは、読み込めなかった子の行を一切取り込まず親の行を使う。手動の祖先から管理中の子に入った場合も、その子以下に同じ保護を適用する。取消は全体に伝える。次の走査で再確認する。[TC-238 階層更新](../../rust/src/indexer/filelist_writer/auto/tests.rs)
- 自動更新は毎回全フォルダーを確認する。列挙は最大 8 並列とし、完了順で追記順を変えない。フォルダーの更新日時だけで内容を再利用しない。全件確認後に一覧の変更がなければ確認記録を更新し、変更があれば検証済みの圧縮索引のうち本文と一致するブロックだけを再利用できる。走査中に確認済みの場所へ移動した項目は、移動完了後の次回全件走査で検出する（TC-241）。
- GUI の作成・再作成・定期更新・`Update Now` で、子のアクセス拒否と走査中の消失は、その範囲を未確認として扱う。読めた範囲の追加・削除は反映する。子フォルダーの列挙が途中で止まっても確認済みの項目を取り込み、見つけた子フォルダーの走査を続ける。既定の部分更新では、未確認のパス自身とその配下は既存行を残し、種類は確認できた値、検証済みの前回値、不明の順に使う。初回は取得できた項目を保存する。旧行の絶対パスと `./` 表記もルート相対に直し、構成要素の境界で比較する。手動作成では旧行と警告対象にも作成時の Ignore List を適用する。更新対象のルートの障害、範囲を限定できない通信障害、打ち切り、範囲を特定できないエラー、警告上限の超過では保存しない。
- 警告上限は **10 万件かつ換算 32 MiB**（境界を含む）。相対パスは UTF-8 で 4,096 バイト、理由は 512 バイトまで。各行に 64 バイトと両文字列のバイト数を計上し、引用符とバックスラッシュは 2、ASCII 制御文字 0〜31 は 6 バイトとして数える。重複する理由も行ごとに計上する。省略した警告を含む走査からは保存しない。[実測と根拠](../history/filelist-capacity-2026-12-20.md#警告件数の上限)・[TC-241](../../rust/src/indexer/filelist_writer/auto/warnings.rs)。
- 手動の全更新では、走査で確認できた行だけを保存する。子の列挙に失敗しても親から種類を確認できたフォルダー自身は残す。実ファイルの変更、次回への選択の持ち越しは行わない。手動の即時更新では全更新にも大量削除の停止条件を適用し、確認後の再作成を案内する。警告が残れば全更新でも以下の部分走査の扱いを適用する（TC-165、TC-241）。
- 部分走査は共有の確認記録を進めない。管理一覧を部分走査で置換した場合はヘッダーに `Partial=true` を記録する。完全な確認が済むまでは別の PC の定期更新をその保存時刻で延期しない。実行した PC は次の間隔で再走査し、復旧した範囲も照合する。警告の詳細はこの PC にのみ保存する（TC-241）。
- 前回の警告記録を読み出せなくても、更新権限と正本を確認できれば走査する。警告の保存・消去に失敗した場合はその旨を伝え、走査結果は返す。保存できなかった詳細と次回の更新時刻は、同じタブで更新直後の管理一覧を再読み込みしても保持する。別の一覧や新しい確認結果には引き継がない（TC-241 [更新の再試行](../../rust/src/indexer/filelist_writer/auto/tests.rs)・[画面での再読み込み](../../rust/src/app/filelist/shared.rs)）。
- GUI の Create File List の完了通知には、ルートの一覧に保存したパスの件数を表示する。作成後の再読み込みに伴う検索が成功しても、この通知を消さない。検索に失敗した場合はエラーを優先する（[回帰テスト](../../rust/src/app/tests/index_pipeline/filelist_creation.rs)）。重複を除いた後、自動更新を使う一覧では正本と管理ファイルも除いた後の件数とし、設定行や祖先への追記は数えない。通常の手動上書きで `FileList.txt` 自身を保存した場合は1件に数える（[回帰テスト](../../rust/src/app/worker/tasks.rs) の `filelist_worker_reports_saved_count_on_overwrite`）。
- 手動作成・祖先への追記・自動更新では、先頭の `#`、BOM、引用符や前後の空白が読み込み時に失われないよう、必要な行を二重引用符で囲む。手書きの引用符なしのコメントは引き続き無視する。管理対象の一覧も引用符を含む行を復元できる（TC-052、TC-237 [往復試験](../../rust/src/indexer/tests/filelist_cache.rs)、TC-241 [更新と削除](../../rust/src/indexer/filelist_writer/auto/tests.rs)）。
- 手動作成では、改行・復帰文字、Unix のファイル名中の `\`、UTF-8 に変換できない名前、引用後に 1 MiB を超える行など、再現できないパスを含む場合は対象を示して確定前に中止する。既存の一覧は維持する（TC-161 [書き込み試験](../../rust/src/indexer/tests/mod.rs)）。
- 作成時はキャッシュ対象のパスを重複除去後の順にブロック化し、中間生成時に無圧縮・LZ4 一段・二段から選択する。並列処理でも行順・種類・圧縮結果を保ち、取消時には途中の結果を公開しない（[TC-237](../../rust/src/indexer/filelist_cache/measurements.rs)）。本文を順次復元し、同じ圧縮ブロックを端末と共有先で再利用する。同期が必要な既存キャッシュがなければ、キャッシュ対象外の一覧も本文を保存できる。取消・失敗時の復旧条件は従来と同じ（[TC-165、TC-237](../../rust/src/indexer/tests/filelist_cache.rs)）。
- 作成・更新時にファイル・フォルダー・リンク・不明をキャッシュに保存する。リンクは判別できたリンク先の種類も保存する。部分更新で残す旧行は保存済みの種類を維持する。[子リストの反映](../../rust/src/app/index_worker/tests/mod.rs)や[更新間隔・自動更新の設定変更](../../rust/src/indexer/filelist_writer/auto/tests.rs)でも、各行の種類を引き継ぐ。[GUI の手動絞り込み](gui-behavior.md)は保存値を使う。プリセットの種類限定、CLI・TUI、`ext:`、操作対象の解決と実行可否には保存値を使わない。自動更新では同じパスの種類だけが変わった場合もキャッシュを更新し、GUI は一覧を自動で読み直す。テキスト一覧では原文を変更しない（[TC-241](../../rust/src/indexer/filelist_writer/auto/tests.rs) の `tc_241_same_paths_refresh_display_kinds_without_rewriting_list`）。既存の単独利用可能なキャッシュがなく共有キャッシュだけ保存できなかった場合はその旨を通知し、保存したローカルキャッシュから再読込する。
- テキスト一覧の作成・更新時に同じフォルダーに保存する `FileList.cache` と `FileList.heatmap` は空の一覧から対象とする。既存の単独利用可能なキャッシュがなく、容量・表現上の制約や保存先の問題でキャッシュを保存できない場合は、テキスト一覧のみを保存できる。通常の読み込みでは共有先に書き込まない。手動再作成・自動更新では、ルート自身の生成物と子の補助キャッシュは一覧から除き、子の単独一覧は参照として残す。同名の別用途ファイルやリンクには上書きしない。端末側の保存に失敗しても共有側への保存は試みる。
- 別の端末では初回に原文全体を読み、共有索引から復元した内容と照合する。検証済みの索引と正本の識別情報・変更世代が一致すれば、次の検索では原文の内容を読まない。サイズと更新日時だけでは判定しない。確認できない場合は原文を使用する（TC-237 [端末間の検証・同名ファイル・改ざん](../../rust/src/indexer/tests/filelist_cache.rs)）。
- 設定ディレクトリの `filelist-cache` には端末ごとの圧縮索引や検証記録を保存する。端末側キャッシュの失敗・取消は確定済みの書き込み結果を変更しない。圧縮索引が原文以上でも保存する。GUI の作成・上書き完了通知に保存結果または見送り理由を表示する（TC-237）。管理ヘッダーのない一覧では、空行・コメント行の除外、前後の空白と引用符の扱いをテキスト読込と揃える。解釈後の重複や未対応のパスでは保存を見送り、完了通知に該当行番号を示す。手動管理の一覧は読み込みだけでは圧縮索引を作成しない。共有更新を有効にした一覧では、他の端末も本文を検証できたときにローカルキャッシュを作成できる。
- ルート直下の正本と内容が一致し、ファイル・フォルダー両方を読む場合は深さの上限を適用しながらキャッシュを使う。下記の種類限定検索では深さ無制限の場合に使う。パスの復元に必要なデータの欠損・破損、正本との不一致、未対応形式では従来のテキスト解析に戻る。照合と展開が完了するまで候補を通知せず、取消時は旧要求の結果を破棄する。階層 FileList の優先規則は維持する（TC-237）。
- CLI の単発検索でファイルまたはフォルダに限定した場合、必須の検索語から一致し得ないパスを除いてから、実際の種類と存在を確認する。子一覧の展開、候補の優先順、最終判定、順位は維持する。正規表現、除外や選択肢だけの検索、正確な検索前件数を表示する `--progress` では事前に絞り込まない（TC-237 [種類変更と階層一覧](../../rust/src/indexer/tests/filelist_cache.rs)、[CLI 結果と件数](../../rust/tests/cli_contract.rs)）。
- 変更世代で照合するキャッシュでは、正本を読み取り可能な状態で開き、展開前後に保存時の識別情報と変更世代を確認する。一致すれば正本のデータは読まない。変更世代を確認できない場合にこの方式のキャッシュを採用しない。
- 変更世代がなくても正本を識別できる場合は、内容で照合するキャッシュを作成できる。検索時は毎回、設定行を含む原文全体を 1 回読み、SHA-256 が一致した場合だけ候補を復元する。同サイズ・同一更新日時の手編集も検出する。識別情報が得られない場合や途中で置換・変更を検出した場合は通常の読み込みに戻る。検索での一致は自動更新時の設定や本文の確認を代替しない（TC-237、TC-238）。共有キャッシュに種類があれば変更世代のない環境でも原文と復元した全行を毎回照合してから使う。
- 検証済みの単独一覧で子一覧への参照がなければ、対応する単発検索では英数字用または日本語用のヒートマップで候補ブロックを絞り、そのブロックだけを展開できる。展開しないブロックもハッシュを照合する。ヒートマップの欠損・破損時は全件を復元する（TC-237）。
- テキスト一覧と併用する場合、全件読み込みや設定確認ではヒートマップを読まない。階層の上書きがなく、絞り込みに対応する単発検索でのみ、英数字用または日本語用の領域を読み、検証して不要なパスブロックを飛ばす。ヒートマップが読み出せない場合やハッシュが一致しない場合は、キャッシュから全パスを復元する。ブロック一覧と使用する全パスブロックを検証し、いずれかが不正なら候補全体を破棄して正本を読み直す。未使用ブロックの破損はそのブロックが必要になったときに検出する。旧キャッシュ FWLIST04～07 とテキストは引き続き読み込める（TC-240）。
- MUST: root と階層の FileList は UTF-8 として読み込む。byte offset 0 の UTF-8 BOM (`EF BB BF`) は 1 個だけ任意とし、候補文字列には含めない。UTF-8 BOM の有無、LF/CRLF、ASCII/非 ASCII path の違いで候補解釈を変えてはならない。
- MUST: UTF-16LE/BE BOM、NUL byte、不正または途中切れ UTF-8 を locale、置換文字、または文字コード推測で復号してはならない。FileList path と `expected UTF-8 (optional BOM)`、不正 byte offset または拒否理由を含むエラーで失敗しなければならない。
- MUST: optional BOM と CR/LF を除く 1 論理行の encoded payload は 1 MiB 以下とする。上限超過は候補化せず、FileList path と上限を含むエラーで失敗しなければならない。
- MUST: encoding preflight と line parse は 64 KiB 以下の chunk ごとに supersede/cancel を確認しなければならない。安定した不正 root FileList は callback/候補を 0 件に保ち、不正な階層 FileList はその local replacement 完成前に親由来 subtree を変更してはならない。
- MUST: 親がテキスト一覧でもキャッシュ単独でも、読み込んだ候補のうちファイル名が `FileList.txt`、`filelist.txt`、`FileList.cache` に完全一致する行から子一覧を展開する。子の保存形式が変わっても、参照先と同じフォルダーの `FileList.txt` または `filelist.txt` を優先し、どちらもなければ検証済みの単独キャッシュを使う。参照のない子を探索せず、同名の別用途のキャッシュを展開しない（TC-161、TC-238）。
- 子一覧の相対行は子の場所を優先する。深さや種類で候補が外れても同名の親側に切り替えない。種類を限定して実在を調べる場合、深さの範囲内で子の項目が存在しなければ親相対の互換候補を試す。[TC-180](../../rust/src/indexer/tests/mod.rs)
- 別の大文字・小文字で既存一覧を上書きした場合、GUI と CLI の保存結果で親一覧から展開されないことを知らせる。[TC-165](../../rust/tests/cli_contract.rs)
- フォルダー限定検索でも、深さの上限内で参照した新しい子一覧を各階層で適用する。一覧ファイル自体はフォルダーの候補や件数に含めない（[TC-161 種類・深さ・更新時刻](../../rust/src/indexer/tests/mod.rs) の `tc_161_nested_filelists_replace_folders_before_kind_filtering`、[TC-237 キャッシュ利用時](../../rust/src/indexer/tests/filelist_cache.rs) の `tc_237_typed_batch_keeps_newer_child_even_when_its_name_does_not_match`、[GUI プリセット](../../rust/src/app/index_worker/tests/mod.rs) の `filelist_stream_folder_preset_applies_nested_override_without_emitting_lists`）。
- GUI が候補の一部を表示した後で親一覧を読み直すときは、同じ読込で得た候補と子一覧参照を使って階層を置換する。[親一覧の途中差し替え試験](../../rust/src/app/index_worker/tests/mod.rs) `filelist_stream_late_folder_override_uses_reloaded_parent_references`。
- MUST: 階層 FileList 展開中も supersede（新しい request_id）で中断できること。子 FileList の解析だけでなく候補探索でも各候補の確認前に取消を確認する。
- MUST: FileList 作成時は、子の保存形式や自動更新の有無にかかわらず、手動管理の既存の祖先一覧に子一覧への参照を重複なく追記できる。子がキャッシュ単独なら `FileList.cache` を参照する。親がテキスト一覧なら優先されるテキスト一覧に対応する既存キャッシュとヒートマップも同期し、親がキャッシュ単独ならテキスト一覧を作らずに追記する（TC-165）。
- MUST: 祖先ディレクトリ直下の既存 FileList へ追記が発生しうる場合、Create File List 実行前に利用者確認を要求する。
- MUST: Create File List の保留状態（overwrite 確認、祖先追記確認、Walker 利用確認、index 完了待ち）では、GUI から明示的にキャンセルできる。
- MUST: Create File List 実行中は status panel にキャンセル導線を表示し、利用者が再実行ボタンや root 変更へ頼らず中断要求できる。
- MUST: Create File List のキャンセル要求後、root 直下の最終置換と祖先 FileList 追記は開始前なら実行してはならない。
- Windows ではフォルダーの読み取り専用属性だけで作成を拒否しない。属性と権限は変更せず、実際の書き込みに失敗したら報告する。読み取り専用の FileList 本体は引き続き上書きしない（TC-165）。
- MUST: GUI で手動作成するとき、選択したルートがディレクトリリンク（Windows のジャンクションを含む）なら、解決した実体を保存先とする。本文と祖先からの参照には選択したルートを使う。リンク先が変わった場合、解決できない場合、または FileList 自体がリンクの場合は置換しない（TC-165）。
- MUST: CLI・TUI の手動作成でも走査開始前に解決したルートとディレクトリの識別情報を記録する。TUI は一覧の存在確認時のルートと走査開始時のルートも照合する。計画作成時と書込み前に同じ実体か検証し、確認できない場合は新規作成・上書き・祖先反映を中止する。上書き同意があっても別のルートへは保存しない（TC-165）。
- MUST: 本文生成中に作成されたルートの FileList も上書き同意なしでは置換しない。初回作成を含め、確定直前に優先されるルートの FileList を再確認する。確定・復旧のための一時ファイル準備中に対象の変更を検出した場合、そのファイルを上書きせず失敗を報告する（TC-165）。
- MUST: 上記の祖先 FileList 追記後は、親 FileList の mtime を更新前の値へ戻す。
- MUST: 祖先 FileList の参照重複判定と追記も同じ UTF-8/optional-BOM/NUL/行上限契約を使わなければならない。先頭 BOM は最初の参照文字列に含めず、拒否対象の親 FileList は書き換えず、既存どおりその時点で祖先追記だけを終了する。
- MUST: 祖先探索や親 FileList 更新で列挙失敗、権限不足、読込失敗、または更新準備失敗が発生した場合は root FileList 作成を失敗させず、その時点で追記処理のみを終了する。不完全な列挙で得た候補は破棄し、列挙とは独立に直接確認できた canonical `FileList.txt` / `filelist.txt` だけを処理した後、それより上位の祖先へ進んではならない。停止前に検証・計画済みの下位祖先 target は維持する。
- MUST: GUI の Create File List は同じタブ・ルートで直前に完了した Walker がファイルとフォルダの両方を深さ無制限で走査し、件数の打ち切りと列挙エラーがなく、実体を識別でき、Follow links が一致するときにその結果を再利用する。検索語、並べ替え、表示件数には依存せず、作成時の Ignore List を適用する。走査後の変更を含めたい場合は先に Refresh Index を実行する。更新中、失敗・取消後、部分走査など再利用できない場合は従来の作成用走査を行う。作成成功後は新しい FileList を読み込む（TC-052）。
- MUST: Source が FileList のタブで Create File List を実行する場合、新規タブを開かずに同一タブの裏で Walker indexing を実行し、その結果で FileList を作成しなければならない。作成完了後は同じタブを新しい FileList で再インデックスしなければならない。
- 作成専用の走査中や上書き確認中に検索範囲を広げない。取消時は前の一覧と検索対象を保持し、再索引しない（[TC-052](../../rust/src/app/tests/index_pipeline/filelist_creation.rs) の `tc_052_cancel_overwrite_preserves_committed_list_and_search_scope`）。
- GUI の作成用走査で部分更新する場合も既存の上書き確認と確定直前の検証を行う。部分走査の結果は通常検索の再利用対象にしない。旧一覧が 512 MiB または 500 万行を超えて安全に保持できない場合は部分更新を中止する。作成専用走査が失敗しても通常検索は停止しない。CLI/TUI は従来どおり不完全な走査から作成しない（[TC-165](../../rust/src/app/index_worker/tests/mod.rs) の `tc_165_creation_reports_unreadable_subtree_but_search_continues`、[再作成](../../rust/src/app/tests/index_pipeline/filelist_creation.rs) の `tc_165_gui_partial_rebuild_preserves_old_rows_and_updates_siblings`、[TC-166](../../rust/src/cli_tui/tests.rs)）。
- MUST: 上記の FileList 作成完了後再インデックスは、元タブが非アクティブに変わっていても元タブに対して継続しなければならない。一方、完了前にその元タブの root が変更されていた場合は、旧 root 向けの再インデックスや `use_filelist` 復帰を行ってはならない。
- MUST: Create File List worker 応答は request_id と requested root の組で相関し、requested root と一致しない stale completion / failure / cancel では pending / in_progress cleanup 以外の follow-up（`use_filelist` 復帰、再インデックス、notice 更新）を行ってはならない。
- MUST: テキスト一覧の作成では、検出順で選ばれた既存のテキスト一覧を再利用する。なければ `FileList.txt` を作成し、既存の単独一覧も同期する。canonical names と case variant が併存する fixture でも write plan は決定論的で、lower-priority target を暗黙に上書きしてはならない。
- MUST: FileList create は全 contents と root/ancestor target metadata を commit 前に precompute する。選択した形式の既存 root target は `--overwrite-filelist` または interactive overwrite consent 無しに 0 write で拒否し、ancestor は root-only を既定とし、propagation consent は precomputed ancestor target set だけを認可する。
- MUST: replacement の直前ごとに cancellation を確認する。write/read error は failure とし、partial failure/cancel では committed target の全てを rollback するよう試行する。success は exit 0、commit 前 cancel または rollback 完了済み clean cancel は exit 130、write/read/rollback error は cancel 起因でも exit 1 とする。committed/failed/rolled-back/rollback-failed display path は stderr にのみ報告し、stdout は空にする。
- MUST: 複数 target の commit 順は root に近い祖先から上位祖先へ進め、root target を最後の commit point とする。各 target は同一 directory の一時ファイルへ新 bytes と必要 metadata（既存 permissions、祖先では既存 mtime を含む）を適用して同期してから atomic replace する。replace 後の directory sync failure は current target を変更済みとして transaction report と rollback 対象へ含め、durability error 自体は失わない。root commit 前の hard abort では root の旧状態または不在を維持し、先行した祖先には既存論理行を失わない append-only の子参照だけを許容する。再実行は既存参照を重複させず root commit まで収束しなければならない。root commit 後は全祖先更新済みの完了状態とする。
- SHOULD: 相対パスはルート起点で絶対化する。
- MUST: ルート直下で見つけた一覧自体がシンボリックリンクでも、GUI・CLI・TUI とも相対行と深さの基準は検索ルートとする。下位一覧の扱いとルート外へのアクション制限は維持する（TC-001）。
- SHOULD: 重複を除去する。
- SHOULD: include_files/include_dirs が両方有効な場合、通常の FILE/DIR は即時確定し、LINK の表示は先行できる一方でリンク先の FILE/DIR 判定は遅延解決して初期読み込みを優先する。
- MUST: include_files/include_dirs が両方有効な FileList ストリーム解析では、パス区切りのプラットフォーム差異は字句変換だけで吸収し、候補選択のための per-line filesystem existence probe を追加してはならない。
- SHOULD: 非 Windows で `\` を含む FileList 行を include_files/include_dirs 両有効の高速経路で読む場合、Windows/WSL 互換を優先して `/` 正規化候補を先に扱ってよい。表示は実装依存とし、初期ストリームで literal `\` filename との曖昧性解消は必須としない。

### Preconditions / Postconditions
- Preconditions: 検索ルートが確定している。
- Postconditions: 有効な既存パスだけで候補集合が構築される。

### Edge / Error
- 空ファイルは候補ゼロ件で正常終了する。
- UTF-8 BOM だけのファイルは候補ゼロ件で正常終了する。
- 読み込み失敗時はエラーを返し、終了コードを非ゼロにする。
- 安定した拒否対象 root FileList は valid prefix を候補として返さない。FileList が validation と parse の間に同一 handle 上で in-place 更新された場合、valid UTF-8 の混在 snapshot までは検知保証しないが、各 parse chunk の strict UTF-8/NUL/行上限確認は維持する。
- 利用者が祖先追記確認を拒否した場合、root 直下の FileList 作成だけを継続し、祖先追記は行わない。
- 利用者が Create File List をキャンセルした場合、進行中 request は `Canceled` として扱い、成功/失敗通知や再インデックスを発生させない。
- transaction panic は worker-owned report を使って rollback を試行し、成功として扱わない。process abort は上記の root commit point 契約に従う。電源断や filesystem 固有の永続化保証を含む物理 crash certification は対象外であり、file/directory sync を提供しない filesystem では残余リスクとして扱う。

### Regression Guard: single-discovery nested FileList path basis

- Scenario: root直下のFileListをcancel可能な探索で一度だけ検出した後、rootだけをcanonicalizeすると、Windowsでは通常pathとverbatim pathが混在し、nested FileListがroot配下と判定されない。
- Expected Behavior: 検出済みFileListとrootを同じcanonical path basisへ正規化し、新しいnested FileListによるsubtree置換とdepthごとのoverrideを維持する。
- Non-goals: FileList discoveryの再実行、候補行ごとのcanonicalize、nested FileListのmtime優先規則の変更。
- Related Tests: TC-030、`build_index_overrides_subtree_with_newer_nested_filelist_regression`、`build_index_applies_newest_filelist_per_depth_regression`。
- Notes for Future Changes: caller-owned discovery結果をbuild APIへ渡す場合、rootとの比較前に両者のpath basisを一致させる。

### Regression Guard: startup/refresh FileList discovery freshness polarity

- Scenario: index worker の freshness callback（`true=current`）を FileList discovery の cancellation callback（`true=cancel`）へ極性変換せず渡すと、正常な最新 startup/refresh request が discovery 前に superseded となり、GUI は応答したまま Source None / Entries 0 に留まる。
- Expected Behavior: 明示 root の小規模な local FileList は production worker から bounded time 内に `Started(FileList)`、実 entry、`Finished(FileList)` を返し、app startup と Refresh Index の双方が Source と Entries を終端状態へ反映する。
- Non-goals: UI thread での同期 discovery、正常な stale request の cancel 緩和、network root 向けの完了時間保証。
- Related Tests: TC-152、`tc_152_native_filelist_request_starts_and_finishes_within_deadline_regression`、`tc_152_startup_and_refresh_settle_filelist_source_and_entries_regression`。
- Notes for Future Changes: freshness predicate を cancellation API へ渡す境界では極性を明示し、liveness だけでなく Source と Entries の settlement を検証する。

### Regression Guard: restored-tab mailbox priority and FileList discovery latency

- Scenario: 大量 batch を生成する Warm job と Dormant/Evicted tab activation が重なり、shared FIFO/deferred queueまたは全background preemptでactive priorityを作ると、HOL・再index・unbounded memoryが再発する。また FileList case variant 探索で無関係な全項目へ metadata probe すると開始待ちが候補数に比例する。
- Expected Behavior: request-scoped mailboxはdata 8 batchと順序付きfixed control/terminalを持ち、ActiveをWarm fixed quotaより先にdrainする。Warm activationは同generationをpromoteし、C activationはdeterministic Warm 1件だけcancelする。Full中もcancel/shutdown/terminalが進み、FileList case variantはname一致候補だけをprobeする。
- Non-goals: background eager indexing、index worker増加、単一active snapshotのhard byte cap、network root完了時間保証。
- Related Tests: TC-152、TC-154、TC-205、TC-206、TC-208、`non_filelist_neighbors_skip_full_path_construction`、`non_filelist_neighbors_skip_metadata_probe_regression`、`filelist_case_variant_probes_file_type_once_regression`。
- Notes for Future Changes: active priorityをshared unbounded queue、deferred payload、全background cancelへ戻さない。mailboxのStarted/data/Truncated/terminal順序とgeneration settlementを同時に検証し、FileListのname checkとmetadata probe順序を逆転させない。

### Regression Guard: TUI initial FileList discovery ownership

- Scenario: interactive CLIがterminalを所有してからrequired FileListの不存在を検出すると非TTY環境では契約errorよりterminal errorが先に出る。また、Autoをmain threadで探索するとUI cancellationが届かず、preflightと初回workerが同じrootを重複探索する。明示Walkerがindex完了時にFileList有無を既知扱いすると、F6のoverwrite判定も誤る。
- Expected Behavior: 既定Autoは初回から`WorkerOwned`とし、index worker内のcancel predicateで単一discoveryを行う。`--source filelist`だけはfail-fastのためterminal/event loop開始前にroot直下を同期確認する。この限定preflightはterminal cancellationをまだ受け取れないbounded例外であり、成功結果を最初のworker requestへ移譲して再探索しない。`--source walker`は初回index前のFileList discoveryを0回とし、index後も存在状態をunknownに保つ。F6時はcancel可能な専用workerで遅延discoveryし、既存ならoverwrite確認を完了するまでfresh snapshotを生成せず、未存在ならcreateへ進む。discovery中のroot switch/output確定はworkerをcancelし、success/cancel/failureのいずれでもrequest identity確認後に一度だけ適用してpending intentとconfirmationをclearする。stale responseは新しいactive requestとintentを変更してはならない。
- Non-goals: Auto/FileListの後続refreshにおけるfresh discovery、F6実行時のFileList作成確認、GUI indexing ownershipの変更。
- Related Tests: TC-162、TC-166、`tc_162_startup_discovery_ownership_is_source_specific_regression`、`tc_162_initial_filelist_discovery_is_consumed_without_rescan_regression`、`tc_162_explicit_walker_performs_zero_filelist_discovery_regression`、`tc_166_walker_f6_lazy_discovery_confirms_before_snapshot_regression`、`tc_006_source_controls_filelist_and_walker_selection`。
- Notes for Future Changes: preflight結果はfirst requestだけが消費し、後続requestはworker-owned discoveryへ戻す。

## SP-002 Walker 走査
### Requirements
- GUI・TUI の `Walker entry limit`（`walker_max_entries`）は未設定時に 1,000,000 件とする。保存済みの値は維持し、FileList 作成には適用しない（[TC-125](../../rust/src/runtime_config/tests/mod.rs)）。
- MUST: FileList 未使用時にルート以下を再帰走査し候補化する。
- MUST: ファイル/フォルダの包含条件（include_files/include_dirs）を適用する。batch CLI、GUI、TUI は同じ種別判定を使い、特殊ファイルを除外し、単一種別指定ではリンク先の種別で包含を決める。batch CLI の走査を対話画面の件数上限で打ち切ってはならない。
- MUST: インデックス構築中でも GUI は逐次的に候補表示を更新できる。
- MUST: Walker の初期ストリームでは、通常ファイル/ディレクトリの種別判定のために per-entry `metadata` / `symlink_metadata` を追加してはならない。`file_type` で確認できる LINK identity は先行表示してよいが、リンク先の FILE/DIR 判定は完了後または必要時の後処理へ遅延しなければならない。明示的なリンク追跡時だけ、再帰に必要なリンク先の directory 判定と directory 単位の循環判定を worker 内で先行してよい。
- MUST: Walker は `file_type` で通常 FILE/DIR でも symlink でもない特殊ファイルを LINK に昇格させてはならず、現行のファイル/フォルダ候補から除外しなければならない。
- MUST: Walker で遅延させたリンク先種別判定は、インデクシング完了時または上限打ち切り時（`Truncated`）の後に自動で実行を開始しなければならない。解決済み OTHER または解決不能の終端状態を未解決として再キューしてはならない。
- MUST: Walker backend は adaptive のみを使用し、jwalk backend への runtime config 切替口を持ってはならない。
- SHOULD: adaptive walker backend は developer-only config の `walker_adaptive_initial_limit` と `walker_adaptive_max_limit` により、初期同時 read_dir 数と最大同時 read_dir 数を別々に指定できる。未指定時の最大値は論理コア数の半分（端数切り上げ、最低 1、既定上限 8）とし、初期値は最大値の半分（端数切り上げ、最低 1）とする。
- SHOULD: adaptive walker backend の自動調整は、単発の read_dir 遅延ではなく、短いサンプル窓の throughput を比較して行う。探索方向が未確定の場合は、窓内の完了件数 / 経過時間が前窓から有意に改善した場合に limit を 1 段増やし、悪化した場合に 1 段減らし、誤差帯では維持する。探索方向が確定した後は、改善または誤差帯では同方向へ 1 段進み、悪化した場合は方向を反転しなければならない。
- SHOULD: Walker の summary metrics は `adaptive_limit_*` に加えて `child_dir_publish_batches`、`max_queued_dirs`、`shared_frontier_soft_limit`、`frontier_saturation_fallbacks`、`frontier_soft_limit_bypasses`、`open_directory_frame_budget`、`max_open_directory_frames` を出力し、再測定時に並列度、frontier peak/soft limit、局所処理、完全性優先 bypass、open frame budget/peak を確認できるようにしなければならない。`adaptive_limit_avg` は実ワーク中の時間加重平均を主対象としつつ、終了時の停止・join 尾を少量含みうることを明示しなければならない。
- SHOULD: `walker_threads` と `walker_backend` が既存 runtime config file に残っている場合、読み込み時に削除して以後の起動へ持ち越してはならない。
- SHOULD: `walker_adaptive_initial_limit` と `walker_adaptive_max_limit` は developer-only tuning 項目として扱う。公開向け設定として拡張してはならない。
- SHOULD: adaptive walker backend は最大 worker 数が 1 の場合、channel / condvar / 複数 worker を使わない serial fast path で走査できること。
- SHOULD: adaptive walker backend は file-only / folder-only の候補種別を producer 側へ渡し、通常ファイルまたは通常ディレクトリが候補対象外なら entry channel へ送信してはならない。候補対象外のディレクトリも深度境界内では再帰対象に保ち、リンクや Windows shortcut のように target kind の遅延解決が必要な entry は consumer 側の分類へ渡すこと。file / folder の両方を含む場合は per-entry filter 判定を行わない fast path を使用できること。
- SHOULD: 並列 adaptive walker は幅の広い親 directory の列挙完了を待たず、発見済み child directory を小さな batch で共有 frontier へ公開すること。候補として emit する親 directory は child の処理開始前に entry channel へ送信し、parent-before-child の逐次表示関係を保つこと。
- SHOULD: 並列 adaptive walker は最大 worker 数 × 64 directory を共有 frontier の soft limit とする。共有 frontier に 32 件 batch の空きがない場合、producer worker は空きを待って全 worker を停止させず、現在の親列挙を明示的な frame stack 上で中断して pending child を局所処理すること。open directory frame は worker ごとに `max(1, floor(64 / max_workers))` へ制限し、この上限でも共有 frontier が飽和している場合は候補完全性を優先して soft limit を bypass し、`frontier_soft_limit_bypasses` に記録すること。通常の shallow-wide traversal では soft limit 内を維持し、bypass を含む場合も候補件数、最大深度、parent-before-child、cancel/terminal settlement を維持しなければならない。
- MUST: adaptive walker backend は Windows の Explorer で通常非表示となる互換用 junction（Hidden + System + ReparsePoint）を候補化してはならない。通常の directory symlink / junction は `follow_links` が false の場合はリンク先へ再帰せず、true の場合は下記の追跡契約を適用する。
- SHOULD: developer-only metrics が有効な場合、Walker は indexing request の完了・打ち切り・キャンセル・失敗時に bounded summary を 1 回だけ診断ログへ出力し、per-entry / per-directory の継続ログを出してはならない。
- SHOULD: developer-only metrics の `walker_metrics_log_path` が手動指定された場合、Walker は release GUI build でも console/stderr に依存せず、同じ bounded summary を指定ファイルへ追記できる。
- MUST: `follow_links` は既定 false とし、GUI の `Follow links` と CLI の `--follow-links` で有効化できる。Windows/macOS/Linux の directory symlink と Windows junction を対象とし、`.lnk` や Finder alias の展開機能として扱ってはならない。
- MUST: 追跡時は物理 Root 外への directory link も再帰し、候補はリンク経由の字句 path を維持する。同じ実体を指す別名を全体の visited set で潰してはならず、現在の祖先 chain と同一の解決済み directory へ戻る再帰だけを打ち切る。broken link、解決失敗、権限不足は再帰しない。
- MUST: 追跡時も字句 depth、GUI/TUI 件数上限、bounded worker/frontier、request identity、cancel を維持する。既定 false の通常 directory へ循環判定のための filesystem probe を追加してはならない。
- MUST: GUI の follow-links は tab-local state とし、切替時は非同期再indexを行う。query/refresh/root変更で維持し、新規tabはfalse、session/closed-tab restoreとpresetでは保存・復元する。旧保存データのfield欠落はfalseとする。
- MUST: FileList使用時は記載された候補だけを読み、follow-linksによる追加走査は行わない。GUI/TUI/CLIのCreate File List用fresh Walkerは現在のfollow-linksを引き継ぎ、Depthは従来どおり無制限にする。
- SHOULD: 空クエリ時は新規バッチを即時に一覧へ反映し、非空クエリ時は UI 負荷を抑えるため間引き更新する。

### Preconditions / Postconditions
- Preconditions: `FileList.txt` / `filelist.txt` が使用されない。
- Postconditions: 既存パスのみの候補集合を返す。

### Edge / Error
- 権限不足ディレクトリはスキップし、全体処理は継続する。
- 候補ゼロ件でも正常終了する。

## SP-007 性能
### Requirements
- 英数字だけの通常語は文字の出現区間、対応するかな・漢字を含む通常語は日本語部分の文字の有無で、不一致と確定できる行を事前に除ける。正規表現・演算子・対象外の文字を含む場合はこの絞り込みを使わない（TC-240）。最終的な一致判定は既存の matcher が行い、一致総数・スコア・順位を変えない。単発検索で間引いた集合を対話検索に再利用しない（TC-237）。
- MUST: スコアが同点なら元の候補順を保つ。同じ検索条件と同じ順序の候補に対し、逐次・並列、スレッド数や分割位置、ビットマップや prefix cache の利用、入力過程、FileList の途中検索の有無によって、確定時の一致総数と上位 `limit` 件のパス・スコア・順位を変えない（[TC-155](../../rust/src/search/tests/independent.rs)）。
- SHOULD: 10万件規模で検索応答 100ms 未満を目標とする。
- SHOULD: インデックス構築中も UI 操作が停止しない。
- SHOULD: 正規表現クエリはクエリ単位でコンパイルし、候補ごとの再コンパイルを避ける。
- MUST: TC-156 の 10万件 fixture は計測区間外で構築し、release mode で cold（空 prefix cache）と warm（cacheable query を seed 後に単調延長）を5回以上計測して median と maximum を報告する。
- MUST: TC-156 は selective fuzzy、multi-token AND、exact、inverse/exclusion、anchor、OR、regex の sparse/dense shape と unknown-kind `ext:` shape を含め、cold/warm の path・score・order 一致と warm の評価候補削減を検証し、各 shape の maximum が 250ms 未満であることを weekly regression ceiling として検証する。
- MUST: TC-185 は計測区間外で生成した exactly 1,000,000 件の固定 `Entry::file` 候補に対し、selective-fuzzy と dense-fuzzy の固定 query を空 cache から各 7 回実行する。nearest-rank の p50/p95/p99、候補・評価・match・result 件数を stable `tc_185` label で記録し、各 repetition の件数・path・score・order 一致を検証する。
- MUST: TC-185 の RSS は `before_fixture`、`after_fixture`、`peak_search`、候補・result・cache drop 後の最大 1 秒 quiescence を経た `after_drop_quiescence` を記録する。取得不能は明示し、値は hosted baseline 蓄積中の observational signal として扱い hard threshold を設定しない。
- MUST: prefix cache は候補 snapshot の live identity と、`ignore_case`、`prefer_relative`、正規化 root を key に含め、異なる検索意味論の候補集合を再利用してはならない。
- MUST: unknown-kind 候補の `ext:` 評価は file projection と directory projection が異なる候補だけ filesystem kind を解決し、両 projection が同じ候補へ per-candidate probe を行ってはならない。
- MUST: interactive CLI は candidate batch snapshot と root/ignore scope が同一の連続検索で同じ projected entry snapshot を再利用し、prefix cache の live identity を維持する。scope 変更時は再構築する。
- MUST: GUI/TUI の新しい同一対象検索 request は旧 request を supersede し、候補評価中も最大 256 候補間隔で協調キャンセルを確認する。cancel 済みの partial result を publish してはならない。
- MUST: weekly perf workflow は TC-156 と TC-185 を同じ固定 entrypoint から明示実行する。
- SHOULD: プレビューキャッシュは上限管理し、長時間利用でメモリが無制限に増加しない。

### Preconditions / Postconditions
- Preconditions: 候補集合が利用可能。
- Postconditions: 計測可能な遅延特性を示せる。

### SP-007 Indexing contention measurement contract
- MUST: indexing perf uses actual request-scoped index/search workers and the production GUI update cycle with headless egui rendering, fixed16ms frame cadence and no catch-up busy polling. This is simulated GUI evidence; native input/headful/Windows/Linux evidence is separate.
- MUST: t0 precedes the measured request; fixture/settings generation, empty-root startup settlement, warmup and correctness-oracle computation are outside the interval. Basic B0 starts without a large last-good snapshot. Extension controls match their case’s initial tab/snapshot state; refresh and Active/Warm controls retain the specified old/Active snapshot.
- MUST: t1 (`data_publish_end`) is the Finished offer after all data sends and hierarchy processing. It includes producer Full waits, and is not pure filesystem time. Terminal publication and coordinator terminal settlement are separately observed. t2 requires the correct request's committed snapshot and ingestion/filter/kind/finalizer/reclaimer debt to settle. t3 also requires the latest query/filter/sort results; an old displayed snapshot or `in_progress=false` alone is insufficient.
- MUST: full100k contention samples prove nonempty evaluated search execution overlaps confirmed request-owned GUI indexing. Queued or pre-canceled requests do not qualify. Worker phase times and candidate counts distinguish execution, completion and cancellation; response polling time is not worker completion time.
- MUST: final candidate membership/duplicates and query path/score/order/count are checked against an independent fixture plus shared uncached search oracle. Failures/timeouts/unsupported cases remain explicit; omitted work cannot count as a faster PASS.
- MUST: collect at least7 AB/BA paired samples per selected comparison after untimed warmup; retain raw samples, median, maximum and median paired case/B0 ratios. Seven samples do not establish a meaningful p95 beyond the maximum. Before host calibration, elapsed values are observational, while correctness/overlap/finite progress are asserted.
- MUST: intended hosted reference comparisons retain separate measured source and actual collector/workflow identities, validate all three reference/candidate/reference legs before numeric analysis, and reject source/work/config/process/fixture mismatches. A proposed numeric policy remains unenforced until its reserved healthy and held-out evidence is validated; [TC-233](../testplan/indexing-contention.md#same-job-reference-comparison-tooling-tc-233) owns comparison reconstruction and calibration selection.
- MUST: `same-job-RCR-f1-matched-21-observer-v7` / `rcr-median-v3` uses `M = max(R1 median, R2 median)` and sustained-slowdown limit `L = 1.50*M` per cell/source/B0-or-condition/t2-or-t3 family. Reference median drift above1.25 makes the enforced median indeterminate. Candidate median strictly aboveL fails; equality passes. All68 median predicates are mandatory. All68 all-sample maxima, reference tails and maximum bracket drift remain diagnostic and cannot change median admission or acceptance. Every raw sample and finite-positive statistic remain required. Reports distinguish136 observations from68 enforced predicates using strict `enforced`/statistic/status/count partitions; MAX status is diagnostic. Candidate excess remains visible on indeterminate families. This contract excludes isolated-delay, p95 and false-positive guarantees. Older policy/protocol outcomes cannot supply fresh reserved calibration.
- MUST: maintained hosted indexing comparisons use fixed100,000-entry group cadence:21 pairs for f1/matched and7 for stable in all reference/candidate legs. Median and maximum retain every sample. Older cadence evidence stays bound to its original source contract.
- MUST: distinguish normal small correctness smoke from full contention coverage, and producer overlap from GUI finalization overlap. [TC-228–232 execution and interpretation](../testplan/indexing-contention.md) owns the runner procedure.

- MUST: non-search profiles cover supported Files/Folders filters, Ignore List/Ignore Case, finite filter edits, Shown/AllMatches sort scope, Active/Warm tab transitions, natural old-snapshot reclamation and early/late nested override. Each comparison holds source, initial state and logical workload fixed. Manual FileList filters require a snapshot with saved types. Presets can restrict the kind in their own tab. Measure parser kind-only cost separately.
- MUST: stable Active-search/Warm-index profiles create empty tabs before populating the searchable tab. The committed Active candidate set stays fixed; finite query checkpoints use the measured Warm request's GUI-admitted progress. t2 owns the Warm snapshot and all request/tab finalization debt; t3 also owns the latest Active results. Background bookkeeping release is a separate timestamp, never substituted for snapshot completion.
- MUST: each required latest generation finishes successfully. Fixed TabChain may separately classify its predeclared latest-B old-Warm victim only with the exact earliest observed invalidation (Warm replacement removal or direct preemption), its actual switch acknowledgement where applicable, prior permission, a proven aborted terminal, physical return and complete debt settlement. The aborted terminal is either Canceled or the existing Failed(`index receiver closed`) outcome backed by an actual stale Full data-send abort: same request/tab/data response identity, successfully read non-own latest ID, shutdown=false, and earliest invalidation ≤ abort ≤ Failed offer ≤ publication ≤ body return. Error text or terminal-current=false alone is insufficient; Closed/SlotOccupied, other errors, poisoned latest state, shutdown and missing witnesses cannot establish the Failed exception. A later optional cancellation marker cannot substitute for the earlier cause; an absent marker alone is not cause evidence. Its retained last-good seed must pass an independent full oracle after tentative t3 without further frames/inputs. Required Active/final companion generations and stable Warm-index profiles retain new-generation success. Raw terminal roles and emitted work distinguish finite-trace completion from completed100k throughput; arbitrary latest cancellation or failure is a failure.
- MUST: in the full100k fixed TabChain trace, before a switch evicts an old Warm request whose data-complete marker, Finished offer or Finished publication is already observed, defer input until that exact request has committed its acquired root/source/count and settled its own debt. Drive the ordinary paced frames inside the existing constructive bound and measured interval, record the admission wait, and retain the final full oracle. Neither an offer nor publication is GUI commit. The sub100k correctness/diagnostic variant always waits for its prospective old-Warm request to commit before eviction; it retains three real switch/refresh inputs and all request/oracle guards, and does not certify full contention or aborted-victim execution. Record the variant in `tabchain_input_policy`. The publication/removal interleaving after admission remains subject to the strict latest-generation guard; no old-seed Finished exception is introduced. This refined input trace is a separate measurement identity from earlier retained traces.
- MUST: kind, sort-metadata and preview overlap requires a successful owned response dispatched after t0 and delivered before a confirmed-unsettled index checkpoint. These observations prove completed work while indexing remained unsettled; they do not claim measured worker CPU duration. Search overlap uses actual worker phases.
- MUST: natural reclamation and deliberately blocked reclaimer tests are distinct. A controlled Full positive guard starts its settlement deadline only after consumer resumption; a frozen negative guard must fail. Failed refresh retaining an old snapshot cannot satisfy a new-generation membership oracle.
- SHOULD: finite preview selection, internal follow-links, deep/wide Walker and explicit truncation provide supplementary profiles. Follow-links changes logical work, and truncation can have nondeterministic membership; require explicit counts/topology or valid subset/duplicate/reason checks rather than a false equal-work comparison.

- MUST: TC-233 observer preparation scans fixed fixture membership once before t0 and never in the timed loop. Bounded frame diagnostics retain separate frame-end/state-observation timestamps, actual scalar identities, explicit truncation and all-frame maximum start gap; they neither alter endpoints/production frame budgets nor discard timing samples. Reference measurement harness changes require a new actual immutable source, documented unchanged production/build inputs and fresh calibration; prior outcomes remain bound to their original contracts.

## SP-021 候補収集の最大深度

### Requirements
- MUST: Windowsの通常pathとverbatim drive/UNC pathは、filesystem probeを追加せず同一namespaceとしてdepth判定する。
- MUST: `max_depth` は検索 root 自体を depth 0、root 直下のファイルまたはフォルダを depth 1 とする root 相対 path component 数の上限として解釈する。上限の有無にかかわらず、FileList の `.` やルート自身の絶対パスは候補から除く。
- MUST: 上限未指定は無制限とし、既存の候補集合を変更しない。明示値は 1 以上の整数とし、0、負数、整数以外は CLI では indexing 前の引数エラーにする。
- MUST: depth N のフォルダ自体は候補条件を満たす場合に含められるが、Walker はその配下へ再帰してはならない。結果生成後の除外だけで済ませず、不要な `read_dir` を開始しない。
- MUST: FileList は root FileList と有効な nested FileList の各候補を同じ root 基準で字句的に判定し、上限を超える候補を stream callback、種別解決、nested override discovery より前に除外する。depth 判定のために canonicalize、metadata、existence probe を追加してはならない。
- MUST: 明示上限があるとき、root 相対深度を字句的に定義できない absolute path、root 外 path、または `..` により root 外へ出る FileList entry は候補から除外する。上限未指定時の既存 FileList 解釈は維持する。
- MUST: `--source auto|filelist|walker` は同じ深度境界を使用する。深度制限は ignore/query/sort/`--limit` より先に候補収集へ適用する。
- MUST: `--max-depth N` は batch CLI と interactive CLI の起動条件として利用でき、GUI 起動時は active tab の初期値として利用できる。`--max-depth` は `--create-filelist` と競合し、FileList 作成用 fresh Walker snapshot を部分化してはならない。
- MUST: GUI は active tab の現在値を上部検索オプション行の `Folders` と `Preview` の間に `Depth: All` または `Depth: ≤ N` として常時表示する。control は popup draft を `Apply` したときだけ active tab の値を変更して非同期再indexを開始し、古い response は request identity で破棄する。
- MUST: GUI の max depth は tab-local pure-search state として query変更、refresh、root変更、source変更、tab切替を越えて維持する。既存他タブを変更せず、新規タブは無制限で開始する。session tab restore が有効な場合は保存・復元する。
- MUST: preset は max depth を所有し、GUI editor と picker detail で `All` または上限値を表示する。適用は active tab へ値をコピーし、他タブを変更しない。別 preset 適用または UI 変更まで値を維持し、preset の後続編集・削除で適用済み tab を変更しない。旧 preset の欠落 field は無制限として扱う。

### Preconditions / Postconditions
- Preconditions: 検索 root と候補 source が確定している。
- Postconditions: 収集された全候補の root 相対 depth は明示上限以下であり、上限未指定時は従来どおりである。

### Edge / Error
- symlink、junction とその子孫の depth はリンク経由の字句 path で数え、再帰は SP-002 の follow-links policy に従う。
- 権限不足や消失 path の扱いは SP-001 / SP-002 の既存契約を維持する。

## 共有一覧の更新と監視（SP-001・SP-026）

- 停止や再読込の後も以前の FileList 処理の終了を待つ間は、設定メニューに待機理由を表示する。前の応答を破棄してから現在の一覧の設定確認を再開できる。
- 設定表示時に解決したルートと処理時の解決先が違えば、自動更新の切り替え、間隔変更、更新を実行しない。フォルダーを再確認して操作し直す。[TC-238 のリンク差替え](../../rust/src/app/filelist/shared.rs)

- すべての PC で正本の `AutoUpdate` と `UpdateInterval` を使う。オフにすると `AutoUpdate=false` を保存し、手動更新や再度の有効化でも更新間隔を維持する。旧版で作成した一覧も同様に扱う。旧版の端末別許可と `.hours` は読み取りも削除もしない。別の PC がオフにした後は、古い設定に基づく更新を確定しない。[TC-238 旧設定の無視と競合防止](../../rust/src/indexer/filelist_writer/auto/tests.rs) の `tc_238_shared_settings_ignore_legacy_local_overrides` と `tc_238_shared_disable_blocks_stale_peer_writes`。
- 管理中の一覧で共有先の確認記録（`.filelist-auto.checked` または旧名 `.flistwalker-auto.checked`）が読めないか不正な場合、定期更新と `Update Now` を停止する。走査中に異常を検出した場合も、一覧と確認記録を置き換えない。`File List...` で対象の記録名と停止状態を確認でき、`Enable auto-update` をオフにできる。アクセス復旧または記録の修復後に `Check FileList settings` で再確認する。オフにした設定は修復後も維持する。[TC-238 書き込み防止](../../rust/src/indexer/filelist_writer/auto/tests.rs) と [メニューでの無効化](../../rust/src/app/filelist/shared.rs) の `tc_238_bad_check_record_` で確認する。
- `Update Now` の直前に同じ本文の確認記録だけが変わっても、走査を見送る。未走査の旨と、設定を再確認して再実行する手順を示す。[TC-238 他 PC による確認](../../rust/src/indexer/filelist_writer/auto/tests.rs)。
- 部分更新できない走査エラーでは一覧を維持し、停止理由と対象フォルダーを表示する。並列走査では、最初に失敗したフォルダーと原因を、他の走査の取消後も表示する。別タブから戻ったり、同じタブで同じ一覧を再読込したりしても停止を維持する。原因を解消後、`Check FileList settings` で再確認する。一覧の自動更新が有効であれば、期限に従って再開する。この停止状態は別のタブやアプリの再起動後には引き継がない。[TC-238 停止と再開](../../rust/src/app/filelist/shared.rs) の `tc_238_failed_child_scan_pauses_until_explicit_check_then_resumes`、[TC-241 並列走査の失敗と原本保全](../../rust/src/indexer/filelist_writer/auto/tests.rs)。
- 別の監視要求がタイムアウト後も処理中で、選択タブの確認期限を過ぎた場合、Source に遅延とこのタブの直近の確認時刻（UTC、未取得なら `Unavailable`）を示す。監視の同時要求は 1 件に保ち、処理終了後に選択中の対象を確認する。[TC-239 他の共有先からの監視再開](../../rust/src/app/freshness/worker.rs)。

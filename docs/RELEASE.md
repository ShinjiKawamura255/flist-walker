# RELEASE

## 初期リリース方針
- Windows 配布形態は `exe単体 + zip` を採用する。
- macOS 配布形態は `バイナリ単体 + .app + zip/tar.gz` を採用する。
- GitHub Releases へ添付する macOS アセットは `バイナリ単体 + app.zip + tar.gz` とし、`.app` bundle 自体は notarization 用に `dist/` にのみ残す。
- `msi` は需要確認後の第2段階で追加する。

## アセット命名規則
- Linux x86_64:
- `FlistWalker-<version>-linux-x86_64`
- `FlistWalker-<version>-linux-x86_64.tar.gz`
- `FlistWalker-<version>-linux-x86_64.README.txt`
- `FlistWalker-<version>-linux-x86_64.LICENSE.txt`
- `FlistWalker-<version>-linux-x86_64.THIRD_PARTY_NOTICES.txt`
- `fw-<version>-linux-x86_64`（CLI 専用 standalone）
- Windows x86_64:
- `FlistWalker-<version>-windows-x86_64.exe`
- `FlistWalker-<version>-windows-x86_64.zip`
- `FlistWalker-<version>-windows-x86_64.README.txt`
- `FlistWalker-<version>-windows-x86_64.LICENSE.txt`
- `FlistWalker-<version>-windows-x86_64.THIRD_PARTY_NOTICES.txt`
- `fw-<version>-windows-x86_64.exe`（CLI 専用 standalone）
- macOS arm64:
- `FlistWalker-<version>-macos-arm64`
- `FlistWalker-<version>-macos-arm64-app.zip`
- `FlistWalker-<version>-macos-arm64.tar.gz`
- `FlistWalker-<version>-macos-arm64.README.txt`
- `FlistWalker-<version>-macos-arm64.LICENSE.txt`
- `FlistWalker-<version>-macos-arm64.THIRD_PARTY_NOTICES.txt`
- `fw-<version>-macos-arm64`（CLI 専用 standalone）
- macOS x86_64:
- `FlistWalker-<version>-macos-x86_64`
- `FlistWalker-<version>-macos-x86_64-app.zip`
- `FlistWalker-<version>-macos-x86_64.tar.gz`
- `FlistWalker-<version>-macos-x86_64.README.txt`
- `FlistWalker-<version>-macos-x86_64.LICENSE.txt`
- `FlistWalker-<version>-macos-x86_64.THIRD_PARTY_NOTICES.txt`
- `fw-<version>-macos-x86_64`（CLI 専用 standalone）
- `SHA256SUMS`
- `SHA256SUMS.sig`

例（v0.2.0）:
- `FlistWalker-0.2.0-linux-x86_64`
- `FlistWalker-0.2.0-linux-x86_64.tar.gz`
- `FlistWalker-0.2.0-linux-x86_64.README.txt`
- `FlistWalker-0.2.0-linux-x86_64.LICENSE.txt`
- `FlistWalker-0.2.0-linux-x86_64.THIRD_PARTY_NOTICES.txt`
- `fw-0.2.0-linux-x86_64`
- `FlistWalker-0.2.0-windows-x86_64.exe`
- `FlistWalker-0.2.0-windows-x86_64.zip`
- `FlistWalker-0.2.0-windows-x86_64.README.txt`
- `FlistWalker-0.2.0-windows-x86_64.LICENSE.txt`
- `FlistWalker-0.2.0-windows-x86_64.THIRD_PARTY_NOTICES.txt`
- `fw-0.2.0-windows-x86_64.exe`
- `FlistWalker-0.2.0-macos-arm64`
- `FlistWalker-0.2.0-macos-arm64-app.zip`
- `FlistWalker-0.2.0-macos-arm64.tar.gz`
- `FlistWalker-0.2.0-macos-arm64.README.txt`
- `FlistWalker-0.2.0-macos-arm64.LICENSE.txt`
- `FlistWalker-0.2.0-macos-arm64.THIRD_PARTY_NOTICES.txt`
- `fw-0.2.0-macos-arm64`
- `FlistWalker-0.2.0-macos-x86_64`
- `FlistWalker-0.2.0-macos-x86_64-app.zip`
- `FlistWalker-0.2.0-macos-x86_64.tar.gz`
- `FlistWalker-0.2.0-macos-x86_64.README.txt`
- `FlistWalker-0.2.0-macos-x86_64.LICENSE.txt`
- `FlistWalker-0.2.0-macos-x86_64.THIRD_PARTY_NOTICES.txt`
- `fw-0.2.0-macos-x86_64`
- `SHA256SUMS`
- `SHA256SUMS.sig`

## zip に含めるもの
- `flistwalker.exe`
- `README.txt`（英語を先頭に、後半に日本語を置いた最小実行手順。ignore list と runtime settings files の場所・seed-only 挙動の説明を含める）
- `LICENSE.txt`
- `THIRD_PARTY_NOTICES.txt`
- `fw.exe` は既存 zip に追加せず、version 付き standalone asset として配布する。

## tar.gz に含めるもの
- `flistwalker`
- `README.txt`（英語を先頭に、後半に日本語を置いた最小実行手順。ignore list と runtime settings files の場所・seed-only 挙動の説明を含める）
- `LICENSE.txt`
- `THIRD_PARTY_NOTICES.txt`
- `fw` は既存 tar.gz に追加せず、version 付き standalone asset として配布する。

## リリース手順（Linux アセット）
1. Linux 向けバイナリをビルドする。
- bash: `cd rust && cargo build --release --locked`

2. リリースアセットを生成する。
- bash: `./scripts/prepare-release-linux.sh v0.2.0`

3. `dist/v0.2.0/`（例）内のファイルを GitHub Releases にアップロードする。
- `FlistWalker-*-linux-*`
- `FlistWalker-*-linux-*.tar.gz`
- `FlistWalker-*-linux-*.README.txt`
- `FlistWalker-*-linux-*.LICENSE.txt`
- `FlistWalker-*-linux-*.THIRD_PARTY_NOTICES.txt`
- `fw-*-linux-*`
- `SHA256SUMS`
- `SHA256SUMS.sig`（`FLISTWALKER_UPDATE_SIGNING_KEY_HEX` を設定して生成した場合）

## リリース手順（Windows アセット）
1. Windows 向け EXE をビルドする。
- PowerShell: `powershell -ExecutionPolicy Bypass -File .\scripts\build-rust-win.ps1 -NoInstall`
- WSL/Linux: `./scripts/build-rust-win.sh`
- どちらも `x86_64-pc-windows-gnu` + mingw-w64 を利用する。PowerShell 版は `-CheckOnly` / `-NoInstall` / `-InstallMissing` を提供し、通常モードでは不足依存を個別確認してから導入する
- ビルド後は `flistwalker.exe` と `fw.exe` の `.rsrc` にアイコン/manifest resource が含まれることを前提とし、欠落していればリリース不可
- 必要ツール:
  - `x86_64-w64-mingw32-gcc`
  - `x86_64-w64-mingw32-g++`
  - `x86_64-w64-mingw32-ar`
  - `x86_64-w64-mingw32-ranlib`
  - `x86_64-w64-mingw32-windres`
  - `x86_64-w64-mingw32-strip`
- Ubuntu / Debian 系: `sudo apt install -y gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64 binutils-mingw-w64-x86-64`
- release profile は `lto = "thin"`, `codegen-units = 1`, `panic = "unwind"`, `strip = "symbols"` を使い、ビルド後に `x86_64-w64-mingw32-strip` で最終 EXE を追加圧縮する
- FileList の置換・復旧中の panic を捕捉するため、配布ビルドで abort に上書きしない。profile 変更時は `rust/` で `cargo rustc --release --locked --lib -- --print cfg` の `panic="unwind"` と TC-165 の rollback・強制終了後の再試行を確認する。

2. リリースアセットを生成する。
- WSL/Linux: `./scripts/prepare-release.sh v0.2.0`
- PowerShell: `powershell -ExecutionPolicy Bypass -File .\scripts\prepare-release.ps1 -Version v0.2.0`
- PowerShell の検査・配布準備はビルドと同じ Cargo の `metadata.target_directory` を使う。ビルド時だけ `--target-dir` や `--config` で出力先を変えた場合は、その絶対パスを `CARGO_TARGET_DIR` に設定してから実行する。
- 自動更新対象として配布する場合は、ビルド時に `FLISTWALKER_UPDATE_PUBLIC_KEY_HEX` を設定して公開鍵を埋め込み、パッケージ時に `FLISTWALKER_UPDATE_SIGNING_KEY_HEX` を設定して `SHA256SUMS.sig` を生成する

3. `dist/v0.2.0/`（例）内のファイルを GitHub Releases にアップロードする。
- `*.exe`
- `*.zip`
- `*.README.txt`
- `*.LICENSE.txt`
- `*.THIRD_PARTY_NOTICES.txt`
- `SHA256SUMS`
- `SHA256SUMS.sig`（`FLISTWALKER_UPDATE_SIGNING_KEY_HEX` を設定して生成した場合）

## Regression Guard
- 発生条件: Windows ビルドを `msvc` から `x86_64-pc-windows-gnu` へ切り替えた際、`windres` 生成物が最終 EXE に入らず Explorer 上のアイコンが既定表示へ退行する。
- 期待動作: WSL/Linux または PowerShell からの GNU ビルド後も `flistwalker.exe` / 配布用 `FlistWalker.exe` / `fw.exe` で resource が維持され、universal aliases は Windows GUI subsystem、`fw.exe` は Windows console subsystem になる。
- 非対象範囲: 実行中ウィンドウのランタイムアイコン変更、ショートカット `.lnk` 側の個別アイコン設定。
- 関連テストID: TC-090, TC-147, TC-148.

### Regression Guard: checksum manifest asset families
- 発生条件: `SHA256SUMS` に CLI standalone の `fw-*` asset が含まれる release を、`FlistWalker-*` だけを許可していた updater が検証する。
- 期待動作: `FlistWalker-*` と `fw-*` の両 asset family を strict parser が受け入れ、`fwx-*` などの近似 prefix や任意 basename は拒否する。
- 非対象範囲: checksum digest の計算、detached signature の検証、release asset の生成内容そのもの。
- 関連テストID: TC-194.
- 将来変更時の注意: CLI standalone asset family を追加・変更する場合は、release validator と updater parser の許可条件および回帰テストを同一変更で更新する。

### Regression Guard: public N-1 updater compatibility
- 発生条件: 公開済みv0.24.3のupdaterは`fw-*`行を含むchecksum manifest全体を拒否するため、v0.24.4へ自己更新できない。
- 期待動作: v0.24.3からは一度だけ手動でbinaryを置き換える。以後のreleaseはcandidate versionが直前の公開版よりstrictに新しいことと、直前の公開版contractがcandidateのexact 26-entry manifestを受理することを`check-updater-n-minus-one-compatibility.py`で検証し、例外・acknowledgementなしで両方を満たす場合だけpublishする。公開済みtagやassetは修正目的でも削除・上書きしない。
- 非対象範囲: v0.24.3 assetの差し替え、既存archiveへの`fw`混在、1transactionで両variantを置換する更新。
- 関連テストID: TC-194, TC-196.
- 将来変更時の注意: checker self-testと、生成したcandidate `SHA256SUMS`に対する直前公開版contractの実検証を別々に実行する。candidate側parserの修正を、更新前binaryの非互換を承認する理由にしてはならない。直前公開版はcheckerの明示的なshipped capability表に登録されていなければならず、version大小からparser能力を推測してはならない。
- 現行の shipped capability table には v0.24.3、v0.24.4、v0.24.5、v0.25.0、v0.25.1、v0.26.0、v0.27.0、v0.27.1、v0.28.0、v0.29.0、v0.30.0、v0.30.1、v0.30.2、v0.31.0、v0.31.1、v0.32.0、v0.32.1、v0.33.0、v0.33.1、v0.34.0、v0.34.1、v0.34.2、v0.35.0、v0.36.0、v0.36.1、v0.37.0、v0.38.0、v0.39.0、v0.40.0、v0.41.0 を明示登録し、各リリースの exact 26-entry candidate manifest を対応する predecessor contract で検証する。

#### v0.24.3 からの回復手順

1. FlistWalker / `fw` を終了する。
2. GitHub Releases から利用中variantと同じ最新binary（GUIは`FlistWalker-*-windows-x86_64.exe`、CLI専用は`fw-*-windows-x86_64.exe`）と`SHA256SUMS`をダウンロードする。
3. `SHA256SUMS`に記載された対象binaryのSHA-256とダウンロードしたfileのhashを照合する。
4. 既存binaryのbackupを取ってから手動で置き換えて起動し、表示versionを確認する。v0.24.4以降へ移行後は通常の自動更新を再利用できる。

この手順は既に配布済みのv0.24.3 parserをrepository側の修正で置き換えられないために必要であり、将来のreleaseで同様のbridgeを許可するものではない。

## リリース手順（macOS アセット）
1. macOS 向けバイナリをビルドする。
- bash: `./scripts/build-rust-macos.sh`
- クリーンビルド: `./scripts/build-rust-macos-clean.sh`

2. リリースアセットを生成する。
- bash: `./scripts/prepare-release-macos.sh v0.2.0`

3. （推奨）Developer ID 署名 + notarization + staple を実施する。
- 初回のみ: `xcrun notarytool store-credentials flistwalker-notary --apple-id "<APPLE_ID>" --team-id "<TEAM_ID>" --password "<APP_SPECIFIC_PASSWORD>"`
- 署名ID設定: `export FLISTWALKER_MACOS_SIGN_IDENTITY="Developer ID Application: Example Corp (TEAMID1234)"`
- 実行: `./scripts/sign-notarize-macos.sh v0.2.0 arm64 flistwalker-notary`

4. `dist/v0.2.0/`（例）内の uploadable なファイルだけを GitHub Releases にアップロードする。
- `FlistWalker-*-macos-*`（実行バイナリ）
- `FlistWalker-*-macos-*-app.zip`（`.app` 配布用）
- `FlistWalker-*-macos-*.tar.gz`
- `FlistWalker-*-macos-*.README.txt`
- `FlistWalker-*-macos-*.LICENSE.txt`
- `FlistWalker-*-macos-*.THIRD_PARTY_NOTICES.txt`
- `fw-*-macos-*`（CLI 専用 standalone）
- `SHA256SUMS`
- `SHA256SUMS.sig`（`FLISTWALKER_UPDATE_SIGNING_KEY_HEX` を設定して生成した場合）
- `.app` bundle 自体は notarization / staple 用に `dist/` へ保持するが、GitHub Releases には添付しない。

## 検証範囲と証跡の再利用

[Release Validation Selection](testplan/release-validation.md) を検証範囲の正本とする。直前公開tagから候補までの全変更を照合し、毎回必要な配布・署名・N-1・current CIと、変更時にだけ必要なGUI/性能/platform評価を分ける。変更対応時の有効なPASSは元identityと無影響根拠を添えて再利用し、リリースのたびにフル評価しない。既知の製品FAILの修正確認は残し、対象外の未実施residualは新たなgateにしない。

## GitHub Actions 自動リリース

候補 workflow を dispatch する前に、GitHub の最新公開 release version を読み戻し、その version が `scripts/check-updater-n-minus-one-compatibility.py` の `SHIPPED_FAMILY_CAPABILITIES` に明示登録され、`scripts/test-updater-n-minus-one-compatibility.py` に直前公開版から候補版への exact 26-entry inventory 回帰ケースがあることを確認する。checker/capability/case変更時はself-testを実行し、不変なら有効なPASSを再利用する。未登録・ケース欠落・有効PASSなし・失敗なら候補を作らず修正する。これは既知の前提を早く確認する手順であり、生成後の実物 `SHA256SUMS` に対する N-1 検証の代用にはならない。

1. version / changelog / release note の準備を protected PR で merge し、clean な `master == origin/master` と対象 commit SHA を確認する。
2. tag 作成前に、default branch の workflow だけを使って候補を生成する: `gh workflow run release-tagged.yml --ref master -f version=vX.Y.Z`。`workflow_dispatch` は `master` 以外を拒否し、候補モードでは release/tag を作成・更新しない。
3. manual run の `headSha` が手順1の対象 SHA と一致することを API で確認してから完了を待つ。`validated-release-bundle-vX.Y.Z-<headSha>` artifact を取得し、28 asset、26 checksum entry、署名、archive/sidecar notice、直前公開版との N-1 互換性、および全 build/test/clippy/audit job の warning を棚卸しして下記の警告停止規則を満たすことを確認する。run URL、head SHA、artifact ID/expiry、inventory/N-1結果を変更不能な Actions run と release 証跡へ記録する。
4. 候補がすべて成功し、対象 SHA が変わっていないことを再確認してから `vX.Y.Z` tag を同じ `master` commit に作成して push する。
5. `Release Tagged Build` workflow は最初に preflight として Linux / macOS / Windows native の `cargo test --locked` と `cargo clippy --locked --all-targets -- -D warnings`、および `cargo audit` を実行し、すべて成功した場合のみ release build へ進む。
6. preflight 成功後に Linux / Windows / macOS（x86_64, arm64）向け release build を実行する。
7. 各 job が生成した uploadable なアセットを集約・検証し、tag push の場合だけ、その tag の draft release を自動作成する。同一tagのreleaseが既に存在する場合は停止し、既存assetを上書きしない。
8. draft release には各 OS 向け universal 実行バイナリ、CLI 専用 `fw` standalone、既存配布 archive、sidecar 文書 (`*.README.txt`, `*.LICENSE.txt`, `*.THIRD_PARTY_NOTICES.txt`)、統合 `SHA256SUMS` と `SHA256SUMS.sig` が添付される。Windows の既存 universal archive は GUI 専用導線のため `fw.exe` を追加せず、CLI/TUI 利用者は同じ release の version 付き `fw-*-windows-x86_64.exe` standalone を別途取得する。`README.txt` は英語の案内を先頭に置き、その後に日本語の案内と`fw` standaloneの実行手順を続ける。remoteのversion付きsidecar assetは両variantで共有し、自己更新後のローカル文書はuniversalの通常名とCLIの`fw.` prefix付き名へ分離する。`SHA256SUMS` は artifact 集約後に再生成し、`SHA256SUMS.sig` は署名秘密鍵から導出した公開鍵、build時の公開鍵、署名検証鍵が一致する場合だけ生成する。`scripts/validate-release-bundle.sh` で期待28 asset、26 checksum entry、既存archiveのmember完全一致、archive/sidecarの `LICENSE.txt` / `THIRD_PARTY_NOTICES.txt` を検証する。macOS の `.app` bundle 自体およびその内部ファイル（`Info.plist` / `FlistWalker.icns` / `Contents/MacOS/FlistWalker` など）は添付対象外とする。
9. draft release の作成を確認したら、Codex で GitHub Release 本文を最終化する。
   - REST APIでdraft本文や公開状態を更新する場合、endpointは確認済みrelease IDへ固定し、payloadに対象の`tag_name`と検証済みsource SHAの`target_commitish`を明示する。省略した更新ではdraftが一時タグ名へ変わる場合があるため、更新後は`tag_name`、実annotated tag/source、本文、全assetのID/name/size/digestを再照合する。不一致があれば公開せず、原観測を保持して同じdraft IDへ正しいbindingを復元し、再検証する。
   - draft の API `browser_download_url` / `html_url` は `untagged-…` を含み、本文編集後に変わる場合がある。draft identity は release ID、`tag_name`、annotated tag の実source、および全assetのID/name/size/digestで確認する。本文のdownload linkには一時URLを転記せず、対象tagの固定 `releases/download/<tag>/<asset>` URLを使う。公開後は固定tagのrelease URLと全asset URL、Latest feed、実download/hash/署名/N-1を読み戻し、一時URLの許容を公開後の検証へ持ち越さない。
10. 当面の暫定運用として、macOS 向け配布物の notarization 確認は publish 前提条件にしない。notarization 環境が整うまでは、そのまま draft を本リリースへ publish してよい。
11. ただし publish 時は、GitHub Release 本文の `Security` または `Known issues` に macOS 配布物が未 notarized である旨を明記する。
12. 公開後に重大問題を検出した場合は `docs/RELEASE_INCIDENT_RUNBOOK.md` に従い、公開済みtag/assetを上書きせずに取得停止、警告、影響確認、patch releaseを行う。

### 候補の停止要因と GUI 失敗の記録

- 候補や GUI gate が失敗したら、実行 SHA、run/artifact、対象バイナリの SHA-256 と停止した gate を一つの現行判断記録に固定する。roadmap は状態とその記録へのリンク、work-item manifest は依存関係と進行状態を持つ。同じ判断文や証跡を複数の計画・snapshot に複製しない。reviewer が同じ checkout を参照できるときは、正確な ref・path・diff を指定する。
- native GUI の不一致は、既存の `GUI-TESTREPORT.template.md` の FAIL と dated addendum に、隔離 profile、使い捨て fixture の変更前後の内容・byte 数、操作、待機時間、画面結果、記録時刻、証跡パスを残す。クリック dispatch、request ID、worker 応答を観測できたかも分け、観測できない段階は `unknown` と書く。決定論的テストの PASS を native FAIL の解消とみなさず、通常経路で原因を示す証拠がないまま製品修正や判定目的の同条件再試行を始めない。原因切り分けのための再観測は、目的・観測方法・exact binary/session 承認を先に固定し、旧 FAIL を保持したまま別の dated addendum に結果を記録する。
- 別候補へ進むときは修正のprotected merge SHAと新SHA/runを対応付け、[証跡再利用条件](testplan/release-validation.md#evidence-reuse)でaffected gateだけを再評価する。旧GUI PASSは元identityのまま無影響範囲に再利用できる。既存のversion/scope限定deviationは差分と適用理由を記録する場合に限り維持し、別version・対象外の新defect・exact-run warningへ拡張しない。

### Release execution packet

- 実行開始時に `Preparation → Candidate → Native GUI → Tag/Tagged build → Draft review → Publish/readback → Closure PR` のgateを一つのpacketへ固定する。各gateは入力identity、必要証跡、停止条件、外部変更、完了readbackを1箇所だけに持ち、同じ判断を複数のplanへ複製しない。
- GUI開始前に変更影響によりrequired subflow/axisを選び、`docs/GUI-TESTPLAN.md` のexecution profileと選択範囲だけのprerequisite表を完成させる。利用不能なrequired条件のdeviation判断は1回に集約する。対象外residualの環境準備や承認を要求しない。
- candidateとtagged runは別identityなのでwarning dispositionを共有しない。各runではfull log完了後にactual warning emissionを重複数付きで一括分類し、[外部Action警告の判定](#external-action-warning-disposition)または [GitHub-hosted runner の Action archive 取得警告](#github-hosted-runner-の-action-archive-取得警告)に従う判断を1 runにつき1つにまとめる。両方に該当する場合は出所ごとの判定を分ける。checkout hint、test名、`-D warnings`引数などの文字列一致をwarning emissionへ数えない。
- residual addendumは選択済みの失敗/未実行axisだけを追加検証する。source/binary変更時は全変更と依存境界を照合し、affectedな証跡だけを無効化する。digest/signature/inventoryなど新artifact固有の確認は毎回実施する。
- 公開後はrelease URL、release/tag/source identity、本文、asset count/name/size/digestを直ちにread backし、versioned release recordと検証processの恒久修正を同じclosure PRへまとめる。release公開とclosure PR mergeを別の完了条件として追跡する。

### External Action Warning Disposition

ユーザーが承認したリポジトリ運用として、以下の条件をすべて満たす**軽微な外部Action由来の警告だけ**を、operatorが実行ごとに評価して例外扱いできる。最新版でも警告が残ること、workflowがgreenであること、またはdeprecationという名前だけでは条件を満たさない。これはリポジトリのrelease判定であり、プラットフォームの保存済みカスタム承認ルール、ツール実行の承認レビュー、認証・権限、required checkやbranch保護を変更しない。

1. 完了したrunの全build/test/clippy/audit/job logsとcheck annotationsを確認し、actual emissionの出所、step、warning code/message、重複数を記録する。製品/Rust/test/clippy/audit警告はこの外部Action例外の対象外とする。
2. 元の公式repositoryの最新stable release（draft/prereleaseを除く）と対象runtimeの対応条件を確認し、release tagを検証済みfull commit SHAへ解決する。確認時刻、release URL/version、SHA、Action runtime、runner要件と実runnerを記録する。公開日時だけで旧系列の保守releaseを選ばず、`main`、浮動tag、fork、未検証の新pinを最新版の証明に使わない。最新版がruntime非互換なら対応を完了するまで停止する。
3. そのSHA/runtime/関連inputsで実際に実行し、完了結果と完成配布物を確認する。既に最新版をpinした実runがある場合はその正確な実行を評価できる。更新が必要ならprotected PRで更新後のsource/runを使い、机上のversion比較や古いpinのPASSを実実行の代用にしない。
4. 下表で原因・呼び出し方・影響を根拠付きで分類する。必要な限定probeはowned fixture/一時領域で行い、元の失敗/警告を保存する。full Actionの無変更コード、実引数、stack/source経路、影響する境界を照合し、hosted観測と診断上の再現・推論を区別する。抜粋probeや同一bundle hashだけで発生元の不明を解除しない。
5. 必須gateと新artifact固有のinventory/digest/署名/archive/notice/N-1検証をすべて満たし、独立reviewで分類と例外の適用範囲を確認する。条件不足や未解決の重大/不明は例外にせず停止し、具体的な対策を記録する。

| 分類 | 判断根拠と動作 |
| --- | --- |
| 軽微 | 外部Actionの特定code/callsiteと引数・経路を説明でき、当該警告によるセキュリティ、完全性、機能への悪影響がないと根拠付きで確認できる。実実行と全必須gateが成功し、必要な診断/reviewも完了した場合だけ条件付き例外を記録できる。一般のwarning code全体をallowlistにしない。 |
| 重大 | セキュリティ上の問題・漏えい・脆弱性、完全性/機能の問題、署名/digest不一致、asset欠落/破損、runtime非互換、実行失敗など。最新版でも停止し、原因に応じた修正・更新・安全な代替を検証する。 |
| 不明 | 出所、呼び出し方、影響、安全性、最新版/互換性または必要な検証を確認できない。軽微と推定せず停止し、限定診断または不足gateを完了する。 |

判断はexact version/source/run/attemptに固定し、Action pinと最新版確認、全emission、分類、根拠・観測/推論の境界、配布物検証、独立review、operator、follow-up owner/再評価条件をrelease packetへ記録する。後続candidate/tagged runでは最新版・runtime・全警告・実物gateを改めて確認し、過去の診断はcode/input/影響境界の無変更を示せる範囲だけ根拠に使う。過去runの例外そのものは継承しない。新しいcallsite/message/影響や説明できない増加は再分類する。

warning抑制、`continue-on-error`、失敗の無視、digest/署名/N-1検証の弱化、warningが消えるまでの同条件再試行で判定を成立させてはならない。既存の監査例外は`docs/OSS_COMPLIANCE.md`の独立した条件に従う。

### GitHub-hosted runner の Action archive 取得警告

外部Action自身の警告とは別に、改変していない GitHub-hosted runner の標準 job setup が、immutable な full commit SHA で固定した Action archive を `https://codeload.github.com/...` の標準経路で取得するときに出した **transport timeout と対応する標準 retry backoff** の警告だけを、以下をすべて満たす場合に限り条件付きで扱える。runner の他の警告、未回復の失敗、出所・回復経路が不明な警告には適用しない。

1. exact version/source/run/attempt と runner version、job/step、初回と retry の同一の完全な `https://codeload.github.com/...` URL と full pin を固定する。全 log の生の warning emission を timeout と対応する backoff の組で確認し、時刻・件数・message を記録する。check annotation や集約 log に写った同じ emission は追加件数にしない。対応の取れない警告や別の警告は独立した停止判定に残す。
2. 同じ workflow attempt の同じ job setup 内で、runner の標準 retry が初回と同じ完全な `https://codeload.github.com/...` URL・同じ full pin の archive を取得し、その Action を実際に実行したことを確認する。別 URL・別 pin・別経路・fallback、別 attempt、失敗の無視は認めない。workflow 側から proxy、独自取得処理、URL 書き換えを使った場合は対象外とする。観測された runner version の公式実装を照合し、失敗した部分データを後続処理へ渡さないことと、成功した取得後にだけ展開・処理へ進むことを確認する。観測と実装からの推論を区別して記録する。
3. 説明のつかないセキュリティ・完全性・製品/CI/配布物の問題がなく、exact run の全必須 gate、現物 inventory/digest/署名/archive/notice/N-1 および選択された検証が成功し、新鮮な依存関係 audit に脆弱性・警告がない場合に限り、独立 reviewer がこの個別事例の出所・分類・適用範囲を確認した後で判定できる。証跡、分類・根拠、operator、独立 reviewer、再評価条件を Action 自身の警告とは別の exact-run 記録に残す。後続 candidate/tagged run は独立に評価する。
4. 警告を消す目的の再実行や抑制は認めない。この規則は適用前に停止した run を事後承認しない。保護された手順でこの規則を取り込んだ source に対して新しい候補を一度作成し、その exact run から評価する。


## Release 前チェック
- `rust/Cargo.toml` の `[package].version` が対象 release の `X.Y.Z` と一致していること。
- `rust/Cargo.lock` の `flist-walker` package version が同じ `X.Y.Z` へ更新済みであること。
- `CHANGELOG.md` の対象 version 節、git tag `vX.Y.Z`、release note の対象 version が一致していること。
- `THIRD_PARTY_NOTICES.txt` が現在の `Cargo.toml` / `Cargo.lock` の direct dependency と license families を反映していること。自己更新系依存（例: `ed25519-dalek`, `rand_core`, `sha2`, `ureq`, `semver`）の追加・更新時は同一変更で見直すこと。
- 自動更新を有効にする配布ビルドでは、`FLISTWALKER_UPDATE_PUBLIC_KEY_HEX` が build 時に設定されていること。
- `SHA256SUMS.sig` を生成する release 作業では、`FLISTWALKER_UPDATE_SIGNING_KEY_HEX` が package / draft release 作成時に設定されていること。
- signing stepで公開鍵secretが64桁hexであり、署名秘密鍵から導出した公開鍵および配布buildへ埋め込む公開鍵と一致すること。
- `scripts/validate-release-bundle.sh vX.Y.Z <bundle-dir>` が成功し、期待28 asset、26 checksum entry、既存archive不変、archive/sidecarのlicense/noticeが揃うこと。
- checker self-testとは別に、直前の公開release versionと生成済みcandidate `SHA256SUMS`を`check-updater-n-minus-one-compatibility.py`へ渡し、candidateがstrictに新しくmanifest互換であること。非増加version、非互換の例外・acknowledgementは禁止し、失敗時はrelease blockerとする。
- tag 作成前の manual candidate run が default branch の対象 SHA で成功し、validated bundle artifact と N-1 結果を確認済みであること。candidate mode の draft release 作成 job は `skipped` でなければならない。
- TC-193性能は [変更triggerと再利用条件](testplan/release-validation.md) に従う。CLI/startup/shared engine/build等の影響変更時に固定200-file fixture、5 warmup+25 sample、ratio≤0.70を満たし、無影響なら既存PASSを再利用する。新Windows assetのsubsystem/import検査は維持する。
- 同一tagのreleaseが存在しないこと。既存release/assetは更新、削除、上書きしないこと。
- release candidateの全warningを確認すること。[外部Action警告の判定](#external-action-warning-disposition)または [GitHub-hosted runner の Action archive 取得警告](#github-hosted-runner-の-action-archive-取得警告)のいずれか一方に該当し、その全条件を満たした場合に限り、別々の exact version/run 記録で扱う。重大・不明・条件未達、およびいずれの規則にも該当しない警告は停止条件とし、最新版/greenだけで解除しない。次の候補やtag workflowで独立に再判定する。
- tag workflowのLinux/macOS/Windows native preflightでlocked clippyがすべて実行され、OS条件付きunused/dead code warningがasset build前に失敗すること。
- Codex で release 前チェックを行うときは `skills/flistwalker-release-preflight/SKILL.md` を使う。
- CI の Linux / macOS / Windows native test、Windows GNU cross build、`cargo audit` が green であること。
- notarization 環境が未整備な当面の間は、macOS を publish 対象に含める場合でも notarization 完了を必須条件にしない。その代わり release note に未 notarized である旨を記載すること。

## Build / Release 環境変数の扱い
- macOS build入口 `scripts/build-rust-macos.sh` は `rust/rust-toolchain.toml` の固定版 `X.Y.Z` を明示して `rustup run <version> cargo` を実行する。target省略時も同じ選択を行い、環境の `stable` 指定へ切り替えない。固定版が不正、rustupまたは当該toolchainが未導入の場合はビルドを停止する。
- build/release secret:
  - `FLISTWALKER_UPDATE_SIGNING_KEY_HEX`
  - `FLISTWALKER_UPDATE_PUBLIC_KEY_HEX`
- build toolchain override:
  - `FLISTWALKER_WINDOWS_WINDRES`
  - `FLISTWALKER_WINDOWS_AR`
  - `FLISTWALKER_MACOS_SIGN_IDENTITY`
- 開発・手動試験用の update override 環境変数は release 手順の前提条件として扱わず、内部検証に限定する。公開向け release note や配布物の利用案内には記載しない。

## Signing Key Provisioning
- 初回導入または鍵ローテーション時は `cd rust && cargo run --quiet --bin generate_update_keypair` で `FLISTWALKER_UPDATE_SIGNING_KEY_HEX` と `FLISTWALKER_UPDATE_PUBLIC_KEY_HEX` を生成する。
- `FLISTWALKER_UPDATE_SIGNING_KEY_HEX` は GitHub Actions secret とローカルの安全な保管先にのみ置き、リポジトリへ保存しない。
- `FLISTWALKER_UPDATE_PUBLIC_KEY_HEX` は GitHub Actions secret と release build 環境へ設定し、配布ビルドへ埋め込む。

## SHA256SUMS 検証例
`SHA256SUMS.sig` はアプリ内部の更新検証に使う detached signature であり、一般ファイル操作で選んだ `.ps1` の既定動作とは無関係である。Windows の一般 `.ps1` は既定で直接実行せず、自己更新の内部 helper script のみ updater モジュールから起動する。

PowerShell:
```powershell
Get-FileHash -Algorithm SHA256 .\FlistWalker-0.2.0-windows-x86_64.exe
Get-FileHash -Algorithm SHA256 .\FlistWalker-0.2.0-windows-x86_64.zip
```

bash:
```bash
sha256sum -c SHA256SUMS
```

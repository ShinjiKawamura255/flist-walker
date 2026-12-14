---
name: flistwalker-release-preflight
description: FlistWalker の候補作成、tag、公開の前に、版数、差分別の検証、CI、配布物、署名、N-1 互換性と停止条件を確認する。
---

# FlistWalker Release Preflight

確認依頼では状態と不足証跡を報告する。[操作権限](../../docs/AI_DEVELOPMENT.md#authority-matrix)を守り、準備の編集、候補実行、tag 作成・push、draft 編集、公開は依頼された範囲に限る。各段階の必須条件が未確認または不合格ならそこで止める。

## 候補作成前

1. GitHub で最新公開版を読み戻し、対象の `vX.Y.Z` がそれより新しいこと、同名 tag・release がないことを確認する。既存なら状態と不一致を報告し、上書きしない。[Release 前チェック](../../docs/RELEASE.md#release-前チェック) に従い `rust/Cargo.toml` の package、`rust/Cargo.lock` の `flist-walker`、CHANGELOG の版と日付、tag、[リリース本文](../flistwalker-release-notes/SKILL.md)を 1 版分だけ照合する。
2. 直前公開 tag から対象 SHA までの `git log --oneline`、`git diff --name-only`、`git diff --stat` と `python3 scripts/validate_change.py --base <previous-public-tag> --plan` で全差分を分類する。対象 SHA で全選択 VM の条件を読み、[検証選択](../../docs/testplan/release-validation.md)に従い既存 packet に RUN / REUSE / NOT REQUIRED / DEVIATION、根拠と元証跡を残す。
3. [変更別の更新先](../../docs/INDEX.md#what-to-update)で仕様・実テストと必要な設計・追跡を確認する。[ID 順](../../docs/TESTPLAN.md#id-ordering)の例外や更新不要の理由を記録する。依存、配布、workflow、updater の変更は [OSS 手順](../../docs/OSS_COMPLIANCE.md)に沿って `THIRD_PARTY_NOTICES.txt` と配布経路を照合する。下記の公開範囲も確認する。
4. [候補作成手順](../../docs/RELEASE.md#github-actions-自動リリース)に従い、直前公開版の `SHIPPED_FAMILY_CAPABILITIES` 明示登録、候補への exact 26-entry 回帰ケース、有効な self-test PASS を確認する。checker、能力表、fixture、ケース変更時は再実行する。版数から能力を推測しない。
5. protected PR 反映後の clean な `master == origin/master` の SHA を固定する。現行 CI の必須チェック、coverage、Windows GNU cross build、選択した GUI・性能等を確認する。等価な成功済み検証は再利用条件に従う。GUI は各軸の元結果と identity を残し、native 失敗を headless 成功で上書きしない。[失敗記録](../../docs/RELEASE.md#候補の停止要因と-gui-失敗の記録)に従い日付、実物、操作、観測と未確認点を残す。

## tag 前と公開前

1. tag 前は default branch の manual candidate の `headSha` 一致、成功、draft job が `skipped` であることを確認する。公開前は同じ source の tagged run と draft を独立に確認する。以下の検証を各 run に適用する。
2. Linux / macOS / Windows native の `cargo test --locked`、`cargo clippy --locked --all-targets -- -D warnings` と `cargo audit` の成功を確認する。監査例外は OSS 手順の owner・期限・再評価条件に照合する。
3. 実物に `bash scripts/validate-release-bundle.sh vX.Y.Z <bundle-dir>` を実行し、28 assets、26 entries、archive 内容、sidecar、notice、digest、埋め込み鍵・署名鍵・検証鍵の対応と署名を検証する。最新公開版を再確認し、生成した manifest に次を実行する。版の非増加・非互換・実物未検証は例外なく停止する。

   `python3 scripts/check-updater-n-minus-one-compatibility.py --previous-version <latest-public-version> --candidate-version <candidate-version> --manifest <candidate-SHA256SUMS>`

4. 全 job のログと check annotations を確認する。警告は[外部 Action](../../docs/RELEASE.md#external-action-warning-disposition)または [hosted runner の取得警告](../../docs/RELEASE.md#github-hosted-runner-の-action-archive-取得警告)の該当規則の全条件・独立レビューを満たす場合だけ、version/source/run/attempt ごとに区別して記録する。重大・不明・未検証・対象外は具体策を示して停止する。例外の継承、抑制、警告を消す再試行は禁止。
5. [実行記録](../../docs/RELEASE.md#release-execution-packet)に SHA、run、artifact、各判定と残件を残す。全条件成立と SHA 不変を再確認してから承認済みの次の操作に進む。draft の ID・tag・source・全 asset、本文と notarization 表示を照合し、公開後は固定 URL、Latest、実 download、hash・署名・N-1 を公開手順どおり再検証する。

## 公開範囲の照合

リポジトリ直下で実行する。最初の検索は該当ゼロを確認し、同じ禁止名を公開本文と CLI/GUI help でも確認する。残りは OS・配布物・署名の一致と規範表の ID・順序を照合する。

```sh
rg -n 'FLISTWALKER_UPDATE_FEED_URL|FLISTWALKER_UPDATE_ALLOW_SAME_VERSION|FLISTWALKER_UPDATE_ALLOW_DOWNGRADE' README.md README-ja.md docs/RELEASE.md .github/release-template.md CHANGELOG.md
rg -n 'FlistWalker-|fw-|README|LICENSE|THIRD_PARTY_NOTICES|SHA256SUMS|app\.zip|tar\.gz|zip' docs/RELEASE.md .github/release-template.md .github/workflows/release-tagged.yml scripts/prepare-release.sh scripts/prepare-release-linux.sh scripts/prepare-release-macos.sh scripts/prepare-release.ps1
rg -n '\b(FR|NFR|CON|AC|SP|DES|TC)-[0-9]+[A-Z]?\b' docs/requirements docs/spec docs/design docs/testplan
rg -n '^\| TC-|^- TC-|^\| VM-|^## SP-' docs/testplan/test-cases.md docs/testplan/manual-regression-traceability.md docs/testplan/validation-matrix.md docs/spec/gui-behavior.md docs/spec/operations-release-config.md
```

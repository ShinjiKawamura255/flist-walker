---
name: flistwalker-release-notes
description: FlistWalker の CHANGELOG や GitHub Release 本文を作成・照合するときに使う。公開可否の判定は flistwalker-release-preflight が扱う。
---

# FlistWalker Release Notes

## 1 版分の変更を確定する

1. GitHub Releases で対象版の直前に公開された版と tag を確認する。`git describe --tags --abbrev=0` は候補の探索に限る。未公開 tag を起点にせず、公開履歴が未確認なら範囲を暫定と明記する。
2. `<end>` は準備中なら対象 HEAD の SHA、tag 作成後なら実際の対象 tag とする。`git log --oneline <previous-public-tag>..<end>` と `git diff --stat <previous-public-tag>..<end>` で全 commit を分類し、必要な差分を読む。各 commit がどの項目に対応するか、内部変更として省く理由があるかを確認する。同じ利用者影響はまとめる。
3. [CHANGELOG](../../CHANGELOG.md) の対象節と本文の版数・日付・変更分類・既知の問題を照合する。`[Unreleased]` の比較先を最新リリース tag から `HEAD` に合わせる。自動生成文や既存の比較リンクは必ず範囲と照合する。

## GitHub Release 本文

[現行テンプレート](../../.github/release-template.md) の全見出しを空の分類も含めて順に残す。`Summary` に版と公開日を示し、利用者への影響と必要な操作を 1 項目 1 行で書く。破壊的変更、非推奨、セキュリティ影響、既知の制約を該当欄に分ける。

- `Downloads` は公開前に実際の添付物と突き合わせる。各 OS の universal、CLI 専用 `fw` standalone、archive、sidecar、`SHA256SUMS` と `SHA256SUMS.sig` を区別する。リンクは `releases/download/<tag>/<asset>` に固定し、draft の一時 URL を転記しない。
- macOS が未 notarized なら `Security` または `Known issues` に明記する。v0.24.3 利用者の[手動更新手順](../../docs/RELEASE.md#v0243-からの回復手順)とテンプレートの検証例を維持する。開発用 override 名の混入を [preflight](../flistwalker-release-preflight/SKILL.md#公開範囲の照合) で確認する。

文案作成の依頼ではローカルの文案と範囲、未確認事項を返す。tag 操作、draft 編集、公開には各操作の明示依頼と [リリース手順](../../docs/RELEASE.md#github-actions-自動リリース) の確認が必要。

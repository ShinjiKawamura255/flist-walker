# Operations, Trade-offs, and Traceability

## Error handling / timeout / logging / metrics
- エラー戦略: ファイルアクセス失敗、実行失敗、正規表現不正を分類して表示。
- タイムアウト: 外部プロセス起動はブロッキング待機しない。
- ログ: 現状は標準出力/標準エラー中心。必要に応じて構造化ログへ拡張。
- ログ補足: worker-side supportability trace は `RUST_LOG` で opt-in し、canonical field (`flow`, `event`, `request_id`) を優先する。GUI/session/input diagnostics は `FLISTWALKER_WINDOW_TRACE=1` の file trace を使い分ける。
- メトリクス: 検索遅延(ms)と候補件数を測定対象とする。

## Migration / rollback
- 移行: Rust 本実装を正として機能追加する。
- ロールバック: 不安定な変更は小さな単位で revert し、仕様ID単位で影響範囲を判断する。
- updater staging は trust/bounds/cleanup を独立 rollback 単位とし、activation は `VerifiedUpdateBundle` 以降の transaction/recovery を別単位とする。
- updater runtime rollback は binary commit 前と restart 生成失敗で旧 bundle を hash 検証付きで復元する。binary commit 後の完全な新 bundleは維持し、ambiguous state は自動変更せず marker/backup を recovery 証跡として残す。
- Windows updater の atomic replacement は native `ReplaceFileW` を Rust helper process 内で直接呼び、外部 PowerShell process の terminal 表示・PATH 依存・process 起動失敗を transaction から除外する。

## Trade-offs
- GUI フレームワークは `egui/eframe` を採用し、クロスプラットフォーム性と開発速度を優先。
- 検索アルゴリズムは完全互換より操作体験優先で調整可能とするが、SP-003 の演算子契約は維持する。

## Traceability (excerpt)

Find each DES in the [contract map](../requirements/traceability.md). [Test cases](../testplan/test-cases.md) describe the verification intent and the relevant specification.

# Maintenance History Index

Historical records may have redacted public projections. See [Public Evidence Hygiene](../PUBLIC_EVIDENCE.md) and the [projection manifest](public-evidence-projections.json) before comparing byte digests.

This directory contains completed maintenance and closure records. These documents explain prior work and decisions; they are not current instructions or an active task queue.

| Record | Contents |
| --- | --- |
| [FileList キャッシュの並列処理と圧縮段数 2026-12-20](filelist-cache-blocks-2026-12-20.md) | 直列と並列の生成・読み込み時間とピーク RSS、LZ4 の一重〜四重、更新を止める条件 |
| [FileList の件数・サイズ上限と部分更新のメモリ 2026-12-20](filelist-capacity-2026-12-20.md) | 300 万〜1,000 万件、256 MiB〜1 GiB の作成・更新・再作成とピーク RSS、警告 10 万件までの保存・復元と表示 |
| [FileList 作成と Walker の受け渡しの計測 2026-12-17](filelist-create-performance-2026-12-17.md) | 10 万件の走査と保存、100 万件の本文生成とメモリ、キャッシュの相互読み込み、まとめて送信する場合の初回表示と取消 |
| [FileListCache と共有更新の運用点検 2026-12-17](filelist-cache-operations-2026-12-17.md) | 同時編集、上書き同意、取消、復旧、保存先障害の検証と検索性能 |
| [変更世代がない共有での FileListCache 製品計測 2026-12-17](filelist-share-verified-2026-12-17.md) | FWLIST07 の 10 万〜300 万件での検索時間、手編集後の再読、作成費用 |
| [変更世代のない共有での FileListCache 読み込み比較 2026-12-17](filelist-share-read-2026-12-17.md) | 原文を 1 回照合する試作、10 万〜300 万件の検索時間とメモリ、手編集と同時書き換えの検出限界 |
| [FileList 自動更新の並列化・製品計測 2026-12-17](filelist-parallel-refresh-2026-12-17.md) | 模擬遅延と実ファイルの比較、300 万件の保存・再確認、圧縮ブロック再利用 |
| [共有 FileList の自動更新の試作 2026-12-17](filelist-server-probe-2026-12-17.md) | 模擬遅延、並列走査、差分再利用、100万・300万件のメモリと見逃し条件 |
| [FileList 部分読み込みと日本語検索の製品コード比較 2026-12-17](filelist-selective-load-2026-12-17.md) | FWLIST04 と FWLIST06 の検索時間、読取量、作成コスト |
| [FileList の部分読み込み・日本語検索・差分更新の試作比較 2026-12-17](filelist-next-probe-2026-12-17.md) | 候補の分布と読取量、変更率ごとの走査時間、属性比較による見逃し |
| [FileList キャッシュの原文読み込み省略 2026-12-16](filelist-cache-io-2026-12-16.md) | 製品 CLI での原文アクセス、手編集の反映、3 方式の時間比較 |
| [FileList 読み込みから上位結果確定までの試作比較 2026-12-16](filelist-cache-probe-2026-12-16.md) | 適応型 LZ4、4 区間ビットマップ、共通接頭辞の差分符号化の測定と保留事項 |
| [Indexing v10 accepted calibration 2026-10-27](indexing-v10-accepted-2026-10-27/measurement-diagnosis.md) | Native-admitted preserved reference, explicit minimal GUI/dependency/tooling range, fixed3+2 originals/replays and reviewed interruption provenance; application-source CI/comparison remain separate |
| [TC-207 timing observations 2026-10-24](tc207-timing-2026-10-24/diagnosis.md) | Exact-source wall/CPU bounds, [native macOS scheduling traces](tc207-timing-2026-10-24/system-trace/README.md), [natural100ms reproduction](tc207-timing-2026-10-24/natural-reproduction/README.md), separate WSL evidence and unresolved historical causes |
| [Linux coverage diagnostic validation 2026-10-19](linux-coverage-rollout-2026-10-19/diagnostic-validation.md) | Source-bound native fault capture, all-platform CI, warning classification and unresolved original SIGSEGV |
| [WarmReclaim v9 source-bound measurements](warm-reclaim-v9-2026-10-18/measurement-diagnosis.md) | Deferred-refresh/test-isolation/schema repairs; native source admission and prospective3+2 whole sessions with original data, source-CLI replays and unchanged active policy |
| [WarmReclaim v8 reference/rejection](warm-reclaim-v8-2026-10-18/rejected-v8-session1.md) | Deferred allocation and fixture-isolation native repair; retained runtime-schema rejection and shared Rust/Python default guard |
| [Hosted indexing observations 2026-10-05](indexing-perf-hosted-2026-10-05.md) | Five exact-source sessions, strict hardware/image cohorts, all raw pairs, retained failures and observation-only limits |
| [Indexing contention comparison 2026-10-04](indexing-perf-expanded-2026-10-04.md) | Current45-cell guards and actual v27–v30 comparison, non-search regression evidence, preserved failures and calibration limits |
| [Indexing performance baseline 2026-10-03](indexing-perf-baseline-2026-10-03.md) | Frozen tag/current measurements, exact test adapters and eligibility limitations |
| [運用復旧性・構造レビュー 2026-10-01](resilience-structure-review-2026-10-01.md) | worker panicの終了診断、保存owner分割、recent機能の責務、障害・復旧マトリクスと検証範囲 |
| [アーキテクチャ残課題の補強 2026-09-21](architecture-residual-hardening-2026-09-21.md) | 型不正設定の保護、保存受付上限と失敗表示、active filterの分割処理、検証範囲 |
| [復旧性・仕様実装テスト整合レビュー 2026-09-21](resilience-contract-review-2026-09-21.md) | 保存失敗時のデータ保全、rollback検証、障害・契約マトリクスと検証範囲 |
| [CI Rollout History](ci-rollouts.md) | Completed trusted-policy rollouts, protected-route evidence, and historical CI timing measurements |
| [仕様整合・UX改善 2026-09-06](spec-ux-alignment-2026-09-06.md) | 検索・索引・GUI/TUIの修正と検証範囲 |
| [Task History 2026 Q2](tasks-2026-q2.md) | Completed program records and the 2026 Q2 maintenance snapshot |
| [Durable History](durable-history.md) | Chronological closure notes that remain useful for later maintenance |

For current project posture, use [CURRENT_STATUS.md](../CURRENT_STATUS.md). For release-specific records and evidence, use [releases/INDEX.md](../releases/INDEX.md).

- [Explicit stable Canary and controlled-rollout evidence (2026-11-10)](canary-stable-rollout-2026-11-10/README.md)

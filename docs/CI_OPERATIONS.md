# CI and Machine-PR Operations

FlistWalker は AI agent と dependency automation による機械 PR を標準の変更経路とする。人手の approving review は要求しないが、`master` への直接 push と admin bypass は許可しない。

## Merge contract

- すべての変更は PR にし、required check は `CI Gate` と `CI Policy Guardian` とする。
- required approving review は 0 件とする。PR を作成した agent は検証済みの head ごとに `gh pr merge --auto --rebase --delete-branch --match-head-commit <verified-head-sha>` 相当を1回だけ登録する。merge commit と squash merge は許可せず、`master` は linear history を維持する。
- `CI Gate` は change detection、CI policy、Windows/Linux と対象 PR の macOS test/build、Windows GNU test-channel artifact の Windows 上 headless sandbox self-update、clippy/coverage、および条件付き Cargo audit を集約する。heavy CIをskipできるのは、追加・変更（`A`/`M`）された全pathが`docs/**`、指定top-level文書、issue/release templateのallowlist内にある場合だけとする。rename/delete、unknown path、base SHA不明、diff失敗はheavy CI実行へfail closedする。GNU updater buildはnative matrixから独立させ、E2Eはそのproducerだけを待つ。GNU updater E2E は loopback feed、test-only key、使い捨て sentinel-owned sandbox に限定し、production release workflow/鍵へ混入させない。Cargo 関連変更で audit が skipped の場合は gate を失敗させ、非 Cargo 変更での skipped だけを正常とする。
- heavy PR は Linux の clippy/coverage に加えて Windows と macOS でlocked clippyを実行し、platform cfg固有warningをtag作成前にblockする。tag release preflightはLinux/macOS/Windows nativeの各jobでlocked test/clippyを再実行し、release policy checker/testはclippy stepを特定platformへ限定するconditionを拒否する。
- `Release Tagged Build` の manual candidate は default branch の明示versionだけを受理し、read-only jobでtag pushと同じnative preflight、audit、4 platform asset build、bundle/signature/inventory/N-1検証を実行してvalidated artifactを14日保持する。`contents: write`と`gh release create`はtag push専用jobだけに置き、manual runでは必ずskipする。これによりtag作成前に実物bundleを検証しつつ、candidate modeからreleaseを公開できないようにする。
- `CI Policy Guardian` は `pull_request_target` で default branch の trusted checker を checkoutし、PR head の workflow/pin/Dependabot policy blob だけを GitHub API から一時領域へ取得して data として検査する。PR head の checkout/実行、secret、cache、artifact、write permission は使用しない。
- `CI Policy` job は [公開情報検査](PUBLIC_EVIDENCE.md) を毎回実行する。PRのbase/head・master pushのbefore/headを完全なGit履歴から照合し、変更文書・検証記録と全新規コミットの著者/コミッターを検査する。文書限定の変更でも省略しない。違反値・ファイル名をCIの検査結果に出さない。push前にはローカルhookを有効にする。候補 branch 上で `scripts/tests/` の全 Python unit test を discovery 実行し、続けて repository contract を CLI として実行する。trusted checker は両コマンドを必須 token とし、CI policy test は片方でも削除された workflow を拒否する。
- workflow一式、Dependabot設定、toolchain定義、audit exception設定、checker本体とtest、ローカル macOS 検証スクリプトとそのテスト・公開情報検査とpre-push hook一式はfail-closedなtrusted policy setとし、通常PRではrunner世代、Rust/Cargo tool version、full-SHA Action pinだけを変更できる。構造変更やaccepted advisory変更は設定snapshot、独立agent review、一時的required-check変更、即時復元、protected-route再検証を一体で行う専用rolloutとする。
- ローカルの意味あるコミット境界・順序・message・author は rebase merge で保持する。GitHub が新しい commit SHA と committer metadata を生成することは許容する。
- feature branch は任意のタイミングで push してよい。履歴整理が必要な場合の force-with-lease は非保護 feature branch に限り、`master` の force push、branch deletion、直接 push、admin bypass で gate を回避してはならない。merge 済み remote feature branch は GitHub が自動削除する。
- ローカル変更は、clean な `master` で `git fetch origin --prune`、`git pull --ff-only origin master`、現在 branch が `master`、かつ `master == origin/master` を確認してから、最初の commit 前に feature branch を作成して開始する。この事前同期に失敗した場合は branch 作成も停止し、既存の分岐した `master` は別の明示的回復手順へ委ねる。auto-merge の実完了を確認した active task は [`skills/flistwalker-pr-lifecycle/SKILL.md`](../skills/flistwalker-pr-lifecycle/SKILL.md) に従い、clean worktree のみ `git fetch origin --prune`、`git switch master`、`git pull --ff-only origin master` を実行する。現在 branch が `master` で `master == origin/master` を再確認できた場合に限る。PR の head branch は通常、`master` に到達可能で他 worktree に使用されていない場合だけ `git branch -d` でローカルから削除する。GitHub rebase が SHA を書き換えて通常削除だけが拒否された場合に限り、PR 番号で再照会した `MERGED` / `mergedAt` / base `master` / exact head branch、一致した同期済み `master`、対象が `master` 以外、対象 branch を使用する worktree がないこと、`git rev-list --merges origin/master..refs/heads/<head-branch>` が空であること、`git log --cherry-pick --right-only --no-merges origin/master...refs/heads/<head-branch>` が空であることを全て確認してから、local branch に限り `git branch -D -- <head-branch>` を実行してよい。任意の確認コマンドの失敗または非空出力では同期・削除を行わず状態を報告する。`git reset --hard`、`master` への rebase/merge、remote branch の手動削除はこの後処理で使わない。
- Dependabot PR は CI 成功後に `.github/workflows/dependabot-auto-merge.yml` が同じ rebase auto-merge を1回だけ登録する。
- 失敗を再実行だけで消してはならない。runner/network/cache など外部一時障害と判断できる証跡がある場合に限り、run URL と判断を残して再実行する。

### macOS PR validation

変更検出で heavy CI が必要な場合、次の配置で `cargo test --locked`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo build --release --locked` を実行する。Linux と Windows は GitHub で検証する。

| 対象 | macOS の検証先 |
| --- | --- |
| 個人所有リポジトリで、PR 作成者と所有者のユーザー ID が一致し、head のリポジトリ ID も同じ | 自動マージ登録前にローカルの Apple Silicon Mac |
| Dependabot、外部 PR、所有者や head の情報が不明な PR | GitHub の番号付き macOS runner |
| `master` push | PR で検証済みのため再実行しない |

再実行者やブランチ名で検証先を変えない。既存の文書限定の省略条件、定期 canary、リリース候補とタグの全 OS 検証は維持する。

1. PR の作成者、head リポジトリと完全な head SHA を GitHub で確認する。信頼できる本人のコードだけをローカルで実行する。外部コードを開発機に自動転送しない。
2. 対象の Mac で、同じ SHA のクリーンな作業ツリーを用意する。別端末から依頼するときは共有済みのコミットを指定し、開発中の checkout を切り替えず、独立した作業ツリーを使う。検証担当は再委譲・編集・push・マージを行わない。
3. リポジトリ直下で `python3 -B scripts/verify_macos.py --head <full-sha>` を実行する。Rust の固定版と ARM64 host、実行前後の HEAD と作業ツリーを確認する。PR の検証欄には SHA、macOS と Rust の版、target、各結果を残し、端末名や個人のパスは載せない。
4. 開発担当が登録直前に PR head と成功した SHA を再照合する。未実行・失敗・不一致では自動マージを登録しない。登録済みのブランチを更新する場合は先に自動マージの解除を確認してから更新し、新しい head で再検証して登録する。

この確認は PR 作成者の責務であり、GitHub の `CI Gate` はローカル結果を判定しない。両 required check は引き続き必須とする。

[導入時の実機検証と保護設定の復元記録](history/ci-rollouts.md#owner-pr-macos-validation-2026-12-15)

### Linux coverage fault evidence

The Linux coverage entrypoint is `python3 ../scripts/linux_coverage_diagnostics.py -- cargo llvm-cov --locked --workspace --lcov --output-path target/llvm-cov/lcov.info --fail-under-lines 75`, from `rust/`. It runs the original coverage command once, with its original test parallelism and threshold. This is an observation path, not an automatic retry or a claim that the unresolved SIGSEGV has been repaired. Workflow/checker activation follows the controlled rollout below.

- Collection is restricted to an owned GitHub-hosted Linux x86_64 VM. It temporarily changes only the core pattern and core resource limit, restores both in `finally`, and reads them back. Ordinary local/self-hosted invocations fail before changing host settings. Hard VM loss/SIGKILL cannot guarantee restoration or artifacts; the VM is disposable.
- Before real coverage, native fixtures verify normal success, exit7, parent SIGSEGV, a pthread worker SIGSEGV with its leader waiting, a directly executed child SIGSEGV, and an intentional child SIGABRT. They require the expected signal, frame, process/child PID relation, worker-first and leader stacks, private-argument non-disclosure and complete stack result. Failed pretests block coverage and remain failures.
- The Cargo runner preserves argv and signals and records the first immutable binary identity. Direct `current_exe` children need no PID index: bounded ELF64LE x86_64 core parsing checks NT_FILE mappings and NT_AUXV AT_ENTRY against executable mappings and the recorded binary entry point. Original and private snapshot SHA256 identities must still match; changed/ambiguous identities are rejected.
- Every attempted core is independent. Unknown/corrupt/partial cores do not stop another core's analysis. The faulting thread is printed first, then other threads. Each result is atomically journaled to the public report before its raw core is removed; incomplete reports explicitly have `complete=false` and no successful exit. SIGINT/SIGTERM are deferred to bounded checkpoints, retain already emitted GDB records, and do not unwind restoration/readback. Known TC-165 child aborts are captured and cleaned even when coverage succeeds. SIGSEGV, unknown cores, incomplete stacks, budget failures or restoration errors cannot become PASS because the parent returned0. An original nonzero coverage status always takes precedence over diagnostic failures or later cancellation.
- The runner accepts up to 32 executable paths, 1 GiB per binary and 4 GiB in total. Cargo's test profile keeps full debug information for FlistWalker and line tables for dependencies to fit the instrumented tests within these limits. If registration fails before the first test, check the size of the instrumented executable against the per-binary limit. Only successfully registered executables appear in the report.
- Limits are 2 GiB per core, 8 core analyses per invocation, 900 seconds for collection/analysis, 90 seconds and 2 MiB output per GDB process, 256 threads and 48 frames per thread. Shutdown/restoration have separate bounded calls so cleanup still runs after that budget expires. GDB termination/reaping has a separate5second wait; if that also times out, `gdb_unreaped=true` keeps the emitted protocol as PARTIAL instead of discarding it. The disposable VM owns any remaining process cleanup. Raw core growth is monitored while coverage runs. Limits/truncation/missing stack pages are explicit PARTIAL/NOT RUN; full stack availability is not guaranteed when those bounds are exceeded. Partial fault stacks already emitted are retained after later extractor timeout/failure.
- The public artifact is only `flistwalker-linux-coverage/report.json` under `runner.temp`, retained14days. It includes kernel/image/CPU/tool/source identities, executable digests, original exits, per-core statuses and sanitized stacks. GDB headers, raw stderr, frame argument values, locals, environment dumps, private snapshots and raw cores are not uploaded. Private raw files are deleted after analysis on both success and failure.
- The artifact upload runs after every attempted coverage step, including failure. If coverage was skipped before invocation, the Actions step is NOT RUN and no stack is inferred. Missing attempted-run reports fail artifact publication. The existing LCOV artifact remains separate.

The trusted checker rejects removal/bypass of the collector, changes to the original command/threshold, nonblocking conditions, and uploads outside the exact report file. The collector, Cargo runner and GDB extractor are immutable trusted policy files: Guardian materializes their proposed blobs as data and compares bytes using the trusted-base checker, without executing proposed code. Otherwise a later PR could replace the wrapper to bypass the original coverage gate or expose raw output while leaving the workflow unchanged. Any future repository helper receiving their enforcement or output responsibility must join that same comparison boundary. Tool/source changes require the controlled activation, parser/failure-path and native Linux evidence; synthetic stack success and non-reproduction remain distinct from an actual product fault stack.

### Regression Guard: updater E2E variant completeness

- Scenario: updater E2EをUniversal単独からUniversal/Fwへ拡張した後もtrusted checkerが旧single-artifact pathと単一payload markerを要求し、新workflowを拒否する一方でfw側の欠落を検出できない。
- Expected Behavior: VM-009はUniversal/Fw両方のexact artifact path、別々のpayload marker、両variant定義、`-Variant`付きsandbox invocationのいずれか1つでも欠ければ失敗する。
- Non-goals: production release feedへの接続、test-channel keyのrelease workflowへの導入、同一sandboxのvariant間共有。
- Related Tests: `test_ci_contract_requires_both_windows_gnu_updater_variants_regression`。
- Notes for Future Changes: updater variantを追加または改名する場合はworkflow、trusted checker、各tokenのnegative testを同一変更で更新する。

### Regression Guard: locked cargo-audit source and explicit Rust selector

- Scenario: PR・定期・リリース監査で使う公開版cargo-auditのlockfileに、crates.ioで撤回された `pin-project-lite 0.2.17` が固定されている。暗黙のRust選択も警告につながり、行末を一度に消費するparserは同じ行の後続installを見落とす。
- 固定した RustSec コミットにも、取り下げ済みの `serde`、`serde_core`、`serde_derive` 1.0.229 が含まれる。3つの監査ジョブでは一時ディレクトリにそのコミットを取得し、Rust 1.97.1 の Cargo で `serde@1.0.229` を 1.0.230 に指定更新する。連動する2パッケージを含む3件の版とチェックサムだけが変わる。更新後の `Cargo.lock` 全体の SHA-256 が `706ae64be594c5e95979667dcf28b488fc1dfd3e659877682afb9b769ffa8d41` に一致しなければインストール前に停止する。
- `cargo install` は照合済みの作業用コピーの `./cargo-audit` を使う。製品の `rust/Cargo.lock` は変更しない。上流版の切替時は、補正が不要になったかを確認し、必要な場合も差分とハッシュを再検証する。
- Expected Behavior: 3つの監査jobは、明示したRust `1.97.1` で、下表のRustSecリポジトリと完全なcommit SHAを指定し `--locked` でインストールしてから `rust/` で `cargo audit` を実行する。checkerは別source、欠落・重複したpin、既定外のjob条件、条件付きstep、失敗を握りつぶすcommandを拒否する。Cargo toolの同一行の各installを独立に検査し、`;` / `&&` / `|` とtoolの順序で判定が変わらない。
- Non-goals: auditのskip、warning filter、Actionのvendor patch、branch protectionの恒久的変更、release warning例外の一般化。
- Related Tests: `test_audit_workflows_require_the_locked_upstream_install_and_audit`, `test_install_tool_pins_cover_explicit_rust_selector`, `test_install_tool_pins_inspect_each_adjacent_command`。
- Notes for Future Changes: 修正を含む正式版が利用可能になったら、その配布lockfileとインストールログを確認して3経路とcheckerを揃える。上流リポジトリ・revisionの変更や公開版への移行はcontrolled trusted-policy rolloutと復元後のprotected proofで検証する。

### Regression Guard: fail-closed documentation skip and updater DAG

- Scenario: docs-only変更でも全platform release buildとupdater E2Eが約18-19分走る一方、単純なRust path denylistへ置き換えるとunknown/rename/deleteを誤ってskipできる。またE2EがGNU artifactだけを使うのにnative matrix全体を待つとcritical pathが直列化する。
- Expected Behavior: 通常のallowlisted documentation `A`/`M`だけはnative matrix、GNU producer/E2E、clippy/coverageをすべてskipし、`CI Gate`が全jobの`skipped`を確認する。それ以外は全jobの`success`を要求する。GNU E2Eは`windows-gnu-updater-build`だけをartifact producerとして待つ。
- Non-goals: platform test、coverage threshold、Cargo audit、Universal/Fw E2Eの削除、unknown pathの推測skip、hosted queue時間の保証。
- Related Tests: `test_heavy_ci_change_classification_regression`, `test_heavy_ci_result_truth_table_regression`, `test_ci_contract_requires_fail_closed_heavy_ci_skip_regression`, `test_ci_contract_requires_both_windows_gnu_updater_variants_regression`。updater N-1 checkerは、Guardianで不変化された`test_required_policy_regression_executes_updater_checker_golden_contract`が通常PRの`CI Policy`内で候補checkerを直接実行して保護する。
- Notes for Future Changes: allowlist拡張はpathの実行可能性を確認し、classificationとjob-result truth tableのnegative testを同一変更で追加する。workflow/checker/testの構造変更は[Controlled trusted-policy rollout](#controlled-trusted-policy-rollout)を使う。

### Regression Guard: repository tooling coverage

- Scenario: required CI が immutable policy test だけを明示実行し、worktree preflight、repository contract、validation routing の unit regression がローカル検証にしか現れない。
- Expected Behavior: `CI Policy` job は `python -m unittest discover -s scripts/tests` と `python scripts/check_repo_contract.py` を実行し、trusted checker/test はどちらか一方の command 削除も拒否する。
- Non-goals: Rust test matrix、coverage threshold、Guardian の trusted-base / read-only 境界、repository contract の責務内容の変更。
- Related Tests: `test_ci_contract_requires_repository_tooling_suite_regression` と discovery 配下の全 test。
- Notes for Future Changes: test layout または canonical entrypoint を変更する場合は workflow、checker、negative test、VM-009 を同一 controlled rollout で更新する。

### Timing baseline and hosted acceptance (2026-08-25)

[Historical evidence](history/ci-rollouts.md#timing-baseline-and-hosted-acceptance-2026-08-25).

## Version-addressed required environment

| Surface | Required value |
| --- | --- |
| Rust | `1.97.1` |
| Linux runner generation | `ubuntu-24.04` |
| Windows runner generation | `windows-2025-vs2026` |
| macOS arm64 runner generation | `macos-26` |
| macOS x64 release runner generation | `macos-26-intel` |
| cargo-audit | [RustSec `8fd04ff6ab0f95e3be8e30d819e54051d889da24`](https://github.com/rustsec/rustsec/commit/8fd04ff6ab0f95e3be8e30d819e54051d889da24) (`0.24.0` 開発版、`--locked`) |
| cargo-llvm-cov | `0.8.7` |

GitHub-hosted runner の番号付き label は runner 世代を固定するが、image 内の OS package までは immutable にしない。各 job は `ImageOS` と `ImageVersion` を step summary に残す。Actions は full commit SHA で固定し、cache は Cargo download data に限定して tool binary と `rust/target` を共有しない。

## Security and latest-version signals

- `Install cargo-audit` の警告は、ツール自身の上流ロックファイルとレジストリを照合して分類する。後続の `Run cargo audit` は FlistWalker の `rust/Cargo.lock` を検査する。監査ツールの更新を確認するときは、同じ実行のインストールログと監査結果を確認し、実行URLと対象コミットをPRに記録する。
- Cargo 関連 path は任意階層の `Cargo.toml` / `Cargo.lock`、`rust/.cargo/audit.toml`、required/security audit workflow、CI policy checker/test とする。該当 PR は required gate 内で `cargo audit` を実行する。
- scheduled security audit は毎日実行し、後日公開された advisory も検知する。default branch の失敗時だけ dedicated issue を同じ run で作成または更新し、agent は 24 時間以内に原因を分類する。default branch の後続 run が成功した場合は、完全一致タイトルかつ `github-actions` bot 所有の open issue だけを recovery run URL 付きで自動 close する。
- latest canary は週次で `ubuntu-latest` / `windows-latest` / `macos-latest` と Rust stable を検証する。test / clippy は `cargo +stable` を明示し、`rust/rust-toolchain.toml` の通常 CI pin が latest 検証を置き換えないようにする。default branch の失敗時だけ dedicated issue を同じ run で作成または更新し、agent は 7 日以内に原因を分類する。default branch の後続 run が成功した場合は security audit と同じ bot 所有・完全一致タイトル条件で dedicated issue を自動 close する。
- canary と scheduled audit は branch protection の required check に追加しない。前者は将来互換性、後者は時間経過で変化する security intelligence を観測する。

## Stateful endurance signal

- `.github/workflows/stateful-endurance.yml` は水曜 19:00 UTC の週次実行と手動 dispatch で、拡張 deterministic corpus と実 worker soak を実行する。通常 PR は `CI Cross Platform` 内の短い fixed/seeded profile を gate とし、この workflow は required check に追加しない。
- 週次既定値は deterministic `base_seed=0x18400000`、`seed_count=1000`、`steps=1000`、実 worker soak `1200` 秒とする。手動 dispatch では seed count 10,000、steps 100,000、soak 1,800 秒の安全上限内で上書きできる。
- deterministic 失敗は log の seed と replay command を使って `FLISTWALKER_ENDURANCE_SEED=<seed> cargo test --locked stateful_endurance_replay --lib -- --ignored --nocapture` で再現する。artifact `stateful-endurance-<run_id>` は deterministic / real-worker log を 14 日保持する。
- real-worker profile は runner の temporary root だけを使用し、外部 action、updater、network endpoint を呼ばない。失敗時は artifact と runner image を確認し、product regression、hosted image drift、resource exhaustion、external transient に分類して 7 日以内に追跡する。
- workflow/checker は Guardian の immutable trusted policy set に属する。新設または構造変更の merge は通常 PR の Guardian 失敗を期待値とし、設定 snapshot、独立 review、exact head の `CI Gate` 成功、競合 PR と base/head 不変、一時的 required-check 変更、merge 直後の完全復元/read-back、通常保護経路の後続 PR を一体で実施する。
- TC-185 は既存 heavy weekly perf command の一部として、exactly 1,000,000 candidates、selective/dense の2 shape x 7 samples、nearest-rank p50/p95/p99、4 RSS phaseを stable `tc_185` labelで出力する。RSSは allocator/host差を観測する baselineであり、十分なhosted履歴が蓄積するまで閾値違反として扱わない。

### First hosted proof and scale baseline (2026-08-20)

[Historical evidence](history/ci-rollouts.md#first-hosted-proof-and-scale-baseline-2026-08-20).

## Indexing contention observations

`Heavy Weekly Perf Regression` retains its four standalone indexer/search commands and runs the maintained indexing collector in three independent `ubuntu-24.04` jobs on the same weekly schedule. Manual dispatch defaults to the legacy checks; explicitly set `indexing_calibration=true` to select the three indexing jobs. Each group uses fixed100,000 entries and runtime defaults, with21 paired samples for `f1`/`matched` and7 for `stable`: `f1` contains eight indexing/filter cells, `matched` three search/filter cells, and `stable` six Active-search/Warm-index cells. The [measurement contract](testplan/indexing-contention.md#maintained-collector) owns their work, overlap, source and cleanup admission.

Collection failures fail the job; matrix failures do not cancel sibling groups. Each job allows90 minutes, with30-minute build and45-minute measurement resource bounds shared across the reference/candidate/reference legs. Always-uploaded `indexing-contention-<run_id>-<attempt>-<group>` artifacts retain raw/build/discovery logs, receipts and successful summaries for14days; release binaries and fixture trees are excluded. A canceled or incomplete run cannot supply accepted calibration evidence, even if a partial artifact exists.

The v10 comparator pins [native-admitted preserved referencefcdea8ee](history/indexing-v10-accepted-2026-10-27/native-reference.md). The full tracked harness inventory must match before the first build and again at final triplet admission. Review of [five fresh source-bound null sessions](history/indexing-v10-accepted-2026-10-27/measurement-diagnosis.md) accepted source597a7d4, all15 original normal-CLI replays and8190 rows without retry/refit or changed limits. Three exploratory passes/freeze preceded two held-outs. Both local process-loss recoveries kept the original source/slots/policy/deadline and are explicit post-outcome control provenance; duplicate restorations are not new samples. The healthy reference retains only enumerated test/tooling/lock changes and the separately approved minimal upstream pixel-padding exception; current master is not substituted as the baseline. Application-source native/required CI, actual current-product RCR, protected merge and master execution have separate exact identities. Validation-only reference/null drafts never merge; adopting their restored product trees would be a rollback. This algorithm/coordination gate does not certify production process startup/IPC costs.

The historical v9 comparator pins [native-validated reference6edfb599](history/warm-reclaim-v9-2026-10-18/native-reference.md). It retains reclaim-aware allocation and corrects exact runtime-default admission for existing `theme` and `restore_queries_enabled` fields, with a shared Rust-serialization/Python witness guard. Exact collector-source native CI and a fresh prospective three-exploratory/two-held-out campaign passed on actual source63fc68aa, with full Rust null equality and original normal source-CLI/raw/physical/resource evidence in the [retained v9 source-bound five-session evidence](history/warm-reclaim-v9-2026-10-18/measurement-diagnosis.md). Overall review, latest-head protected checks and merge remain separate PR gates. The [v8 session1 rejection](history/warm-reclaim-v8-2026-10-18/rejected-v8-session1.md) remains source-bound and supplies no new calibration. Previous v7 calibration remains historical. Numeric policy, active enforcement, samples, oracles, overlap and resource limits are unchanged.

The hosted default enforces the sustained median gate. The maintained harness retains v7 measured-input admission: it waits for the actual owned indexing checkpoint to reach the previous raw admitted checkpoint before each subsequent full stable-edit input. Existing percentage thresholds and preceding owned full-query evaluation remain conjunctive. A normal frame continues on denial, so waiting counts in measured time; actual count/time are never clamped or rewritten. The [rejected active v6 run](history/indexing-speed-gate-2026-10-05/active-v6-rejected-input-chronology/measurement-diagnosis.md) remains failed. The historical v7 scheduling change pinned actual native-validated reference `9640bef9884525ea641087d09122541877f40f29` with [source/native equivalence](history/indexing-speed-gate-2026-10-05/owned-progress-v7-native-reference/reference-equivalence.json). Exact collector CI and the [default-enforced prospective v7 five sessions](history/indexing-speed-gate-2026-10-05/sustained-v7-accepted/measurement-diagnosis.md) passed on source `212cd502c19b6bc36e02c7b04d2000beaeb7e31d`. All five whole workflows, 15 normal source-CLI replays and original data were independently accepted without source/policy refit. These same enforced executions supply corrected published active proof. The accepted v6 campaign remains historical. Overall review, protected merge and actual rebase-merged master execution retain separate PR/run identities.

The [normal-test native rejection](history/indexing-speed-gate-2026-10-05/normal-v7-native-rejected/measurement-diagnosis.md) preserves the failed final source separately from accepted212 measurements. Normal readiness/leaf-only repairs may reuse that historical fixed-policy calibration only with independently verified unchanged measured WORK_FILES/reachable code/build defaults. New candidate native CI and a fresh ordinary active full17 comparison remain mandatory; its actual source and false Rust-null flag are retained. A change to measured work requires a new reference/pin/source CI/prospective five. No old null controller or successful subset substitutes for new-source admission.

A later [TC207 native rejection](history/indexing-speed-gate-2026-10-05/tc207-native-rejected/measurement-diagnosis.md) is separately retained. Added cfg(test) readonly scalar observations preserve the failing single-close contract and do not establish causal repair. Any new normal/test-façade source differences must be independently proven outside measured/release work and explicitly covered by the candidate controller/source BEFORE; the earlier three-file scope is not transferable. Exact source native success and a new ordinary active comparison remain required.

The previous v6 source used the following retained calibration. The [accepted five-session calibration](history/indexing-speed-gate-2026-10-05/sustained-v6-accepted/measurement-diagnosis.md) retained inactive original receipts (`timing_gate=null`); those originals are not relabelled after activation. Each candidate is bracketed by fresh measurements of fixed healthy reference `ce2e9a54b6d448170cf692a54f06d66c4a3c958e`; measured reference source and actual executing collector/workflow identities remain distinct. [TC-233](testplan/indexing-contention.md#same-job-reference-comparison-tooling-tc-233) owns RCR order, all21/7 samples, flat original evidence and shared1800/2700/5400s budgets. Source/work/request/overlap/oracle/physical/process/fixture admission stays enforced. The sustained policy requires68 candidate medians<=1.50 times the slower reference median and symmetric reference-median drift<=1.25. All68 maxima, tail ratios and maximum drift remain diagnostic; they do not change timing acceptance or provide an isolated-delay SLO. Reports strictly partition68 enforced decisions and68 diagnostics (136 observations). Retain all original rejected7-pair,21-pair,v3/v4 campaigns under [their source contracts](history/indexing-speed-gate-2026-10-05.md); no successful subset or old outcome calibrates the new policy. [Reference equivalence](history/indexing-speed-gate-2026-10-05/sustained-native-diagnostic-reference-equivalence.json) binds the reviewed cfg(test) repairs and diagnostic observations to actual successful native CI. The test writer now stores bounded phase observations on its normal path; the new RCR roles share those exact inputs. Production semantics and Cargo/build settings remain unchanged, but full test-program or original-AFDD binary equivalence is not claimed. Earlier native/E2E failure causes remain unknown. The accepted prospective3-exploratory/2-held-out campaign followed exact-source whole CI success, froze allfirst3wholePASS before the pre-reserved heldouts, passed all5 and replayed every original group with its source CLI. Default activation adds unmocked numeric-failure, normal-pass and isolated-MAX diagnostic controls; exact published active execution remains a separate evidence axis. Never pool different sources/images/settings or call MAX diagnostics mandatoryPASS. Candidate-branch and rebase-merged sources keep actual identities. Numeric enforcement is the hosted default; no p95 or false-positive guarantee is inferred. Published collector and rebase-merged master proofs retain their actual source identities.

### Maintainer procedure

1. Resolve the exact workflow run/head/event/attempt and each matrix job; distinguish whole workflow success from valid sibling data in a failed workflow. Preserve artifacts before their14day expiry.
2. Download one group artifact to a fresh directory: `gh run download <run-id> --name indexing-contention-<run-id>-<attempt>-<group> --dir <new-directory>`. Validate it with `python3 scripts/indexing_perf.py validate --group <group> <new-directory>`. Keep raw/receipt/build/discovery together; no successful summary can replace missing or rejected raw data.
3. Classify failure as build/tool/image, incomplete process/cleanup receipt, work/request/overlap/oracle admission, or a timing observation. Retain invalid/canceled/partial evidence and identify the first failed condition. Do not accept partial work as faster throughput, suppress a failure, or repeat an unchanged product/admission failure.
4. Compare phases within an admitted identical source/hardware/image/settings cohort with `python3 scripts/indexing_perf.py summarize-runs --group <group> --output <new-summary.json> <run-directories...>`. Retain AA variability, AB cost, all21 f1/matched pairs or7 stable pairs and producer/index/result/stall phases. Different cohort/source identities remain separate; candidate observations cannot be relabeled after rebase.
5. The [initial hosted record](history/indexing-perf-hosted-2026-10-05.md) remains diagnostic under its original source contract. The [accepted sustained calibration](history/indexing-speed-gate-2026-10-05/sustained-v6-accepted/measurement-diagnosis.md) supports the fixed median gate. Preserve every source/work/physical guard and standalone command; new case ceilings or protection-scope changes require separate specification and prospective evidence.

For an approved diagnostic collection, dispatch `gh workflow run perf-regression.yml --ref master -f indexing_calibration=true`, record the returned exact run/head and await its whole result before another dispatch. Default manual inputs continue to select the standalone checks. A collected rebase-merged/master source has its own identity and is not pooled with pre-merge sessions. Weekly operation and failure handling belong to this document; point-in-time values belong to the retained history record.

Workflow/checker structure is immutable trusted policy. Prepare candidate validation and manually dispatched baseline evidence before activation; merge through the controlled rollout below with exact approval, full settings snapshot/restoration, independent watchdog and protected proof. Ordinary collector source changes do not change a required check or authorize that rollout.

## Pin update triggers and promotion

次のいずれかで pin 更新を検討する。

1. latest canary が失敗し、現行 pin と latest の互換差が判明した。
2. latest canary が 2 回連続成功し、通常の追随更新時期になった。
3. Rust、runner image、Action、CI tool の security notice、EOL、deprecation deadline が公開された。
4. dependency の MSRV または build requirement が現行 Rust/runnerを上回った。
5. hosted runner image version の更新後に required CI の挙動差が観測された。

通常の追随更新は 2 回連続の scheduled canary 成功を必要とする。security/EOL/deprecation の期限対応はこの待機を省略できるが、いずれも candidate PR で CI policy test、`CI Policy Guardian`、`CI Gate` を通してから pin を変更する。runner/action/tool の更新と製品依存更新は、原因とrollback単位を分離できる限り別 PR にする。

## Failure handling and rollback

- `CI Gate` / `CI Policy Guardian` failure は最小の failed job とログを特定し、product regression、policy violation、security advisory、hosted image drift、external transient に分類する。
- monitor issue の自動 close は workflow 本体の成功にだけ連動させる。別タイトル、利用者作成 issue、失敗継続中の issue は close せず、復旧確認後も open のままなら workflow の exact-title / bot-owner query と `issues: write` permission を確認する。
- version promotion が失敗した場合は candidate PR を閉じ、required pin を維持する。既に merge 済みなら、直前の version table と full action SHA へ戻す revert PR を作る。
- branch protection 変更前は repository 設定と protection 全体を取得し、変更後は merge method、linear history、feature branch自動削除、PR requirement、approval count、required context/source、force-push/deletion、auto-merge、および非対象フィールドを read back する。
- repository policy の rollout record は [CI rollout history](history/ci-rollouts.md) へ残す。record には変更前後の要点、protection/ruleset identifier、旧 auto-merge 値、復元方法、protected auto-merge PR を含める。
- trusted policy の構造変更を戻す場合も、reverse head の独立レビュー、`CI Gate` 成功、競合PRなし、base/head不変を確認する。`CI Policy Guardian` をrequiredから一時的に外してrevert PRをrebase mergeし、直ちにGuardianと変更前のrepository/protection payloadを復元して全項目をread backする。

## Controlled trusted-policy rollout

trusted policy の構造変更では、明示承認、設定 snapshot、独立 final review、exact-head `CI Gate` 成功、競合なし、base/head 不変、一時的 required-check 変更、rebase merge、即時復元/read-back、通常保護経路の proof PR を省略しない。実行条件、control と watchdog、完全復元、2 commit 以上の proof の証跡要件は [VM-009](testplan/validation/vm-009.md#immutable-policy-rollout-evidence) に従う。

現在の手順と制約はこの文書が所有する。過去の snapshot、PR/run、commit 対応、所要時間は [CI rollout history](history/ci-rollouts.md) に記録する。過去の実施記録を現在の承認や現在 HEAD の検証結果として扱わない。

### CI Policy Guardian の Actions イベントポリシー

GitHub の公開リポジトリ向け既定ポリシーで `pull_request_target` がブロックされるため、このリポジトリの Actions ポリシーは `.github/workflows/ci-policy-guardian.yml` に限って同イベントを許可する。Guardian は `master` の信頼済みチェッカーを読み取り専用で実行し、PR 側からは許可リスト上のファイルをデータとして取得する。ポリシーの適用と保護経路の確認は [2026-12-04 の復旧記録](history/ci-rollouts.md#actions-event-policy-for-ci-policy-guardian-2026-12-04) を参照する。

## Repository policy rollout record (2026-07-28)

[Historical evidence](history/ci-rollouts.md#repository-policy-rollout-record-2026-07-28).

## Guardian controlled rollout record (2026-07-28)

[Historical evidence](history/ci-rollouts.md#guardian-controlled-rollout-record-2026-07-28).

## Rebase-only rollout record (2026-07-28)

[Historical evidence](history/ci-rollouts.md#rebase-only-rollout-record-2026-07-28).

## Scheduled monitor recovery rollout record (2026-08-19)

[Historical evidence](history/ci-rollouts.md#scheduled-monitor-recovery-rollout-record-2026-08-19).

## Stateful endurance Guardian rollout record (2026-08-20)

[Historical evidence](history/ci-rollouts.md#stateful-endurance-guardian-rollout-record-2026-08-20).

## Windows GNU updater E2E Guardian rollout record (2026-08-22)

[Historical evidence](history/ci-rollouts.md#windows-gnu-updater-e2e-guardian-rollout-record-2026-08-22).

## Updater and UI hardening Guardian rollout record (2026-08-25)

[Historical evidence](history/ci-rollouts.md#updater-and-ui-hardening-guardian-rollout-record-2026-08-25).

## Updater checksum and CI timing Guardian rollout record (2026-08-26)

[Historical evidence](history/ci-rollouts.md#updater-checksum-and-ci-timing-guardian-rollout-record-2026-08-26).

## Native release warning gate Guardian rollout record (2026-08-26)

[Historical evidence](history/ci-rollouts.md#native-release-warning-gate-guardian-rollout-record-2026-08-26).

## Post-release review Guardian rollout record (2026-08-26)

[Historical evidence](history/ci-rollouts.md#post-release-review-guardian-rollout-record-2026-08-26).

## Pre-tag release candidate Guardian rollout record (2026-09-04)

[Historical evidence](history/ci-rollouts.md#pre-tag-release-candidate-guardian-rollout-record-2026-09-04).

## Repository tooling coverage Guardian rollout record (2026-09-17)

[Historical evidence](history/ci-rollouts.md#repository-tooling-coverage-guardian-rollout-record-2026-09-17).

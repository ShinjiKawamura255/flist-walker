# Public Evidence Hygiene

## Boundary

The repository is public. Verification results belong here only in the smallest useful form. A Git commit, PR, issue, Actions upload, release note, and attachment are all publication surfaces. A later deletion from the current tree does not remove an earlier Git object, a PR diff, or a downloaded copy.

Keep test result, source SHA, OS/target, dependency and toolchain identity, fixture identity, assertions, observed metrics and the exact run URL. Distinguish failed, not run and passed observations. Do not change results to hide a failure.

- Replace machine names with stable environment roles, such as `macos-lab`, `windows-lab` or `linux-lab`. Do not publish a hostname, account name, home directory, live IP, actual file names from user data, email, credential, invitation, or environment dump.
- Prefer relative paths and explicitly synthetic fixture names; use `/Users/local-user` or `C:\Users\local-user` only when a platform-specific absolute path is necessary to explain behavior. Use `redacted@example.invalid` only when a placeholder address is necessary.
- Store a selected CI result (run ID, commit, job, result, metrics) instead of copying entire provider JSON, diagnostic logs or archives. Keep original raw material private or local outside Git. Do not add opaque captures, executable dumps or unreviewed screenshots. If a screenshot is required by a nonrepository handoff, inspect the entire image and metadata before sharing.
- Do not add credentials or private deny lists to the public checker, tests, documentation or PR. Use synthetic inputs in regression tests.
- Verify Git author/committer metadata before publishing a new commit. Use the intended verified GitHub noreply identity where appropriate; changing global Git configuration, published history, or GitHub profile settings is separate authority.

## Local pre-publication check

Before committing or pushing an evidence change, run from the owned task checkout:

```sh
python3 scripts/check_public_evidence.py --base origin/master --check-commits
```

For a particular attachment or draft represented by a local file, use `--paths` with its path inside the checkout. For an audit, use `--all-evidence`. Supply a private literal deny list outside Git with `--deny-file` when relevant; this is valuable for machines and names not recognizable by generic patterns. The tool checks the local hostname, common private home paths, email, IPv4 private ranges, obvious credential patterns, structured host fields, and inspectable gzip/tar/ZIP contents with a size and nesting limit. An opaque binary or unreadable member is not a pass. Review any false positives against the actual source; do not weaken a rule just to hide an actual identifier.

Inspect staged changes and the intended commit identity before committing (for example, check the effective author and committer with Git). The base comparison inspects worktree files, changed index blobs, and each introduced commit (including earlier commits later corrected), plus evidence path names. Re-run with the added commits before pushing; a later redaction does not make a leaking intermediate commit safe to publish. Inspect any PR/issue/release text or attachments independently. The script cannot identify every personal fact, secret format, visual disclosure, or external CI log. The same check is part of the blocking CI Policy job for pull requests and master pushes. It inspects the exact event base-to-head commit range (not a synthetic PR merge commit and not just the final file state). CI Gate requires that job to succeed even for documentation-only changes. CI Policy Guardian protects the workflow, scanner, hook and their tests from unreviewed structural changes. The CI report omits paths and matching values; it shows rule categories and commit identities. A CI failure cannot undo a public push, so continue to check locally first.

## Install the local pre-push hook

The checked-in hook checks each ref object supplied by Git, including intermediate commits, commit author/committer addresses, annotated tag metadata and recognizable private ref names, against the local tracking ref for origin/master. It does not scan unrelated dirty worktree changes; the earlier manual check still covers staged and unstaged content. Install in each owned checkout after confirming both the existing hooks directory and the configured hooks path are not in use. Do not overwrite a hook or a custom hook configuration.

```sh
git config --get core.hooksPath
git rev-parse --git-path hooks/pre-push
git ls-files --stage .githooks/pre-push
# Only when the effective hooks path and existing hook are not in use:
git config --local core.hooksPath .githooks
git config --get core.hooksPath
```

The first command returning no value is normal in an unconfigured checkout; it checks the effective configuration, including inherited values. Inspect the path reported by the second command for an existing pre-push hook, and confirm the versioned hook is present with Git index mode 100755. If any custom hook or path is configured, preserve it and integrate the scanner explicitly instead. After activation the final command should report .githooks. These checks are per checkout, not global configuration changes. Keep the existing local configuration when the checkout cannot be safely changed. Git must find Python 3.10 or newer. Fetch origin/master first; missing or incomplete ancestry blocks the push. A private denylist may be supplied with the local FLISTWALKER_PUBLIC_EVIDENCE_DENY_FILE environment variable (absolute path outside Git). The hook does not make a network request or upload that list. Git can bypass hooks with an explicit option; an older checkout might lack the versioned hook and new clones do not automatically activate it, so the CI gate and human/AI review remain necessary.

## Investigate a CI finding locally

The hosted check reports a rule category and commit identity, not a matched path or value. Fetch the intended base and inspect the exact local commit range without CI path redaction:

```sh
python3 scripts/check_public_evidence.py --base origin/master --head HEAD --commits-only --check-commits
```

For a known PR event base, use the exact base commit rather than a moved tracking ref. Review the reported location privately, including the earlier commit if the final version is clean. Keep local diagnostic output out of GitHub and use only a sanitized result in the PR. A safe example or narrowly approved exception is preferable to bypassing the hook; an actual disclosure needs separate history and exposure assessment.

## Scope and false positives

Automated inspection covers all paths under docs/, the principal Markdown documents at the repository root, and the PR/issue/release templates. The check validates new commit identities and scans commit messages independently of the path set. Product source code, third-party notices, fixtures outside this set, arbitrary names, images and other publication surfaces still require the normal review; the automated guard is not a general secret scanner.

Use reserved documentation addresses (192.0.2.1, 198.51.100.1, 203.0.113.1) and example.invalid addresses, or the documented synthetic home and host names. Do not use real device identifiers as examples. For an unavoidable safe exception, review the exact file and record only its path, SHA-256 of its complete bytes and the single permitted rule in EXACT_SAFE_EXCEPTIONS. A changed file, a different path, another rule, credential or local denylist match is not excepted. No blanket directory exception is allowed. The scanner is trusted policy; changing its exception table requires the controlled policy rollout. An opaque evidence file or incomplete inspection remains a failure. For new release signature evidence, use the existing hexadecimal representation rather than raw binary. Full historical audits may report pre-existing opaque records; changed-path enforcement does not republish them or automatically waive them.

## Historical evidence projections

The [projection manifest](history/public-evidence-projections.json) records original and redacted public SHA-256 and sizes for the 2026-12-27 migration. It is a mapping of the known historical original to the sanitized copy, not an assertion that the bytes are equal or that a new run passed. Existing historical manifests, run IDs, original observations and source identities remain historical facts. Their original hashes refer to the pre-projection bytes, not the current copy. The new public hash is the integrity check for the public copy.

For opaque perf capture or generated cache members that cannot be sanitized without invalidating their format, the public archive contains an omission manifest with original byte size and digest instead of the raw member. Derived measurements and original evidence identity remain; raw-replay from that public projection is not available. Do not reconstruct or redistribute private data. Any previously published history remains a separate privacy decision, not silently rewritten here.

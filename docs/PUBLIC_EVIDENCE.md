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

Inspect staged changes and the intended commit identity before committing (for example, check the effective author and committer with Git). The base comparison inspects worktree files, changed index blobs, and each introduced commit (including earlier commits later corrected), plus evidence path names. Re-run with the added commits before pushing; a later redaction does not make a leaking intermediate commit safe to publish. Inspect any PR/issue/release text or attachments independently. The script cannot identify every personal fact, secret format, visual disclosure, or external CI log. No CI workflow or branch-protection setting is changed by this local procedure. Automated CI enforcement requires the controlled policy rollout.

## Historical evidence projections

The [projection manifest](history/public-evidence-projections.json) records original and redacted public SHA-256 and sizes for the 2026-12-27 migration. It is a mapping of the known historical original to the sanitized copy, not an assertion that the bytes are equal or that a new run passed. Existing historical manifests, run IDs, original observations and source identities remain historical facts. Their original hashes refer to the pre-projection bytes, not the current copy. The new public hash is the integrity check for the public copy.

For opaque perf capture or generated cache members that cannot be sanitized without invalidating their format, the public archive contains an omission manifest with original byte size and digest instead of the raw member. Derived measurements and original evidence identity remain; raw-replay from that public projection is not available. Do not reconstruct or redistribute private data. Any previously published history remains a separate privacy decision, not silently rewritten here.

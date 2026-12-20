# OSS Compliance

依存追加・依存更新・配布導線変更のたびに、OSS 配布義務を同一変更で確認するための運用メモ。

## Scope
- Rust 依存の追加・削除・更新（`rust/Cargo.toml`, `rust/Cargo.lock`）
- release script / workflow / updater の変更で、配布物へ含める OSS 文書や asset 構成が変わる場合
- `LICENSE`, `THIRD_PARTY_NOTICES.txt`, sidecar asset, archive 同梱物に影響する変更

## Required outputs
- repo root の `LICENSE`
- repo root の `THIRD_PARTY_NOTICES.txt`
- release asset に含める sidecar:
  - `*.LICENSE.txt`
  - `*.THIRD_PARTY_NOTICES.txt`
- archive / app bundle / self-update 配置先へ入る:
  - `LICENSE.txt`
  - `THIRD_PARTY_NOTICES.txt`

## Checklist
1. 追加・更新した依存を洗い出す。
   - `git diff -- rust/Cargo.toml rust/Cargo.lock`
   - 依存増減だけでなく feature 変更も対象にする。
   - release 対象ごとの resolve graph を確認する。
     - `cd rust && cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-gnu`
     - `cd rust && cargo metadata --locked --format-version 1 --filter-platform x86_64-unknown-linux-gnu`
     - `cd rust && cargo metadata --locked --format-version 1 --filter-platform x86_64-apple-darwin`
     - `cd rust && cargo metadata --locked --format-version 1 --filter-platform aarch64-apple-darwin`
2. 追加依存の license / notice 要否を確認する。
   - crates.io / upstream repository / license file を見て、再配布条件と notice 要件を確認する。
   - copyleft や追加条件付き license は、そのまま採用せず影響を整理する。
   - 観測性・診断用依存（例: `tracing`, `tracing-subscriber`）も対象外にしない。
   - `THIRD_PARTY_NOTICES.txt` に残っている crate が現行 resolve graph から消えていないかも確認する。
3. `THIRD_PARTY_NOTICES.txt` を更新する。
   - direct dependency と配布上重要な transitive dependency の変化を反映する。
   - release / self-update / sidecar 導線で配る内容と矛盾させない。
4. 配布導線を確認する。
   - `scripts/prepare-release*.sh|ps1`
   - `.github/workflows/release-tagged.yml`
   - `rust/src/updater.rs`
   - archive / sidecar / self-update 復元先に `LICENSE` / `THIRD_PARTY_NOTICES` が残ることを確認する。
5. docs を更新する。
   - 運用や配布物の前提が変わる場合は `docs/RELEASE.md`, `.github/release-template.md`, `AGENTS.md` を同一変更で更新する。
6. 検証結果を残す。
   - PR または作業報告に「どの依存が増えたか」「どの OSS 対応を更新したか」「何で確認したか」を明記する。

## Minimum evidence in completion report
- 追加・更新した依存名
- 更新した OSS 関連ファイル
- 確認した配布導線
- 実行した検証コマンド

## Windows index process pipe

The Windows supervisor directly uses `windows-sys 0.61.2` for local named pipes, overlapped reads, cancellation and event waits. Windows GNU already resolves this crate and the required features. The four packaged targets retain the same packages, versions and features. The Windows root dependency edge is new. The MIT notice from the crate is included in `THIRD_PARTY_NOTICES.txt` and travels with the existing archive and sidecar files.

## FileList cache

The four packaged targets use `lz4_flex 0.14.2` (MIT) for raw blocks with safe encoding, safe decoding and checked decoding. Frame support is disabled. The crate adds no transitive dependencies. Its copyright and MIT license are included in `THIRD_PARTY_NOTICES.txt` and travel with the existing archive, app bundle and standalone notices.

## Repository-specific notes
- release asset と standalone 配布では `LICENSE` / `THIRD_PARTY_NOTICES` の sidecar を必須とする。
- CLI 専用 `fw` standalone は同一 platform の version 付き README/LICENSE/THIRD_PARTY_NOTICES release asset を universal binary と共有し、既存 archive の内容は変更しない。
- self-update 後も universal の `LICENSE.txt` / `THIRD_PARTY_NOTICES.txt` と CLI の `fw.LICENSE.txt` / `fw.THIRD_PARTY_NOTICES.txt` をvariant別に保持し、同一ディレクトリでversion skewがあっても互いを上書きしない。
- 依存変更時は、少なくとも `docs/RELEASE.md` に書かれている配布物一覧と矛盾しないことを確認する。

## CI audit tool dependencies

- PR、定期、リリースの監査jobで使用する `cargo-audit` は、[CI運用の固定版](CI_OPERATIONS.md#version-addressed-required-environment) に従って構築する。公開版 `0.22.2` と `0.23.0` のロックファイルは撤回済みの `pin-project-lite 0.2.17` を選択する。固定した上流コミットのロックファイルは `0.2.19` を選択する。
- cargo-auditとその依存はCIランナー上の監査に使用する。配布物へ含める依存と通知ファイルは、FlistWalkerのロックファイルおよび上記の配布ターゲットを基準に確認する。

## Serde 1.0.230 dependency review (2026-12-13)

- The registry marked the locked `serde`, `serde_core` and `serde_derive` 1.0.229 packages as yanked. The lockfile moves these three packages to 1.0.230. No dependency names or feature selections change.
- All three retain `MIT OR Apache-2.0`. Their packaged LICENSE-MIT and LICENSE-APACHE files match the previous versions byte for byte. The direct dependency version is recorded in the notice distributed with the archives, app bundles and standalone sidecars.
- `cargo audit --deny yanked` failed on the three original packages and passed after the update. No audit exclusion was added.

## sha2 0.11.3 dependency review

- The updater's direct SHA-256 dependency now uses the resolved `sha2 0.11.3` release already used by Ed25519. The updater continues to encode SHA-256 checksums and transaction hashes as 64 lowercase hexadecimal characters.
- The lockfile removes `sha2 0.10.9` and its older `block-buffer`, `cpufeatures`, `crypto-common`, `digest`, and `generic-array` dependencies. `digest 0.11.3` now also references the existing `const-oid 0.10.3` package. `sha2` and `const-oid` are MIT or Apache-2.0 licensed.
- `THIRD_PARTY_NOTICES.txt` records the resolved `sha2` version and includes both RustCrypto copyright notices and their common MIT license text. Release archives, standalone sidecars, macOS app bundles and self-update use the existing license and notice paths.

## Ed25519 security update (2026-12-04)

- [RUSTSEC-2026-0620](https://rustsec.org/advisories/RUSTSEC-2026-0620) affects the AVX-512 backend of the locked `curve25519-dalek 4.1.3`, which requires nightly on that version. Official builds use pinned stable Rust. `ed25519-dalek 3.0.0` resolves to the fixed `curve25519-dalek 5.1.0`.
- The updater and signing tool use the existing Ed25519 wire format with 32-byte keys and 64-byte signatures. The RFC 8032 vector exercises signing and verification against published bytes. The key-generation tool uses the existing OS random source to fill the signing seed and reports a random-source failure before emitting keys.
- The Ed25519 update introduced the SHA-512 implementation from `sha2 0.11` while keeping the direct SHA-256 dependency on `sha2 0.10` at that point. The updated crates retain BSD-3-Clause or MIT/Apache-2.0 licensing in the packaged target graphs. The notice includes the updated Dalek copyright and license text and continues to travel through the archive, standalone sidecar, app bundle and self-update paths.
- Fresh registry metadata also marked `pin-project-lite 0.2.16` as yanked. The lockfile selects `0.2.19`, whose MIT and Apache-2.0 license files match the previous version.

## rustix security update (2026-11-17)

- The release candidate audit reported [RUSTSEC-2026-0486](https://rustsec.org/advisories/RUSTSEC-2026-0486.html) on transitive `rustix 1.1.3`. Refresh that package to the first patched release `1.1.6`, with its required `linux-raw-sys` dependency from0.11.0 to0.12.1. The independent rustix0.38.44 graph is outside the affected range and remains unchanged. No application exposure or incident is inferred and no audit ignore is added.
- Locked Cargo metadata resolves on Windows GNU292, Linux328, macOS x86_64 304, and macOS arm64 303 packages. Only the two requested package versions/checksums and their references change; normalized package sets, target dependency edges, and active features match the predecessor graph. Windows dependency edges are preserved.
- The two crates keep their Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT terms; all three license texts in each official crate are byte-identical to the corresponding prior release. `THIRD_PARTY_NOTICES.txt` records the resolved crates. Archive, standalone sidecar, app bundle and variant-specific self-update notice routes are unchanged; verify the actual newly signed artifacts independently.

## objc2 0.6.5 dependency review (2026-11-02)

- Resolved macOS dependency `objc2` moves from0.6.4 to0.6.5, retaining MIT and MSRV1.71. The upstream release fixes autoreleased-object method-call miscompilation; this does not imply any observed FlistWalker incident was caused by it. Cargo's compatible direct requirement remains0.6.4.
- Four packaged-target graphs preserve packages, dependency edges, enabled features and license expressions after normalizing only objc2 and the root version: Windows GNU292, Linux328, macOS x86_64 304 and arm64 303. [Comparison and upstream license hashes](releases/evidence/v0.33.0/objc2-metadata-comparison.json) records both release-tag LICENSE.md files (identical); the registry crates themselves do not include separate license files. No new license family or distribution obligation is introduced.
- `THIRD_PARTY_NOTICES.txt` now records resolved0.6.5. Archive, standalone sidecar, macOS bundle and variant-specific self-update notice routes are unchanged; actual candidate contents remain a separate gate. Existing macOS feature-native results in PR238 already used0.6.5; Windows/Linux resolve graphs are unaffected. Fresh host audit exited0 with1395 advisories/452 packages and no vulnerability/warning output; existing build-only quick-xml exceptions are unchanged.

## rustls-webpki / webpki-roots security update (2026-10-23)

- Through `ureq 2.12.1` / `rustls 0.23.46`, `rustls-webpki` moves from0.103.15 to0.103.16 and the1.x `webpki-roots` parent from1.0.7 to1.0.10. These address [RUSTSEC-2026-0382](https://rustsec.org/advisories/RUSTSEC-2026-0382) (reject distrusted emSign intermediate keys) and [RUSTSEC-2026-0381](https://rustsec.org/advisories/RUSTSEC-2026-0381) (remove the affected emSign root). The0.26.11 compatibility package remains and re-exports the patched1.0.10 roots; no audit ignore is added.
- The lockfile changes only these two versions/checksums and the0.26.11 package's reference to its1.x parent. Four packaged target metadata graphs retain package sets, edges, enabled features and license expressions after normalizing the two versions: Windows GNU292, Linux328, macOS x86_64 304, macOS arm64 303 packages. `rustls-webpki` remainsISC with MSRV1.71; `webpki-roots` remainsCDLA-Permissive-2.0 with MSRV increasing1.64→1.71, below the pinned Rust1.97.1. Both resolved LICENSE files are byte-identical to their predecessors. [Metadata comparison](releases/evidence/v0.31.0/regenerated-39810727499/TLS-METADATA-COMPARISON.json) retains normalized graph and license-file hashes.
- `THIRD_PARTY_NOTICES.txt` records the new resolved versions. No new package/license family or distribution obligation enters the graphs. Existing archive, standalone sidecar, macOS app-bundle and variant-specific self-update notice paths remain unchanged. Their source paths were reviewed; a new actual release bundle still requires its own content/signature/N-1 validation.
- Fresh audit reproduced both failures before the update, then loaded1349 advisories/scanned452 dependencies and returned exit0, zero vulnerabilities and no warnings after it. The two existing build-time quick-xml exceptions remain unchanged. [Repair evidence](releases/evidence/v0.31.0/regenerated-39810727499/TLS-SECURITY-UPDATE.md) separates this source repair from the failed candidate, native checks and publication authority.

## semver 1.0.28 / serde_json 1.0.151 dependency review (2026-10-01)

- Since v0.29.0, `semver` moves from 1.0.27 to 1.0.28 and `serde_json` from 1.0.149 to 1.0.151. Both retain `MIT OR Apache-2.0`; resolved registry packages include LICENSE-MIT and LICENSE-APACHE. No package name is added or removed in the release lockfile range.
- `cargo metadata --locked --format-version 1 --filter-platform` resolves the four packaged targets with both updated versions: Windows GNU 292 packages, Linux x86_64 328, macOS x86_64 304, macOS arm64 303. No new license family or distribution obligation enters these graphs.
- `THIRD_PARTY_NOTICES.txt` records the resolved versions. Archive, standalone sidecar, app-bundle and self-update notice routes remain unchanged; actual release bundle validation is a separate publication gate.
- Latest audit and candidate-specific validation evidence belong in the v0.30.0 release packet; this dependency review does not claim future HEAD or publication PASS.

## rustls 0.23.46 security update (2026-10-14)

- `ureq 2.12.1` transitive TLS dependency `rustls` moves from 0.23.45 to 0.23.46, fixing RUSTSEC-2026-0346, RUSTSEC-2026-0347, RUSTSEC-2026-0348 and RUSTSEC-2026-0349. [Upstream release](https://github.com/rustls/rustls/releases/tag/v/0.23.46) and official RustSec records identify 0.23.46 as patched.
- The exact lockfile delta is the rustls version/checksum only. Four packaged target metadata graphs retain their package sets, dependency edges, features and license expressions after normalizing that version: Windows GNU292, Linux328, macOS x86_64 304 and macOS arm64 303 packages. rustls MSRV remains1.71 and its license remains `Apache-2.0 OR ISC OR MIT`; all three license files exist in the resolved package.
- `THIRD_PARTY_NOTICES.txt` records0.23.46. Archive, standalone sidecar, macOS app-bundle and self-update notice paths remain unchanged; each new release bundle must contain the current notice.
- Fresh `cargo audit` loaded1314 advisories and scanned452 locked dependencies with exit0 and no vulnerability/warning output. Existing build-time quick-xml exceptions are unchanged; no new ignore is added. Current release-specific CI/artifact evidence is tracked in the v0.30.2 packet.

## rustls 0.23.45 security update (2026-09-16)

- Transitive TLS dependency `rustls` moves from 0.23.38 to 0.23.45 through `ureq 2.12.1`, and `rustls-webpki` moves from 0.103.13 to 0.103.15, resolving RUSTSEC-2026-0285.
- `rustls 0.23.45` remains `Apache-2.0 OR ISC OR MIT`; `rustls-webpki 0.103.15` remains `ISC`. No new package, copyleft family, bundled license text, or additional standalone notice obligation enters the packaged graphs.
- `THIRD_PARTY_NOTICES.txt` records the updated resolved versions. The existing archive, standalone sidecar, macOS bundle, and self-update `LICENSE` / `THIRD_PARTY_NOTICES` routes are unchanged.
- `cargo metadata --locked --format-version 1 --filter-platform` resolves with rustls 0.23.45 and rustls-webpki 0.103.15 for `x86_64-pc-windows-gnu` (292 packages), `x86_64-unknown-linux-gnu` (328), `x86_64-apple-darwin` (304), and `aarch64-apple-darwin` (303).
- `cargo audit` loaded 1246 advisories, scanned 452 locked dependencies, and exited successfully without vulnerability or warning output.

## macOS menu dependency review (2026-09-05)

- macOS directly uses `objc2 0.6.4` (MIT), `objc2-app-kit 0.3.2` (Zlib OR Apache-2.0 OR MIT), and `objc2-foundation 0.3.2` (MIT) to remove the native Quit menu key equivalent while retaining its action and the other menu entries. All three already occur in the packaged macOS dependency graph.
- The lockfile adds only direct references to these existing packages; no package version, license family, or additional notice obligation is introduced. `THIRD_PARTY_NOTICES.txt` includes them in the direct dependency summary.
- Release asset names and archive, standalone sidecar, macOS bundle, and self-update license/notice paths remain unchanged.

## anyhow 1.0.104 / ico 0.5.0 dependency review (2026-09-02)

- Direct dependency `anyhow` moves from `1.0.103` to `1.0.104` and retains its `MIT OR Apache-2.0` license. Build dependency `ico` moves from `0.3.0` to `0.5.0` and retains its `MIT` license.
- The resolved package set is otherwise unchanged by these updates. No new copyleft family, bundled license text, or standalone notice obligation enters the packaged target graphs.
- `THIRD_PARTY_NOTICES.txt` records the current resolved versions. `cargo metadata --locked` resolves for all four packaged targets, and `cargo audit` exits successfully without vulnerability warnings.
- Release archives, standalone sidecars, macOS bundles, and self-update continue to use the existing `LICENSE` / `THIRD_PARTY_NOTICES` paths; release asset names and notice-file placement are unchanged.

## resvg 0.48 dependency review (2026-08-19)

- Direct and build dependency: `resvg` / `usvg` move from `0.43.0` to `0.48.1`. The current releases are `Apache-2.0 OR MIT`, so the previous MPL-2.0 notice section is no longer part of the packaged resolve graph.
- The refresh removes unmaintained `rustybuzz 0.18.0` and `ttf-parser 0.24.1`; text shaping and font parsing now use maintained `harfrust 0.12.0`, `skrifa 0.44.0`, `read-fonts 0.41.0`, and `font-types 0.12.3` through `usvg`.
- Updated rendering dependencies include `fontdb 0.24.0`, `gif 0.14.2`, `image-webp 0.2.4`, `imagesize 0.15.0`, `svgtypes 0.16.1`, and BSD-3-Clause `tiny-skia` / `tiny-skia-path 0.12.0`. Metadata review found no new copyleft family or standalone notice requirement.
- `cargo metadata --locked` resolves for all four packaged targets, and `cargo audit` exits successfully with no warning output. Release archive, standalone sidecar, macOS bundle, and self-update notice paths are unchanged.

## eframe 0.35 dependency review (2026-08-01)

- Direct dependency: `eframe` and the selected `egui` / `egui_glow` / `egui-winit` stack move from `0.34.3` to `0.35.0`; `epaint_default_fonts` moves to `0.35.0` and retains its existing `(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0` notice requirement.
- Newly resolved crates are permissively licensed: `glifo 0.1.1` (Apache-2.0 OR MIT), `guillotiere 0.7.0` (MIT/Apache-2.0), `harfrust 0.7.0` (MIT), `hashbrown 0.17.1` (MIT OR Apache-2.0), and `unicode-general-category 1.1.0` (Apache-2.0). Updated transitive crates `fearless_simd 0.4.1`, `read-fonts 0.39.2`, `skrifa 0.42.1`, `vello_common 0.0.9`, and `vello_cpu 0.0.9` remain MIT/Apache-2.0-family licensed.
- `THIRD_PARTY_NOTICES.txt` updates the egui stack and bundled-font versions. No new copyleft family or additional standalone notice text enters the packaged target graphs.
- Packaging is unchanged; release archives, standalone sidecars, macOS app bundles, and self-update continue to use the existing `LICENSE` / `THIRD_PARTY_NOTICES` paths.

## CLI argument-limit dependency review (2026-07-29)

- Direct dependency: Unix targets add `libc 0.2` (MIT OR Apache-2.0) to query `_SC_ARG_MAX`; the crate was already present in the resolved transitive graph, so no new package or license family enters release artifacts.
- `THIRD_PARTY_NOTICES.txt` now lists `libc` in the direct dependency summary. No additional notice or copyleft condition applies.
- Packaging is unchanged; existing archive, standalone sidecar, macOS bundle, and self-update `LICENSE` / `THIRD_PARTY_NOTICES` paths remain authoritative and require verification through the normal VM-005 checks.

## TUI grapheme boundaries

- `unicode-segmentation 1.13.2` (MIT OR Apache-2.0) is also a direct dependency for terminal clipping. The version already resolved in Cargo.lock is unchanged. The direct dependency summary in `THIRD_PARTY_NOTICES.txt` covers it. Archive and standalone sidecar paths are unchanged.

## CLI terminal dependency review (2026-07-26)

- Direct dependencies: `crossterm 0.28.1` (MIT, <https://github.com/crossterm-rs/crossterm>) and `unicode-width 0.1.14` (MIT OR Apache-2.0, <https://github.com/unicode-rs/unicode-width>).
- Newly resolved terminal dependencies were reviewed as permissive: `crossterm_winapi 0.9.1` (MIT), `mio 1.1.1` (MIT), `signal-hook 0.3.18` (Apache-2.0/MIT), `signal-hook-mio 0.2.5` (MIT OR Apache-2.0), and `signal-hook-registry 1.4.8` (MIT OR Apache-2.0).
- `THIRD_PARTY_NOTICES.txt` の direct dependency summary を更新した。追加 notice や copyleft 条件はない。
- 配布物の構成は変更しない。release archive、standalone sidecar、macOS app bundle、self-update 後の `LICENSE` / `THIRD_PARTY_NOTICES` 同梱導線を既存 script/workflowで再検証する。

## Resolved audit warnings

### RUSTSEC-2026-0192 / RUSTSEC-2026-0206: unmaintained `ttf-parser` / `rustybuzz`
- Status: resolved on 2026-08-19.
- Resolution: upgraded `resvg` / `usvg` from `0.43.0` to `0.48.1`, replacing `ttf-parser 0.24.1` and `rustybuzz 0.18.0` with the maintained `skrifa` / `harfrust` stack.
- Previous observed path: `ttf-parser 0.24.1` via `fontdb 0.21.0` / `rustybuzz 0.18.0` -> `usvg 0.43.0` -> `resvg 0.43.0` -> `flist-walker`.
- Current lockfile check: `rust/Cargo.lock` no longer contains `ttf-parser` or `rustybuzz`; `cargo audit` exits successfully without warnings.
- Packaging impact: `resvg` / `usvg` are now `Apache-2.0 OR MIT`; `THIRD_PARTY_NOTICES.txt` removes the obsolete MPL-2.0 section and records `tiny-skia 0.12.0` under BSD-3-Clause.

### RUSTSEC-2026-0257: `webbrowser` Unix `BROWSER` handling argument injection
- Status: resolved on 2026-08-17.
- Resolution: refreshed `rust/Cargo.lock` from `webbrowser 1.2.0` to the
  fixed `1.2.2` release required by the advisory.
- Previous observed path from `cargo audit`: `webbrowser 1.2.0 -> egui-winit
  0.35.0 -> eframe 0.35.0 -> flist-walker`.
- Current lockfile check: `rust/Cargo.lock` contains `webbrowser 1.2.2`.
- Packaging impact: the updated transitive browser integration and its macOS
  backend remain permissively licensed; `THIRD_PARTY_NOTICES.txt` records the
  current version and the existing archive, sidecar, bundle, and self-update
  notice paths are unchanged.

### RUSTSEC-2026-0204: `crossbeam-epoch 0.9.18` invalid pointer dereference in pointer formatting
- Status: resolved on 2026-07-09.
- Resolution: refreshed `Cargo.lock` to `crossbeam-epoch 0.9.20`.
- Previous observed path from `cargo audit`: `crossbeam-epoch 0.9.18 -> crossbeam-deque 0.8.6 -> rayon-core 1.13.0 -> rayon 1.11.0 -> flist-walker`.
- Current lockfile check: `rust/Cargo.lock` contains `crossbeam-epoch 0.9.20`.

### RUSTSEC-2026-0190: `anyhow 1.0.101` unsound downcast
- Status: resolved on 2026-07-09; current dependency review refreshed on 2026-09-02.
- Resolution: refreshed `Cargo.lock` to the fixed `anyhow 1.0.103`, then to `1.0.104`.
- Previous observed path from `cargo audit`: direct dependency `anyhow 1.0.101 -> flist-walker`.
- Current lockfile check: `rust/Cargo.lock` contains `anyhow 1.0.104`.

### RUSTSEC-2026-0186: `memmap2 0.9.10` unchecked pointer offset
- Status: resolved on 2026-07-09.
- Resolution: refreshed `Cargo.lock` to `memmap2 0.9.11`.
- Previous observed path from `cargo audit`: `memmap2 0.9.10` via `winit 0.30.13` / `glutin-winit 0.5.0` / `eframe 0.34.x` and via `usvg 0.43.0` / `resvg 0.43.0`.
- Current lockfile check: `rust/Cargo.lock` contains `memmap2 0.9.11`.

### RUSTSEC-2024-0436: `paste 1.0.15` unmaintained
- Status: resolved on 2026-04-26.
- Resolution: upgraded the GUI stack from `eframe 0.29.1` to `eframe 0.34.1`, which updated `egui` / `wgpu` and removed the locked `metal -> paste` path.
- Previous observed path from `cargo audit`: `paste 1.0.15 -> metal 0.29.0 -> wgpu-hal 22.0.0 -> wgpu-core/wgpu -> egui-wgpu 0.29.1 -> eframe 0.29.1 -> flist-walker`.
- Current `cargo audit` behavior: exits successfully with no warning output.
- Current lockfile check: `rust/Cargo.lock` no longer contains `paste` or `metal` package entries.
- Compatibility note: `eframe 0.34.1` requires Rust `1.92`; repository CI and local development use the version-addressed `rust/rust-toolchain.toml` pin, currently Rust `1.97.1`.
- Required evidence for future regressions:
  - `cd rust && cargo audit`
  - verify `rust/Cargo.lock` does not reintroduce `paste` / `metal`
  - if GUI dependencies change again, run `cd rust && cargo test --locked`, `cd rust && cargo clippy --all-targets -- -D warnings`, notice/license review, and release asset sidecar review.

## Windows clipboard dependency review (2026-10-24)

- Fresh scheduled audit40017513592 and local `cargo audit --deny yanked` report locked `clipboard-win 5.4.1` as yanked. This warning is not covered by the accepted quick-xml advisories or external Action warning rules.
- The [official registry](https://index.crates.io/cl/ip/clipboard-win) marks5.4.1 yanked and5.4.3 non-yanked. The [5.4.1](https://static.crates.io/crates/clipboard-win/clipboard-win-5.4.1.crate) and [5.4.3](https://static.crates.io/crates/clipboard-win/clipboard-win-5.4.3.crate) archives match their registry SHA-256 values; no third-party mirror is used.
- Updating the lockfile changes only this package/version/checksum. Both package manifests retain BSL-1.0 and the same dependency requirements; neither crate archive contains a separate license file. `THIRD_PARTY_NOTICES.txt` records5.4.3 under its existing BSL-1.0 family, with archive/sidecar/self-update notice delivery unchanged.
- Upstream code replaces unchecked HTML fragment copying with a checked slice and safe append; Windows clipboard-open retries now sleep5ms instead of yielding with Sleep(0). Other source differences are documentation and a clippy style attribute. Do not characterize this as a metadata-only update or infer why the maintainer yanked the old version.
- The dependency is reached through arboard/egui-winit on Windows. No FlistWalker query, persistence, updater trust, platform action authorization or public API contract changes. Current native Windows tests/build/clippy and fresh audit must cover the selected source; clipboard retry/native delivery remains a distinct Windows observation. Clipboard testing must follow the existing empty-clipboard safety gate and never read pre-existing contents.

## Accepted audit warnings

### RUSTSEC-2026-0194 / RUSTSEC-2026-0195: `quick-xml 0.39.4` via `wayland-scanner`
- Status: accepted on 2026-07-09 as a transitive build-time advisory surfaced by `cargo audit`.
- Observed path: `quick-xml 0.39.4 -> wayland-scanner 0.31.10 -> wayland-client` / `wayland-protocols` / `smithay-client-toolkit` -> `winit 0.30.13` / `egui-winit 0.35.x` -> `eframe 0.35.x` -> `flist-walker`.
- Exposure note: the vulnerable crate is used through Wayland protocol code generation in the GUI stack; FlistWalker does not parse untrusted XML at runtime through this path, and the crate is not part of the application input surface.
- Resolution check: `cargo update -p quick-xml` can only move to `0.39.4` under current `wayland-scanner 0.31.10`; the completed `eframe 0.35.0` migration retains this build-time path, so the existing acceptance remains necessary.
- Owner: Rust dependency maintainer for release preflight.
- Review cadence: recheck on each `Cargo.lock` refresh and during every release preflight.
- Re-evaluation trigger: `wayland-scanner` updates to a `quick-xml >=0.41.0` dependency, `eframe` / `winit` / Wayland stack refresh, or any new runtime exposure.
- Central configuration: cargo-auditのproject-local探索規則に従う`rust/.cargo/audit.toml` contains only `RUSTSEC-2026-0194` and `RUSTSEC-2026-0195`; the required command is `cd rust && cargo audit`.

- Reveal additionally enables `NSWorkspace` and `NSURL` in the existing macOS objc2 crates. No crate versions or license expressions change; existing MIT and Zlib/Apache-2.0/MIT notices cover these APIs. Windows uses system Shell32/Ole32; Linux invokes the installed `dbus-send` client (not bundled).

## Windows titlebar theme adapter

- Windows GUI startup directly uses the already resolved `raw-window-handle 0.6.2` (MIT OR Apache-2.0 OR Zlib) to obtain its own root HWND. The lockfile adds only the root dependency edge; no package version, checksum, or enabled feature is changed. `THIRD_PARTY_NOTICES.txt` records the direct usage.
- The adapter is owned by the GUI binary under `gui_launch/windows_theme.rs`; `fw` does not import its Comctl32/Dwmapi functions. Existing sidecar, archive and self-update notice copying remains unchanged; the release asset inventory in `docs/RELEASE.md` is unchanged.

## FileList hint lookup

The GUI uses `nohash-hasher 0.2.0` (Apache-2.0 OR MIT) directly for randomized path digests. The version was already resolved through egui. The packaged `THIRD_PARTY_NOTICES.txt` includes the upstream MIT notice. No sidecar names or archive layout change.

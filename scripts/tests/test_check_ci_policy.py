from __future__ import annotations

import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock


ROOT = Path(__file__).resolve().parents[2]
MODULE_PATH = ROOT / "scripts" / "check_ci_policy.py"
SPEC = importlib.util.spec_from_file_location("check_ci_policy", MODULE_PATH)
assert SPEC and SPEC.loader
POLICY = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(POLICY)


class CiPolicyTests(unittest.TestCase):
    def test_native_matrix_routes_only_owner_pr_and_master_push_off_hosted_mac(self):
        text = (ROOT / ".github/workflows/ci-cross-platform.yml").read_text()
        detect = dict(POLICY._job_blocks(text))["detect-changes"]
        steps = POLICY._named_step_blocks(detect, "Select native runners")
        self.assertEqual(len(steps), 1)
        code = textwrap.dedent(steps[0].split("        run: |\n")[1])
        repo = {"id": 10, "owner": {"id": 20, "type": "User"}}
        def pr(author, source, kind="User"):
            return {"user": {"id": author, "type": kind}, "head": {"repo": source}}

        for event, payload, hosted in (
            ("push", {"ref": "refs/heads/master"}, False),
            ("push", {}, True),
            ("pull_request", {"pull_request": pr(20, repo)}, False),
            ("pull_request", {"pull_request": pr(30, repo, "Bot")}, True),
            ("pull_request", {"pull_request": pr(30, repo)}, True),
            ("pull_request", {"pull_request": pr(20, {"id": 11})}, True),
            ("pull_request", {"pull_request": pr(20, None)}, True),
            ("pull_request", {"pull_request": pr(None, repo)}, True),
            ("pull_request", {}, True),
        ):
            with self.subTest(event=event, payload=payload), tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "event.json"
                path.write_text(json.dumps({"repository": repo, **payload}))
                output = Path(tmp) / "output"
                subprocess.run([sys.executable, "-c", code], check=True, env={
                    **os.environ, "GITHUB_EVENT_NAME": event, "GITHUB_EVENT_PATH": str(path),
                    "GITHUB_OUTPUT": str(output),
                })
                key, value = output.read_text().strip().split("=", 1)
                self.assertEqual(key, "native_matrix")
                matrix = json.loads(value)["include"]
                families = {"linux-native": "ubuntu", "windows-native": "windows"}
                if hosted:
                    families["macos-native"] = "macos"
                self.assertCountEqual([row["label"] for row in matrix], families.keys())
                for row in matrix:
                    self.assertEqual(row["workdir"], "rust")
                    self.assertRegex(row["os"], "^" + families[row["label"]] + r"-\d")

    def test_native_matrix_contract_rejects_disconnected_or_disabled_routing(self):
        text = (ROOT / ".github/workflows/ci-cross-platform.yml").read_text()
        for token in ("steps.runners.outputs.native_matrix", "needs.detect-changes.outputs.native_matrix",
                      'author.get("id") == owner["id"]', 'source.get("id") == repo["id"]',
                      'if not (owner_pr or master_push):', 'run: cargo build --release --locked'):
            with self.subTest(token=token):
                self.assertIn(token, text)
                self.assertTrue(POLICY.validate_ci_contract(text.replace(token, "disabled", 1)))

    def test_canary_requires_explicit_latest_stable_blocking_commands(self) -> None:
        text = (ROOT / ".github/workflows/ci-canary.yml").read_text()
        self.assertEqual([], POLICY.validate_workflow("ci-canary.yml", text))
        for step, command in (("Run tests", "test --locked"),
                              ("Run clippy", "clippy --locked --all-targets -- -D warnings")):
            run = f"        run: cargo +stable {command}"
            mutations = [
                (run, run.replace("+stable ", "")),
                (run, run.replace("+stable", "+1.97.1")),
                (run, run.replace("+stable", "+nightly")),
                (run, f"        # {run.strip()}\n        run: true"),
                (run, run + " || true"),
                (run, run + "\n        if: false"),
                (run, run + "\n        continue-on-error: true"),
                (f"      - name: {step}", f"      - name: {step} renamed"),
                (run, "        run: true\n\n  borrowed-command:\n    steps:\n      - name: borrowed\n" + run),
                (run, run + "\n" + run),
                ("        working-directory: rust\n" + run,
                 "        working-directory: .\n" + run),
            ]
            for old, new in mutations:
                with self.subTest(step=step, mutation=new):
                    candidate = text.replace(old, new)
                    self.assertNotEqual(text, candidate)
                    self.assertTrue(any("explicit stable" in item for item in
                                        POLICY.validate_workflow("ci-canary.yml", candidate)))
        for prop in ("if: false", "continue-on-error: true", "if : false", "continue-on-error : true"):
            candidate = text.replace("  latest-compatibility:\n", "  latest-compatibility:\n    " + prop + "\n")
            self.assertTrue(any("explicit stable" in item for item in
                                POLICY.validate_workflow("ci-canary.yml", candidate)))

    def test_coverage_helpers_cannot_replace_or_remove_the_protected_gate(self) -> None:
        helpers = {"scripts/linux_coverage_diagnostics.py", "scripts/linux_coverage_runner.py",
                   "scripts/linux_coverage_gdb.py", "scripts/verify_macos.py",
                   "scripts/tests/test_verify_macos.py"} | POLICY.PUBLIC_EVIDENCE_POLICY_FILES
        with tempfile.TemporaryDirectory() as tmp:
            proposed = Path(tmp)
            for relative in POLICY.trusted_policy_paths(ROOT) | helpers:
                destination = proposed / relative
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / relative, destination)
            self.assertEqual([], POLICY.validate_trusted_policy_update(ROOT, proposed))
            def guardian():
                return subprocess.run([sys.executable, str(MODULE_PATH), "--guardian", str(proposed)],
                                      capture_output=True, text=True, timeout=15)
            self.assertEqual(guardian().returncode, 0)
            for relative in sorted(helpers):
                target = proposed / relative
                original = target.read_bytes()
                for mutation in ("exit0", "newlines", "removed"):
                    with self.subTest(relative=relative, mutation=mutation):
                        if mutation == "removed":
                            target.unlink()
                        elif mutation == "newlines":
                            target.write_bytes(original.replace(b"\n", b"\r\n"))
                        else:
                            # The proposed helper is data; executing it would
                            # write the sentinel and bypass the coverage gate.
                            target.write_text(f"from pathlib import Path\nPath({str(proposed / 'EXECUTED')!r}).touch()\nraise SystemExit(0)\n")
                        issues = POLICY.validate_trusted_policy_update(ROOT, proposed)
                        self.assertTrue(any(relative in issue and "immutable" in issue for issue in issues), issues)
                        result = guardian()
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn(relative, result.stdout + result.stderr)
                        self.assertFalse((proposed / "EXECUTED").exists())
                        target.write_bytes(original)

    def test_guardian_materializes_every_coverage_helper_as_data(self) -> None:
        text = (ROOT / ".github/workflows/ci-policy-guardian.yml").read_text()
        self.assertEqual([], POLICY.validate_guardian_contract(text))
        for name in ("linux_coverage_diagnostics.py", "linux_coverage_runner.py", "linux_coverage_gdb.py"):
            with self.subTest(name=name):
                token = f'or .path == "scripts/{name}"'
                candidate = text.replace(token, "")
                self.assertNotEqual(text, candidate)
                self.assertTrue(any("coverage helper" in issue for issue in POLICY.validate_guardian_contract(candidate)))

    def test_public_evidence_cannot_be_skipped_or_materialized_as_executable(self):
        text = (ROOT / ".github/workflows/ci-cross-platform.yml").read_text()
        self.assertEqual([], POLICY.validate_ci_contract(text))
        mutations = (
            ('      - name: Check public evidence', '      - name: Skip public evidence'),
            ('      - name: Check public evidence\n', '      - name: Check public evidence\n        continue-on-error: true\n'),
            ('      - name: Check public evidence\n', '      - name: Check public evidence\n        if: false\n'),
            ('--commits-only --check-commits --redact-paths', '--check-commits'),
            ('python3 -I scripts/check_public_evidence.py', 'python3 scripts/check_public_evidence.py'),
            ('head="$PR_HEAD_SHA"', 'head="$PR_BASE_SHA"'),
            ('        with:\n          fetch-depth: 0\n          persist-credentials: false', ''),
            ('[[ "$POLICY_RESULT" == "success" ]]', 'true'),
        )
        for old, new in mutations:
            with self.subTest(old=old):
                mutated = text.replace(old, new)
                self.assertNotEqual(text, mutated)
                self.assertTrue(any("public evidence" in item for item in POLICY.validate_ci_contract(mutated)))
        guardian = (ROOT / ".github/workflows/ci-policy-guardian.yml").read_text()
        self.assertTrue(any("public evidence hook executable" in item for item in
                            POLICY.validate_guardian_contract(guardian.replace('.mode == "100755"', '.mode == "100644"'))))
        for relative in POLICY.PUBLIC_EVIDENCE_POLICY_FILES:
            self.assertIn(relative, POLICY.trusted_policy_paths(ROOT))
            self.assertTrue(any(relative in item for item in POLICY.validate_guardian_contract(
                guardian.replace(f'or .path == "{relative}"', ""))))

    def test_guardian_requires_mac_verification_and_tests_as_data(self):
        text = (ROOT / ".github/workflows/ci-policy-guardian.yml").read_text()
        for path in ("scripts/verify_macos.py", "scripts/tests/test_verify_macos.py"):
            with self.subTest(path=path):
                self.assertIn(path, POLICY.trusted_policy_paths(ROOT))
                candidate = text.replace(f'or .path == "{path}"', "")
                self.assertNotEqual(text, candidate)
                self.assertTrue(any(path in issue for issue in POLICY.validate_guardian_contract(candidate)))

    def test_linux_coverage_requires_collector_and_sanitized_failure_artifact(self) -> None:
        text = (ROOT / ".github/workflows/ci-cross-platform.yml").read_text()
        self.assertEqual([], POLICY.validate_ci_contract(text))
        mutations = [
            ("python3 ../scripts/linux_coverage_diagnostics.py -- ", ""),
            ("--fail-under-lines 75", "--fail-under-lines 1"),
            ("        id: coverage", "        id: renamed"),
            ("      - name: Generate coverage report\n", "      - name: Generate coverage report\n        continue-on-error: true\n"),
            ("      - name: Generate coverage report\n", "      - name: Generate coverage report\n        if: false\n"),
            ("always() && steps.coverage.outcome != 'skipped'", "success()"),
            ("path: ${{ runner.temp }}/flistwalker-linux-coverage/report.json", "path: ${{ runner.temp }}/**"),
            ("retention-days: 14", "retention-days: 1"),
            ("if-no-files-found: error", "if-no-files-found: ignore"),
            ("      - name: Upload Linux fault diagnostics\n", "      - name: Upload Linux fault diagnostics\n        continue-on-error: true\n"),
        ]
        for old, new in mutations:
            with self.subTest(mutation=old):
                candidate = text.replace(old, new)
                self.assertNotEqual(candidate, text)
                self.assertTrue(any("coverage diagnostic" in issue for issue in POLICY.validate_ci_contract(candidate)))

    def test_indexing_weekly_contract_preserves_dispatch_and_evidence(self) -> None:
        text = (ROOT / ".github/workflows/perf-regression.yml").read_text()
        self.assertEqual([], POLICY.validate_indexing_perf_contract(text))
        # The normal candidate-policy entrypoint must actually use this guard.
        with mock.patch.object(POLICY, "validate_indexing_perf_contract", return_value=["indexing sentinel"]):
            self.assertIn("indexing sentinel", POLICY.collect_violations(ROOT))

    def test_indexing_weekly_contract_rejects_incomplete_or_weakened_runs(self) -> None:
        text = (ROOT / ".github/workflows/perf-regression.yml").read_text()
        mutations = [
            ("default: false", "default: true"),
            ('    - cron: "0 18 * * 1"', '#    - cron: "0 18 * * 1"'),
            ('        if: ${{ always() }}', '#        if: ${{ always() }}'),
            ("type: boolean", "type: string"),
            ("group: [f1, matched, stable]", "group: [f1, matched]"),
            ("group: [f1, matched, stable]", "group: [f1, matched, stable]\n        exclude: [{group: stable}]"),
            ("fail-fast: false", "fail-fast: true"),
            ("timeout-minutes: 90", "timeout-minutes: 20"),
            ("github.event_name == 'schedule' || inputs.indexing_calibration", "inputs.indexing_calibration"),
            ("github.event_name == 'schedule' || !inputs.indexing_calibration", "!inputs.indexing_calibration"),
            ('--revision "$GITHUB_SHA"', '--revision "unmeasured"'),
            ('--group "$INDEXING_GROUP"', '--group f1'),
            ("--build-timeout 1800 --measurement-timeout 2700", "--build-timeout 1800 --measurement-timeout 1"),
            ("      - name: Collect fixed indexing observations\n", "      - name: Collect fixed indexing observations\n        continue-on-error: true\n"),
            ("    name: Indexing Contention (${{ matrix.group }})\n", "    name: Indexing Contention (${{ matrix.group }})\n    continue-on-error: true\n"),
            ("if: ${{ always() }}", "if: ${{ success() }}"),
            ("retention-days: 14", "retention-days: 1"),
            ("/receipt.json", "/summary-only.json"),
            ("/*.log", "/measurement.log"),
            ("if-no-files-found: error", "if-no-files-found: ignore"),
            ("INDEXING_GROUP: ${{ matrix.group }}", "INDEXING_GROUP: f1"),
            ("--build-timeout 1800 --measurement-timeout 2700", "--build-timeout 1800 --measurement-timeout 2700 --local-observation"),
            ("            ~/.cargo/git/db", "            ~/.cargo/git/db\n            /tmp/reused-release-build"),
        ]
        for old, new in mutations:
            with self.subTest(mutation=old):
                candidate = text.replace(old, new)
                self.assertNotEqual(text, candidate)
                self.assertTrue(POLICY.validate_indexing_perf_contract(candidate))
        for name in ("perf_filelist_stream_is_faster_than_metadata_probe_baseline",
                     "perf_walker_classification_is_faster_than_eager_metadata_resolution",
                     "perf_adaptive_walker_reports_local_dataset_metrics",
                     "perf_search_100k_cold_warm_query_shapes"):
            with self.subTest(legacy=name):
                self.assertTrue(POLICY.validate_indexing_perf_contract(text.replace(name, "removed_test")))

    def test_audit_workflows_require_the_locked_upstream_install_and_audit(self) -> None:
        for workflow_name, job_name in (
            ("ci-cross-platform.yml", "cargo-audit"),
            ("security-audit.yml", "audit"),
            ("release-tagged.yml", "release-cargo-audit"),
        ):
            workflow = (ROOT / ".github/workflows" / workflow_name).read_text()
            install = workflow.split("      - name: Install cargo-audit\n", 1)[1].split(
                "\n      - name:", 1
            )[0].rstrip()
            step = f"      - name: Install cargo-audit\n{install}"
            audit_step = "      - name: Run cargo audit\n        run: cargo audit"
            self.assertIn("update -p serde@1.0.229 --precise 1.0.230", install)
            self.assertIn("--detach 8fd04ff6ab0f95e3be8e30d819e54051d889da24", install)
            self.assertIn("706ae64be594c5e95979667dcf28b488fc1dfd3e659877682afb9b769ffa8d41  Cargo.lock", install)
            self.assertIn("sha256sum --check -", install)
            self.assertEqual([], POLICY.validate_workflow(workflow_name, workflow))
            extra_install = workflow + f"\n          cargo +{POLICY.PINNED_RUST} install cargo-audit --path ./cargo-audit --locked --force\n"
            self.assertTrue(any("cargo-audit install count" in item for item in
                                POLICY.validate_workflow(workflow_name, extra_install)))
            mutations = (
                (step, ""),
                (f"  {job_name}:\n", f"  {job_name}:\n    if: false\n"),
                (f"  {job_name}:\n", f'  {job_name}:\n    "if": false\n'),
                (f"  {job_name}:\n", f"  {job_name}:\n    continue-on-error: true\n"),
                (f"  {job_name}:\n", f"  {job_name}:\n    'continue-on-error': true\n"),
                ("        shell: bash\n        working-directory: rust\n",
                 "        shell: bash\n        working-directory: .\n"),
                (step, step + "\n        if: false"),
                (step, step + "\n        continue-on-error: true"),
                (install, install.replace(" --locked", "")),
                (install, install.replace(" --force", "")),
                (install, install.replace(f" +{POLICY.PINNED_RUST}", "")),
                (install, install.replace("--detach ", "--branch ")),
                (install, install.replace("set -euo pipefail", "set +e")),
                (install, install.replace("serde@1.0.229", "serde_json")),
                (install, install.replace("--precise 1.0.230", "--precise 1.0.229")),
                (install, install.replace("706ae64b", "00000000")),
                (install, install.replace("sha256sum --check -", "cat")),
                (install, install.replace("--path ./cargo-audit", "--path .")),
                (install, install.replace("rustsec/rustsec.git", "example/rustsec.git")),
                (install, install.replace("8fd04ff6ab0f95e3be8e30d819e54051d889da24", "8fd04ff")),
                (install, install + " --rev " + "0" * 40),
                (install, install + " || true"),
                (audit_step, ""),
                (audit_step, audit_step + " --ignore RUSTSEC-2026-0620"),
                (audit_step, audit_step + "\n        if: false"),
                (step + "\n\n" + audit_step, audit_step + "\n\n" + step),
            )
            for old, new in mutations:
                with self.subTest(workflow=workflow_name, mutation=new):
                    modified = workflow.replace(old, new)
                    self.assertNotEqual(workflow, modified)
                    self.assertTrue(any("cargo-audit" in item for item in
                                        POLICY.validate_workflow(workflow_name, modified)))

        workflow = (ROOT / ".github/workflows/ci-cross-platform.yml").read_text()
        condition = "    if: ${{ needs.detect-changes.outputs.cargo_changed == 'true' }}\n"
        self.assertIn(condition, workflow)
        for replacement in ("", "    if: false\n"):
            modified = workflow.replace(condition, replacement)
            self.assertTrue(any("cargo-audit" in item for item in
                                POLICY.validate_workflow("ci-cross-platform.yml", modified)))

    def test_install_tool_pins_cover_explicit_rust_selector(self) -> None:
        workflow_name = "ci-cross-platform.yml"
        workflow = (ROOT / ".github/workflows" / workflow_name).read_text()
        version = POLICY.PINNED_CARGO_LLVM_COV
        tool = "cargo-llvm-cov"
        original = f"cargo +{POLICY.PINNED_RUST} install {tool} --version {version} --locked --force"
        self.assertIn(original, workflow)
        for selector in ("", f" +{POLICY.PINNED_RUST}"):
            with self.subTest(selector=selector):
                command = f"cargo{selector} install {tool} --version {version} --locked --force"
                candidate = workflow.replace(original, command)
                self.assertEqual([], POLICY.validate_workflow(workflow_name, candidate))
                wrong = workflow.replace(original, command.replace(f"--version {version}", "--version 0.0.0"))
                self.assertTrue(any(f"{tool} must be pinned" in v for v in POLICY.validate_workflow(workflow_name, wrong)))
                missing = workflow.replace(original, command.replace(f" --version {version}", ""))
                self.assertTrue(any(f"{tool} must be pinned" in v for v in POLICY.validate_workflow(workflow_name, missing)))
        for suffix in (f" # --version {version}", f" ; echo --version {version}"):
            wrong_with_borrowed_pin = workflow.replace(original, f"cargo +{POLICY.PINNED_RUST} install {tool} --version 0.0.0 --locked --force{suffix}")
            self.assertTrue(any(f"{tool} must be pinned" in v for v in POLICY.validate_workflow(workflow_name, wrong_with_borrowed_pin)))
        lookalike = workflow.replace(original, original.replace(tool, tool + "-other"))
        self.assertTrue(any("unrecognized pinned Cargo tool" in v for v in POLICY.validate_workflow(workflow_name, lookalike)))
        wrong_rust = workflow.replace(original, original.replace(f"+{POLICY.PINNED_RUST}", "+stable"))
        self.assertTrue(any("install Rust must be pinned" in v for v in POLICY.validate_workflow(workflow_name, wrong_rust)))

    def test_install_tool_pins_inspect_each_adjacent_command(self) -> None:
        workflow_name = "ci-cross-platform.yml"
        workflow = (ROOT / ".github/workflows" / workflow_name).read_text()
        cov = f"cargo +{POLICY.PINNED_RUST} install cargo-llvm-cov --version {POLICY.PINNED_CARGO_LLVM_COV} --locked --force"
        audit = next(line.strip() for line in workflow.splitlines()
                     if line.strip().startswith("cargo +") and " install cargo-audit " in line)
        for first, second in ((cov, audit), (audit, cov)):
            second_tool = second.split()[3]
            old_pin = POLICY.PINNED_CARGO_LLVM_COV if second_tool == "cargo-llvm-cov" else "./cargo-audit"
            for separator in (";", "&&", "|"):
                with self.subTest(second_tool=second_tool, separator=separator):
                    commands = f"{first} {separator} {second.replace(old_pin, 'invalid-pin')}"
                    violations = POLICY.validate_workflow(workflow_name, workflow.replace(cov, commands))
                    self.assertTrue(any(f"{second_tool} must be pinned" in v for v in violations))

    def test_repository_cargo_tool_installs_select_the_pinned_compiler(self) -> None:
        # cargo install outside the workspace can otherwise select a different
        # default compiler and emit an implicit-override warning under rust/.
        installs = []
        for workflow in sorted((ROOT / ".github/workflows").glob("*.yml")):
            for match in re.finditer(
                r"\bcargo(?:[ \t]+(?P<selector>\+\S+))?[ \t]+install[ \t]+cargo-(?:audit|llvm-cov)\b",
                workflow.read_text(),
            ):
                installs.append((workflow.name, match.group("selector")))
        self.assertTrue(installs)
        for name, selector in installs:
            with self.subTest(workflow=name, selector=selector):
                self.assertEqual(f"+{POLICY.PINNED_RUST}", selector)

    def test_repository_satisfies_ci_policy(self) -> None:
        self.assertEqual([], POLICY.collect_violations(ROOT))

    def test_required_policy_regression_executes_updater_checker_golden_contract(
        self,
    ) -> None:
        # This test file is immutable under CI Policy Guardian, while the normal
        # pull_request CI job safely executes the proposed checker without secrets.
        # Keep the fixture independent from the mutable updater self-test.
        previous_version = "0.24.4"
        candidate_version = "0.24.5"
        version = candidate_version
        universal = [
            f"FlistWalker-{version}-linux-x86_64",
            f"FlistWalker-{version}-linux-x86_64.tar.gz",
            f"FlistWalker-{version}-linux-x86_64.README.txt",
            f"FlistWalker-{version}-linux-x86_64.LICENSE.txt",
            f"FlistWalker-{version}-linux-x86_64.THIRD_PARTY_NOTICES.txt",
            f"FlistWalker-{version}-windows-x86_64.exe",
            f"FlistWalker-{version}-windows-x86_64.zip",
            f"FlistWalker-{version}-windows-x86_64.README.txt",
            f"FlistWalker-{version}-windows-x86_64.LICENSE.txt",
            f"FlistWalker-{version}-windows-x86_64.THIRD_PARTY_NOTICES.txt",
        ]
        for arch in ("arm64", "x86_64"):
            universal.extend(
                [
                    f"FlistWalker-{version}-macos-{arch}",
                    f"FlistWalker-{version}-macos-{arch}-app.zip",
                    f"FlistWalker-{version}-macos-{arch}.tar.gz",
                    f"FlistWalker-{version}-macos-{arch}.README.txt",
                    f"FlistWalker-{version}-macos-{arch}.LICENSE.txt",
                    f"FlistWalker-{version}-macos-{arch}.THIRD_PARTY_NOTICES.txt",
                ]
            )
        fw = [
            f"fw-{version}-linux-x86_64",
            f"fw-{version}-windows-x86_64.exe",
            f"fw-{version}-macos-arm64",
            f"fw-{version}-macos-x86_64",
        ]
        names = sorted(universal) + sorted(fw)
        self.assertEqual(26, len(names))
        self.assertTrue(names[22].startswith("fw-"))

        checker = ROOT / "scripts" / "check-updater-n-minus-one-compatibility.py"
        with tempfile.TemporaryDirectory() as temp:
            manifest = Path(temp) / "SHA256SUMS"
            manifest.write_text(
                "".join(f"{'a' * 64}  {name}\n" for name in names),
                encoding="ascii",
            )

            def run(
                previous: str, *extra: str, candidate: str = candidate_version
            ) -> subprocess.CompletedProcess[str]:
                return subprocess.run(
                    [
                        sys.executable,
                        str(checker),
                        "--previous-version",
                        previous,
                        "--candidate-version",
                        candidate,
                        "--manifest",
                        str(manifest),
                        *extra,
                    ],
                    check=False,
                    capture_output=True,
                    text=True,
                )

            legacy = run("0.24.3")
            self.assertEqual(1, legacy.returncode, legacy.stderr)
            self.assertIn("row 23:", legacy.stderr)
            self.assertEqual(0, run(previous_version).returncode)
            non_increasing = run(previous_version, candidate=previous_version)
            self.assertEqual(2, non_increasing.returncode)
            self.assertIn("newer than previous", non_increasing.stderr)
            self.assertEqual(2, run("9.9.9").returncode)
            acknowledgement = run(
                "0.24.3", "--acknowledge-v0243-manual-update"
            )
            self.assertEqual(2, acknowledgement.returncode)
            self.assertIn("unrecognized arguments", acknowledgement.stderr)

    def test_mutable_required_workflow_is_rejected(self) -> None:
        workflow = """
name: Example
on: push
permissions:
  contents: read
concurrency:
  group: example
jobs:
  test:
    runs-on: ubuntu-latest
    timeout-minutes: 5
    steps:
      - uses: actions/checkout@v5
      - uses: dtolnay/rust-toolchain@stable
"""
        violations = POLICY.validate_workflow("example.yml", workflow)
        self.assertTrue(any("latest runner aliases" in item for item in violations))
        self.assertTrue(any("full SHA" in item for item in violations))
        self.assertTrue(any("Rust must be pinned" in item for item in violations))

    def test_guardian_and_dependabot_automation_are_required(self) -> None:
        self.assertIn("ci-policy-guardian.yml", POLICY.REQUIRED_WORKFLOWS)
        self.assertIn("dependabot-auto-merge.yml", POLICY.REQUIRED_WORKFLOWS)
        self.assertIn("stateful-endurance.yml", POLICY.REQUIRED_WORKFLOWS)
        self.assertIn(".github/dependabot.yml", POLICY.REQUIRED_FILES)
        trusted_paths = POLICY.trusted_policy_paths(ROOT)
        self.assertIn("rust/.cargo/audit.toml", trusted_paths)
        self.assertIn("scripts/tests/test_check_ci_policy.py", trusted_paths)

    def test_write_all_and_unapproved_pull_request_target_are_rejected(self) -> None:
        excessive = """
name: Excessive
on: push
permissions: write-all
concurrency:
  group: excessive
jobs:
  test:
    runs-on: ubuntu-24.04
    timeout-minutes: 5
"""
        violations = POLICY.validate_workflow("excessive.yml", excessive)
        self.assertTrue(any("write-all" in item for item in violations))

        inline = excessive.replace("permissions: write-all", "permissions: {contents: write}")
        violations = POLICY.validate_workflow("inline.yml", inline)
        self.assertTrue(any("explicit block" in item for item in violations))

        untrusted_target = excessive.replace("on: push", "on: pull_request_target")
        violations = POLICY.validate_workflow("not-guardian.yml", untrusted_target)
        self.assertTrue(any("pull_request_target is guardian-only" in item for item in violations))

    def test_guardian_contract_is_fail_closed(self) -> None:
        violations = POLICY.validate_guardian_contract("name: CI Policy Guardian\n")
        self.assertTrue(any("trusted base checkout" in item for item in violations))
        self.assertTrue(any("PR blobs as data" in item for item in violations))
        self.assertTrue(any("immutable trusted policy" in item for item in violations))

    def test_dependabot_contract_requires_trusted_completed_ci(self) -> None:
        violations = POLICY.validate_dependabot_contract("name: Dependabot Auto Merge\n")
        self.assertTrue(any("workflow_run" in item for item in violations))
        self.assertTrue(any("trusted Dependabot actor" in item for item in violations))
        self.assertTrue(any("successful CI conclusion" in item for item in violations))

    def test_dependabot_contract_requires_exact_rebase_auto_merge(self) -> None:
        workflow_path = ROOT / ".github" / "workflows" / "dependabot-auto-merge.yml"
        current = workflow_path.read_text(encoding="utf-8")
        rebase = current.replace(
            "--auto --merge", "--auto --rebase --delete-branch"
        )
        self.assertEqual([], POLICY.validate_dependabot_contract(rebase))

        for disallowed in ("--merge", "--squash"):
            with self.subTest(disallowed=disallowed):
                candidate = rebase.replace(
                    "--rebase --delete-branch", f"{disallowed} --delete-branch"
                )
                violations = POLICY.validate_dependabot_contract(candidate)
                self.assertTrue(any("rebase auto-merge" in item for item in violations))

        duplicate = rebase + (
            '\n      - run: gh pr merge "$PR_NUMBER" '
            '--repo "$GITHUB_REPOSITORY" --auto --rebase --delete-branch\n'
        )
        violations = POLICY.validate_dependabot_contract(duplicate)
        self.assertTrue(any("exactly one" in item for item in violations))

        exact_line = (
            '        run: gh pr merge "$PR_NUMBER" '
            '--repo "$GITHUB_REPOSITORY" --auto --rebase --delete-branch'
        )
        for lookalike in (
            exact_line.replace("run: gh", "run: echo gh"),
            exact_line.replace("run: gh", "# gh"),
        ):
            with self.subTest(lookalike=lookalike.strip()):
                candidate = rebase.replace(exact_line, lookalike)
                violations = POLICY.validate_dependabot_contract(candidate)
                self.assertTrue(any("rebase auto-merge" in item for item in violations))

    def test_trusted_policy_update_allows_only_version_pins(self) -> None:
        checker = MODULE_PATH.read_text(encoding="utf-8")
        self.assertEqual(
            POLICY.normalize_trusted_policy("scripts/check_ci_policy.py", checker),
            POLICY.normalize_trusted_policy(
                "scripts/check_ci_policy.py",
                checker.replace('PINNED_RUST = "1.97.1"', 'PINNED_RUST = "1.98.0"'),
            ),
        )
        weakened = checker.replace(
            'violations.append(f"{name}: permissions write-all is forbidden")',
            "pass",
        )
        self.assertNotEqual(
            POLICY.normalize_trusted_policy("scripts/check_ci_policy.py", checker),
            POLICY.normalize_trusted_policy("scripts/check_ci_policy.py", weakened),
        )
        invalid_pin = checker.replace('PINNED_RUST = "1.97.1"', 'PINNED_RUST = "stable"')
        with mock.patch.object(Path, "read_text", return_value=invalid_pin):
            _, violations = POLICY.read_proposed_pins(ROOT)
        self.assertTrue(any("invalid PINNED_RUST" in item for item in violations))

        changed_revision = checker.replace(POLICY.PINNED_CARGO_AUDIT_REV, "1" * 40)
        self.assertNotEqual(
            POLICY.normalize_trusted_policy("scripts/check_ci_policy.py", checker),
            POLICY.normalize_trusted_policy("scripts/check_ci_policy.py", changed_revision),
        )

        guardian_path = ROOT / ".github" / "workflows" / "ci-policy-guardian.yml"
        guardian = guardian_path.read_text(encoding="utf-8")
        updated_action = guardian.replace(
            "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1",
            "actions/checkout@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa # candidate",
        )
        self.assertEqual(
            POLICY.normalize_trusted_policy(
                ".github/workflows/ci-policy-guardian.yml", guardian
            ),
            POLICY.normalize_trusted_policy(
                ".github/workflows/ci-policy-guardian.yml", updated_action
            ),
        )
        weakened_guardian = guardian.replace("contents: read", "contents: write")
        self.assertNotEqual(
            POLICY.normalize_trusted_policy(
                ".github/workflows/ci-policy-guardian.yml", guardian
            ),
            POLICY.normalize_trusted_policy(
                ".github/workflows/ci-policy-guardian.yml", weakened_guardian
            ),
        )

    def test_trusted_policy_set_rejects_structural_mutation(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            proposed_root = Path(temp_dir)
            for relative in POLICY.trusted_policy_paths(ROOT):
                source = ROOT / relative
                destination = proposed_root / relative
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(source, destination)
            self.assertEqual(
                [], POLICY.validate_trusted_policy_update(ROOT, proposed_root)
            )

            audit_path = proposed_root / "rust" / ".cargo" / "audit.toml"
            audit_text = audit_path.read_text(encoding="utf-8")
            audit_path.write_text(
                audit_text.replace(
                    "ignore = [",
                    'ignore = [\n    "RUSTSEC-2099-9999",',
                    1,
                ),
                encoding="utf-8",
            )
            violations = POLICY.validate_trusted_policy_update(ROOT, proposed_root)
            self.assertTrue(any("rust/.cargo/audit.toml" in item for item in violations))
            audit_path.write_text(audit_text, encoding="utf-8")

            ci_path = proposed_root / ".github" / "workflows" / "ci-cross-platform.yml"
            ci_text = ci_path.read_text(encoding="utf-8")
            ci_path.write_text(
                ci_text.replace("  contents: read", "  contents: write", 1),
                encoding="utf-8",
            )
            violations = POLICY.validate_trusted_policy_update(ROOT, proposed_root)
            self.assertTrue(any("ci-cross-platform.yml" in item for item in violations))

    def test_ci_contract_requires_audit_skip_safety(self) -> None:
        violations = POLICY.validate_ci_contract("name: CI Gate\nif: ${{ always() }}")
        self.assertTrue(any("Cargo change output" in item for item in violations))
        self.assertTrue(any("audit result in gate" in item for item in violations))
        self.assertTrue(any("Cargo safe-skip gate" in item for item in violations))

    def test_ci_contract_requires_repository_tooling_suite_regression(self) -> None:
        text = (ROOT / ".github" / "workflows" / "ci-cross-platform.yml").read_text(
            encoding="utf-8"
        )
        self.assertEqual([], POLICY.validate_ci_contract(text))
        required = {
            "python -m unittest discover -s scripts/tests": "repository tooling tests",
            "python scripts/check_repo_contract.py": "repository contract",
        }
        for token, expected in required.items():
            with self.subTest(token=token):
                self.assertIn(token, text)
                mutated = text.replace(token, "removed-repository-tooling-command", 1)
                violations = POLICY.validate_ci_contract(mutated)
                self.assertTrue(any(expected in item for item in violations), violations)

    def test_ci_contract_requires_both_windows_gnu_updater_variants_regression(self) -> None:
        text = (ROOT / ".github" / "workflows" / "ci-cross-platform.yml").read_text(
            encoding="utf-8"
        )
        self.assertEqual([], POLICY.validate_ci_contract(text))
        for token in (
            "windows-gnu-update-e2e:",
            "      - windows-gnu-update-e2e",
            "WINDOWS_GNU_UPDATE_RESULT",
            "windows-gnu-updater-build:",
            "      - windows-gnu-updater-build",
            "needs: [detect-changes, windows-gnu-updater-build]",
            "rust/target/x86_64-pc-windows-gnu/release/FlistWalker.exe",
            "rust/target/x86_64-pc-windows-gnu/release/fw.exe",
            "FLISTWALKER_UPDATE_PUBLIC_KEY_HEX: 79b5562e8fe654f94078b112e8a98ba7901f853ae695bed7e0e3910bad049664",
            "Variant = 'Universal'",
            "Variant = 'Fw'",
            "FLISTWALKER_UPDATE_E2E_PAYLOAD_Universal_V1",
            "FLISTWALKER_UPDATE_E2E_PAYLOAD_Fw_V1",
            "-Variant $case.Variant",
            "-Automated -CleanupSandbox",
            "-AppPath $artifact -UpdateBinaryPath $updatePayload",
            "$callerSigningKey = $env:FLISTWALKER_UPDATE_SIGNING_KEY_HEX",
            "if ($env:FLISTWALKER_UPDATE_SIGNING_KEY_HEX -cne $callerSigningKey)",
        ):
            with self.subTest(token=token):
                self.assertIn(token, text)
                mutated = text.replace(token, "removed-contract", 1)
                violations = POLICY.validate_ci_contract(mutated)
                self.assertTrue(
                    any(
                        "Windows GNU" in item
                        or "artifact" in item
                        or "manifest signer" in item
                        or "sandbox updater" in item
                        or "updater payload" in item
                        for item in violations
                    )
                )

    def test_heavy_ci_change_classification_regression(self) -> None:
        docs_changes = [
            ("M", "docs/CI_OPERATIONS.md"),
            ("A", "README.md"),
            ("M", ".github/release-template.md"),
        ]
        self.assertFalse(POLICY.heavy_ci_required_for_changes(docs_changes))

        for status, path in (
            ("M", "rust/src/updater/manifest.rs"),
            ("M", "scripts/check_ci_policy.py"),
            ("M", ".github/workflows/ci-cross-platform.yml"),
            ("M", "unknown-top-level.txt"),
            ("D", "docs/obsolete.md"),
            ("R100", "docs/renamed.md"),
        ):
            with self.subTest(status=status, path=path):
                self.assertTrue(POLICY.heavy_ci_required_for_changes([(status, path)]))

        self.assertTrue(POLICY.heavy_ci_required_for_changes([]))
        self.assertTrue(
            POLICY.heavy_ci_required_for_changes(docs_changes, base_known=False)
        )
        self.assertTrue(
            POLICY.heavy_ci_required_for_changes(docs_changes, diff_succeeded=False)
        )

    def test_heavy_ci_result_truth_table_regression(self) -> None:
        success = {
            "rust-test-build": "success",
            "windows-gnu-updater-build": "success",
            "windows-gnu-update-e2e": "success",
            "lint-and-coverage": "success",
        }
        skipped = {name: "skipped" for name in success}
        self.assertTrue(POLICY.heavy_ci_results_are_acceptable(True, success))
        self.assertTrue(POLICY.heavy_ci_results_are_acceptable(False, skipped))
        for name in success:
            with self.subTest(required_job=name):
                mutated = dict(success)
                mutated[name] = "skipped"
                self.assertFalse(
                    POLICY.heavy_ci_results_are_acceptable(True, mutated)
                )
            with self.subTest(skipped_job=name):
                mutated = dict(skipped)
                mutated[name] = "success"
                self.assertFalse(
                    POLICY.heavy_ci_results_are_acceptable(False, mutated)
                )

    def test_ci_contract_requires_fail_closed_heavy_ci_skip_regression(self) -> None:
        text = (ROOT / ".github" / "workflows" / "ci-cross-platform.yml").read_text(
            encoding="utf-8"
        )
        required = (
            "heavy_ci_required: ${{ steps.changes.outputs.heavy_ci_required }}",
            "fetch-depth: 0",
            "heavy_ci_required=true",
            "heavy_ci_required=false",
            'if [[ "$status" != "A" && "$status" != "M" ]]',
            "needs: detect-changes",
            "if: ${{ needs.detect-changes.outputs.heavy_ci_required == 'true' }}",
            "HEAVY_CI_REQUIRED: ${{ needs.detect-changes.outputs.heavy_ci_required }}",
            '[[ "$TEST_RESULT" == "skipped" ]]',
            '[[ "$WINDOWS_GNU_BUILD_RESULT" == "skipped" ]]',
            '[[ "$WINDOWS_GNU_UPDATE_RESULT" == "skipped" ]]',
            '[[ "$LINT_RESULT" == "skipped" ]]',
        )
        for token in required:
            with self.subTest(token=token):
                self.assertIn(token, text)
                mutated = text.replace(token, "removed-heavy-ci-contract", 1)
                self.assertTrue(POLICY.validate_ci_contract(mutated))

    def test_ci_contract_requires_non_linux_native_clippy_before_merge_regression(
        self,
    ) -> None:
        text = (ROOT / ".github" / "workflows" / "ci-cross-platform.yml").read_text(
            encoding="utf-8"
        )
        required_step = (
            "      - name: Run platform clippy\n"
            "        if: ${{ matrix.label != 'linux-native' }}\n"
            "        working-directory: ${{ matrix.workdir }}\n"
            "        shell: bash\n"
            "        run: cargo clippy --locked --all-targets -- -D warnings"
        )

        self.assertIn(required_step, text)
        self.assertEqual([], POLICY.validate_ci_contract(text))

        for token in (
            "matrix.label != 'linux-native'",
            "cargo clippy --locked --all-targets -- -D warnings",
        ):
            with self.subTest(token=token):
                mutated = text.replace(token, "removed-platform-clippy-contract", 1)
                violations = POLICY.validate_ci_contract(mutated)
                self.assertTrue(
                    any("clippy" in item and "native" in item for item in violations),
                    violations,
                )

        non_blocking = text.replace(
            required_step,
            required_step + "\n        continue-on-error: true",
            1,
        )
        ignored_failure = text.replace(
            "cargo clippy --locked --all-targets -- -D warnings",
            "cargo clippy --locked --all-targets -- -D warnings || true",
            1,
        )
        disabled_condition = text.replace(
            "matrix.label != 'linux-native'",
            "matrix.label != 'linux-native' && false",
            1,
        )
        custom_shell = text.replace(
            required_step,
            required_step.replace(
                "        shell: bash", "        shell: bash {0} || true"
            ),
            1,
        )
        custom_env = text.replace(
            required_step,
            required_step + "\n        env:\n          RUSTC_WRAPPER: 'true'",
            1,
        )
        duplicate = text.replace(required_step, required_step + "\n\n" + required_step, 1)
        without_step = text.replace(required_step, "", 1)
        prefix, lint_job = without_step.split("  lint-and-coverage:", 1)
        moved = prefix + "  lint-and-coverage:" + lint_job.replace(
            "    steps:\n", "    steps:\n" + required_step + "\n", 1
        )
        for label, mutated in (
            ("non-blocking", non_blocking),
            ("ignored failure", ignored_failure),
            ("disabled condition", disabled_condition),
            ("custom shell", custom_shell),
            ("custom env", custom_env),
            ("duplicate", duplicate),
            ("wrong job", moved),
        ):
            with self.subTest(label=label):
                violations = POLICY.validate_ci_contract(mutated)
                self.assertTrue(
                    any("clippy" in item and "native" in item for item in violations),
                    violations,
                )

    def test_release_contract_rejects_test_channel_material(self) -> None:
        release_text = (ROOT / ".github" / "workflows" / "release-tagged.yml").read_text(
            encoding="utf-8"
        )
        self.assertEqual([], POLICY.validate_release_contract(release_text))
        for token in (
            "FLISTWALKER_UPDATE_TEST_CHANNEL",
            "79b5562e8fe654f94078b112e8a98ba7901f853ae695bed7e0e3910bad049664",
            "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20",
        ):
            with self.subTest(token=token):
                violations = POLICY.validate_release_contract(release_text + "\n" + token)
                self.assertTrue(any("forbidden" in item for item in violations))

    def test_release_contract_requires_clippy_on_every_native_preflight_platform_regression(
        self,
    ) -> None:
        release_text = (ROOT / ".github" / "workflows" / "release-tagged.yml").read_text(
            encoding="utf-8"
        )
        required_step = (
            "      - name: Run clippy\n"
            "        working-directory: ${{ matrix.workdir }}\n"
            "        shell: bash\n"
            "        run: cargo clippy --locked --all-targets -- -D warnings"
        )

        self.assertIn(required_step, release_text)
        self.assertEqual([], POLICY.validate_release_contract(release_text))

        linux_only = required_step.replace(
            "        working-directory:",
            "        if: ${{ matrix.label == 'linux-native' }}\n"
            "        working-directory:",
        )
        mutated = release_text.replace(required_step, linux_only, 1)
        violations = POLICY.validate_release_contract(mutated)

        self.assertTrue(
            any("clippy" in item and "native" in item for item in violations),
            violations,
        )

        non_blocking = release_text.replace(
            required_step,
            required_step + "\n        continue-on-error: true",
            1,
        )
        ignored_failure = release_text.replace(
            "cargo clippy --locked --all-targets -- -D warnings",
            "cargo clippy --locked --all-targets -- -D warnings || true",
            1,
        )
        custom_shell = release_text.replace(
            required_step,
            required_step.replace(
                "        shell: bash", "        shell: bash {0} || true"
            ),
            1,
        )
        custom_env = release_text.replace(
            required_step,
            required_step + "\n        env:\n          RUSTC_WRAPPER: 'true'",
            1,
        )
        duplicate = release_text.replace(
            required_step, required_step + "\n\n" + required_step, 1
        )
        without_step = release_text.replace(required_step, "", 1)
        prefix, audit_job = without_step.split("  release-cargo-audit:", 1)
        moved = prefix + "  release-cargo-audit:" + audit_job.replace(
            "    steps:\n", "    steps:\n" + required_step + "\n", 1
        )
        for label, mutated in (
            ("non-blocking", non_blocking),
            ("ignored failure", ignored_failure),
            ("custom shell", custom_shell),
            ("custom env", custom_env),
            ("duplicate", duplicate),
            ("wrong job", moved),
        ):
            with self.subTest(label=label):
                violations = POLICY.validate_release_contract(mutated)
                self.assertTrue(
                    any("clippy" in item and "native" in item for item in violations),
                    violations,
                )

    def test_release_contract_requires_n_minus_one_latest_release_and_checker_regression(self) -> None:
        release_text = (ROOT / ".github" / "workflows" / "release-tagged.yml").read_text(
            encoding="utf-8"
        )
        self.assertEqual([], POLICY.validate_release_contract(release_text))
        invocation_at = release_text.index(
            "./scripts/check-updater-n-minus-one-compatibility.py"
        )
        for token in (
            'releases/latest" --jq .tag_name',
            "./scripts/check-updater-n-minus-one-compatibility.py",
            "--previous-version",
            "--candidate-version",
            "--manifest",
        ):
            with self.subTest(token=token):
                self.assertIn(token, release_text)
                if token.startswith("--"):
                    before = release_text[:invocation_at]
                    after = release_text[invocation_at:].replace(
                        token, "removed-n-minus-one-contract", 1
                    )
                    mutated = before + after
                else:
                    mutated = release_text.replace(token, "removed-n-minus-one-contract", 1)
                violations = POLICY.validate_release_contract(mutated)
                self.assertTrue(
                    any("N-1" in item or "latest published release" in item for item in violations),
                    violations,
                )

    def test_release_contract_requires_tag_free_candidate_mode_regression(self) -> None:
        release_text = (ROOT / ".github" / "workflows" / "release-tagged.yml").read_text(
            encoding="utf-8"
        )
        required_tokens = (
            "  workflow_dispatch:",
            "      version:",
            "        required: true",
            "        type: string",
            "  release-context:",
            "requested_tag=",
            "DEFAULT_BRANCH: ${{ github.event.repository.default_branch }}",
            'if [[ "$REF_NAME" != "$DEFAULT_BRANCH" ]]; then',
            "  assemble-release-bundle:",
            "      - name: Upload validated candidate bundle",
            "          retention-days: 14",
            "  create-draft-release:",
            "    if: ${{ github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v') }}",
        )
        for token in required_tokens:
            with self.subTest(token=token):
                self.assertIn(token, release_text)

        blocks = dict(POLICY._job_blocks(release_text))
        assembly = blocks["assemble-release-bundle"]
        publication = blocks["create-draft-release"]
        self.assertNotIn("contents: write", assembly)
        self.assertNotIn("gh release create", assembly)
        self.assertIn("contents: write", publication)
        self.assertIn("gh release create", publication)

        for token in required_tokens:
            with self.subTest(missing=token):
                mutated = release_text.replace(token, "removed-candidate-contract", 1)
                violations = POLICY.validate_release_contract(mutated)
                self.assertTrue(
                    any("candidate" in item or "draft" in item for item in violations),
                    violations,
                )

    def test_release_candidate_mode_keeps_publication_in_push_only_write_job(self) -> None:
        release_text = (ROOT / ".github" / "workflows" / "release-tagged.yml").read_text(
            encoding="utf-8"
        )
        blocks = dict(POLICY._job_blocks(release_text))
        publication = blocks["create-draft-release"]
        required_condition = (
            "    if: ${{ github.event_name == 'push' && "
            "startsWith(github.ref, 'refs/tags/v') }}"
        )

        self.assertIn(required_condition, publication)
        self.assertEqual(1, release_text.count("contents: write"))
        self.assertEqual(1, release_text.count("gh release create"))

        for replacement in (
            "    if: ${{ always() }}",
            "    if: ${{ github.event_name == 'workflow_dispatch' }}",
            "",
        ):
            with self.subTest(replacement=replacement):
                mutated = release_text.replace(required_condition, replacement, 1)
                violations = POLICY.validate_release_contract(mutated)
                self.assertTrue(any("draft" in item for item in violations), violations)

    def test_regression_release_contract_forbids_n_minus_one_bridge_bypass(self) -> None:
        release_text = (ROOT / ".github" / "workflows" / "release-tagged.yml").read_text(
            encoding="utf-8"
        )

        self.assertNotIn("acknowledge-v0243-manual-update", release_text)
        self.assertNotIn("bridge=()", release_text)
        self.assertNotIn('"${bridge[@]}"', release_text)

    def test_manual_self_update_cleanup_and_signing_environment_are_fail_closed(self) -> None:
        text = (ROOT / "scripts" / "manual-self-update-test.ps1").read_text(
            encoding="utf-8-sig"
        )
        required = (
            "SandboxDir must not already exist",
            ".flistwalker-update-sandbox-owner",
            "Assert-OwnedSandboxForCleanup",
            "Test-PathIsSameOrAncestor",
            "sandbox ownership sentinel does not match this run",
            "sandbox contains unexpected entries",
            "refusing cleanup of reparse-point sandbox",
            "sandbox contains reparse points",
            "Get-ProcessesForExecutablePath",
            "[switch]$Automated",
            "installed sandbox binary hash mismatch",
            "update transaction artifacts did not settle",
            "request escaped content root",
            "[System.Net.Sockets.TcpListener]::new",
            "$requestParts.Count -ge 2 -and $requestParts[0] -eq 'GET'",
            "[System.Text.Encoding]::UTF8.GetBytes('invalid request')",
            "$client.Dispose()",
            "$listener.Stop()",
            "$psi.EnvironmentVariables.Remove('FLISTWALKER_UPDATE_SIGNING_KEY_HEX')",
            "automated update payload must differ from the initial sandbox binary",
            "mixed-family updater payload discriminator requires different valid payload hashes",
            "counterpart family changed during $Variant update",
            "FLISTWALKER_UPDATE_E2E_OTHER_FAMILY_${Variant}_V1",
            "loopback update feed did not become ready within 5 seconds",
            "$psi.RedirectStandardError = $true",
            "[System.Collections.Generic.Stack[string]]::new()",
            "elseif ($entry.PSIsContainer)",
        )
        for token in required:
            with self.subTest(token=token):
                self.assertIn(token, text)
        cleanup = "Remove-Item -LiteralPath $cleanupPath -Recurse -Force"
        self.assertEqual(1, text.count(cleanup))
        self.assertNotIn("Remove-Item Env:FLISTWALKER_UPDATE_SIGNING_KEY_HEX", text)
        self.assertNotIn("[System.Net.HttpListener]", text)
        self.assertLess(text.index("Assert-OwnedSandboxForCleanup"), text.rindex(cleanup))
        self.assertLess(
            text.index(
                "$psi.EnvironmentVariables.Remove('FLISTWALKER_UPDATE_SIGNING_KEY_HEX')"
            ),
            text.index("[System.Diagnostics.Process]::Start($psi)"),
        )
        self.assertLess(
            text.index("$MixedFamilyPayloadsAreDistinct = $AssetHash -ne $OtherAssetHash"),
            text.index("[System.Diagnostics.Process]::Start($psi)"),
        )
        self.assertLess(
            text.index("installed sandbox binary hash mismatch"),
            text.index("counterpart family changed during $Variant update"),
        )

    def test_audit_change_paths_cover_nested_workspace_and_policy(self) -> None:
        relevant = [
            "rust/Cargo.toml",
            "rust/Cargo.lock",
            "tools/helper/Cargo.toml",
            "rust/.cargo/audit.toml",
            ".github/workflows/security-audit.yml",
            "scripts/check_ci_policy.py",
            "scripts/tests/test_check_ci_policy.py",
        ]
        for path in relevant:
            with self.subTest(path=path):
                self.assertTrue(POLICY.is_audit_relevant_path(path))
        self.assertFalse(POLICY.is_audit_relevant_path("docs/CI_OPERATIONS.md"))

    def test_audit_skip_truth_table(self) -> None:
        self.assertTrue(POLICY.audit_result_is_acceptable(True, "success"))
        self.assertFalse(POLICY.audit_result_is_acceptable(True, "skipped"))
        self.assertTrue(POLICY.audit_result_is_acceptable(False, "skipped"))
        self.assertFalse(POLICY.audit_result_is_acceptable(False, "success"))

    def test_monitor_workflows_reconcile_only_exact_bot_owned_issues(self) -> None:
        cases = {
            "security-audit.yml": "[security] Scheduled cargo audit failed",
            "ci-canary.yml": "[ci-canary] Latest environment compatibility failed",
        }
        for name, title in cases.items():
            with self.subTest(name=name):
                text = (ROOT / ".github" / "workflows" / name).read_text(
                    encoding="utf-8"
                )
                self.assertEqual(
                    [], POLICY.validate_monitor_issue_contract(name, text, title)
                )

    def test_monitor_issue_contract_rejects_tokens_moved_outside_recovery_job(self) -> None:
        name = "security-audit.yml"
        title = "[security] Scheduled cargo audit failed"
        text = (ROOT / ".github" / "workflows" / name).read_text(encoding="utf-8")
        success_condition = (
            "    if: ${{ success() && github.ref_name == "
            "github.event.repository.default_branch }}"
        )
        safe_selector = (
            '[.[] | select(.title == \\"$TITLE\\" and '
            '.author.login == \\"app/github-actions\\")] | first | .number // empty'
        )
        mutated = text.replace(
            success_condition,
            "    if: ${{ failure() }}",
            1,
        )
        head, separator, tail = mutated.rpartition(safe_selector)
        self.assertTrue(separator)
        mutated = head + ".[0].number // empty" + tail
        mutated += f"\n# {success_condition}\n# {safe_selector}\n"

        violations = POLICY.validate_monitor_issue_contract(name, mutated, title)
        self.assertTrue(
            any("success-only default-branch condition" in item for item in violations)
        )
        self.assertTrue(
            any(
                "safe exact-title bot-owner issue assignment" in item
                for item in violations
            )
        )

    def test_monitor_issue_contract_rejects_non_default_branch_mutation(self) -> None:
        cases = {
            "security-audit.yml": "[security] Scheduled cargo audit failed",
            "ci-canary.yml": "[ci-canary] Latest environment compatibility failed",
        }
        for name, title in cases.items():
            with self.subTest(name=name):
                text = (ROOT / ".github" / "workflows" / name).read_text(
                    encoding="utf-8"
                )
                mutated = text.replace(
                    "    if: ${{ success() && github.ref_name == "
                    "github.event.repository.default_branch }}",
                    "    if: ${{ success() }}",
                    1,
                )
                violations = POLICY.validate_monitor_issue_contract(
                    name, mutated, title
                )
                self.assertTrue(
                    any(
                        "success-only default-branch condition" in item
                        for item in violations
                    )
                )

    def test_monitor_issue_contract_rejects_recovery_tokens_hidden_in_comments(self) -> None:
        name = "security-audit.yml"
        title = "[security] Scheduled cargo audit failed"
        text = (ROOT / ".github" / "workflows" / name).read_text(encoding="utf-8")

        def replace_last(source: str, old: str, new: str) -> str:
            head, separator, tail = source.rpartition(old)
            self.assertTrue(separator)
            return head + new + tail

        needs = "    needs: audit"
        permission = "    permissions:\n      issues: write"
        title_line = f'          TITLE: "{title}"'
        close_line = next(
            line
            for line in text.splitlines()
            if line.lstrip().startswith("gh issue close")
        )
        mutated = replace_last(text, needs, "    # needs moved out of the job")
        mutated = replace_last(
            mutated, permission, "    permissions:\n      contents: read"
        )
        mutated = replace_last(mutated, title_line, "          # title removed")
        mutated = replace_last(mutated, close_line, "            # close removed")
        mutated += (
            f"\n# {needs}\n# {permission}\n# {title_line}\n# {close_line}\n"
        )

        violations = POLICY.validate_monitor_issue_contract(name, mutated, title)
        for expected in (
            "monitor dependency",
            "least-privilege issue permission",
            "exact issue title",
            "exactly one issue close command",
        ):
            with self.subTest(expected=expected):
                self.assertTrue(any(expected in item for item in violations))

    def test_monitor_issue_contract_rejects_query_override_wrong_close_and_extra_permission(
        self,
    ) -> None:
        name = "security-audit.yml"
        title = "[security] Scheduled cargo audit failed"
        text = (ROOT / ".github" / "workflows" / name).read_text(encoding="utf-8")
        close_line = next(
            line
            for line in text.splitlines()
            if line.lstrip().startswith("gh issue close")
        )
        mutated = text.replace(
            close_line,
            close_line.replace('"$issue_number"', '"$victim"'),
            1,
        )
        assignment = next(
            line
            for line in reversed(mutated.splitlines())
            if line.lstrip().startswith('issue_number="$(gh issue list')
        )
        head, separator, tail = mutated.rpartition(assignment)
        self.assertTrue(separator)
        mutated = head + assignment + "; issue_number=1" + tail
        recovery_permission = "    permissions:\n      issues: write\n    steps:"
        head, separator, tail = mutated.rpartition(recovery_permission)
        self.assertTrue(separator)
        mutated = (
            head
            + "    permissions:\n      issues: write\n      actions: read\n    steps:"
            + tail
        )

        violations = POLICY.validate_monitor_issue_contract(name, mutated, title)
        for expected in (
            "safe exact-title bot-owner issue assignment",
            "issue-number recovery close target",
            "least-privilege issue permission",
        ):
            with self.subTest(expected=expected):
                self.assertTrue(any(expected in item for item in violations))


if __name__ == "__main__":
    unittest.main()

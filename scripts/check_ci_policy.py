#!/usr/bin/env python3
"""Validate repository CI reliability and least-privilege contracts."""

from __future__ import annotations

import re
import shlex
import sys
from pathlib import Path


PINNED_RUST = "1.97.1"
PINNED_CARGO_AUDIT_REV = "8fd04ff6ab0f95e3be8e30d819e54051d889da24"
AUDIT_LOCK_SHA256 = "706ae64be594c5e95979667dcf28b488fc1dfd3e659877682afb9b769ffa8d41"
CARGO_AUDIT_REPOSITORY = "https://github.com/rustsec/rustsec.git"
PINNED_CARGO_LLVM_COV = "0.8.7"
AUDIT_JOBS = {
    "ci-cross-platform.yml": "cargo-audit",
    "security-audit.yml": "audit",
    "release-tagged.yml": "release-cargo-audit",
}
REQUIRED_WORKFLOWS = {
    "ci-cross-platform.yml",
    "ci-policy-guardian.yml",
    "ci-canary.yml",
    "dependabot-auto-merge.yml",
    "security-audit.yml",
    "perf-regression.yml",
    "stateful-endurance.yml",
    "release-tagged.yml",
}
REQUIRED_FILES = {".github/dependabot.yml"}
MACOS_POLICY_FILES = {"scripts/verify_macos.py", "scripts/tests/test_verify_macos.py"}
COVERAGE_POLICY_FILES = {
    "scripts/linux_coverage_diagnostics.py",
    "scripts/linux_coverage_runner.py",
    "scripts/linux_coverage_gdb.py",
}
PUBLIC_EVIDENCE_POLICY_FILES = {
    "scripts/check_public_evidence.py",
    "scripts/pre_push_public_evidence.py",
    "scripts/tests/test_check_public_evidence.py",
    ".githooks/pre-push",
}
ALLOWED_WRITE_PERMISSIONS = {
    "ci-canary.yml": {"issues"},
    "dependabot-auto-merge.yml": {"contents", "pull-requests"},
    "release-tagged.yml": {"contents"},
    "security-audit.yml": {"issues"},
}
MONITOR_ISSUE_TITLES = {
    "ci-canary.yml": "[ci-canary] Latest environment compatibility failed",
    "security-audit.yml": "[security] Scheduled cargo audit failed",
}
MONITOR_NEEDS = {
    "ci-canary.yml": "latest-compatibility",
    "security-audit.yml": "audit",
}
LATEST_RUNNER_RE = re.compile(r"\b(?:ubuntu|windows|macos)-latest\b")
ACTION_RE = re.compile(r"^\s*(?:-\s*)?uses:\s*([^@\s]+)@([^\s#]+)", re.MULTILINE)
SHA_RE = re.compile(r"^[0-9a-f]{40}$")
PIN_ASSIGNMENT_RE = re.compile(
    r'(?m)^(PINNED_(?:RUST|CARGO_LLVM_COV) = ")[^"]+("\s*)$'
)
ACTION_LINE_RE = re.compile(
    r"(?m)^(\s*uses:\s*[^@\s]+@)[0-9a-f]{40}(\s+#.*)?$"
)
RUNNER_GENERATION_RE = re.compile(r"\b(ubuntu|windows|macos)-[0-9][A-Za-z0-9.-]*\b")
WORKFLOW_VERSION_LINE_RE = re.compile(
    r"(?m)^(\s*(?:RUST_VERSION|CARGO_LLVM_COV_VERSION|toolchain):\s*)"
    r"[0-9]+\.[0-9]+\.[0-9]+(\s*)$"
)
TOOLCHAIN_CHANNEL_RE = re.compile(
    r'(?m)^(\s*channel\s*=\s*")[0-9]+\.[0-9]+\.[0-9]+("\s*)$'
)
PIN_NAMES = ("PINNED_RUST", "PINNED_CARGO_LLVM_COV")
AUDIT_RELEVANT_PATH_RE = re.compile(
    r"(^|/)Cargo\.(toml|lock)$|^rust/\.cargo/audit\.toml$|"
    r"^\.github/workflows/(ci-cross-platform|security-audit)\.yml$|"
    r"^scripts/(check_ci_policy\.py|tests/test_check_ci_policy\.py)$"
)
DOCS_ONLY_PATH_RE = re.compile(
    r"^(?:docs/.*|README\.md|README-ja\.md|CHANGELOG\.md|AGENTS\.md|LICENSE|"
    r"THIRD_PARTY_NOTICES\.txt|\.github/ISSUE_TEMPLATE/.*|"
    r"\.github/release-template\.md)$"
)


def _job_blocks(text: str) -> list[tuple[str, str]]:
    marker = "\njobs:\n"
    if marker not in text:
        return []
    jobs_text = text.split(marker, 1)[1]
    return re.findall(
        r"(?ms)^  ([A-Za-z0-9_-]+):\n(.*?)(?=^  [A-Za-z0-9_-]+:\n|\Z)",
        jobs_text,
    )


def _named_step_blocks(job_block: str, step_name: str) -> list[str]:
    return re.findall(
        rf"(?ms)(^      - name: {re.escape(step_name)}\n.*?)(?=^      - |\Z)",
        job_block,
    )


def _audit_install_arguments() -> list[str]:
    return ["--path", "./cargo-audit", "--locked", "--force"]


def _audit_install_block() -> str:
    # The upstream lock still contains three yanked Serde packages. Bind the
    # entire replacement lock before any of the tool's build scripts can run.
    lines = [
        "set -euo pipefail",
        'audit_src="$(mktemp -d)"',
        'git -C "$audit_src" init --quiet',
        f'git -C "$audit_src" fetch --depth 1 {CARGO_AUDIT_REPOSITORY} {PINNED_CARGO_AUDIT_REV}',
        f'git -C "$audit_src" checkout --quiet --detach {PINNED_CARGO_AUDIT_REV}',
        'cd "$audit_src"',
        f"cargo +{PINNED_RUST} update -p serde@1.0.229 --precise 1.0.230",
        f'echo "{AUDIT_LOCK_SHA256}  Cargo.lock" | sha256sum --check -',
        " ".join([f"cargo +{PINNED_RUST} install cargo-audit", *_audit_install_arguments()]),
    ]
    return "|\n          " + "\n          ".join(lines)


def _validate_blocking_audit_job(workflow_name: str, text: str) -> list[str]:
    job_name = AUDIT_JOBS[workflow_name]
    violation = (
        f"{workflow_name}: {job_name} must install locked cargo-audit from the pinned "
        "upstream commit and run the blocking audit"
    )
    blocks = [block for name, block in _job_blocks(text) if name == job_name]
    if len(blocks) != 1:
        return [violation]

    job = blocks[0]
    # Validate the canonical job properties so quoted, duplicate, or alternate
    # YAML keys cannot introduce a condition or make an audit failure optional.
    properties = re.findall(r"(?m)^    ([^\s#].*)$", job)
    property_names = [line.split(":", 1)[0] for line in properties]
    required_properties = {"name", "runs-on", "timeout-minutes", "defaults", "steps"}
    if workflow_name == "ci-cross-platform.yml":
        required_properties.update(("if", "needs"))
        if "if: ${{ needs.detect-changes.outputs.cargo_changed == 'true' }}" not in properties:
            return [violation]
        if "needs: detect-changes" not in properties:
            return [violation]
    elif workflow_name == "release-tagged.yml":
        required_properties.add("needs")
        if "needs: release-context" not in properties:
            return [violation]
    if set(property_names) != required_properties or len(property_names) != len(required_properties):
        return [violation]
    if job.count("    defaults:\n      run:\n        shell: bash\n        working-directory: rust\n") != 1:
        return [violation]
    install = _audit_install_block()
    previous_step = -1
    for step_name, command in (("Install cargo-audit", install), ("Run cargo audit", "cargo audit")):
        steps = _named_step_blocks(job, step_name)
        if len(steps) != 1 or steps[0].strip() != f"- name: {step_name}\n        run: {command}":
            return [violation]
        step_offset = job.index(steps[0])
        if step_offset <= previous_step:
            return [violation]
        previous_step = step_offset
    return []


def _validate_blocking_clippy_step(
    text: str,
    *,
    workflow_name: str,
    job_name: str,
    step_name: str,
    expected_if: str | None,
) -> list[str]:
    violation = (
        f"{workflow_name}: {job_name} must contain exactly one blocking native clippy step"
    )
    job_blocks = [block for name, block in _job_blocks(text) if name == job_name]
    if len(job_blocks) != 1:
        return [violation]

    job_block = job_blocks[0]
    steps = _named_step_blocks(job_block, step_name)
    if len(steps) != 1:
        return [violation]

    step = steps[0]
    required_properties = (
        "        working-directory: ${{ matrix.workdir }}",
        "        shell: bash",
        "        run: cargo clippy --locked --all-targets -- -D warnings",
    )
    step_lines = step.splitlines()
    if any(step_lines.count(line) != 1 for line in required_properties):
        return [violation]
    expected_property_keys = ["working-directory", "shell", "run"]
    if expected_if is not None:
        expected_property_keys.insert(0, "if")
    actual_property_keys = re.findall(r"(?m)^        ([A-Za-z0-9_-]+):", step)
    if actual_property_keys != expected_property_keys:
        return [violation]

    if expected_if is None:
        if re.search(r"(?m)^        if:", step):
            return [violation]
    elif step_lines.count(f"        if: {expected_if}") != 1 or len(
        re.findall(r"(?m)^        if:", step)
    ) != 1:
        return [violation]

    if re.search(r"(?m)^    continue-on-error:", job_block) or re.search(
        r"(?m)^        continue-on-error:", step
    ):
        return [violation]
    return []


def is_audit_relevant_path(path: str) -> bool:
    return AUDIT_RELEVANT_PATH_RE.search(path) is not None


def audit_result_is_acceptable(cargo_changed: bool, audit_result: str) -> bool:
    expected = "success" if cargo_changed else "skipped"
    return audit_result == expected


def heavy_ci_required_for_changes(
    changes: list[tuple[str, str]],
    *,
    base_known: bool = True,
    diff_succeeded: bool = True,
) -> bool:
    if not base_known or not diff_succeeded or not changes:
        return True
    # Regression guard: skip is an allowlist of ordinary documentation edits.
    # Renames, deletes, and unknown paths must run heavy CI rather than guessing.
    return any(
        status not in {"A", "M"} or DOCS_ONLY_PATH_RE.fullmatch(path) is None
        for status, path in changes
    )


def heavy_ci_results_are_acceptable(
    heavy_ci_required: bool, results: dict[str, str]
) -> bool:
    expected = "success" if heavy_ci_required else "skipped"
    required_jobs = {
        "rust-test-build",
        "windows-gnu-updater-build",
        "windows-gnu-update-e2e",
        "lint-and-coverage",
    }
    return results.keys() == required_jobs and all(
        result == expected for result in results.values()
    )


def normalize_trusted_policy(name: str, text: str) -> str:
    if name == "scripts/check_ci_policy.py":
        return PIN_ASSIGNMENT_RE.sub(r'\1<PIN>\2', text)
    if name.startswith(".github/workflows/"):
        normalized = ACTION_LINE_RE.sub(r"\1<ACTION_SHA>", text)
        normalized = RUNNER_GENERATION_RE.sub(r"\1-<GENERATION>", normalized)
        return WORKFLOW_VERSION_LINE_RE.sub(r"\1<VERSION>\2", normalized)
    if name == "rust/rust-toolchain.toml":
        return TOOLCHAIN_CHANNEL_RE.sub(r'\1<VERSION>\2', text)
    return text


def trusted_policy_paths(root: Path) -> set[str]:
    workflows = root / ".github" / "workflows"
    paths = {
        path.relative_to(root).as_posix()
        for pattern in ("*.yml", "*.yaml")
        for path in workflows.glob(pattern)
    }
    paths.update(
        {
            ".github/dependabot.yml",
            "rust/.cargo/audit.toml",
            "rust/rust-toolchain.toml",
            "scripts/check_ci_policy.py",
            "scripts/tests/test_check_ci_policy.py",
        }
    )
    # Keep both hosted coverage and local macOS checks byte-for-byte immutable.
    paths.update(COVERAGE_POLICY_FILES, MACOS_POLICY_FILES, PUBLIC_EVIDENCE_POLICY_FILES)
    return paths


def read_proposed_pins(root: Path) -> tuple[dict[str, str], list[str]]:
    text = (root / "scripts" / "check_ci_policy.py").read_text(encoding="utf-8")
    pins: dict[str, str] = {}
    violations: list[str] = []
    for name in PIN_NAMES:
        match = re.search(rf'(?m)^{name} = "([0-9]+\.[0-9]+\.[0-9]+)"\s*$', text)
        if match is None:
            violations.append(f"scripts/check_ci_policy.py: invalid {name} version pin")
        else:
            pins[name] = match.group(1)
    return pins, violations


def validate_trusted_policy_update(trusted_root: Path, proposed_root: Path) -> list[str]:
    violations: list[str] = []
    trusted_paths = trusted_policy_paths(trusted_root)
    proposed_paths = trusted_policy_paths(proposed_root)
    if trusted_paths != proposed_paths:
        added = sorted(proposed_paths - trusted_paths)
        removed = sorted(trusted_paths - proposed_paths)
        violations.append(
            f"immutable trusted policy file set changed; added={added}, removed={removed}"
        )
    for relative in sorted(trusted_paths | proposed_paths):
        trusted = trusted_root / relative
        proposed = proposed_root / relative
        if not trusted.is_file() or not proposed.is_file():
            violations.append(f"{relative}: immutable trusted policy file is missing")
            continue
        if relative in COVERAGE_POLICY_FILES or relative in MACOS_POLICY_FILES or relative in PUBLIC_EVIDENCE_POLICY_FILES:
            changed = trusted.read_bytes() != proposed.read_bytes()
        else:
            trusted_text = normalize_trusted_policy(relative, trusted.read_text(encoding="utf-8"))
            proposed_text = normalize_trusted_policy(relative, proposed.read_text(encoding="utf-8"))
            changed = trusted_text != proposed_text
        if changed:
            violations.append(
                f"{relative}: immutable trusted policy changed outside approved runner/action/tool pins"
            )
    return violations


def validate_canary_toolchain_contract(text: str) -> list[str]:
    """Require executable latest-channel commands, not installer/comment tokens.

    Like the native-clippy contract, accept only the repository's canonical
    blocking step shape. The nested rust-toolchain file must not select the pin.
    """
    violation = "ci-canary.yml: latest-compatibility requires explicit stable blocking test and clippy steps"
    jobs = [block for name, block in _job_blocks(text) if name == "latest-compatibility"]
    if len(jobs) != 1:
        return [violation]
    job = jobs[0]
    if re.search(r"(?m)^    (?:if|continue-on-error)[ \t]*:", job):
        return [violation]
    for name, command in (("Run tests", "test --locked"),
                          ("Run clippy", "clippy --locked --all-targets -- -D warnings")):
        steps = _named_step_blocks(job, name)
        expected = (f"      - name: {name}\n"
                    "        working-directory: rust\n"
                    f"        run: cargo +stable {command}")
        if len(steps) != 1 or steps[0].strip() != expected.strip():
            return [violation]
    return []


def validate_workflow(name: str, text: str) -> list[str]:
    violations: list[str] = []
    is_canary = name == "ci-canary.yml"
    is_guardian = name == "ci-policy-guardian.yml"
    if is_canary:
        violations.extend(validate_canary_toolchain_contract(text))

    uses_pull_request_target = re.search(r"\bpull_request_target\b", text) is not None
    if uses_pull_request_target and not is_guardian:
        violations.append(f"{name}: pull_request_target is guardian-only")
    if is_guardian and not uses_pull_request_target:
        violations.append(f"{name}: guardian must use pull_request_target")
    if "permissions:" not in text:
        violations.append(f"{name}: explicit permissions are required")
    for permission_line in re.findall(
        r"(?m)^[ \t]*permissions:[ \t]*([^\r\n]*)$", text
    ):
        if permission_line.strip():
            if "write-all" in permission_line:
                violations.append(f"{name}: permissions write-all is forbidden")
            else:
                violations.append(f"{name}: permissions must use an explicit block")
    allowed_writes = ALLOWED_WRITE_PERMISSIONS.get(name, set())
    for permission in re.findall(r"(?m)^\s+([a-z-]+):\s*write\s*$", text):
        if permission not in allowed_writes:
            violations.append(f"{name}: {permission}: write is not allowed")
    if "concurrency:" not in text:
        violations.append(f"{name}: workflow concurrency is required")
    if "ImageVersion" not in text:
        violations.append(f"{name}: hosted runner image version must be recorded")
    if not is_canary and LATEST_RUNNER_RE.search(text):
        violations.append(f"{name}: latest runner aliases are canary-only")

    for action, ref in ACTION_RE.findall(text):
        if not SHA_RE.fullmatch(ref):
            violations.append(f"{name}: action {action}@{ref} is not pinned to a full SHA")

    for job_name, block in _job_blocks(text):
        if "runs-on:" in block and "timeout-minutes:" not in block:
            violations.append(f"{name}: job {job_name} needs timeout-minutes")

    for cache_block in (
        block
        for block in re.split(r"(?m)^[ \t]*- name:", text)
        if re.search(r"(?m)^\s*uses:\s*actions/cache@", block)
    ):
        if "~/.cargo/bin" in cache_block:
            violations.append(f"{name}: cache must not include ~/.cargo/bin")
        if "rust/target" in cache_block:
            violations.append(f"{name}: cache must not include rust/target")

    if not is_canary and "rust-toolchain@" in text and f"toolchain: {PINNED_RUST}" not in text:
        violations.append(f"{name}: Rust must be pinned to {PINNED_RUST}")
    # A local source path is valid only once, inside the verified audit job.
    audit_installs = re.findall(r"\bcargo(?:[ \t]+\+\S+)?[ \t]+install[ \t]+cargo-audit\b", text)
    if len(audit_installs) != int(name in AUDIT_JOBS):
        violations.append(f"{name}: unexpected cargo-audit install count")
    # Parse one shell command so comments/adjacent commands cannot lend a pin.
    for install in re.finditer(
        r"\bcargo(?:[ \t]+\+\S+)?[ \t]+install[ \t]+(?:cargo-audit|cargo-llvm-cov)",
        text,
    ):
        command = text[install.start():].splitlines()[0]
        lexer = shlex.shlex(command, posix=True, punctuation_chars=";&|")
        lexer.whitespace_split = True
        tokens = []
        try:
            for token in lexer:
                if token and all(char in ";&|" for char in token):
                    break
                tokens.append(token)
        except ValueError:
            violations.append(f"{name}: invalid Cargo tool install command")
            continue
        toolchain = tokens[1][1:] if tokens[1].startswith("+") else None
        tool_index = 3 if toolchain is not None else 2
        if len(tokens) <= tool_index:
            violations.append(f"{name}: incomplete Cargo tool install command")
            continue
        tool = tokens[tool_index]
        if tool not in {"cargo-audit", "cargo-llvm-cov"}:
            violations.append(f"{name}: unrecognized pinned Cargo tool {tool}")
            continue
        arguments = tokens[tool_index + 1:]
        if tool == "cargo-audit":
            if arguments != _audit_install_arguments():
                violations.append(
                    f"{name}: cargo-audit must be pinned to the locked upstream commit "
                    f"{PINNED_CARGO_AUDIT_REV}"
                )
            if toolchain != PINNED_RUST:
                violations.append(f"{name}: cargo-audit install Rust must be pinned to {PINNED_RUST}")
            continue
        expected = PINNED_CARGO_LLVM_COV
        positions = [index for index, token in enumerate(arguments) if token == "--version"]
        if (len(positions) != 1 or positions[0] + 1 >= len(arguments)
                or arguments[positions[0] + 1] != expected):
            violations.append(f"{name}: {tool} must be pinned to {expected}")
        if toolchain is not None and toolchain != PINNED_RUST:
            violations.append(f"{name}: {tool} install Rust must be pinned to {PINNED_RUST}")

    if name in AUDIT_JOBS:
        violations.extend(_validate_blocking_audit_job(name, text))
    return violations


def validate_guardian_contract(text: str) -> list[str]:
    violations: list[str] = []
    required_tokens = {
        "pull request target trigger": "pull_request_target:",
        "master branch scope": "      - master",
        "read-only contents permission": "permissions:\n  contents: read",
        "trusted base checkout": "ref: ${{ github.event.pull_request.base.sha }}",
        "checkout credential isolation": "persist-credentials: false",
        "PR blobs as data": "git/blobs/$blob_sha",
        "recursive PR tree as data": "git/trees/$HEAD_SHA?recursive=1",
        "trusted checker execution": 'python scripts/check_ci_policy.py --guardian "$PROPOSED_ROOT"',
        "immutable trusted policy": "--guardian",
        "public evidence hook executable": '.path == ".githooks/pre-push" and .type == "blob" and .mode == "100755"',
    }
    required_tokens.update({f"coverage helper data path {relative}": f'or .path == "{relative}"'
                            for relative in sorted(COVERAGE_POLICY_FILES)})
    required_tokens.update({f"macOS verification data path {relative}": f'or .path == "{relative}"'
                            for relative in sorted(MACOS_POLICY_FILES)})
    required_tokens.update({f"public evidence data path {relative}": f'or .path == "{relative}"'
                            for relative in sorted(PUBLIC_EVIDENCE_POLICY_FILES)})
    for label, token in required_tokens.items():
        if token not in text:
            violations.append(f"ci-policy-guardian.yml: missing {label}")
    forbidden_tokens = {
        "PR code checkout": "ref: ${{ github.event.pull_request.head.sha }}",
        "secret access": "secrets.",
        "cache": "actions/cache@",
        "artifact upload": "actions/upload-artifact@",
        "artifact download": "actions/download-artifact@",
    }
    for label, token in forbidden_tokens.items():
        if token in text:
            violations.append(f"ci-policy-guardian.yml: forbidden {label}")
    return violations


def validate_dependabot_contract(text: str) -> list[str]:
    violations: list[str] = []
    required_tokens = {
        "workflow_run trigger": "workflow_run:",
        "trusted completed CI workflow": "      - CI Cross Platform",
        "completed event": "      - completed",
        "pull request event": "github.event.workflow_run.event == 'pull_request'",
        "successful CI conclusion": "github.event.workflow_run.conclusion == 'success'",
        "trusted Dependabot actor": "github.event.workflow_run.actor.login == 'dependabot[bot]'",
    }
    for label, token in required_tokens.items():
        if token not in text:
            violations.append(f"dependabot-auto-merge.yml: missing {label}")
    expected = (
        'gh pr merge "$PR_NUMBER" --repo "$GITHUB_REPOSITORY" '
        "--auto --rebase --delete-branch"
    )
    merge_mentions = [line for line in text.splitlines() if "gh pr merge" in line]
    exact_pattern = re.compile(rf"^\s*run:\s+{re.escape(expected)}\s*$")
    exact_commands = [line for line in merge_mentions if exact_pattern.fullmatch(line)]
    if len(merge_mentions) != 1 or len(exact_commands) != 1:
        violations.append(
            "dependabot-auto-merge.yml: exactly one gh pr merge command is required"
        )
    if len(exact_commands) != 1:
        violations.append(
            "dependabot-auto-merge.yml: missing exact rebase auto-merge command"
        )
    if any(
        re.search(r"(?:^|\s)--(?:merge|squash)(?:\s|$)", line)
        for line in merge_mentions
    ):
        violations.append(
            "dependabot-auto-merge.yml: merge and squash modes are forbidden"
        )
    return violations


def _validate_coverage_diagnostic_steps(job_block: str) -> list[str]:
    violation = "ci-cross-platform.yml: coverage diagnostics must be blocking and publish only the sanitized report after every attempted run"
    coverage = _named_step_blocks(job_block, "Generate coverage report")
    uploads = _named_step_blocks(job_block, "Upload Linux fault diagnostics")
    debugger = _named_step_blocks(job_block, "Install Linux fault debugger")
    if any(len(steps) != 1 for steps in (coverage, uploads, debugger)):
        return [violation]
    step, upload, install = coverage[0], uploads[0], debugger[0]
    command = ("        run: python3 ../scripts/linux_coverage_diagnostics.py -- cargo llvm-cov "
               "--locked --workspace --lcov --output-path target/llvm-cov/lcov.info --fail-under-lines 75")
    if (re.findall(r"(?m)^        ([A-Za-z0-9_-]+):", step) != ["id", "run"]
            or step.splitlines().count("        id: coverage") != 1
            or step.splitlines().count(command) != 1
            or re.search(r"(?m)^    continue-on-error:", job_block)):
        return [violation]
    required = (
        "        if: ${{ always() && steps.coverage.outcome != 'skipped' }}",
        "          name: linux-coverage-diagnostics-${{ github.run_id }}-${{ github.run_attempt }}",
        "          path: ${{ runner.temp }}/flistwalker-linux-coverage/report.json",
        "          retention-days: 14",
        "          if-no-files-found: error",
    )
    if (any(upload.splitlines().count(line) != 1 for line in required)
            or re.findall(r"(?m)^        ([A-Za-z0-9_-]+):", upload) != ["if", "uses", "with"]
            or re.findall(r"(?m)^          ([A-Za-z0-9_-]+):", upload) != ["name", "path", "retention-days", "if-no-files-found"]
            or len(re.findall(r"(?m)^        uses: actions/upload-artifact@[0-9a-f]{40}(?:\s+#.*)?$", upload)) != 1):
        return [violation]
    expected_install = ("      - name: Install Linux fault debugger\n"
                        "        run: |\n"
                        "          sudo apt-get update\n"
                        "          sudo apt-get install --no-upgrade --no-install-recommends -y gdb")
    if install.strip() != expected_install.strip():
        return [violation]
    return []


def validate_ci_contract(text: str) -> list[str]:
    violations: list[str] = []
    required_tokens = {
        "CI Gate job": "name: CI Gate",
        "always aggregation": "if: ${{ always() }}",
        "Cargo change output": "cargo_changed",
        "heavy CI change output": "heavy_ci_required: ${{ steps.changes.outputs.heavy_ci_required }}",
        "heavy CI default": "heavy_ci_required=true",
        "documentation-only skip": "heavy_ci_required=false",
        "rename/delete fail closed": 'if [[ "$status" != "A" && "$status" != "M" ]]',
        "workspace Cargo manifests": "Cargo\\.(toml|lock)$",
        "audit configuration": r"rust/\.cargo/audit\.toml",
        "audit workflow": r".github/workflows/security-audit\.yml",
        "policy implementation": r"scripts/check_ci_policy\.py",
        "policy tests": r"scripts/tests/test_check_ci_policy\.py",
        "repository tooling tests": "python -m unittest discover -s scripts/tests",
        "repository contract": "python scripts/check_repo_contract.py",
        "audit result in gate": "AUDIT_RESULT",
        "Cargo safe-skip gate": "CARGO_CHANGED",
        "required audit success check": '[[ "$AUDIT_RESULT" == "success" ]]',
        "non-Cargo audit skip check": '[[ "$AUDIT_RESULT" == "skipped" ]]',
        "master push trigger": "      - master",
        "pull request trigger": "  pull_request:",
        "policy gate dependency": "      - ci-policy",
        "test gate dependency": "      - rust-test-build",
        "Windows GNU producer job": "windows-gnu-updater-build:",
        "Windows GNU producer gate dependency": "      - windows-gnu-updater-build",
        "Windows GNU producer gate result": "WINDOWS_GNU_BUILD_RESULT",
        "Windows GNU updater E2E job": "windows-gnu-update-e2e:",
        "Windows GNU updater gate dependency": "      - windows-gnu-update-e2e",
        "Windows GNU updater gate result": "WINDOWS_GNU_UPDATE_RESULT",
        "Windows GNU producer dependency": "needs: [detect-changes, windows-gnu-updater-build]",
        # Regression guard: Universal and fw are independently self-updatable;
        # dropping either artifact, marker, or loop variant must fail VM-009.
        "Windows GNU Universal artifact path": "rust/target/x86_64-pc-windows-gnu/release/FlistWalker.exe",
        "Windows GNU fw artifact path": "rust/target/x86_64-pc-windows-gnu/release/fw.exe",
        "manifest signer public key": "FLISTWALKER_UPDATE_PUBLIC_KEY_HEX: 79b5562e8fe654f94078b112e8a98ba7901f853ae695bed7e0e3910bad049664",
        "test-channel public key": "FLISTWALKER_UPDATE_TEST_CHANNEL",
        "Windows GNU Universal updater variant": "Variant = 'Universal'",
        "Windows GNU fw updater variant": "Variant = 'Fw'",
        "sandbox updater invocation": "-Automated -CleanupSandbox",
        "Universal updater payload marker": "FLISTWALKER_UPDATE_E2E_PAYLOAD_Universal_V1",
        "fw updater payload marker": "FLISTWALKER_UPDATE_E2E_PAYLOAD_Fw_V1",
        "sandbox updater variant argument": "-Variant $case.Variant",
        "distinct updater payload invocation": "-AppPath $artifact -UpdateBinaryPath $updatePayload",
        "Windows GNU caller signing key snapshot": "$callerSigningKey = $env:FLISTWALKER_UPDATE_SIGNING_KEY_HEX",
        "Windows GNU caller signing key preservation": "if ($env:FLISTWALKER_UPDATE_SIGNING_KEY_HEX -cne $callerSigningKey)",
        "audit gate dependency": "      - cargo-audit",
        "lint gate dependency": "      - lint-and-coverage",
        "heavy CI gate input": "HEAVY_CI_REQUIRED: ${{ needs.detect-changes.outputs.heavy_ci_required }}",
        "heavy test skip check": '[[ "$TEST_RESULT" == "skipped" ]]',
        "heavy GNU build skip check": '[[ "$WINDOWS_GNU_BUILD_RESULT" == "skipped" ]]',
        "heavy updater skip check": '[[ "$WINDOWS_GNU_UPDATE_RESULT" == "skipped" ]]',
        "heavy lint skip check": '[[ "$LINT_RESULT" == "skipped" ]]',
    }
    for label, token in required_tokens.items():
        if token not in text:
            violations.append(f"ci-cross-platform.yml: missing {label}")
    for family in ("ubuntu", "windows", "macos"):
        if re.search(rf"\b{family}-[0-9][A-Za-z0-9.-]*\b", text) is None:
            violations.append(f"ci-cross-platform.yml: missing {family} runner generation")
    blocks = dict(_job_blocks(text))
    policy_block = blocks.get("ci-policy", "")
    evidence_steps = _named_step_blocks(policy_block, "Check public evidence")
    checkout_steps = _named_step_blocks(policy_block, "Checkout")
    expected_evidence = """        shell: bash
        env:
          PR_BASE_SHA: ${{ github.event.pull_request.base.sha }}
          PR_HEAD_SHA: ${{ github.event.pull_request.head.sha }}
          PUSH_BEFORE_SHA: ${{ github.event.before }}
        run: |
          set -euo pipefail
          if [[ "$GITHUB_EVENT_NAME" == "pull_request" ]]; then
            base="$PR_BASE_SHA"
            head="$PR_HEAD_SHA"
          elif [[ "$GITHUB_EVENT_NAME" == "push" ]]; then
            base="$PUSH_BEFORE_SHA"
            head="$GITHUB_SHA"
          else
            exit 1
          fi
          [[ "$base" =~ ^[0-9a-f]{40}$ && "$head" =~ ^[0-9a-f]{40}$ ]]
          python3 -I scripts/check_public_evidence.py --base "$base" --head "$head" --commits-only --check-commits --redact-paths"""
    if (len(evidence_steps) != 1
            or evidence_steps[0].rstrip() != ("      - name: Check public evidence\n" + expected_evidence)
            or len(checkout_steps) != 1
            or "          fetch-depth: 0" not in checkout_steps[0]
            or "          persist-credentials: false" not in checkout_steps[0]
            or re.search(r"(?m)^    (?:if|continue-on-error)\s*:", policy_block)
            or '[[ "$POLICY_RESULT" == "success" ]]' not in blocks.get("ci-gate", "")):
        violations.append("ci-cross-platform.yml: missing blocking exact-range public evidence check")
    violations.extend(_validate_coverage_diagnostic_steps(blocks.get("lint-and-coverage", "")))
    violations.extend(
        _validate_blocking_clippy_step(
            text,
            workflow_name="ci-cross-platform.yml",
            job_name="rust-test-build",
            step_name="Run platform clippy",
            expected_if="${{ matrix.label != 'linux-native' }}",
        )
    )
    detect_block = blocks.get("detect-changes", "")
    native = blocks.get("rust-test-build", "")
    selectors = _named_step_blocks(detect_block, "Select native runners")
    routing = (
        'event == "pull_request" and owner.get("type") == author.get("type") == "User"',
        'and owner.get("id") and author.get("id") == owner["id"]',
        'and repo.get("id") and source.get("id") == repo["id"]',
        'master_push = event == "push" and payload.get("ref") == "refs/heads/master"',
        'if not (owner_pr or master_push):',
    )
    if (len(selectors) != 1
            or any(line not in selectors[0] for line in routing)
            or "      native_matrix: ${{ steps.runners.outputs.native_matrix }}" not in detect_block
            or "      matrix: ${{ fromJSON(needs.detect-changes.outputs.native_matrix) }}" not in native
            or "    runs-on: ${{ matrix.os }}" not in native):
        violations.append("ci-cross-platform.yml: missing owner-only native matrix routing")
    for step, command in (("Run tests", "test --locked"), ("Build release", "build --release --locked")):
        matches = _named_step_blocks(native, step)
        expected = [f"      - name: {step}", "        working-directory: ${{ matrix.workdir }}",
                    f"        run: cargo {command}"]
        if len(matches) != 1 or matches[0].rstrip().splitlines() != expected:
            violations.append(f"ci-cross-platform.yml: missing blocking native {step}")
    if "fetch-depth: 0" not in detect_block:
        violations.append(
            "ci-cross-platform.yml: change detection must fetch the event base commit"
        )
    heavy_condition = (
        "if: ${{ needs.detect-changes.outputs.heavy_ci_required == 'true' }}"
    )
    for job in ("rust-test-build", "windows-gnu-updater-build", "lint-and-coverage"):
        block = blocks.get(job, "")
        if "needs: detect-changes" not in block or heavy_condition not in block:
            violations.append(
                f"ci-cross-platform.yml: {job} must depend on fail-closed heavy CI detection"
            )
    e2e_block = blocks.get("windows-gnu-update-e2e", "")
    if (
        "needs: [detect-changes, windows-gnu-updater-build]" not in e2e_block
        or heavy_condition not in e2e_block
    ):
        violations.append(
            "ci-cross-platform.yml: Windows GNU updater E2E must depend only on its producer and change detection"
        )
    public_key = (
        "FLISTWALKER_UPDATE_PUBLIC_KEY_HEX: "
        "79b5562e8fe654f94078b112e8a98ba7901f853ae695bed7e0e3910bad049664"
    )
    if public_key not in blocks.get("windows-gnu-updater-build", ""):
        violations.append(
            "ci-cross-platform.yml: Windows GNU producer is missing the manifest signer public key"
        )
    if public_key not in e2e_block:
        violations.append(
            "ci-cross-platform.yml: Windows GNU updater E2E is missing the test public key"
        )
    if "cargo-audit:" not in text or "needs: detect-changes" not in text:
        violations.append("ci-cross-platform.yml: Cargo audit must depend on change detection")
    if text.count("WINDOWS_GNU_UPDATE_RESULT") != 3:
        violations.append(
            "ci-cross-platform.yml: Windows GNU updater gate result must be wired into env and assertion"
        )
    if text.count("WINDOWS_GNU_BUILD_RESULT") != 3:
        violations.append(
            "ci-cross-platform.yml: Windows GNU producer gate result must be wired into env and assertion"
        )
    release_block = text.split("windows-gnu-update-e2e:", 1)[0]
    if "FLISTWALKER_UPDATE_SIGNING_KEY_HEX" in release_block:
        violations.append("ci-cross-platform.yml: test signing key must not enter build jobs")
    return violations


def validate_release_contract(text: str) -> list[str]:
    violations: list[str] = []
    forbidden_test_material = {
        "test-channel compile flag": "FLISTWALKER_UPDATE_TEST_CHANNEL",
        "test-channel public key": "79b5562e8fe654f94078b112e8a98ba7901f853ae695bed7e0e3910bad049664",
        "test-channel signing key": "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20",
    }
    for label, token in forbidden_test_material.items():
        if token in text:
            violations.append(f"release-tagged.yml: contains forbidden {label}")
    violations.extend(
        _validate_blocking_clippy_step(
            text,
            workflow_name="release-tagged.yml",
            job_name="release-preflight",
            step_name="Run clippy",
            expected_if=None,
        )
    )
    required_candidate_contract = {
        "candidate workflow_dispatch trigger": "  workflow_dispatch:",
        "candidate version input": "      version:",
        "candidate required version input": "        required: true",
        "candidate typed version input": "        type: string",
        "candidate release context job": "  release-context:",
        "candidate validated tag resolution": "requested_tag=",
        "candidate default branch context": (
            "DEFAULT_BRANCH: ${{ github.event.repository.default_branch }}"
        ),
        "candidate default branch guard": (
            'if [[ "$REF_NAME" != "$DEFAULT_BRANCH" ]]; then'
        ),
        "candidate bundle assembly job": "  assemble-release-bundle:",
        "candidate artifact upload": "      - name: Upload validated candidate bundle",
        "candidate artifact retention": "          retention-days: 14",
        "draft publication job": "  create-draft-release:",
        "draft push-only condition": (
            "    if: ${{ github.event_name == 'push' && "
            "startsWith(github.ref, 'refs/tags/v') }}"
        ),
    }
    for label, token in required_candidate_contract.items():
        if token not in text:
            violations.append(f"release-tagged.yml: missing {label}")
    dispatch_input = (
        "  workflow_dispatch:\n"
        "    inputs:\n"
        "      version:\n"
        '        description: "Candidate version tag (vX.Y.Z)"\n'
        "        required: true\n"
        "        type: string"
    )
    if dispatch_input not in text:
        violations.append(
            "release-tagged.yml: candidate dispatch input contract is incomplete"
        )
    if (
        '            requested_tag="$INPUT_VERSION"' not in text
        or '            requested_tag="$REF_NAME"' not in text
    ):
        violations.append(
            "release-tagged.yml: candidate/tag release context must resolve both events"
        )

    blocks = _job_blocks(text)
    assembly_blocks = [block for name, block in blocks if name == "assemble-release-bundle"]
    publication_blocks = [block for name, block in blocks if name == "create-draft-release"]
    if len(assembly_blocks) != 1:
        violations.append(
            "release-tagged.yml: candidate bundle assembly job must be unique"
        )
    else:
        assembly = assembly_blocks[0]
        if "contents: write" in assembly or "gh release create" in assembly:
            violations.append(
                "release-tagged.yml: candidate bundle assembly must not publish"
            )
    if len(publication_blocks) != 1:
        violations.append("release-tagged.yml: draft publication job must be unique")
    else:
        publication = publication_blocks[0]
        push_only_condition = (
            "    if: ${{ github.event_name == 'push' && "
            "startsWith(github.ref, 'refs/tags/v') }}"
        )
        if push_only_condition not in publication:
            violations.append(
                "release-tagged.yml: draft publication must be push-tag-only"
            )
        if "contents: write" not in publication or "gh release create" not in publication:
            violations.append(
                "release-tagged.yml: draft publication must own the only release write"
            )
    if text.count("contents: write") != 1 or text.count("gh release create") != 1:
        violations.append(
            "release-tagged.yml: draft publication must be the unique write path"
        )

    required_n_minus_one = {
        "latest published release lookup": (
            'previous_tag="$(gh api "repos/${GITHUB_REPOSITORY}/releases/latest" '
            "--jq .tag_name)\""
        ),
        # Regression guard: validate the contiguous trusted invocation, not loose
        # argument tokens or a compatibility acknowledgement that may occur in
        # unrelated release steps. N-1 incompatibility is always release-blocking.
        "N-1 compatibility checker invocation": (
            "python3 ./scripts/check-updater-n-minus-one-compatibility.py \\\n"
            '            --previous-version "$previous_version" \\\n'
            '            --candidate-version "$candidate_version" \\\n'
            "            --manifest release-bundle/SHA256SUMS"
        ),
    }
    for label, token in required_n_minus_one.items():
        if token not in text:
            violations.append(f"release-tagged.yml: missing {label}")
    for forbidden_bridge in (
        "acknowledge-v0243-manual-update",
        "bridge=()",
        '"${bridge[@]}"',
    ):
        if forbidden_bridge in text:
            violations.append(
                "release-tagged.yml: N-1 compatibility bypass is forbidden"
            )
    return violations


def validate_monitor_issue_contract(name: str, text: str, title: str) -> list[str]:
    violations: list[str] = []
    blocks = _job_blocks(text)
    report_blocks = [block for job, block in blocks if job == "report-failure"]
    recovery_blocks = [
        block for job, block in blocks if job == "resolve-recovered-issue"
    ]
    if len(report_blocks) != 1:
        violations.append(f"{name}: exactly one report-failure job is required")
    if len(recovery_blocks) != 1:
        violations.append(f"{name}: exactly one resolve-recovered-issue job is required")
    if len(report_blocks) != 1 or len(recovery_blocks) != 1:
        return violations

    report = report_blocks[0]
    recovery = recovery_blocks[0]
    needs = MONITOR_NEEDS[name]
    safe_query = (
        '--json number,title,author --jq "[.[] | select(.title == '
        '\\"$TITLE\\" and .author.login == \\"app/github-actions\\")] '
        '| first | .number // empty"'
    )
    default_branch_guard = (
        "github.ref_name == github.event.repository.default_branch"
    )
    def exact_line(value: str) -> str:
        return rf"(?m)^{re.escape(value)}$"

    safe_assignment = (
        '          issue_number="$(gh issue list --repo "$GITHUB_REPOSITORY" '
        '--state open --search "in:title $TITLE" --limit 100 '
        + safe_query
        + ')"'
    )
    issue_only_permissions = (
        r"(?m)^    permissions:\n      issues: write\n    steps:$"
    )
    required_by_job = {
        "report-failure": (
            report,
            {
                "monitor dependency": exact_line(f"    needs: {needs}"),
                "failure-only default-branch condition": exact_line(
                    "    if: ${{ failure() && " + default_branch_guard + " }}"
                ),
                "least-privilege issue permission": issue_only_permissions,
                "exact issue title": exact_line(f'          TITLE: "{title}"'),
                "safe exact-title bot-owner issue assignment": exact_line(
                    safe_assignment
                ),
                "failure issue-number comment target": exact_line(
                    '            gh issue comment "$issue_number" --repo '
                    '"$GITHUB_REPOSITORY" --body "$body"'
                ),
                "failure issue creation": exact_line(
                    '            gh issue create --repo "$GITHUB_REPOSITORY" '
                    '--title "$TITLE" --body "$body"'
                ),
            },
        ),
        "resolve-recovered-issue": (
            recovery,
            {
                "monitor dependency": exact_line(f"    needs: {needs}"),
                "success-only default-branch condition": exact_line(
                    "    if: ${{ success() && " + default_branch_guard + " }}"
                ),
                "least-privilege issue permission": issue_only_permissions,
                "exact issue title": exact_line(f'          TITLE: "{title}"'),
                "safe exact-title bot-owner issue assignment": exact_line(
                    safe_assignment
                ),
                "issue-number recovery close target": exact_line(
                    '            gh issue close "$issue_number" --repo '
                    '"$GITHUB_REPOSITORY" --reason completed '
                    '--comment "Recovered: $RUN_URL"'
                ),
            },
        ),
    }
    for job, (block, required_patterns) in required_by_job.items():
        for label, pattern in required_patterns.items():
            if re.search(pattern, block) is None:
                violations.append(f"{name}: {job} missing {label}")
        if len(re.findall(r"(?m)^\s+issue_number=", block)) != 1:
            violations.append(
                f"{name}: {job} must contain exactly one issue_number assignment"
            )
        if len(re.findall(r"(?m)^    permissions:$", block)) != 1:
            violations.append(
                f"{name}: {job} must contain exactly one permissions block"
            )

    if re.search(r"(?m)^\s+gh issue close ", report):
        violations.append(f"{name}: report-failure must not close issues")
    if len(re.findall(r"(?m)^\s+gh issue close ", recovery)) != 1:
        violations.append(
            f"{name}: resolve-recovered-issue must contain exactly one issue close command"
        )
    if re.search(r"(?m)^\s+gh issue (?:create|comment) ", recovery):
        violations.append(
            f"{name}: resolve-recovered-issue must not create or separately comment on issues"
        )
    return violations


def validate_indexing_perf_contract(text: str) -> list[str]:
    """Freeze the observation route and failure evidence, without timing ceilings."""
    # A commented-out trigger/step cannot supply an active contract token.
    text = "\n".join(line for line in text.split("\n") if not line.lstrip().startswith("#"))
    violations: list[str] = []

    def require(ok: bool, label: str) -> None:
        if not ok:
            violations.append("perf-regression.yml: " + label)

    jobs = dict(_job_blocks(text))
    legacy, indexing = jobs.get("perf-regression", ""), jobs.get("indexing-contention", "")
    require(set(jobs) == {"perf-regression", "indexing-contention"}, "exact legacy/indexing jobs")
    require("    if: ${{ github.event_name == 'schedule' || !inputs.indexing_calibration }}\n" in legacy,
            "legacy schedule/default-manual route")
    require("    if: ${{ github.event_name == 'schedule' || inputs.indexing_calibration }}\n" in indexing,
            "indexing schedule/explicit-manual route")
    require(re.search(r"(?m)^  workflow_dispatch:\n    inputs:\n      indexing_calibration:\n"
                      r"        description: [^\n]+\n        type: boolean\n"
                      r"        required: false\n        default: false\n", text) is not None,
            "explicit boolean dispatch with legacy default")
    require('    - cron: "0 18 * * 1"\n' in text, "existing weekly schedule")
    require("    runs-on: ubuntu-24.04\n" in indexing and
            "    timeout-minutes: 90\n" in indexing, "numbered runner/bounded indexing job")
    require("    strategy:\n      fail-fast: false\n      matrix:\n"
            "        group: [f1, matched, stable]\n    defaults:\n" in indexing,
            "all three fixed groups and independent failure evidence")
    require(re.search(r"(?m)^    continue-on-error:", indexing) is None, "indexing job cannot hide failure")

    def step(block: str, name: str) -> str:
        matches = _named_step_blocks(block, name)
        require(len(matches) == 1, "one " + name + " step")
        return matches[0] if len(matches) == 1 else ""

    def command(block: str) -> list[str]:
        multiline = re.search(r"(?m)^        run: \|\n((?:          .*\n|\n)*)", block)
        line = re.search(r"(?m)^        run: ([^\n]+)$", block)
        body = multiline[1] if multiline else line[1] if line else ""
        try:
            return shlex.split(body.replace("\\\n", ""), comments=True)
        except ValueError:
            return []

    legacy_tests = (
        ("Run heavy FileList perf regression test", "perf_filelist_stream_is_faster_than_metadata_probe_baseline", False),
        ("Run heavy walker perf regression test", "perf_walker_classification_is_faster_than_eager_metadata_resolution", False),
        ("Run adaptive walker metrics perf test", "perf_adaptive_walker_reports_local_dataset_metrics", False),
        ("Run TC-156 search cold warm query-shape regression", "perf_search_100k_cold_warm_query_shapes", True),
    )
    require("        working-directory: rust\n" in legacy, "legacy Rust working directory")
    for label, name, release in legacy_tests:
        block = step(legacy, label)
        expected = ["cargo", "test"] + (["--release", "--locked"] if release else [])
        expected += [name, "--lib", "--", "--ignored", "--nocapture"]
        require(command(block) == expected and "        if:" not in block and
                "continue-on-error:" not in block, "unchanged mandatory " + name)

    block = step(indexing, "Collect fixed indexing observations")
    expected = ["python3", "scripts/indexing_perf.py", "collect", "--root", "$GITHUB_WORKSPACE",
                "--group", "$INDEXING_GROUP", "--revision", "$GITHUB_SHA", "--output",
                "$RUNNER_TEMP/indexing-contention-$INDEXING_GROUP", "--build-timeout", "1800",
                "--measurement-timeout", "2700"]
    require(command(block) == expected and "continue-on-error:" not in block and
            "        if:" not in block, "source-bound bounded collection cannot hide failure")
    require("        env:\n          INDEXING_GROUP: ${{ matrix.group }}\n        run:" in block,
            "actual matrix selector without local/runtime overrides")
    artifact = step(indexing, "Retain indexing evidence")
    require("        if: ${{ always() }}\n" in artifact and
            re.search(r"(?m)^        uses: actions/upload-artifact@[0-9a-f]{40}", artifact) is not None,
            "always retain success/failure evidence")
    paths = ("          path: |\n"
             "            ${{ runner.temp }}/indexing-contention-${{ matrix.group }}/receipt.json\n"
             "            ${{ runner.temp }}/indexing-contention-${{ matrix.group }}/summary.json\n"
             "            ${{ runner.temp }}/indexing-contention-${{ matrix.group }}/*.log\n"
             "          if-no-files-found: error\n          retention-days: 14\n")
    require(paths in artifact and "continue-on-error:" not in artifact, "raw/receipt/log evidence retained for14days")
    for job in (legacy, indexing):
        cache = step(job, "Cache Cargo downloads")
        require("          path: |\n            ~/.cargo/registry/index\n"
                "            ~/.cargo/registry/cache\n            ~/.cargo/git/db\n          key:" in cache,
                "cache only Cargo download data")
    return violations


def collect_violations(root: Path) -> list[str]:
    workflows = root / ".github" / "workflows"
    violations: list[str] = []

    workflow_paths = sorted({*workflows.glob("*.yml"), *workflows.glob("*.yaml")})
    existing = {path.name for path in workflow_paths}
    for missing in sorted(REQUIRED_WORKFLOWS - existing):
        violations.append(f"missing workflow: {missing}")

    for path in workflow_paths:
        text = path.read_text(encoding="utf-8")
        violations.extend(validate_workflow(path.name, text))
        if path.name == "ci-cross-platform.yml":
            violations.extend(validate_ci_contract(text))
        elif path.name == "perf-regression.yml":
            violations.extend(validate_indexing_perf_contract(text))
        elif path.name == "release-tagged.yml":
            violations.extend(validate_release_contract(text))
        elif path.name == "ci-policy-guardian.yml":
            violations.extend(validate_guardian_contract(text))
        elif path.name == "dependabot-auto-merge.yml":
            violations.extend(validate_dependabot_contract(text))
        if path.name in MONITOR_ISSUE_TITLES:
            violations.extend(
                validate_monitor_issue_contract(
                    path.name, text, MONITOR_ISSUE_TITLES[path.name]
                )
            )

        if path.name != "ci-cross-platform.yml" and "name: CI Gate" in text:
            violations.append(f"{path.name}: CI Gate name is reserved")
        if path.name != "ci-policy-guardian.yml" and "name: CI Policy Guardian" in text:
            violations.append(f"{path.name}: CI Policy Guardian name is reserved")

    for required in sorted(REQUIRED_FILES):
        if not (root / required).is_file():
            violations.append(f"missing required file: {required}")

    toolchain = root / "rust" / "rust-toolchain.toml"
    if not toolchain.exists() or f'channel = "{PINNED_RUST}"' not in toolchain.read_text(
        encoding="utf-8"
    ):
        violations.append(f"rust/rust-toolchain.toml: channel must be {PINNED_RUST}")

    audit_config = root / "rust" / ".cargo" / "audit.toml"
    if not audit_config.exists():
        violations.append("rust/.cargo/audit.toml: centralized advisory exceptions are required")

    return violations


def main() -> int:
    trusted_root = Path(__file__).resolve().parents[1]
    if len(sys.argv) == 3 and sys.argv[1] == "--guardian":
        root = Path(sys.argv[2]).resolve()
        violations = validate_trusted_policy_update(trusted_root, root)
        pins, pin_violations = read_proposed_pins(root)
        violations.extend(pin_violations)
        for name, value in pins.items():
            globals()[name] = value
        violations.extend(collect_violations(root))
    elif len(sys.argv) <= 2:
        root = Path(sys.argv[1]).resolve() if len(sys.argv) == 2 else trusted_root
        violations = collect_violations(root)
    else:
        print("usage: check_ci_policy.py [repository-root] | --guardian repository-root")
        return 2
    if violations:
        for violation in violations:
            print(f"ERROR: {violation}")
        return 1
    print("CI policy check passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())

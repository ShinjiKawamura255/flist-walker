#!/usr/bin/env python3
"""Deterministic regression tests for the N-1 updater compatibility gate."""

from __future__ import annotations

import subprocess
import sys
import tempfile
from pathlib import Path


def run(
    script: Path,
    manifest: Path,
    previous: str,
    candidate: str,
    acknowledge: bool = False,
) -> subprocess.CompletedProcess[str]:
    command = [
        sys.executable,
        str(script),
        "--previous-version",
        previous,
        "--candidate-version",
        candidate,
        "--manifest",
        str(manifest),
    ]
    if acknowledge:
        command.append("--acknowledge-v0243-manual-update")
    return subprocess.run(command, check=False, capture_output=True, text=True)


def release_inventory(version: str) -> list[str]:
    names = [
        f"FlistWalker-{version}-linux-x86_64",
        f"FlistWalker-{version}-linux-x86_64.tar.gz",
        f"FlistWalker-{version}-linux-x86_64.README.txt",
        f"FlistWalker-{version}-linux-x86_64.LICENSE.txt",
        f"FlistWalker-{version}-linux-x86_64.THIRD_PARTY_NOTICES.txt",
        f"fw-{version}-linux-x86_64",
        f"FlistWalker-{version}-windows-x86_64.exe",
        f"FlistWalker-{version}-windows-x86_64.zip",
        f"FlistWalker-{version}-windows-x86_64.README.txt",
        f"FlistWalker-{version}-windows-x86_64.LICENSE.txt",
        f"FlistWalker-{version}-windows-x86_64.THIRD_PARTY_NOTICES.txt",
        f"fw-{version}-windows-x86_64.exe",
    ]
    for arch in ("arm64", "x86_64"):
        names.extend(
            [
                f"FlistWalker-{version}-macos-{arch}",
                f"FlistWalker-{version}-macos-{arch}-app.zip",
                f"FlistWalker-{version}-macos-{arch}.tar.gz",
                f"FlistWalker-{version}-macos-{arch}.README.txt",
                f"FlistWalker-{version}-macos-{arch}.LICENSE.txt",
                f"FlistWalker-{version}-macos-{arch}.THIRD_PARTY_NOTICES.txt",
                f"fw-{version}-macos-{arch}",
            ]
        )
    # The release workflow runs `sha256sum *`: the published v0.24.5 manifest
    # contains every FlistWalker-* row before the four fw-* rows.
    names.sort(key=lambda name: (name.startswith("fw-"), name))
    assert len(names) == 26
    assert all(name.startswith("FlistWalker-") for name in names[:22])
    assert all(name.startswith("fw-") for name in names[22:])
    return names


def write_manifest(path: Path, names: list[str], digest: str) -> None:
    path.write_text(
        "".join(f"{digest}  {name}\n" for name in names), encoding="ascii"
    )


def test_regression_v0243_rejects_exact_v0244_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.24.4")
    write_manifest(manifest, names, digest)

    result = run(script, manifest, "0.24.3", "0.24.4")

    assert result.returncode == 1, result.stderr
    first_fw_row = names.index("fw-0.24.4-linux-x86_64") + 1
    assert first_fw_row == 23
    assert f"row {first_fw_row}" in result.stderr, result.stderr


def test_regression_v0243_bridge_acknowledgement_cannot_bypass_failure(
    script: Path, manifest: Path, digest: str
) -> None:
    write_manifest(manifest, release_inventory("0.24.4"), digest)

    result = run(script, manifest, "0.24.3", "0.24.4", acknowledge=True)

    assert result.returncode == 2, result.stderr


def test_regression_v0244_accepts_exact_v0245_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    write_manifest(manifest, release_inventory("0.24.5"), digest)

    result = run(script, manifest, "0.24.4", "0.24.5")

    assert result.returncode == 0, result.stderr


def test_regression_v0245_accepts_exact_v0250_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    write_manifest(manifest, release_inventory("0.25.0"), digest)

    result = run(script, manifest, "0.24.5", "0.25.0")

    assert result.returncode == 0, result.stderr


def test_regression_v0250_accepts_exact_v0251_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    write_manifest(manifest, release_inventory("0.25.1"), digest)

    result = run(script, manifest, "0.25.0", "0.25.1")

    assert result.returncode == 0, result.stderr


def test_regression_v0251_accepts_exact_v0260_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    write_manifest(manifest, release_inventory("0.26.0"), digest)

    result = run(script, manifest, "0.25.1", "0.26.0")

    assert result.returncode == 0, result.stderr


def test_regression_v0260_accepts_exact_v0270_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    write_manifest(manifest, release_inventory("0.27.0"), digest)

    result = run(script, manifest, "0.26.0", "0.27.0")

    assert result.returncode == 0, result.stderr


def test_regression_v0270_accepts_exact_v0271_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    write_manifest(manifest, release_inventory("0.27.1"), digest)

    result = run(script, manifest, "0.27.0", "0.27.1")

    assert result.returncode == 0, result.stderr


def test_regression_v0271_accepts_exact_v0280_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    write_manifest(manifest, release_inventory("0.28.0"), digest)

    result = run(script, manifest, "0.27.1", "0.28.0")

    assert result.returncode == 0, result.stderr


def test_regression_v0280_accepts_exact_v0290_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.29.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)

    result = run(script, manifest, "0.28.0", "0.29.0")

    assert result.returncode == 0, result.stderr


def test_regression_v0290_accepts_exact_v0300_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.30.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)

    result = run(script, manifest, "0.29.0", "0.30.0")

    assert result.returncode == 0, result.stderr


def test_regression_v0300_accepts_exact_v0301_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.30.1")
    assert len(names) == 26
    write_manifest(manifest, names, digest)

    result = run(script, manifest, "0.30.0", "0.30.1")

    assert result.returncode == 0, result.stderr


def test_regression_v0301_accepts_exact_v0302_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.30.2")
    assert len(names) == 26
    write_manifest(manifest, names, digest)

    result = run(script, manifest, "0.30.1", "0.30.2")

    assert result.returncode == 0, result.stderr


def test_regression_v0302_accepts_exact_v0310_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.31.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)

    result = run(script, manifest, "0.30.2", "0.31.0")

    assert result.returncode == 0, result.stderr


def test_regression_v0302_rejects_non_increasing_versions(
    script: Path, manifest: Path, digest: str
) -> None:
    for candidate in ("0.30.2", "0.30.1"):
        write_manifest(manifest, release_inventory(candidate), digest)
        result = run(script, manifest, "0.30.2", candidate)
        assert result.returncode == 2, (candidate, result.stderr)
        assert "newer than previous" in result.stderr, result.stderr


def test_regression_v0310_accepts_exact_v0311_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.31.1")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.31.0", "0.31.1")
    assert result.returncode == 0, result.stderr


def test_regression_v0310_rejects_non_increasing_versions(
    script: Path, manifest: Path, digest: str
) -> None:
    for candidate in ("0.31.0", "0.30.2"):
        write_manifest(manifest, release_inventory(candidate), digest)
        result = run(script, manifest, "0.31.0", candidate)
        assert result.returncode == 2, (candidate, result.stderr)
        assert "newer than previous" in result.stderr, result.stderr


def test_regression_v0311_accepts_exact_v0320_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.32.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.31.1", "0.32.0")
    assert result.returncode == 0, result.stderr


def test_regression_v0311_rejects_non_increasing_versions(
    script: Path, manifest: Path, digest: str
) -> None:
    for candidate in ("0.31.1", "0.31.0"):
        write_manifest(manifest, release_inventory(candidate), digest)
        result = run(script, manifest, "0.31.1", candidate)
        assert result.returncode == 2, (candidate, result.stderr)
        assert "newer than previous" in result.stderr, result.stderr


def test_regression_v0320_accepts_exact_v0321_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.32.1")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.32.0", "0.32.1")
    assert result.returncode == 0, result.stderr


def test_regression_v0320_rejects_non_increasing_versions(
    script: Path, manifest: Path, digest: str
) -> None:
    for candidate in ("0.32.0", "0.31.1"):
        write_manifest(manifest, release_inventory(candidate), digest)
        result = run(script, manifest, "0.32.0", candidate)
        assert result.returncode == 2, (candidate, result.stderr)
        assert "newer than previous" in result.stderr, result.stderr


def test_regression_v0321_accepts_exact_v0330_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.33.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.32.1", "0.33.0")
    assert result.returncode == 0, result.stderr


def test_regression_v0321_rejects_non_increasing_versions(
    script: Path, manifest: Path, digest: str
) -> None:
    for candidate in ("0.32.1", "0.32.0"):
        write_manifest(manifest, release_inventory(candidate), digest)
        result = run(script, manifest, "0.32.1", candidate)
        assert result.returncode == 2, (candidate, result.stderr)
        assert "newer than previous" in result.stderr, result.stderr


def test_regression_v0330_accepts_exact_v0331_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.33.1")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.33.0", "0.33.1")
    assert result.returncode == 0, result.stderr


def test_regression_v0330_rejects_non_increasing_versions(
    script: Path, manifest: Path, digest: str
) -> None:
    for candidate in ("0.33.0", "0.32.1"):
        write_manifest(manifest, release_inventory(candidate), digest)
        result = run(script, manifest, "0.33.0", candidate)
        assert result.returncode == 2, (candidate, result.stderr)
        assert "newer than previous" in result.stderr, result.stderr


def test_regression_v0331_accepts_exact_v0340_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.34.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.33.1", "0.34.0")
    assert result.returncode == 0, result.stderr


def test_regression_v0331_rejects_non_increasing_versions(
    script: Path, manifest: Path, digest: str
) -> None:
    for candidate in ("0.33.1", "0.33.0"):
        write_manifest(manifest, release_inventory(candidate), digest)
        result = run(script, manifest, "0.33.1", candidate)
        assert result.returncode == 2, (candidate, result.stderr)
        assert "newer than previous" in result.stderr, result.stderr


def test_regression_v0340_accepts_exact_v0341_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.34.1")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.34.0", "0.34.1")
    assert result.returncode == 0, result.stderr


def test_regression_v0341_accepts_exact_v0342_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.34.2")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.34.1", "0.34.2")
    assert result.returncode == 0, result.stderr


def test_regression_v0342_accepts_exact_v0350_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.35.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.34.2", "0.35.0")
    assert result.returncode == 0, result.stderr


def test_regression_v0350_accepts_exact_v0360_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.36.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.35.0", "0.36.0")
    assert result.returncode == 0, result.stderr


def test_regression_v0360_accepts_exact_v0361_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.36.1")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.36.0", "0.36.1")
    assert result.returncode == 0, result.stderr


def test_regression_v0361_accepts_exact_v0370_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.37.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.36.1", "0.37.0")
    assert result.returncode == 0, result.stderr


def test_regression_v0370_accepts_exact_v0380_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.38.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.37.0", "0.38.0")
    assert result.returncode == 0, result.stderr


def test_regression_v0380_accepts_exact_v0390_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.39.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.38.0", "0.39.0")
    assert result.returncode == 0, result.stderr


def test_regression_v0390_accepts_exact_v0400_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.40.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.39.0", "0.40.0")
    assert result.returncode == 0, result.stderr


def test_regression_v0400_accepts_exact_v0410_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.41.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.40.0", "0.41.0")
    assert result.returncode == 0, result.stderr


def test_regression_v0410_accepts_exact_v0420_inventory(
    script: Path, manifest: Path, digest: str
) -> None:
    names = release_inventory("0.42.0")
    assert len(names) == 26
    write_manifest(manifest, names, digest)
    result = run(script, manifest, "0.41.0", "0.42.0")
    assert result.returncode == 0, result.stderr


def test_regression_v0340_rejects_non_increasing_versions(
    script: Path, manifest: Path, digest: str
) -> None:
    for candidate in ("0.34.0", "0.33.1"):
        write_manifest(manifest, release_inventory(candidate), digest)
        result = run(script, manifest, "0.34.0", candidate)
        assert result.returncode == 2, (candidate, result.stderr)
        assert "newer than previous" in result.stderr, result.stderr


def test_regression_candidate_must_be_newer_than_previous_release(
    script: Path, manifest: Path, digest: str
) -> None:
    for candidate in ("0.24.4", "0.24.3"):
        write_manifest(manifest, release_inventory(candidate), digest)
        result = run(script, manifest, "0.24.4", candidate)
        assert result.returncode == 2, (candidate, result.stderr)
        assert "newer than previous" in result.stderr, result.stderr


def test_regression_unknown_previous_capability_fails_closed(
    script: Path, manifest: Path, digest: str
) -> None:
    write_manifest(manifest, release_inventory("0.24.5"), digest)

    for previous in ("unknown", "0.24", "0.24.4-rc.1", "0.24.2", "9.9.9"):
        result = run(script, manifest, previous, "0.24.5")
        assert result.returncode == 2, (previous, result.stderr)


def main() -> int:
    script = Path(__file__).with_name("check-updater-n-minus-one-compatibility.py")
    digest = "a" * 64
    with tempfile.TemporaryDirectory() as temp:
        manifest = Path(temp) / "SHA256SUMS"
        test_regression_v0243_rejects_exact_v0244_inventory(script, manifest, digest)
        test_regression_v0243_bridge_acknowledgement_cannot_bypass_failure(
            script, manifest, digest
        )
        test_regression_v0244_accepts_exact_v0245_inventory(script, manifest, digest)
        test_regression_v0245_accepts_exact_v0250_inventory(script, manifest, digest)
        test_regression_v0250_accepts_exact_v0251_inventory(script, manifest, digest)
        test_regression_v0251_accepts_exact_v0260_inventory(script, manifest, digest)
        test_regression_v0260_accepts_exact_v0270_inventory(script, manifest, digest)
        test_regression_v0270_accepts_exact_v0271_inventory(script, manifest, digest)
        test_regression_v0271_accepts_exact_v0280_inventory(script, manifest, digest)
        test_regression_v0280_accepts_exact_v0290_inventory(script, manifest, digest)
        test_regression_v0290_accepts_exact_v0300_inventory(script, manifest, digest)
        test_regression_v0300_accepts_exact_v0301_inventory(script, manifest, digest)
        test_regression_v0301_accepts_exact_v0302_inventory(script, manifest, digest)
        test_regression_v0302_accepts_exact_v0310_inventory(script, manifest, digest)
        test_regression_v0302_rejects_non_increasing_versions(script, manifest, digest)
        test_regression_v0310_accepts_exact_v0311_inventory(script, manifest, digest)
        test_regression_v0310_rejects_non_increasing_versions(script, manifest, digest)
        test_regression_v0311_accepts_exact_v0320_inventory(script, manifest, digest)
        test_regression_v0311_rejects_non_increasing_versions(script, manifest, digest)
        test_regression_v0320_accepts_exact_v0321_inventory(script, manifest, digest)
        test_regression_v0320_rejects_non_increasing_versions(script, manifest, digest)
        test_regression_v0321_accepts_exact_v0330_inventory(script, manifest, digest)
        test_regression_v0321_rejects_non_increasing_versions(script, manifest, digest)
        test_regression_v0330_accepts_exact_v0331_inventory(script, manifest, digest)
        test_regression_v0330_rejects_non_increasing_versions(script, manifest, digest)
        test_regression_v0331_accepts_exact_v0340_inventory(script, manifest, digest)
        test_regression_v0331_rejects_non_increasing_versions(script, manifest, digest)
        test_regression_v0340_accepts_exact_v0341_inventory(script, manifest, digest)
        test_regression_v0340_rejects_non_increasing_versions(script, manifest, digest)
        test_regression_v0341_accepts_exact_v0342_inventory(script, manifest, digest)
        test_regression_v0342_accepts_exact_v0350_inventory(script, manifest, digest)
        test_regression_v0350_accepts_exact_v0360_inventory(script, manifest, digest)
        test_regression_v0360_accepts_exact_v0361_inventory(script, manifest, digest)
        test_regression_v0361_accepts_exact_v0370_inventory(script, manifest, digest)
        test_regression_v0370_accepts_exact_v0380_inventory(script, manifest, digest)
        test_regression_v0380_accepts_exact_v0390_inventory(script, manifest, digest)
        test_regression_v0390_accepts_exact_v0400_inventory(script, manifest, digest)
        test_regression_v0400_accepts_exact_v0410_inventory(script, manifest, digest)
        test_regression_v0410_accepts_exact_v0420_inventory(script, manifest, digest)
        test_regression_candidate_must_be_newer_than_previous_release(
            script, manifest, digest
        )
        test_regression_unknown_previous_capability_fails_closed(
            script, manifest, digest
        )

        invalid_manifests = {
            "empty": "",
            "duplicate": (
                f"{digest}  FlistWalker-0.24.4-windows-x86_64.exe\n"
                f"{digest}  FlistWalker-0.24.4-windows-x86_64.exe\n"
            ),
            "forward separator": f"{digest}  FlistWalker-0.24.4/windows.exe\n",
            "back separator": f"{digest}  FlistWalker-0.24.4\\windows.exe\n",
            "near universal prefix": f"{digest}  FlistWalkerish-0.24.4.exe\n",
            "near fw prefix": f"{digest}  fwish-0.24.4.exe\n",
            "one space": f"{digest} FlistWalker-0.24.4.exe\n",
            "three spaces": f"{digest}   FlistWalker-0.24.4.exe\n",
            "tab separator": f"{digest}\tFlistWalker-0.24.4.exe\n",
            "binary marker": f"{digest}  *FlistWalker-0.24.4.exe\n",
            "short hash": f"{'a' * 63}  FlistWalker-0.24.4.exe\n",
            "nonhex hash": f"{'g' * 64}  FlistWalker-0.24.4.exe\n",
            "empty family suffix": f"{digest}  FlistWalker-\n",
            "whitespace basename": f"{digest}  FlistWalker-bad name.exe\n",
        }
        for label, content in invalid_manifests.items():
            manifest.write_text(content, encoding="ascii")
            result = run(script, manifest, "0.24.4", "0.24.5")
            assert result.returncode == 2, (
                f"{label} must fail legacy grammar validation, got "
                f"{result.returncode}: {result.stderr}"
            )

        manifest.write_bytes(
            f"{digest}  FlistWalker-0.24.4-".encode("ascii") + "é.exe\n".encode("utf-8")
        )
        assert run(script, manifest, "0.24.4", "0.24.5").returncode == 2
    print("N-1 updater compatibility regression tests passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

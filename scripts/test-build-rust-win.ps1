[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

function Assert-Equal {
    param(
        [Parameter(Mandatory = $true)]$Actual,
        [Parameter(Mandatory = $true)]$Expected,
        [Parameter(Mandatory = $true)][string]$Message
    )

    if ($Actual -ne $Expected) {
        throw "$Message Expected '$Expected', got '$Actual'."
    }
}

function Assert-Throws {
    param(
        [Parameter(Mandatory = $true)][scriptblock]$Action,
        [Parameter(Mandatory = $true)][string]$Message
    )

    try {
        & $Action
    } catch {
        return
    }
    throw $Message
}

$scripts = @(
    (Join-Path $PSScriptRoot 'common-win-gnu.ps1'),
    (Join-Path $PSScriptRoot 'build-rust-win.ps1'),
    (Join-Path $PSScriptRoot 'build-rust-win-clean.ps1'),
    (Join-Path $PSScriptRoot 'dev-check-windows.ps1')
    (Join-Path $PSScriptRoot 'test-windows-build-artifact.ps1')
    (Join-Path $PSScriptRoot 'test-prepare-release-archive.ps1')
    (Join-Path $PSScriptRoot 'prepare-release.ps1')
    (Join-Path $PSScriptRoot 'manual-self-update-test.ps1')
    (Join-Path $PSScriptRoot 'gui-headful-smoke.ps1')
)

foreach ($script in $scripts) {
    $tokens = $null
    $errors = $null
    [void][System.Management.Automation.Language.Parser]::ParseFile(
        $script,
        [ref]$tokens,
        [ref]$errors
    )
    if ($errors.Count -gt 0) {
        throw "PowerShell parser errors in ${script}: $($errors -join '; ')"
    }
}

. (Join-Path $PSScriptRoot 'common-win-gnu.ps1')

$artifacts = @(
    '{"reason":"compiler-artifact","target":{"name":"other","kind":["bin"]},"executable":"C:/other.exe"}'
    '{"reason":"compiler-artifact","target":{"name":"flistwalker","kind":["bin"]},"executable":"C:/out/custom/debug/flistwalker.exe"}'
    '{"reason":"build-finished","success":true}'
)
Assert-Equal (Get-FlistWalkerBuiltExecutable $artifacts) 'C:/out/custom/debug/flistwalker.exe' 'Use the binary Cargo actually built.'
Assert-Throws { Get-FlistWalkerBuiltExecutable @($artifacts[0]) } 'No fallback to stale binaries.'
Assert-Throws { Get-FlistWalkerBuiltExecutable ($artifacts + $artifacts) } 'Do not guess between multiple build outputs.'

$rustDir = (Resolve-Path (Join-Path $PSScriptRoot '..\rust')).Path
$expectedDir = Join-Path $rustDir 'alternate output'
foreach ($arguments in @(@('--target-dir', 'alternate output'), @('--target-dir=alternate output'))) {
    $resolved = Get-FlistWalkerTargetDirectory -RustDir $rustDir -CargoArgs $arguments
    Assert-Equal $resolved $expectedDir 'TC-147 explicit target directory was lost.'
}
Assert-Throws { Get-FlistWalkerTargetDirectory -RustDir $rustDir -CargoArgs @('--target-dir') } 'Missing target directory must fail.'
Assert-Throws { Get-FlistWalkerTargetDirectory -RustDir $rustDir -CargoArgs @('--target-dir=') } 'Empty target directory must fail.'
Assert-Throws { Get-FlistWalkerTargetDirectory -RustDir $rustDir -CargoArgs @('--target-dir=x', '--target-dir=y') } 'Duplicate target directories must fail.'
$originalTarget = $env:CARGO_TARGET_DIR
$originalBuildTarget = $env:CARGO_BUILD_TARGET
$originalEncoding = [Console]::OutputEncoding
try {
    [Console]::OutputEncoding = [Text.Encoding]::ASCII
    $expectedDir += [char]0x691c
    $env:CARGO_TARGET_DIR = $expectedDir
    $release = Get-FlistWalkerWindowsReleaseDirectory -RustDir $rustDir
    Assert-Equal $release (Join-Path $expectedDir 'x86_64-pc-windows-gnu\release') 'TC-147 Cargo metadata target was lost.'
    $env:CARGO_BUILD_TARGET = $null
    $debug = Get-FlistWalkerDebugExecutable -RustDir $rustDir
    Assert-Equal $debug (Join-Path $expectedDir 'debug\flistwalker.exe') 'GUI staging must use the same Cargo destination.'
    $env:CARGO_BUILD_TARGET = 'x86_64-pc-windows-gnu'
    $debug = Get-FlistWalkerDebugExecutable -RustDir $rustDir
    Assert-Equal $debug (Join-Path $expectedDir 'x86_64-pc-windows-gnu\debug\flistwalker.exe') 'GUI staging lost the explicit build target.'
    Assert-Equal ([Console]::OutputEncoding.CodePage) 20127 'Metadata must restore the console encoding.'
} finally {
    [Console]::OutputEncoding = $originalEncoding
    $env:CARGO_TARGET_DIR = $originalTarget
    $env:CARGO_BUILD_TARGET = $originalBuildTarget
}

Assert-Equal (Get-FlistWalkerInstallMode -CheckOnly -NoInstall) 'CheckOnly' 'TC-145 check-only mode failed.'
Assert-Equal (Get-FlistWalkerInstallMode -NoInstall) 'NoInstall' 'TC-145 no-install mode failed.'
Assert-Equal (Get-FlistWalkerInstallMode -InstallMissing) 'InstallMissing' 'TC-146 install approval mode failed.'
Assert-Throws {
    Get-FlistWalkerInstallMode -NoInstall -InstallMissing
} 'TC-145 conflicting install modes must fail.'

$noInstallPlan = [pscustomobject]@{
    Name = 'Fixture dependency'
    FilePath = 'fixture-missing-installer.exe'
    ArgumentList = @()
    ManualCommand = 'install fixture manually'
    Description = 'fixture dependency'
}
Assert-Throws {
    Install-FlistWalkerDependency -Plan $noInstallPlan -Mode 'NoInstall'
} 'TC-145 no-install mode must reject installation.'

function Test-FlistWalkerCanPrompt { return $false }
Assert-Throws {
    Install-FlistWalkerDependency -Plan $noInstallPlan -Mode 'Interactive'
} 'TC-145 noninteractive mode must reject installation.'
Assert-Throws {
    Install-FlistWalkerDependency -Plan $noInstallPlan -Mode 'InstallMissing'
} 'TC-146 missing installer must fail before build.'

$failurePlan = [pscustomobject]@{
    Name = 'Fixture failing installer'
    FilePath = 'cmd.exe'
    ArgumentList = @('/d', '/c', 'exit 7')
    ManualCommand = 'fixture'
    Description = 'fixture failing installer'
}
Assert-Throws {
    Install-FlistWalkerDependency -Plan $failurePlan -Mode 'InstallMissing'
} 'TC-146 installer failure must stop the build.'

$lockedArtifact = Join-Path ([System.IO.Path]::GetTempPath()) "flistwalker-locked-$([Guid]::NewGuid().ToString('N')).exe"
$lockStream = $null
try {
    [System.IO.File]::WriteAllText($lockedArtifact, 'stale')
    $lockStream = [System.IO.File]::Open(
        $lockedArtifact,
        [System.IO.FileMode]::Open,
        [System.IO.FileAccess]::Read,
        [System.IO.FileShare]::None
    )
    Assert-Throws {
        Remove-FlistWalkerBuildArtifact -Path $lockedArtifact
    } 'TC-147 locked stale artifact must stop the build.'
} finally {
    if ($lockStream) {
        $lockStream.Dispose()
    }
    Remove-Item -LiteralPath $lockedArtifact -Force -ErrorAction SilentlyContinue
}

$fakeRustup = Join-Path ([System.IO.Path]::GetTempPath()) "flistwalker-rustup-$([Guid]::NewGuid().ToString('N')).cmd"
try {
    [System.IO.File]::WriteAllText($fakeRustup, "@echo off`r`nexit /b 0`r`n")
    Assert-Throws {
        Install-FlistWalkerRustTarget `
            -RustupPath $fakeRustup `
            -Target 'x86_64-pc-windows-gnu' `
            -Mode 'InstallMissing'
    } 'TC-146 target re-detection failure must stop the build.'
} finally {
    Remove-Item -LiteralPath $fakeRustup -ErrorAction SilentlyContinue
}

$rustupPlan = Get-FlistWalkerDependencyInstallPlan -Dependency Rustup
Assert-Equal $rustupPlan.FilePath 'winget.exe' 'TC-146 Rustup bootstrap executable changed.'
Assert-Equal ($rustupPlan.ArgumentList -join ' ') 'install --exact --id Rustlang.Rustup --source winget --accept-package-agreements --accept-source-agreements' 'TC-146 Rustup bootstrap arguments changed.'

$msys2Plan = Get-FlistWalkerDependencyInstallPlan -Dependency MSYS2
Assert-Equal ($msys2Plan.ArgumentList -join ' ') 'install --exact --id MSYS2.MSYS2 --source winget --accept-package-agreements --accept-source-agreements' 'TC-146 MSYS2 bootstrap arguments changed.'

$gnuPlan = Get-FlistWalkerDependencyInstallPlan -Dependency GnuTools -PacmanPath 'C:\msys64\usr\bin\pacman.exe'
Assert-Equal $gnuPlan.FilePath 'C:\msys64\usr\bin\pacman.exe' 'TC-146 pacman path changed.'
Assert-Equal ($gnuPlan.ArgumentList -join ' ') '-S --needed --noconfirm mingw-w64-x86_64-gcc' 'TC-146 pacman arguments changed.'

$fixture = Join-Path ([System.IO.Path]::GetTempPath()) "flistwalker-tool-$([Guid]::NewGuid().ToString('N')).exe"
try {
    [System.IO.File]::WriteAllText($fixture, '')
    $old = $env:FLISTWALKER_WINDOWS_LINKER
    $env:FLISTWALKER_WINDOWS_LINKER = $fixture
    $resolved = Resolve-FlistWalkerGnuTool `
        -EnvName 'FLISTWALKER_WINDOWS_LINKER' `
        -ToolNames @('gcc.exe') `
        -MingwBin 'Z:\missing'
    Assert-Equal $resolved $fixture 'TC-145 environment override precedence failed.'
} finally {
    $env:FLISTWALKER_WINDOWS_LINKER = $old
    Remove-Item -LiteralPath $fixture -ErrorAction SilentlyContinue
}

Write-Host 'PowerShell Windows build regression tests passed.'

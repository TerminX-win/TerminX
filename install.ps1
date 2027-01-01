<#
.SYNOPSIS
    TerminX installer for Windows.

.DESCRIPTION
    Builds TerminX from source with Cargo and installs terminx.exe to
    %LOCALAPPDATA%\Programs\TerminX, then adds that directory to your user
    PATH. If Rust is missing it is installed via rustup (stable, minimal
    profile). If a C++ build toolchain is missing, a warning explains what
    to install.

    Requirements:
      - Windows 10 1809+ (ConPTY); Windows 11 recommended
      - Visual Studio Build Tools with the "Desktop development with C++"
        workload (or any toolchain rustc can find)

.PARAMETER Prefix
    Install directory. Default: %LOCALAPPDATA%\Programs\TerminX

.PARAMETER NoPath
    Do not modify the user PATH.

.PARAMETER Uninstall
    Remove the installed terminx.exe (and the PATH entry) instead of
    installing.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\install.ps1

.EXAMPLE
    .\install.ps1 -Prefix "D:\Tools\TerminX" -NoPath

.EXAMPLE
    .\install.ps1 -Uninstall
#>
[CmdletBinding()]
param(
    [string]$Prefix = '',
    [switch]$NoPath,
    [switch]$Uninstall
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Green
}

function Fail([string]$Message) {
    Write-Host "error: $Message" -ForegroundColor Red
    exit 1
}

$RepoRoot = $PSScriptRoot
if (-not $RepoRoot) { $RepoRoot = (Get-Location).Path }

if (-not $Prefix) {
    if (-not $env:LOCALAPPDATA) { Fail 'LOCALAPPDATA is not set - pass -Prefix explicitly' }
    $Prefix = Join-Path $env:LOCALAPPDATA 'Programs\TerminX'
}
$ExePath = Join-Path $Prefix 'terminx.exe'

function Get-UserPathEntries {
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $userPath) { return @() }
    return @($userPath -split ';' | Where-Object { $_ })
}

function Test-UserPathHasPrefix {
    foreach ($entry in (Get-UserPathEntries)) {
        if ($entry.TrimEnd('\') -ieq $Prefix.TrimEnd('\')) { return $true }
    }
    return $false
}

function Remove-UserPathEntry {
    if (-not (Test-UserPathHasPrefix)) { return }
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $userPath) { return }
    $kept = @(Get-UserPathEntries | Where-Object { $_.TrimEnd('\') -ine $Prefix.TrimEnd('\') })
    $newPath = ($kept -join ';')
    if ($newPath -ne $userPath) {
        [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
        Write-Step "removed $Prefix from your user PATH"
    }
}

# --------------------------------------------------------------- Uninstall
if ($Uninstall) {
    if (Test-Path $ExePath) {
        Remove-Item -Path $ExePath -Force
        Write-Step "removed $ExePath"
    } else {
        Write-Host "terminx is not installed at $ExePath" -ForegroundColor Yellow
    }
    if ((Test-Path $Prefix) -and -not (Get-ChildItem -Path $Prefix -Force -ErrorAction SilentlyContinue)) {
        Remove-Item -Path $Prefix -Force
    }
    Remove-UserPathEntry
    exit 0
}

# ------------------------------------------------------------ Rust toolchain
$cargo = Get-Command cargo -ErrorAction SilentlyContinue
if (-not $cargo) {
    Write-Step 'Rust toolchain not found - installing rustup'
    $arch = 'x86_64'
    if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { $arch = 'aarch64' }
    $rustup = Join-Path $env:TEMP 'rustup-init.exe'
    try {
        Invoke-WebRequest -Uri "https://win.rustup.rs/$arch" -OutFile $rustup -UseBasicParsing
    } catch {
        if ($arch -ne 'x86_64') {
            Write-Host "warning: $arch rustup download failed - trying x86_64 (runs under emulation)" -ForegroundColor Yellow
            Invoke-WebRequest -Uri 'https://win.rustup.rs/x86_64' -OutFile $rustup -UseBasicParsing
        } else {
            Fail "failed to download rustup: $($_.Exception.Message)"
        }
    }
    & $rustup -y --default-toolchain stable --profile minimal
    if ($LASTEXITCODE -ne 0) { Fail "rustup-init failed (exit code $LASTEXITCODE)" }

    # rustup updates the registry PATH; reload it into this session.
    $machinePath = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $env:Path = "$machinePath;$userPath"
    $cargo = Get-Command cargo -ErrorAction SilentlyContinue
    if (-not $cargo) {
        Fail 'cargo is not on PATH after installing rustup - close this terminal, open a new one, and rerun this script'
    }
}

# ------------------------------------------------- C++ toolchain (soft check)
$hasVC = $false
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
if (Test-Path $vswhere) {
    try {
        $vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if ($vsPath) { $hasVC = $true }
    } catch {
        $hasVC = $false
    }
}
if (-not $hasVC) {
    Write-Host 'warning: no Visual Studio C++ toolset detected - the build needs one.' -ForegroundColor Yellow
    Write-Host '         Install "Desktop development with C++" from' -ForegroundColor Yellow
    Write-Host '         https://aka.ms/vs/17/release/vs_BuildTools.exe and rerun this script.' -ForegroundColor Yellow
    Write-Host '         (Continuing in case a different toolchain is available.)' -ForegroundColor Yellow
}

# -------------------------------------------------------------------- Build
Write-Step 'building TerminX (release) - first build takes a few minutes'
Push-Location -Path $RepoRoot
try {
    cargo build --release -p terminx
    if ($LASTEXITCODE -ne 0) { Fail "cargo build failed (exit code $LASTEXITCODE)" }
} finally {
    Pop-Location
}

$Built = Join-Path $RepoRoot 'target\release\terminx.exe'
if (-not (Test-Path $Built)) { Fail "expected binary not found: $Built" }

# ------------------------------------------------------------------ Install
Write-Step "installing to $Prefix"
New-Item -ItemType Directory -Force -Path $Prefix | Out-Null
Copy-Item -Path $Built -Destination $ExePath -Force

# --------------------------------------------------------------------- PATH
$onUserPath = Test-UserPathHasPrefix
if (-not $onUserPath -and -not $NoPath) {
    $entries = @(Get-UserPathEntries)
    $newPath = (($entries + $Prefix) -join ';')
    [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
    $env:Path = "$env:Path;$Prefix"
    $onUserPath = $true
    Write-Step "added $Prefix to your user PATH (new terminals pick it up)"
}

# ------------------------------------------------------------------ Verify
$version = & $ExePath --version
if ($LASTEXITCODE -ne 0) { Fail 'the installed terminx.exe failed to run' }
Write-Step "installed and verified: $version"

Write-Host ''
Write-Host 'TerminX installed.' -ForegroundColor Cyan
if ($onUserPath) {
    Write-Host '  run:      terminx       (in a NEW terminal window - PATH changes need a restart)'
} else {
    Write-Host "  run:      $ExePath"
}
Write-Host "  config:   $env:APPDATA\terminx\config.toml   (optional - defaults work without it)"
Write-Host '  remove:   .\install.ps1 -Uninstall'
Write-Host ''
Write-Host 'Requires Windows 10 1809+ (ConPTY). Windows 11 recommended.'

<#
.SYNOPSIS
    Builds AgentDesk Windows installers (NSIS .exe and MSI .msi) using Tauri 2.

.DESCRIPTION
    Verifies Windows build prerequisites (Node.js, npm, Rust, Cargo, and
    Microsoft Edge WebView2 Runtime), runs frontend and Rust unit/compliance
    tests, builds the Tauri 2 Windows bundles (`nsis` and `msi`), and prints
    the exact paths of all generated installers.

.PARAMETER SkipTests
    Skip running `npm test` and `cargo test` before packaging.

.PARAMETER SkipInstall
    Skip checking/installing npm dependencies before building.

.EXAMPLE
    .\scripts\build-windows.ps1

.EXAMPLE
    .\scripts\build-windows.ps1 -SkipTests
#>

[CmdletBinding()]
param(
    [switch]$SkipTests,
    [switch]$SkipInstall
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Write-Step {
    param([Parameter(Mandatory = $true)][string]$Message)
    Write-Host ""
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Write-Ok {
    param([Parameter(Mandatory = $true)][string]$Message)
    Write-Host "  [OK] $Message" -ForegroundColor Green
}

function Write-Warn {
    param([Parameter(Mandatory = $true)][string]$Message)
    Write-Host "  [WARN] $Message" -ForegroundColor Yellow
}

function Assert-CommandExists {
    param(
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][string]$InstallHint
    )
    $cmd = Get-Command -Name $Name -ErrorAction SilentlyContinue
    if (-not $cmd) {
        throw "Required prerequisite '$Name' was not found on PATH. $InstallHint"
    }
    return $cmd.Source
}

function Invoke-CheckedCommand {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [Parameter(Mandatory = $true)][string[]]$ArgumentList,
        [Parameter(Mandatory = $true)][string]$Label
    )
    Write-Step $Label
    $displayCmd = "$FilePath $($ArgumentList -join ' ')"
    Write-Host "  Running: $displayCmd" -ForegroundColor DarkGray
    & $FilePath @ArgumentList
    if ($LASTEXITCODE -ne 0) {
        throw "Step failed ($Label) with exit code $LASTEXITCODE."
    }
    Write-Ok "$Label completed."
}

function Test-WebView2Installed {
    $registryPaths = @(
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
        'HKLM:\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}',
        'HKCU:\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
    )

    foreach ($regPath in $registryPaths) {
        if (Test-Path -LiteralPath $regPath) {
            $props = Get-ItemProperty -LiteralPath $regPath -ErrorAction SilentlyContinue
            if ($props -and $props.PSObject.Properties['pv'] -and -not [string]::IsNullOrWhiteSpace([string]$props.pv)) {
                return [string]$props.pv
            }
        }
    }

    return $null
}

$repoRoot = Split-Path -Parent $PSScriptRoot
$stopwatch = [System.Diagnostics.Stopwatch]::StartNew()

Push-Location -LiteralPath $repoRoot
try {
    Write-Host "AgentDesk Windows Installer Build" -ForegroundColor White
    Write-Host "Workspace: $repoRoot" -ForegroundColor DarkGray

    Write-Step "Checking Windows build prerequisites"

    $null = Assert-CommandExists -Name 'node' -InstallHint 'Install Node.js >= 20 from https://nodejs.org/'
    $null = Assert-CommandExists -Name 'npm' -InstallHint 'Install Node.js >= 20 (includes npm) from https://nodejs.org/'
    $null = Assert-CommandExists -Name 'rustc' -InstallHint 'Install Rust via https://rustup.rs/'
    $null = Assert-CommandExists -Name 'cargo' -InstallHint 'Install Rust via https://rustup.rs/'

    $nodeVersionRaw = (& node --version | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to query Node.js version."
    }
    $nodeMajor = 0
    if ($nodeVersionRaw -match '^v(\d+)\.') {
        $nodeMajor = [int]$Matches[1]
    }
    if ($nodeMajor -lt 18) {
        throw "Node.js >= 18 is required (20+ recommended). Found $nodeVersionRaw."
    }
    Write-Ok "Node.js $nodeVersionRaw"

    $npmVersionRaw = (& npm --version | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to query npm version."
    }
    Write-Ok "npm $npmVersionRaw"

    $rustcVersionRaw = (& rustc --version | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to query rustc version."
    }
    Write-Ok "$rustcVersionRaw"

    $cargoVersionRaw = (& cargo --version | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to query cargo version."
    }
    Write-Ok "$cargoVersionRaw"

    $webView2Version = Test-WebView2Installed
    if ($webView2Version) {
        Write-Ok "Microsoft Edge WebView2 Runtime $webView2Version"
    } else {
        throw "Microsoft Edge WebView2 Runtime was not detected in the Windows registry. Install the Evergreen Runtime from https://developer.microsoft.com/en-us/microsoft-edge/webview2/ and re-run."
    }

    if (-not (Get-Command -Name 'cl.exe' -ErrorAction SilentlyContinue) -and -not (Get-Command -Name 'link.exe' -ErrorAction SilentlyContinue)) {
        Write-Warn "MSVC tools (cl.exe/link.exe) are not currently on PATH. If Cargo fails to link, install 'Desktop development with C++' via Visual Studio Build Tools."
    }

    if (-not $SkipInstall -and -not (Test-Path -LiteralPath (Join-Path $repoRoot 'node_modules'))) {
        if (Test-Path -LiteralPath (Join-Path $repoRoot 'package-lock.json')) {
            Invoke-CheckedCommand -FilePath 'npm' -ArgumentList @('ci') -Label 'Installing npm dependencies (npm ci)'
        } else {
            Invoke-CheckedCommand -FilePath 'npm' -ArgumentList @('install') -Label 'Installing npm dependencies (npm install)'
        }
    }

    if (-not $SkipTests) {
        Invoke-CheckedCommand -FilePath 'npm' -ArgumentList @('test') -Label 'Running frontend unit tests (npm test)'
        Invoke-CheckedCommand -FilePath 'cargo' -ArgumentList @('test', '--manifest-path', 'src-tauri/Cargo.toml') -Label 'Running Rust unit & compliance tests (cargo test)'
    } else {
        Write-Warn "Skipping tests because -SkipTests was provided."
    }

    Invoke-CheckedCommand -FilePath 'npm' -ArgumentList @('run', 'tauri', 'build', '--', '--bundles', 'nsis,msi') -Label 'Building Tauri 2 Windows installers (NSIS + MSI)'

    Write-Step "Locating generated Windows installers"

    $bundleRoot = Join-Path $repoRoot 'src-tauri\target\release\bundle'
    $nsisDir = Join-Path $bundleRoot 'nsis'
    $msiDir = Join-Path $bundleRoot 'msi'

    $installers = @()
    if (Test-Path -LiteralPath $nsisDir) {
        $installers += @(Get-ChildItem -LiteralPath $nsisDir -Filter '*.exe' -File | Sort-Object LastWriteTime -Descending)
    }
    if (Test-Path -LiteralPath $msiDir) {
        $installers += @(Get-ChildItem -LiteralPath $msiDir -Filter '*.msi' -File | Sort-Object LastWriteTime -Descending)
    }

    if ($installers.Count -eq 0) {
        throw "Tauri build finished, but no .exe or .msi installers were found under '$bundleRoot'."
    }

    foreach ($file in $installers) {
        $sizeMb = [Math]::Round($file.Length / 1MB, 2)
        Write-Ok "$($file.FullName) ($sizeMb MB)"
    }

    $stopwatch.Stop()
    Write-Host ""
    Write-Host "Build succeeded in $([Math]::Round($stopwatch.Elapsed.TotalSeconds, 1))s." -ForegroundColor Green
} finally {
    Pop-Location
}

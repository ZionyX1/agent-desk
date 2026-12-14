<#
.SYNOPSIS
    Runs all AgentDesk verification checks on Windows.

.DESCRIPTION
    Executes frontend TypeScript + Vite build (`npm run build`), frontend
    Vitest unit tests (`npm test`), Rust compile check (`cargo check`), and
    the full Rust unit + compliance audit test suite (`cargo test`).

.EXAMPLE
    .\scripts\check-all.ps1
#>

[CmdletBinding()]
param()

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

function Assert-CommandExists {
    param(
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][string]$InstallHint
    )
    if (-not (Get-Command -Name $Name -ErrorAction SilentlyContinue)) {
        throw "Required command '$Name' was not found on PATH. $InstallHint"
    }
}

function Invoke-CheckedCommand {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [Parameter(Mandatory = $true)][string[]]$ArgumentList,
        [Parameter(Mandatory = $true)][string]$Label
    )
    Write-Step $Label
    Write-Host "  Running: $FilePath $($ArgumentList -join ' ')" -ForegroundColor DarkGray
    & $FilePath @ArgumentList
    if ($LASTEXITCODE -ne 0) {
        throw "Check failed ($Label) with exit code $LASTEXITCODE."
    }
    Write-Ok "$Label passed."
}

$repoRoot = Split-Path -Parent $PSScriptRoot
$stopwatch = [System.Diagnostics.Stopwatch]::StartNew()

Push-Location -LiteralPath $repoRoot
try {
    Write-Host "AgentDesk Full Verification Suite" -ForegroundColor White
    Write-Host "Workspace: $repoRoot" -ForegroundColor DarkGray

    Assert-CommandExists -Name 'node' -InstallHint 'Install Node.js >= 20 from https://nodejs.org/'
    Assert-CommandExists -Name 'npm' -InstallHint 'Install Node.js >= 20 from https://nodejs.org/'
    Assert-CommandExists -Name 'cargo' -InstallHint 'Install Rust via https://rustup.rs/'

    if (-not (Test-Path -LiteralPath (Join-Path $repoRoot 'node_modules'))) {
        if (Test-Path -LiteralPath (Join-Path $repoRoot 'package-lock.json')) {
            Invoke-CheckedCommand -FilePath 'npm' -ArgumentList @('ci') -Label 'Installing npm dependencies (npm ci)'
        } else {
            Invoke-CheckedCommand -FilePath 'npm' -ArgumentList @('install') -Label 'Installing npm dependencies (npm install)'
        }
    }

    Invoke-CheckedCommand -FilePath 'npm' -ArgumentList @('run', 'build') -Label 'Frontend TypeScript check & Vite build (npm run build)'
    Invoke-CheckedCommand -FilePath 'npm' -ArgumentList @('test') -Label 'Frontend unit tests (npm test)'
    Invoke-CheckedCommand -FilePath 'cargo' -ArgumentList @('check', '--manifest-path', 'src-tauri/Cargo.toml') -Label 'Rust compile check (cargo check)'
    Invoke-CheckedCommand -FilePath 'cargo' -ArgumentList @('test', '--manifest-path', 'src-tauri/Cargo.toml') -Label 'Rust unit & compliance tests (cargo test)'

    $stopwatch.Stop()
    Write-Host ""
    Write-Host "All AgentDesk checks passed in $([Math]::Round($stopwatch.Elapsed.TotalSeconds, 1))s." -ForegroundColor Green
} finally {
    Pop-Location
}

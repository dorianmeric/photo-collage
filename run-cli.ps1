<#
.SYNOPSIS
    Run the PhotoCollage command-line exporter in release mode.

.DESCRIPTION
    Runs `cargo run --release -p collage-cli` from the repository root and forwards every
    argument to the CLI. The CLI always renders - `--export` is accepted for compatibility
    with older scripts - so `-o` is what decides where the page is written.

        .\run-cli.ps1 -o .\collage.jpg .\photos
        .\run-cli.ps1 -v --format 16x9 --orientation landscape --dpi 150 -o .\wide.jpg .\photos

    Run `.\run-cli.ps1 --help` for formats, DPI, borders, seeds and margins.

.EXAMPLE
    .\run-cli.ps1 --help

.EXAMPLE
    .\run-cli.ps1 --seed 4212 -o .\collage.jpg .\photos
#>

$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host 'error: cargo was not found on PATH. Install Rust from https://rustup.rs/ first.' -ForegroundColor Red
    exit 1
}

if ($args.Count -eq 0) {
    Write-Host 'PhotoCollage CLI (release). No arguments given, so here is the help:' -ForegroundColor Cyan
    Write-Host '  hint: .\run-cli.ps1 -o .\collage.jpg .\photos' -ForegroundColor DarkGray
    Write-Host ''
    & cargo run --release -p collage-cli -- --help
    exit $LASTEXITCODE
}

Write-Host 'PhotoCollage CLI (release)...' -ForegroundColor Cyan
& cargo run --release -p collage-cli -- @args
exit $LASTEXITCODE

<#
.SYNOPSIS
    Start the PhotoCollage desktop editor in release mode.

.DESCRIPTION
    Runs `cargo run --release -p collage-gui` from the repository root and forwards every
    argument to the editor, so photo paths and `-o/--output` behave exactly as with the
    release binary:

        .\run-desktop-gui.ps1 .\photos\*.jpg
        .\run-desktop-gui.ps1 .\photos -o C:\out\collage.jpg

    Cargo builds the release binary the first time (a few minutes) and reuses it afterwards.
    Anything already in the window (dropped files, drag a border, per-photo buttons) works as usual.

.EXAMPLE
    .\run-desktop-gui.ps1

.EXAMPLE
    .\run-desktop-gui.ps1 .\photos -o .\out\collage.jpg
#>

$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host 'error: cargo was not found on PATH. Install Rust from https://rustup.rs/ first.' -ForegroundColor Red
    exit 1
}

Write-Host 'PhotoCollage desktop editor (release) - Ctrl-C or close the window to stop.' -ForegroundColor Cyan

& cargo run --release -p collage-gui -- @args

exit $LASTEXITCODE

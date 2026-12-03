<#
.SYNOPSIS
    Run the PhotoCollage REST API server in release mode on http://127.0.0.1:8080.

.DESCRIPTION
    Runs `cargo run --release -p collage-api` from the repository root. Endpoints:

        POST /api/collage    photos + settings  -> the rendered page (jpeg, png or avif)
        POST /api/layout     photos + settings  -> the geometry only, as JSON
        GET  /api/options    the vocabulary the API accepts (formats, borders, outputs, limits)

    If `apps/web/ui/dist` has been built, the same server also serves the browser editor at /
    (that is what `run-web.ps1` sets up); point COLLAGE_STATIC_DIR elsewhere, or at a folder
    without an index.html, to keep the API on its own.

    Environment: COLLAGE_BIND (default 127.0.0.1:8080), COLLAGE_STATIC_DIR, COLLAGE_MAX_UPLOAD_MB,
    COLLAGE_MAX_PHOTOS, COLLAGE_LOG.

.EXAMPLE
    .\run-api.ps1

.EXAMPLE
    $env:COLLAGE_BIND = '0.0.0.0:9000'; .\run-api.ps1
#>

$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host 'error: cargo was not found on PATH. Install Rust from https://rustup.rs/ first.' -ForegroundColor Red
    exit 1
}

$bind = '127.0.0.1:8080'
if ($env:COLLAGE_BIND) { $bind = $env:COLLAGE_BIND }

Write-Host "PhotoCollage REST API (release) - listening on $bind, Ctrl-C to stop." -ForegroundColor Cyan
# One line built first: a trailing backtick inside a quoted string is parsed differently by
# Windows PowerShell 5.1 and PowerShell 7, and this line is only a hint.
$example = "curl.exe -F photo=@a.jpg -F photo=@b.jpg -F format=16x9 -F orientation=landscape http://$bind/api/collage -o collage.jpg"
Write-Host 'Example (in PowerShell, curl is an alias - use curl.exe for the real thing):' -ForegroundColor DarkGray
Write-Host "  $example" -ForegroundColor DarkGray
Write-Host ''

& cargo run --release -p collage-api -- @args

exit $LASTEXITCODE

param(
    [switch]$NoBrowser
)

$ErrorActionPreference = 'Stop'
$docketDir = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $docketDir

$engine = if ($env:DOCKET_ENGINE) { $env:DOCKET_ENGINE.TrimEnd('/') } else { 'http://127.0.0.1:8080' }
$port = if ($env:DOCKET_PORT) { $env:DOCKET_PORT } else { '5190' }
$url = "http://127.0.0.1:$port"
$exe = Join-Path $docketDir 'target\debug\docket.exe'

function Fail([string]$message) {
    Write-Host ''
    Write-Host $message -ForegroundColor Red
    exit 1
}

try {
    # If Docket is already serving this port, just open it.
    try {
        $null = Invoke-RestMethod "$url/api/session" -TimeoutSec 2
        Write-Host "Docket is already running at $url"
        if (-not $NoBrowser) { Start-Process $url }
        exit 0
    } catch { }

    try {
        $null = Invoke-RestMethod "$engine/v1/capabilities" -TimeoutSec 3
    } catch {
        Fail "Patricia is not running at $engine. Start the engine first (start-engine.ps1), then run this again."
    }

    $cargo = Get-Command cargo -ErrorAction SilentlyContinue
    if ($cargo) {
        Write-Host 'Building Docket...'
        & $cargo.Source build --offline
        if ($LASTEXITCODE -ne 0) { Fail 'cargo build failed.' }
    } elseif (-not (Test-Path $exe)) {
        Fail 'cargo was not found and target\debug\docket.exe does not exist.'
    }

    # The web UI owns the login; do not inherit console credentials.
    Remove-Item Env:DOCKET_USER,Env:DOCKET_PASSWORD,Env:DOCKET_TOKEN -ErrorAction SilentlyContinue

    Write-Host "Starting Docket on $url ..."
    # Share this console so the launcher stays alive with the gateway.
    $gateway = Start-Process -FilePath $exe `
        -ArgumentList @('--engine', $engine, '--serve', $port) `
        -WorkingDirectory $docketDir -NoNewWindow -PassThru

    $ready = $false
    for ($i = 0; $i -lt 60; $i++) {
        if ($gateway.HasExited) { break }
        try {
            $null = Invoke-RestMethod "$url/api/session" -TimeoutSec 1
            $ready = $true
            break
        } catch {
            Start-Sleep -Milliseconds 250
        }
    }
    if (-not $ready) {
        if (-not $gateway.HasExited) {
            Stop-Process -Id $gateway.Id -Force -ErrorAction SilentlyContinue
        }
        Fail "Docket did not become ready. Is port $port already in use?"
    }

    Write-Host "Docket is running at $url"
    Write-Host 'Log in in the browser. Close this window or press Ctrl+C to stop Docket.'
    if (-not $NoBrowser) { Start-Process $url }
    try {
        while (-not $gateway.HasExited) { Start-Sleep -Milliseconds 500 }
    } finally {
        if (-not $gateway.HasExited) {
            Stop-Process -Id $gateway.Id -Force -ErrorAction SilentlyContinue
        }
    }
} catch {
    Fail $_.Exception.Message
}

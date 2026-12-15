# Offline install.ps1 smoke test. The CLI only answers --version. Setup and
# app launch are recorded, never executed. Invoke in a fresh pwsh process.
$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
New-Item -ItemType Directory -Path $root | Out-Null
$env:PREFIX = Join-Path $root 'bin'
$env:TEMP = $root
$env:NO_LAUNCH = '0'
$env:RELEASE_BASE = $null
$fixture = Join-Path $root 'fixture'
$desktopName = 'OpenClicky_1.2.3_x64-setup.exe'
$requests = [System.Collections.Generic.List[string]]::new()
$setupExit = 0

function Invoke-WebRequest($Uri, $OutFile, [switch]$UseBasicParsing) {
    $requests.Add($Uri)
    if ($Uri -eq "$expectedBase/SHA256SUMS") {
        return @{ Content = $manifest }
    }
    if ($Uri -eq "$expectedBase/openclicky-windows.exe") {
        Copy-Item $fixture $OutFile
    } elseif ($Uri -eq "$expectedBase/$desktopName") {
        Copy-Item "$root/setup" $OutFile
    } else {
        throw "Unexpected download $Uri"
    }
}
function Invoke-RestMethod($Uri, $Headers) {
    $requests.Add($Uri)
    throw 'No metadata service on this mirror'
}
function Unblock-File($Path) {}
function Start-Process($FilePath, $ArgumentList, [switch]$Wait, [switch]$PassThru) {
    $requests.Add("start $ArgumentList")
    if ($PassThru) { return @{ ExitCode = $setupExit } }
}

try {
    if ($IsWindows) {
        Copy-Item 'target/debug/openclicky.exe' $fixture
    } else {
        # Also run in the fast Linux checks before any Rust build.
        Copy-Item '/usr/bin/curl' $fixture
    }
    Set-Content "$root/setup" 'installer fixture'
    $cliHash = (Get-FileHash $fixture).Hash
    $setupHash = (Get-FileHash "$root/setup").Hash
    $manifest = "$cliHash  openclicky-windows.exe`n$setupHash  $desktopName`n"
    foreach ($tag in @('', 'v1.2.3')) {
        $env:VERSION = $tag
        $requests.Clear()
        $suffix = if ($tag) { "download/$tag" } else { 'latest/download' }
        $expectedBase = "https://github.com/123oqwe/openclicky2.0/releases/$suffix"
        & "$PSScriptRoot/install.ps1"
        if (!$requests.Contains("$expectedBase/$desktopName") -or
            !$requests.Contains('start /S') -or !$requests.Contains('start app')) {
            throw "Missing desktop install or launch. Observed $($requests -join ', ')"
        }
        Write-Host "ok: selected and launched matching Windows setup for $suffix"
    }
    $requests.Clear()
    $env:NO_LAUNCH = '1'
    $hint = & "$PSScriptRoot/install.ps1" 6>&1 | Out-String
    $open = $hint.IndexOf('openclicky.exe" app')
    if (!$requests.Contains('start /S') -or $requests.Contains('start app') -or
        $open -lt 0 -or $hint.IndexOf('In the window') -lt $open) {
        throw "NO_LAUNCH must show how to open the app before configuring it. $hint"
    }
    Write-Host 'ok: NO_LAUNCH installs and shows how to open the window first'
    $env:NO_LAUNCH = '0'
    $requests.Clear()
    $setupExit = 1
    & "$PSScriptRoot/install.ps1"
    if (!$requests.Contains('start /S') -or $requests.Contains('start app')) {
        throw 'A failed setup must not launch a previously installed desktop'
    }
    $requests.Clear()
    Set-Content "$root/setup" 'damaged'
    try {
        & "$PSScriptRoot/install.ps1"
        throw 'A damaged setup was accepted'
    } catch {
        if ($_.Exception.Message -notlike '*does not match SHA256SUMS*') { throw }
    }
    if ($requests.Contains('start /S') -or $requests.Contains('start app')) {
        throw 'The installer started a process after an integrity failure'
    }
    Write-Host 'ok: failed setup and bad checksum never launch the desktop'
} finally {
    Remove-Item -Recurse -Force $root
}

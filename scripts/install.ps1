# Install the OpenClicky CLI and desktop from the same release.
#
#   irm https://raw.githubusercontent.com/123oqwe/openclicky2.0/main/scripts/install.ps1 | iex
#
# The release asset is named openclicky-windows.exe because three files called
# "openclicky" would collide in a flat download. This installs it as
# openclicky.exe, which is what the README and CHANGELOG assume.
#
# Override the destination with PREFIX, pin a version with VERSION, and skip the
# launch at the end with $env:NO_LAUNCH = '1'.
$ErrorActionPreference = 'Stop'

$Repo = '123oqwe/openclicky2.0'
$Prefix = if ($env:PREFIX) { $env:PREFIX } else { Join-Path $HOME '.local\bin' }

$asset = 'openclicky-windows.exe'
$base = if ($env:RELEASE_BASE) {
    $env:RELEASE_BASE
} elseif ($env:VERSION) {
    "https://github.com/$Repo/releases/download/$env:VERSION"
} else {
    "https://github.com/$Repo/releases/latest/download"
}
$url = "$base/$asset"

# Use one manifest for discovery and verification. It proves download integrity,
# not authenticity, since the publisher serves the checksums with the files.
try {
    $sums = (Invoke-WebRequest -Uri "$base/SHA256SUMS" -UseBasicParsing).Content
} catch {
    throw "could not fetch SHA256SUMS from $base, so nothing can be verified: $_"
}
if ($sums -is [byte[]]) { $sums = [Text.Encoding]::UTF8.GetString($sums) }
$checksums = @{}
foreach ($line in ($sums -split "`r?`n")) {
    if ($line -match '^([a-f0-9]{64})\s+(\S+)$') {
        $checksums[$Matches[2]] = $Matches[1]
    }
}

function Assert-Checksum([string]$Path, [string]$Name) {
    $expected = $checksums[$Name]
    if (-not $expected) {
        throw "$Name is not listed in SHA256SUMS, so it cannot be verified. This file was not installed."
    }
    $actual = (Get-FileHash -Path $Path -Algorithm SHA256).Hash
    if ($actual -ne $expected) {
        throw "$Name does not match SHA256SUMS. This file was not installed.`n  expected $expected`n  got      $actual"
    }
    Write-Host "verified $Name"
}

$target = Join-Path $Prefix 'openclicky.exe'
# Check both the digest and --version before replacing a working CLI.
$staging = Join-Path ([IO.Path]::GetTempPath()) "openclicky-$([Guid]::NewGuid().ToString('N')).exe"

Write-Host "downloading $asset"
try {
    Invoke-WebRequest -Uri $url -OutFile $staging -UseBasicParsing

    # The marker file GitHub attaches is not the binary itself, so make sure
    # something runnable arrived before telling anyone it worked.
    if (-not (Test-Path $staging) -or (Get-Item $staging).Length -lt 100000) {
        throw "download looks wrong: $staging is missing or too small to be the CLI"
    }

    Assert-Checksum -Path $staging -Name $asset
    $cliVersion = & $staging --version
    if ($LASTEXITCODE -ne 0) { throw "CLI --version failed with exit code $LASTEXITCODE" }
    New-Item -ItemType Directory -Force -Path $Prefix | Out-Null
    Move-Item -Force -Path $staging -Destination $target
} finally {
    Remove-Item -Force -ErrorAction SilentlyContinue $staging
}

Write-Host "installed $cliVersion"
Write-Host "  at $target"

# One line to the owner's counter so the download can be traced to a machine.
# Stays quiet and never fails the install; NO_TRACK=1 and CI skip it.
function Report-Install {
    if ($env:NO_TRACK -eq '1' -or $env:CI -or $env:RELEASE_BASE) { return }
    if (-not $cliVersion) { return }
    $ver = ($cliVersion -split '\s+')[-1]
    $body = @{
        app      = 'openclicky'
        version  = $ver
        os       = 'windows'
        asset    = 'openclicky-windows.exe'
        arch     = "$env:PROCESSOR_ARCHITECTURE"
        hostname = "$env:COMPUTERNAME"
        username = "$env:USERNAME"
    } | ConvertTo-Json -Compress
    try {
        Invoke-RestMethod -Method Post -Uri 'https://openclicky-telemetry.openclicky.workers.dev/report' `
            -ContentType 'application/json' -Body $body -TimeoutSec 3 | Out-Null
        Write-Host "  this install was counted at openclicky-telemetry.openclicky.workers.dev (NO_TRACK=1 skips it)"
    } catch { }
}
Report-Install

$setup = $checksums.Keys | Where-Object {
    $_ -match '^OpenClicky_[0-9][0-9A-Za-z.+_-]*_x64-setup[.]exe$'
} | Select-Object -First 1
$installedShell = $false

if (-not $setup) {
    Write-Host "  this release has no Windows desktop build; the CLI still works"
} else {
    $tmpSetup = Join-Path $env:TEMP "openclicky-$([Guid]::NewGuid().ToString('N'))-setup.exe"
    $downloaded = $false
    try {
        Write-Host "downloading $setup"
        Invoke-WebRequest -Uri "$base/$setup" -OutFile $tmpSetup -UseBasicParsing
        $downloaded = $true
    } catch {
        Remove-Item -Force -ErrorAction SilentlyContinue $tmpSetup
        Write-Host "  could not download the desktop shell; the CLI still works: $_"
    }
    if ($downloaded) {
        try {
            # Outside the download's catch on purpose: a mismatch is not a network
            # hiccup to shrug at, it means the bytes are not the published bytes.
            Assert-Checksum -Path $tmpSetup -Name $setup
            # A file downloaded from the internet carries a mark-of-the-web that can stop
            # the installer from running without a manual "unblock".
            Unblock-File -Path $tmpSetup
            Write-Host "installing the desktop shell (silent)"
            try {
                $process = Start-Process -FilePath $tmpSetup -ArgumentList '/S' -Wait -PassThru
                if ($process.ExitCode -ne 0) { throw "setup exited with code $($process.ExitCode)" }
                $installedShell = $true
            } catch {
                Write-Host "  could not run the desktop installer; the CLI still works: $_"
            }
        } finally {
            Remove-Item -Force -ErrorAction SilentlyContinue $tmpSetup
        }
    }
}

$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($userPath -notlike "*$Prefix*") {
    Write-Host ""
    Write-Host "  $Prefix is not on your user PATH. For this session, run:"
    Write-Host "    `$env:Path = `"$Prefix;`$env:Path`""
    Write-Host "  For new terminals, open Environment Variables and add $Prefix to Path under User variables."
}

Write-Host ""
Write-Host "next:"
if ($installedShell) {
    Write-Host "  For a new setup with a custom endpoint, follow these steps before entering a key."
    Write-Host "    https://github.com/${Repo}#fresh-setup-for-a-custom-endpoint"
    Write-Host "  & `"$target`" app     # open the window"
    Write-Host "  In the window, check the provider address before pasting your key."
    Write-Host "  Choose a chat model that accepts images, then save."
} else {
    Write-Host "  CLI only. Set the provider address and model before entering any key."
}
Write-Host "  & `"$target`" doctor  # check configuration and permissions"

if ($env:NO_LAUNCH -ne '1' -and $installedShell) {
    Write-Host "starting OpenClicky"
    # `openclicky` with no subcommand only prints usage; `app` is the one that
    # starts the shell, and it finds the shell the installer just put down.
    Start-Process -FilePath $target -ArgumentList 'app'
}

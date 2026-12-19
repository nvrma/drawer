# drawer installer for Windows
#
#   irm https://nakulv.com/drawer/install.ps1 | iex
#
# Downloads the latest prebuilt drawer.exe for your CPU (x86_64 or ARM64)
# from GitHub Releases, checks its SHA-256 checksum, puts it in
# %LOCALAPPDATA%\Programs\drawer and adds that folder to your PATH (for your
# user only, no administrator needed).
#
# Options (environment variables):
#   DRAWER_INSTALL_DIR   where to put drawer.exe   (default: %LOCALAPPDATA%\Programs\drawer)
#   DRAWER_VERSION       a tag like v0.4.0          (default: the latest release)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$Repo = 'nvrma/drawer'
$Bin = 'drawer'
$Dir = if ($env:DRAWER_INSTALL_DIR) { $env:DRAWER_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "Programs\$Bin" }
$Version = if ($env:DRAWER_VERSION) { $env:DRAWER_VERSION } else { 'latest' }

function Step($text) { Write-Host "> $text" -ForegroundColor DarkGray }
function Fail($text) { Write-Host "x $text" -ForegroundColor Red; exit 1 }

# An x64 PowerShell on an ARM64 PC still reports the real CPU here.
$arch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
$target = switch ($arch) {
    'AMD64' { 'x86_64-pc-windows-msvc' }
    'ARM64' { 'aarch64-pc-windows-msvc' }
    default { Fail "there's no drawer build for a $arch processor yet" }
}

$archive = "$Bin-$target.zip"
$base = if ($Version -eq 'latest') {
    "https://github.com/$Repo/releases/latest/download"
} else {
    "https://github.com/$Repo/releases/download/$Version"
}

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("$Bin-install-" + [System.Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    # Older Windows PowerShell needs TLS 1.2 turned on for GitHub.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    Step "Downloading $archive ($Version)"
    $zip = Join-Path $tmp $archive
    try {
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$archive" -OutFile $zip
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$archive.sha256" -OutFile "$zip.sha256"
    } catch {
        Fail "couldn't download $base/$archive ($($_.Exception.Message))"
    }

    Step 'Checking the SHA-256 checksum'
    $want = ((Get-Content "$zip.sha256" -Raw).Trim() -split '\s+')[0].ToLower()
    $got = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
    if ($want -ne $got) { Fail "the checksum doesn't match (expected $want, got $got), so nothing was installed" }

    Step "Installing to $Dir"
    Expand-Archive -Path $zip -DestinationPath $tmp -Force
    New-Item -ItemType Directory -Force -Path $Dir | Out-Null
    Copy-Item -Force (Join-Path $tmp "$Bin.exe") (Join-Path $Dir "$Bin.exe")
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}

# On your PATH, for you only, now and in new terminals.
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
$parts = @($userPath -split ';' | Where-Object { $_ -ne '' })
if ($parts -notcontains $Dir) {
    [Environment]::SetEnvironmentVariable('Path', (($parts + $Dir) -join ';'), 'User')
    Step "Added $Dir to your PATH"
}
if (($env:Path -split ';') -notcontains $Dir) { $env:Path = "$env:Path;$Dir" }

$installed = & (Join-Path $Dir "$Bin.exe") --version
Write-Host "+ $installed is installed." -ForegroundColor Green
Write-Host ''
Write-Host '  Run drawer to start. It lists the machines in your ssh config'
Write-Host "  ($env:USERPROFILE\.ssh\config) and needs Windows' OpenSSH client:"
Write-Host '  Settings > System > Optional features > OpenSSH Client.'
Write-Host '  Open a new terminal if the command is not found.'

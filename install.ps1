$ErrorActionPreference = 'Stop'

$Repo = 'devxdh/memflush'
$BinName = 'mfl.exe'
$Target = 'x86_64-pc-windows-msvc'
$Archive = "mfl-$Target.zip"
$ExtractedBin = $BinName
$Version = if ($env:MEMFLUSH_VERSION) { $env:MEMFLUSH_VERSION } else { 'latest' }
$InstallDir = if ($env:MEMFLUSH_INSTALL_DIR) { $env:MEMFLUSH_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'memflush\bin' }

if ($Version -eq 'latest') {
    $BaseUrl = "https://github.com/$Repo/releases/latest/download"
} else {
    $BaseUrl = "https://github.com/$Repo/releases/download/$Version"
}

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("memflush-install-" + [System.Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $Archive
    $SumsPath = Join-Path $TmpDir 'SHA256SUMS.txt'

    Write-Host "Downloading $Archive..."
    try {
        Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    } catch {
        # Fallback for older releases (<= v0.2.0) published under the `memflush-*` binary name.
        $Archive = "memflush-$Target.zip"
        $ExtractedBin = 'memflush.exe'
        $ArchivePath = Join-Path $TmpDir $Archive
        Write-Host "Falling back to $Archive..."
        Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    }
    Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath

    Write-Host 'Verifying SHA-256 checksum...'
    $Expected = $null
    foreach ($Line in Get-Content $SumsPath) {
        if ($Line -match '^([0-9a-fA-F]{64})\s+(.+)$') {
            if ($Matches[2].Trim() -eq $Archive) {
                $Expected = $Matches[1].ToLowerInvariant()
                break
            }
        }
    }
    if (-not $Expected) {
        throw "Checksum entry for $Archive not found in SHA256SUMS.txt"
    }

    $Actual = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected) {
        throw "SHA-256 mismatch! expected=$Expected actual=$Actual"
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Expand-Archive -Path $ArchivePath -DestinationPath $TmpDir -Force
    Copy-Item -Path (Join-Path $TmpDir $ExtractedBin) -Destination (Join-Path $InstallDir $BinName) -Force

    $UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $UserPath) { $UserPath = '' }
    if ($UserPath -split ';' -notcontains $InstallDir) {
        $NewPath = if ($UserPath) { "$UserPath;$InstallDir" } else { $InstallDir }
        [Environment]::SetEnvironmentVariable('Path', $NewPath, 'User')
        Write-Host "Added $InstallDir to your User PATH (restart your shell to pick it up)."
    }

    $InstalledBin = Join-Path $InstallDir $BinName
    Write-Host "Installed $BinName to $InstalledBin"

    if ($env:MEMFLUSH_SETUP -eq '1') {
        & $InstalledBin init --yes
    } else {
        Write-Host "Next steps:"
        Write-Host "  mfl init      # configure API-key coding agents and start proxy"
        Write-Host "  mfl smoke     # test local proxy and any exported API key"
        Write-Host "  mfl doctor    # verify proxy, env vars, and harness wiring"
    }
}
finally {
    Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
}

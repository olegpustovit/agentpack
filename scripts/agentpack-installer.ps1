param([switch]$Help)

$ErrorActionPreference = 'Stop'
$Version = if ($env:AGENTPACK_VERSION) { $env:AGENTPACK_VERSION } else { '@AGENTPACK_VERSION@' }
$Repository = if ($env:AGENTPACK_REPOSITORY) { $env:AGENTPACK_REPOSITORY } else { 'olegpustovit/agentpack' }

if ($Help) {
    Write-Output @"
agentpack-installer.ps1

Download, verify, and install agentpack $Version.

Options:
  -Help   Show this help.

Environment:
  AGENTPACK_VERSION, AGENTPACK_DOWNLOAD_URL, AGENTPACK_INSTALL_DIR,
  AGENTPACK_INSTALL_ARCHIVES, AGENTPACK_GITHUB_TOKEN, AGENTPACK_RESTART_SERVICE=1
"@
    exit 0
}

if ($env:AGENTPACK_DOWNLOAD_URL) {
    $BaseUrl = $env:AGENTPACK_DOWNLOAD_URL.TrimEnd('/')
} elseif ($env:INSTALLER_DOWNLOAD_URL) {
    $BaseUrl = $env:INSTALLER_DOWNLOAD_URL.TrimEnd('/')
} elseif ($env:AGENTPACK_INSTALLER_GHE_BASE_URL) {
    $BaseUrl = "$($env:AGENTPACK_INSTALLER_GHE_BASE_URL.TrimEnd('/'))/$Repository/releases/download/v$Version"
} elseif ($env:AGENTPACK_INSTALLER_GITHUB_BASE_URL) {
    $BaseUrl = "$($env:AGENTPACK_INSTALLER_GITHUB_BASE_URL.TrimEnd('/'))/$Repository/releases/download/v$Version"
} else {
    $BaseUrl = "https://github.com/$Repository/releases/download/v$Version"
}

if ($env:AGENTPACK_INSTALL_DIR) {
    $InstallDir = $env:AGENTPACK_INSTALL_DIR
} else {
    $InstallDir = Join-Path $HOME '.local\bin'
}

$Archive = "agentpack_${Version}_windows_amd64.zip"
$Temporary = Join-Path ([IO.Path]::GetTempPath()) ("agentpack-install-" + [guid]::NewGuid())
$Headers = @{}
if ($env:AGENTPACK_GITHUB_TOKEN) { $Headers.Authorization = "Bearer $($env:AGENTPACK_GITHUB_TOKEN)" }

try {
    New-Item -ItemType Directory -Path $Temporary | Out-Null
    $ArchivePath = Join-Path $Temporary $Archive
    $ChecksumsPath = Join-Path $Temporary 'checksums.txt'
    if ($env:AGENTPACK_INSTALL_ARCHIVES) {
        Copy-Item -LiteralPath (Join-Path $env:AGENTPACK_INSTALL_ARCHIVES $Archive) -Destination $ArchivePath
        Copy-Item -LiteralPath (Join-Path $env:AGENTPACK_INSTALL_ARCHIVES 'checksums.txt') -Destination $ChecksumsPath
    } else {
        Write-Output "Downloading agentpack $Version (windows/amd64)"
        Invoke-WebRequest -UseBasicParsing -Headers $Headers -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
        Invoke-WebRequest -UseBasicParsing -Headers $Headers -Uri "$BaseUrl/checksums.txt" -OutFile $ChecksumsPath
    }
    $ChecksumLine = Get-Content $ChecksumsPath | Where-Object { $_ -match "\s\*?$([regex]::Escape($Archive))$" } | Select-Object -First 1
    if (-not $ChecksumLine) { throw "checksum for $Archive is missing" }
    $Expected = ($ChecksumLine -split '\s+')[0].ToLowerInvariant()
    $Actual = (Get-FileHash -Algorithm SHA256 $ArchivePath).Hash.ToLowerInvariant()
    if ($Actual -ne $Expected) { throw "checksum mismatch for $Archive" }

    $Unpacked = Join-Path $Temporary 'unpacked'
    Expand-Archive -Path $ArchivePath -DestinationPath $Unpacked
    $Binary = Join-Path $Unpacked 'ap.exe'
    if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) { throw "ap.exe is missing from $Archive" }
    $ManifestPath = Join-Path $Unpacked 'release-manifest.json'
    $Manifest = Get-Content -Raw -LiteralPath $ManifestPath | ConvertFrom-Json
    $Libraries = @{}
    if ($Manifest.abi_major -ne 1) { throw 'Invalid release manifest ABI' }
    foreach ($Pin in $Manifest.libraries) {
        $Name = $Pin.name
        if ($Name -cnotmatch '^(pm|db|secrets|codemode|harness_(agy|claude|codex|cursor|grok|omp|opencode))$' -or $Libraries.ContainsKey($Name)) {
            throw 'Invalid library name in release manifest'
        }
        if ($Pin.version -cnotmatch '^[0-9][0-9A-Za-z.+-]*$') { throw 'Invalid library version in release manifest' }
        $Relative = "agentpack-libs/$Name/$($Pin.version)/libap_$Name.dll"
        $Library = Get-Item -LiteralPath (Join-Path $Unpacked $Relative)
        $Expected = $Pin.sha256.'windows/amd64'
        if ($Library.PSIsContainer -or $Library.LinkType -or $Expected -cnotmatch '^[0-9a-f]{64}$' -or
            (Get-FileHash -Algorithm SHA256 -LiteralPath $Library.FullName).Hash -ne $Expected) {
            throw "checksum mismatch for $Relative"
        }
        $Libraries[$Name] = @{ Relative = $Relative; Source = $Library.FullName; Hash = $Expected }
    }
    if (-not $Libraries.ContainsKey('pm')) { throw 'Release manifest is missing PM' }

    $UIPointer = Join-Path $Unpacked 'ui.current'
    $UIHash = (Get-Content -Raw -LiteralPath $UIPointer).TrimEnd("`r", "`n")
    if ($UIHash -cnotmatch '^[0-9a-f]{64}$') { throw 'Invalid UI bundle hash' }
    $UIBundle = Join-Path $Unpacked "ui/$UIHash"
    if (-not (Test-Path -LiteralPath (Join-Path $UIBundle 'index.html') -PathType Leaf)) {
        throw "UI bundle is missing from $Archive"
    }
    $InstalledUI = Join-Path $InstallDir 'ui'
    New-Item -ItemType Directory -Force -Path $InstalledUI | Out-Null
    $InstalledBundle = Join-Path $InstalledUI $UIHash
    if (-not (Test-Path -LiteralPath $InstalledBundle -PathType Container)) {
        $PendingBundle = Join-Path $InstalledUI ('.pending-' + [guid]::NewGuid().ToString('N'))
        try {
            Copy-Item -LiteralPath $UIBundle -Destination $PendingBundle -Recurse
            Move-Item -LiteralPath $PendingBundle -Destination $InstalledBundle
        } finally {
            if (Test-Path -LiteralPath $PendingBundle) { Remove-Item -LiteralPath $PendingBundle -Recurse -Force }
        }
    }
    if (-not (Test-Path -LiteralPath (Join-Path $InstalledBundle 'index.html') -PathType Leaf)) {
        throw 'Installed UI bundle is incomplete'
    }
    $InstalledPointer = Join-Path $InstallDir 'ui.current'
    Move-Item -LiteralPath $UIPointer -Destination "$InstalledPointer.new" -Force
    if (Test-Path -LiteralPath $InstalledPointer) {
        [IO.File]::Replace("$InstalledPointer.new", $InstalledPointer, [NullString]::Value)
    } else {
        Move-Item -LiteralPath "$InstalledPointer.new" -Destination $InstalledPointer
    }

    foreach ($Library in $Libraries.Values) {
        $InstalledLibrary = Join-Path $InstallDir $Library.Relative
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $InstalledLibrary) | Out-Null
        if (-not (Test-Path -LiteralPath $InstalledLibrary) -or
            (Get-FileHash -Algorithm SHA256 -LiteralPath $InstalledLibrary).Hash -ne $Library.Hash) {
            Move-Item -LiteralPath $Library.Source -Destination "$InstalledLibrary.new" -Force
            Move-Item -LiteralPath "$InstalledLibrary.new" -Destination $InstalledLibrary -Force
        }
    }
    $InstalledManifest = Join-Path $InstallDir 'release-manifest.json'
    Move-Item -LiteralPath $ManifestPath -Destination "$InstalledManifest.new" -Force
    Move-Item -LiteralPath "$InstalledManifest.new" -Destination $InstalledManifest -Force
    $Destination = Join-Path $InstallDir 'ap.exe'
    $Pending = "$Destination.new"
    Copy-Item -Force $Binary $Pending
    # Windows can rename a running executable but not replace it, and an agent
    # launched by agentpack keeps it running. Old copies go once nothing runs them.
    Remove-Item -Force "$Destination.*.old" -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $Destination) { Move-Item -Force $Destination "$Destination.$([guid]::NewGuid().ToString('N')).old" }
    Move-Item -Force $Pending $Destination

    $AgentpackAlias = Join-Path $InstallDir 'agentpack.exe'
    if ((Test-Path -LiteralPath $AgentpackAlias -PathType Leaf) -and -not (Get-Item -LiteralPath $AgentpackAlias).LinkType) {
        $AliasPending = "$AgentpackAlias.new"
        Copy-Item -Force $Destination $AliasPending
        if (Test-Path -LiteralPath $AgentpackAlias) { Move-Item -Force $AgentpackAlias "$AgentpackAlias.$([guid]::NewGuid().ToString('N')).old" }
        Move-Item -Force $AliasPending $AgentpackAlias
    }

    if ($env:AGENTPACK_RESTART_SERVICE -eq '1') {
        & $Destination gateway restart
        if ($LASTEXITCODE -ne 0) { throw 'Could not restart the Agentpack gateway service' }
    }

    Write-Output "Installed agentpack $Version to $Destination"
} finally {
    if (Test-Path $Temporary) { Remove-Item -Recurse -Force $Temporary }
}

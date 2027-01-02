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
  AGENTPACK_INSTALL_ARCHIVES, AGENTPACK_GITHUB_TOKEN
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

function Get-PathFlags($Path) {
    try { [IO.File]::GetAttributes($Path) }
    catch [IO.FileNotFoundException], [IO.DirectoryNotFoundException] { return }
}

function Assert-Directories($Path, $Root) {
    $Parent = [IO.Path]::GetDirectoryName($Path)
    if ($Parent -and $Path -ne $Root) { Assert-Directories $Parent $Root }
    $Flags = Get-PathFlags $Path
    if ($null -ne $Flags -and (($Flags -band [IO.FileAttributes]::ReparsePoint) -or
        -not ($Flags -band [IO.FileAttributes]::Directory))) {
        throw "refusing redirected or non-directory path $Path"
    }
}

function Test-RegularFile($Path) {
    $Flags = Get-PathFlags $Path
    if ($null -eq $Flags) { return $false }
    if ($Flags -band ([IO.FileAttributes]::Directory -bor [IO.FileAttributes]::ReparsePoint)) {
        throw "refusing redirected or non-file path $Path"
    }
    return $true
}

function Read-Pins($Path, [switch]$Legacy) {
    $Manifest = Get-Content -Raw -LiteralPath $Path | ConvertFrom-Json
    if (($Manifest.abi_major -isnot [int] -and $Manifest.abi_major -isnot [long]) -or
        $Manifest.abi_major -ne 1 -or $Manifest.libraries -isnot [array]) {
        throw "invalid release manifest: $Path"
    }
    $Pins = [ordered]@{}
    $Names = '^(pm|db|harness_(agy|claude|codex|cursor|grok|opencode))\z'
    foreach ($Pin in $Manifest.libraries) {
        $Name = $Pin.name
        if ($Name -isnot [string] -or ($Name -cnotmatch $Names -and
            -not ($Legacy -and $Name -cmatch '^(secrets|codemode|harness_omp)\z')) -or $Pins.Contains($Name)) {
            throw "invalid or duplicate library name in $Path"
        }
        if ($Pin.version -isnot [string] -or $Pin.version -cnotmatch '^[0-9][0-9A-Za-z.+-]*\z' -or
            $Pin.version.EndsWith('.')) {
            throw "invalid library version in $Path"
        }
        $Hash = $Pin.sha256.'windows/amd64'
        if ($Hash -isnot [string] -or $Hash -cnotmatch '^[0-9a-f]{64}\z') {
            throw "invalid library hash in $Path"
        }
        $Pins[$Name] = @{ Version = $Pin.version; Hash = $Hash; Relative = "agentpack-libs/$Name/$($Pin.version)/libap_$Name.dll" }
    }
    if (($Pins.Count -ne 8 -or $Pins.Contains('secrets') -or $Pins.Contains('codemode')) -and
        -not ($Legacy -and ($Pins.Count -eq 11 -or ($Pins.Count -eq 9 -and $Pins.Contains('harness_omp'))))) {
        throw "incorrect library set in $Path"
    }
    return $Pins
}

function Add-InstallFile($Source, $Destination) {
    $Pending = Join-Path $PendingDir "new-$($Plan.Count)"
    [IO.File]::Copy($Source, $Pending)
    $Plan.Add(@{
        Source = $Pending; Destination = $Destination
        Backup = Join-Path $PendingDir "old-$($Plan.Count)"
    })
}

function New-InstallDirectories($Path) {
    if ([IO.Directory]::Exists($Path)) { return }
    New-InstallDirectories ([IO.Path]::GetDirectoryName($Path))
    [IO.Directory]::CreateDirectory($Path) | Out-Null
    $CreatedDirs.Add($Path)
}

$Plan = New-Object 'System.Collections.Generic.List[object]'
$CreatedDirs = New-Object 'System.Collections.Generic.List[string]'
$Attempted = 0
$OwnPendingDir = $false
$Committed = $false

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
    $Binary = Join-Path $Unpacked 'agentpack.exe'
    $ManifestPath = Join-Path $Unpacked 'release-manifest.json'
    foreach ($Source in @($Binary, $ManifestPath)) {
        if (-not (Test-RegularFile $Source)) { throw "$Source is missing from $Archive" }
    }
    $Pins = Read-Pins $ManifestPath
    foreach ($Pin in $Pins.Values) {
        $Source = Join-Path $Unpacked $Pin.Relative
        Assert-Directories ([IO.Path]::GetDirectoryName($Source)) $Unpacked
        if (-not (Test-RegularFile $Source) -or
            (Get-FileHash -Algorithm SHA256 -LiteralPath $Source).Hash -ne $Pin.Hash) {
            throw "checksum mismatch or missing library $($Pin.Relative)"
        }
    }

    $InstallDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($InstallDir)
    Assert-Directories $InstallDir
    [IO.Directory]::CreateDirectory($InstallDir) | Out-Null
    $PendingDir = Join-Path $InstallDir '.agentpack-install'
    New-Item -ItemType Directory -Path $PendingDir | Out-Null
    $OwnPendingDir = $true

    $Owned = $false
    $Executables = @('agentpack.exe', 'ap.exe')
    foreach ($Name in $Executables) {
        $Existing = Join-Path $InstallDir $Name
        if (Test-RegularFile $Existing) {
            $ExistingVersion = & $Existing --version 2>$null
            if ($LASTEXITCODE -ne 0 -or "$ExistingVersion" -cnotmatch '^agentpack [0-9]') {
                throw "refusing to replace unrelated $Existing"
            }
            $Owned = $true
        }
    }
    $InstalledManifest = Join-Path $InstallDir 'release-manifest.json'
    $OldPins = @{}
    if (Test-RegularFile $InstalledManifest) {
        if (-not $Owned) { throw "refusing to replace unrelated $InstalledManifest" }
        $OldPins = Read-Pins $InstalledManifest -Legacy
    }

    foreach ($Name in $Pins.Keys) {
        $Pin = $Pins[$Name]
        $Destination = Join-Path $InstallDir $Pin.Relative
        Assert-Directories ([IO.Path]::GetDirectoryName($Destination))
        if (Test-RegularFile $Destination) {
            $InstalledHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $Destination).Hash
            if ($InstalledHash -eq $Pin.Hash) { continue }
            $OldPin = $OldPins[$Name]
            if (-not $OldPin -or $OldPin.Version -cne $Pin.Version -or $OldPin.Hash -ne $InstalledHash) {
                throw "refusing to replace unrelated $Destination"
            }
        }
        Add-InstallFile (Join-Path $Unpacked $Pin.Relative) $Destination
    }
    foreach ($Name in $Executables) {
        Add-InstallFile $Binary (Join-Path $InstallDir $Name)
    }
    Add-InstallFile $ManifestPath $InstalledManifest

    foreach ($Entry in $Plan) {
        $Parent = [IO.Path]::GetDirectoryName($Entry.Destination)
        Assert-Directories $Parent
        New-InstallDirectories $Parent
        $Attempted++
        if (Test-RegularFile $Entry.Destination) {
            [IO.File]::Replace($Entry.Source, $Entry.Destination, $Entry.Backup)
        } else {
            [IO.File]::Move($Entry.Source, $Entry.Destination)
        }
    }
    $Committed = $true
    Write-Output "Installed agentpack $Version to $InstallDir\agentpack.exe (alias: ap.exe)"
} finally {
    $RollbackFailed = $false
    if (-not $Committed) {
        # Replace can report an error after moving the original to its backup.
        for ($Index = $Attempted - 1; $Index -ge 0; $Index--) {
            $Entry = $Plan[$Index]
            try {
                if ([IO.File]::Exists($Entry.Backup)) {
                    if (Test-RegularFile $Entry.Destination) {
                        [IO.File]::Replace($Entry.Backup, $Entry.Destination, "$($Entry.Backup).discard")
                    } else {
                        [IO.File]::Move($Entry.Backup, $Entry.Destination)
                    }
                } elseif (-not [IO.File]::Exists($Entry.Source)) {
                    [IO.File]::Delete($Entry.Destination)
                }
            } catch {
                $RollbackFailed = $true
                Write-Warning "Could not restore $($Entry.Destination): $_"
            }
        }
        for ($Index = $CreatedDirs.Count - 1; $Index -ge 0; $Index--) {
            try { [IO.Directory]::Delete($CreatedDirs[$Index]) }
            catch [IO.IOException], [UnauthorizedAccessException] { Write-Warning "Could not remove $($CreatedDirs[$Index]): $_" }
        }
    }
    if ($RollbackFailed) {
        Write-Warning "Rollback incomplete, backups retained in $PendingDir"
    } elseif ($OwnPendingDir) {
        Remove-Item -Recurse -Force -LiteralPath $PendingDir -ErrorAction Continue
    }
    if (Test-Path -LiteralPath $Temporary) { Remove-Item -Recurse -Force -LiteralPath $Temporary -ErrorAction Continue }
}

param([Parameter(Mandatory)][string]$Scratch)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
Set-Location $root
$Scratch = [IO.Path]::GetFullPath($Scratch)
if ((Test-Path -LiteralPath $Scratch) -or $Scratch.StartsWith($root + [IO.Path]::DirectorySeparatorChar, 'OrdinalIgnoreCase')) {
    throw 'Use a new scratch directory outside the checkout'
}
$drive = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($Scratch))
if ($drive.AvailableFreeSpace -lt 12GB) { throw 'Windows qualification needs at least 12 GiB free on the scratch volume' }

$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
$vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ($LASTEXITCODE -ne 0 -or !$vs) { throw 'MSVC x64 build tools not found' }
& (Join-Path $vs 'Common7/Tools/Launch-VsDevShell.ps1') -Arch amd64 -HostArch amd64 -SkipAutomaticLocation
$null = Get-Command cl.exe, link.exe -CommandType Application

New-Item -ItemType Directory -Path $Scratch | Out-Null
$env:TEMP = New-Item -ItemType Directory -Path (Join-Path $Scratch 'tmp') | ForEach-Object FullName
$env:TMP = $env:TEMP
$env:GOCACHE = Join-Path $Scratch 'go-build'
$env:GOMODCACHE = Join-Path $Scratch 'go-mod'
$env:CARGO_HOME = Join-Path $Scratch 'cargo-home'
$env:GOTOOLCHAIN = 'local'
$env:GOFLAGS = '-mod=readonly'
$rustVersion = python -c 'import tomllib; print(tomllib.load(open("rustlibs/rust-toolchain.toml", "rb"))["toolchain"]["channel"])'
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$toolchain = "$rustVersion-x86_64-pc-windows-msvc"
rustup toolchain install $toolchain --profile minimal
if ($LASTEXITCODE) { exit $LASTEXITCODE }

$release = Join-Path $PSScriptRoot 'release.py'
$lane = Join-Path $Scratch 'lane'
$bundle = Join-Path $Scratch 'bundle'
$cache = Join-Path $Scratch 'target'
$target = 'windows/amd64'
function Run-Release {
    & rustup run $toolchain python -B $release @args
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
}
Run-Release prepare $target $lane $cache
Run-Release qualify $target $lane
Run-Release assemble $bundle $lane
Run-Release verify $bundle
Get-FileHash -Algorithm SHA256 (Join-Path $bundle 'libap_codemode-windows_amd64.dll'), (Join-Path $bundle 'checksums.txt')

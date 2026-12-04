# Builds the portable release of Ezplorer for Windows ARM64 and Windows x64 (Intel / AMD) into dist\:
#   dist\Ezplorer-portable-<arch>\ezplorer.exe   the program (optimised, no console window)
#   dist\Ezplorer-portable-<arch>\portable.txt   the mark that keeps settings beside the program (data\)
#   dist\Ezplorer-<version>-portable-<arch>.zip  the same folder, zipped (version from Cargo.toml)
# The C runtime is built into the program, so the target computer needs nothing installed.
# Needs the Rust targets aarch64-pc-windows-msvc and x86_64-pc-windows-msvc (rustup target add ...).
param([string[]]$Arch = @('arm64', 'x64'))
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
$env:CARGO_TERM_COLOR = 'never'
$env:RUSTFLAGS = '-C target-feature=+crt-static'
# a target folder of its own, so the everyday debug build isn't rebuilt each time
$env:CARGO_TARGET_DIR = Join-Path $PSScriptRoot 'target\portable'
$targets = @{ arm64 = 'aarch64-pc-windows-msvc'; x64 = 'x86_64-pc-windows-msvc' }
$dist = Join-Path $PSScriptRoot 'dist'
# the package version, from the first version line in Cargo.toml ([package] comes first)
$versionLine = Select-String -Path (Join-Path $PSScriptRoot 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
if (-not $versionLine) { throw 'no version found in Cargo.toml' }
$version = $versionLine.Matches[0].Groups[1].Value
New-Item -ItemType Directory -Force $dist | Out-Null

foreach ($a in $Arch) {
    $triple = $targets[$a]
    if (-not $triple) { throw "unknown architecture '$a' (arm64 or x64)" }
    & $cargo build --release --target $triple
    if ($LASTEXITCODE -ne 0) { throw "release build for $a failed ($LASTEXITCODE)" }
    $exe = Join-Path $env:CARGO_TARGET_DIR "$triple\release\ezplorer.exe"
    $folder = Join-Path $dist "Ezplorer-portable-$a"
    New-Item -ItemType Directory -Force $folder | Out-Null
    Copy-Item $exe (Join-Path $folder 'ezplorer.exe') -Force
    $pc = if ($a -eq 'arm64') { 'ARM 프로세서 Windows PC (Snapdragon 등)' } else { '인텔·AMD 프로세서 Windows PC (64비트)' }
    $note = @"
Ezplorer 포터블 버전 ($a)

이 파일(portable.txt)이 ezplorer.exe 옆에 있으면 Ezplorer는 설정, 단축키, 방문 기록을
이 폴더 안의 data 폴더에 저장합니다. 폴더째 USB 등으로 옮겨 쓸 수 있습니다.
이 파일을 지우면 설치형처럼 %APPDATA%\Ezplorer 에 저장합니다.
FTP·SFTP 사이트의 비밀번호는 저장을 고른 경우 Windows 자격 증명 관리자에 들어갑니다.

실행: ezplorer.exe
이 빌드는 $pc 용입니다.
"@
    [IO.File]::WriteAllText((Join-Path $folder 'portable.txt'), $note, (New-Object Text.UTF8Encoding $true))
    $zip = Join-Path $dist "Ezplorer-$version-portable-$a.zip"
    if (Test-Path $zip) { Remove-Item $zip }
    Compress-Archive -Path $folder -DestinationPath $zip
    Get-Item (Join-Path $folder 'ezplorer.exe'), $zip | Select-Object FullName, Length
}

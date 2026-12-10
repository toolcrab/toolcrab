# Builds the release exes and the Toolcrab installer dist\Toolcrab-<version>-windows-<arch>-setup.exe.
#
#   pwsh packaging\windows\build-installer.ps1 -Arch x64
#   pwsh packaging\windows\build-installer.ps1 -Arch arm64
#
# The arch is the machine's own: there is no cross build. ARM64 builds with clang-cl, since
# whisper.cpp refuses MSVC there; it needs LLVM (C:\Program Files\LLVM) and Ninja on PATH.
# Needs Inno Setup 6.3 or later (ISCC.exe on PATH or in its default folder), and cargo-about
# unless $env:TOOLCRAB_LICENSES names the licences file (see packaging/licenses.sh).
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("x64", "arm64")]
    [string]$Arch
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
Set-Location (Join-Path $PSScriptRoot "..\..")

$expected = @{ x64 = "x86_64-pc-windows-msvc"; arm64 = "aarch64-pc-windows-msvc" }[$Arch]
$hostTriple = (rustc -vV | Select-String "^host: (.+)$").Matches[0].Groups[1].Value
if ($hostTriple -ne $expected) {
    throw "the Rust toolchain builds for $hostTriple; -Arch $Arch needs $expected"
}

if ($Arch -eq "arm64") {
    $llvm = "C:\Program Files\LLVM\bin"
    if (-not (Test-Path "$llvm\clang-cl.exe")) { throw "no $llvm\clang-cl.exe: install LLVM" }
    if (-not (($env:PATH -split ";") -contains $llvm)) { $env:PATH = "$llvm;$env:PATH" }
    if (-not (Get-Command ninja -ErrorAction SilentlyContinue)) { throw "no ninja on PATH: install Ninja" }
    $env:LIBCLANG_PATH = $llvm
    $env:CMAKE_GENERATOR = "Ninja"
    $env:CC = "clang-cl"
    $env:CXX = "clang-cl"
    $env:CXXFLAGS = "/EHsc"
}

$version = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages |
    Where-Object name -eq "toolcrab" | Select-Object -ExpandProperty version
if (-not $version) { throw "cargo metadata names no toolcrab package" }

cargo build --release -p toolcrab -p toolcrab_cli
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

# The third-party licences, as packaging/licenses.sh writes them.
$licenses = "target\release\THIRD-PARTY-LICENSES.txt"
if ($env:TOOLCRAB_LICENSES) {
    Copy-Item $env:TOOLCRAB_LICENSES $licenses
} else {
    if (-not (Get-Command cargo-about -ErrorAction SilentlyContinue)) {
        throw "no cargo-about, which writes the third-party licences into the installer: cargo install cargo-about --locked --features cli"
    }
    cargo about generate --workspace --locked --fail -c about.toml packaging\about.hbs -o $licenses
    if ($LASTEXITCODE -ne 0) { throw "cargo about failed" }
    # The same heading is written by packaging/licenses.sh; keep the two in step.
    $rule = "=" * 80
    $cldr = Get-Content -Raw -Encoding utf8 crates\toolcrab_tts\data\rbnf\LICENSE-UNICODE.txt
    $notice = "`n$rule`nUnicode CLDR number spellout rules (crates/toolcrab_tts/data/rbnf)`n`n$cldr"
    Add-Content -Path $licenses -Value $notice -NoNewline -Encoding utf8
}

$iscc = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
if (-not $iscc) { $iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" }
if (-not (Test-Path $iscc)) { throw "no ISCC.exe: install Inno Setup 6 (choco install innosetup)" }

& $iscc "/DAppVersion=$version" "/DArch=$Arch" "packaging\windows\toolcrab.iss"
if ($LASTEXITCODE -ne 0) { throw "ISCC failed" }
Write-Host "Built dist\Toolcrab-$version-windows-$Arch-setup.exe"

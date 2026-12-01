# Build a release locally: set the version in Cargo.toml and the installer script, build rview.exe,
# regenerate THIRD-PARTY-NOTICES.txt and build the installers: the setup exe with Inno Setup 6, the MSI
# with WiX 5 (`dotnet tool install --global wix --version 5.0.2`); each is skipped if its tool is
# missing. Nothing is published.
#   powershell -ExecutionPolicy Bypass -File scripts\release.ps1 1.2.0
param([Parameter(Mandatory = $true)][string]$Version)

$ErrorActionPreference = 'Stop'
if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "Version must look like 1.2.0, got '$Version'" }
$root = Split-Path -Parent $PSScriptRoot
$utf8 = New-Object System.Text.UTF8Encoding $false

function Set-Line([string]$file, [string]$pattern, [string]$line) {
    $path = Join-Path $root $file
    $text = [IO.File]::ReadAllText($path)
    $re = [regex]::new($pattern, 'Multiline')
    if (-not $re.IsMatch($text)) { throw "$file has no line matching $pattern" }
    [IO.File]::WriteAllText($path, $re.Replace($text, $line, 1), $utf8)
}

Set-Line 'Cargo.toml' '^version = "[^"]*"' "version = `"$Version`""
Set-Line 'dist\win\rview.iss' '^#define AppVersion "[^"]*"' "#define AppVersion `"$Version`""

Push-Location $root
try {
    cargo build --release -p rview
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    python scripts\third_party_notices.py
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $built = @('target\release\rview.exe')
    $iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
    if (-not (Test-Path $iscc)) { $iscc = "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe" }
    if (Test-Path $iscc) {
        & $iscc /Q dist\win\rview.iss
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        $built += "target\installer\rview-$Version-setup-x64.exe"
    } else {
        Write-Host 'Inno Setup 6 not found: no setup exe'
    }
    if (Get-Command wix -ErrorAction SilentlyContinue) {
        $msi = "target\installer\rview-$Version-x64.msi"
        wix build dist\win\rview.wxs -arch x64 -d "Version=$Version" -o $msi
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        Remove-Item target\installer\*.wixpdb -ErrorAction SilentlyContinue
        $built += $msi
    } else {
        Write-Host 'WiX not found (dotnet tool install --global wix --version 5.0.2): no MSI'
    }
    Write-Host "rView ${Version}: $($built -join ', ')"
    Write-Host "Changed: Cargo.toml, Cargo.lock, dist\win\rview.iss, THIRD-PARTY-NOTICES.txt"
} finally {
    Pop-Location
}

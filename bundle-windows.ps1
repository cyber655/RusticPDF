# Builds the editor for Windows into "dist": a .zip, and an installer where Inno
# Setup exists. Run it on Windows, with an Intel, AMD or ARM processor:
#   powershell -ExecutionPolicy Bypass -File bundle-windows.ps1
$ErrorActionPreference = "Stop"

# PowerShell goes on by itself after a program that failed.
function Assert-Success($message) {
    if ($LASTEXITCODE -ne 0) { throw $message }
}

# The name of a Python that works. Where none is installed, Windows still has
# "python" and "python3", which only point to the Microsoft Store.
function Find-Python {
    # Otherwise what a program writes to 2>$null would already end this script.
    $ErrorActionPreference = "Continue"
    foreach ($name in "python", "python3", "py") {
        if (-not (Get-Command $name -CommandType Application -ErrorAction Ignore)) { continue }
        & $name --version 2>$null | Out-Null
        if ($LASTEXITCODE -eq 0) { return $name }
    }
    throw "Python is not installed (https://www.python.org/downloads)"
}

# Where the compiler of Inno Setup is. Its installer does not add it to the PATH.
function Find-InnoSetup {
    $places = $env:ProgramFiles, ${env:ProgramFiles(x86)}, "$env:LOCALAPPDATA\Programs" |
        ForEach-Object { "$_\Inno Setup *\ISCC.exe" }
    @(Get-Command iscc -CommandType Application -ErrorAction Ignore | ForEach-Object { $_.Source }) +
        @(Get-Item $places -ErrorAction Ignore | ForEach-Object { $_.FullName }) |
        Select-Object -First 1
}

Push-Location $PSScriptRoot
try {
    $python = Find-Python # Before the long build.
    $version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "(.+?)"').Groups[1].Value
    $pdfium = & "$PSScriptRoot/fetch-windows.ps1"
    $processor = if ($pdfium -like "*-aarch64") { "arm64" } else { "x64" }

    cargo build --release --locked
    Assert-Success "The build failed"

    $app = "dist/new/RusticPDF"
    if (Test-Path dist/new) { Remove-Item dist/new -Recurse -Force }
    New-Item $app -ItemType Directory -Force | Out-Null
    & $python licenses.py "$app/Licenses" $pdfium
    Assert-Success "The licenses could not be collected"
    Copy-Item LICENSE, NOTICE, "$pdfium/bin/pdfium.dll" $app
    Copy-Item target/release/rusticpdf.exe "$app/RusticPDF.exe"

    $out = "RusticPDF-$version-windows-$processor"
    # Not with Compress-Archive: the one of Windows separates folders with "\", which
    # other systems do not understand.
    & $python -m zipfile -c "dist/$out.zip" $app
    Assert-Success "The .zip could not be made"
    Write-Host "Built dist/$out.zip"

    $innoSetup = Find-InnoSetup
    if ($innoSetup) {
        & $innoSetup /Qp "/DVersion=$version" "/DProcessor=$processor" "/DApp=$app" "/DName=$out-setup" bundle-windows.iss
        Assert-Success "The installer could not be made"
        Write-Host "Built dist/$out-setup.exe"
    } else {
        Write-Host "No installer: Inno Setup is not installed (https://jrsoftware.org/isdl.php)"
    }
    Remove-Item dist/new -Recurse -Force
} finally {
    Pop-Location
}

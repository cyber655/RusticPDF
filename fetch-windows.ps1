# Downloads what the build needs on Windows, with an Intel, AMD or ARM processor:
# PDFium and the models that recognize text in scans. It does the same as
# fetch-pdfium.sh and fetch-ocr.sh, but without Git Bash:
#   powershell -ExecutionPolicy Bypass -File fetch-windows.ps1
# Prints the folder of PDFium, which bundle-windows.ps1 uses.
#
# Versions and checksums are only in those two files, so there is nothing to
# change here for a new one.
$ErrorActionPreference = "Stop"

# All places in a file that match a pattern.
function Find-In($file, $pattern) {
    $found = [regex]::Matches((Get-Content $file -Raw), $pattern)
    if ($found.Count -eq 0) { throw "fetch-windows.ps1 has to be adapted to the changes in $file" }
    $found
}

# Whether a file is exactly the one this was tested with.
function Test-Sum($file, $sum) {
    (Test-Path $file) -and (Get-FileHash $file -Algorithm SHA256).Hash -eq $sum
}

function Get-Tested($url, $to, $sum) {
    if (Test-Sum $to $sum) { return }
    # With .exe, because "curl" alone is something else in the PowerShell of Windows.
    curl.exe -fsSL --retry 3 -o "$to.new" $url
    # Also if nothing was downloaded: with --retry, curl does not always say so.
    if (-not (Test-Sum "$to.new" $sum)) {
        Remove-Item "$to.new" -ErrorAction Ignore
        throw "Did not get the expected file from $url"
    }
    Move-Item "$to.new" $to -Force
}

function Get-Pdfium {
    $system = "$(rustc -vV | Select-String '^host: ')"
    $folder = switch -Wildcard ($system) {
        "host: x86_64-pc-windows-*" { "windows-x86_64" }
        "host: aarch64-pc-windows-*" { "windows-aarch64" }
        default { throw "No PDFium known for this computer" }
    }
    $to = "vendor/pdfium-$folder"
    if (Test-Path $to) { return $to }
    $build = (Find-In "fetch-pdfium.sh" "(?m)^build=(\d+)").Groups[1].Value
    $file = Find-In "fetch-pdfium.sh" "folder=$folder name=(\S+)\s+sum=(\w+)"
    $new = "$to.new"
    if (Test-Path $new) { Remove-Item $new -Recurse -Force }
    New-Item $new -ItemType Directory | Out-Null
    $url = "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F$build/pdfium-$($file.Groups[1].Value).tgz"
    Get-Tested $url "$new/pdfium.tgz" $file.Groups[2].Value
    tar.exe -xzf "$new/pdfium.tgz" -C $new
    if ($LASTEXITCODE -ne 0) { throw "PDFium could not be unpacked" }
    Remove-Item "$new/pdfium.tgz"
    Move-Item $new $to
    $to
}

function Get-Models {
    # Such as: fetch "$pleias/onnx/det.onnx" lines.onnx 99f7...
    foreach ($model in Find-In "fetch-ocr.sh" '(?m)^fetch "\$(\w+)/(\S+)" (\S+) (\w+)') {
        $folder = (Find-In "fetch-ocr.sh" "(?m)^$($model.Groups[1].Value)=(\S+)").Groups[1].Value
        Get-Tested "$folder/$($model.Groups[2].Value)" "assets/ocr/$($model.Groups[3].Value)" $model.Groups[4].Value
    }
}

Push-Location $PSScriptRoot
try {
    Get-Pdfium
    Get-Models
} finally {
    Pop-Location
}

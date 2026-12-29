# Installs the newest version of the editor on Windows, or replaces an older one:
#   powershell -c "irm https://raw.githubusercontent.com/cyber655/rusticpdf/main/install-windows.ps1 | iex"
# Windows only warns about new apps without a signature when they are marked as
# downloaded. Browsers set that mark, PowerShell does not. This switches nothing
# off: the virus scanner still checks the file.
#
# It runs the installer of the release, which needs no administrator.

# All in one block, so that nothing happens if the download of this script breaks
# off, and so that the settings in it do not stay in the terminal.
& {
    $ErrorActionPreference = "Stop"
    # The progress bar makes downloads many times slower in the PowerShell of Windows.
    $ProgressPreference = "SilentlyContinue"
    $repository = "cyber655/rusticpdf"

    if ($env:OS -ne "Windows_NT") { throw "This is only for Windows. Other systems: https://github.com/$repository#install" }
    # Not $env:PROCESSOR_ARCHITECTURE, which says AMD64 on ARM in a terminal made for Intel.
    $processor = switch ([Environment]::GetEnvironmentVariable("PROCESSOR_ARCHITECTURE", "Machine")) {
        "AMD64" { "x64" }
        "ARM64" { "arm64" }
        default { throw "RusticPDF needs a 64-bit Windows." }
    }
    if (Get-Process RusticPDF -ErrorAction Ignore) { throw "RusticPDF is open. Quit it, then enter the command again." }

    try {
        $release = Invoke-RestMethod "https://api.github.com/repos/$repository/releases/latest"
    } catch {
        throw "GitHub cannot be reached: $_"
    }
    $version = $release.tag_name.TrimStart("v")
    $name = "RusticPDF-$version-windows-$processor-setup.exe"
    $file = $release.assets | Where-Object { $_.name -eq $name }
    if (-not $file) { throw "Not found in the newest release: $name" }

    $temporary = Join-Path ([IO.Path]::GetTempPath()) "rusticpdf-$([Guid]::NewGuid())"
    New-Item $temporary -ItemType Directory | Out-Null
    try {
        Write-Host "Downloading RusticPDF $version ($([Math]::Round($file.size / 1MB)) MB)"
        $setup = Join-Path $temporary $name
        Invoke-WebRequest $file.browser_download_url -OutFile $setup -UseBasicParsing
        $sum = (Get-FileHash $setup -Algorithm SHA256).Hash
        if ("sha256:$sum" -ne $file.digest) { throw "The download is damaged." }

        Write-Host "Installing"
        # Without the last option, a silent installer closes an editor that was
        # opened meanwhile, together with its unsaved changes.
        $options = "/SILENT", "/NORESTART", "/NOCLOSEAPPLICATIONS"
        $installer = Start-Process $setup -ArgumentList $options -Wait -PassThru
        if ($installer.ExitCode -ne 0) { throw "The installation failed with code $($installer.ExitCode)." }
    } finally {
        Remove-Item $temporary -Recurse -Force -ErrorAction Ignore
    }
    Write-Host "Installed RusticPDF $version. You find it in the start menu."
}

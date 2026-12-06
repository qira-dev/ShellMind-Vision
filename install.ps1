$ErrorActionPreference = "Stop"

# Ensure TLS 1.2 on legacy Windows PowerShell 5.1 hosts.
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {}

$Repo = if ($env:SHELLMIND_VISION_REPO) { $env:SHELLMIND_VISION_REPO } else { "qira-dev/ShellMind-Vision" }
$Version = if ($env:SHELLMIND_VISION_VERSION) { $env:SHELLMIND_VISION_VERSION } else { "latest" }
$InstallDir = if ($env:SHELLMIND_VISION_INSTALL_DIR) { $env:SHELLMIND_VISION_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "ShellMindVision\bin" }

$Arch = if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq "Arm64") { "aarch64" } else { "x86_64" }
$Target = "$Arch-pc-windows-msvc"

if ($Version -eq "latest") {
    # Resolve via web redirect first (avoids unauthenticated GitHub REST API 403 rate limits).
    try {
        $Req = [System.Net.WebRequest]::Create("https://github.com/$Repo/releases/latest")
        $Req.AllowAutoRedirect = $false
        $Resp = $Req.GetResponse()
        $Loc = $Resp.Headers["Location"]
        $Resp.Close()
        if ($Loc -match "/releases/tag/([^/?#]+)$") { $Version = $Matches[1] }
    } catch {
        if ($_.Exception.Response) {
            $Loc = $_.Exception.Response.Headers["Location"]
            if ($Loc -match "/releases/tag/([^/?#]+)$") { $Version = $Matches[1] }
        }
    }
    if ($Version -eq "latest") {
        $Release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest"
        $Version = $Release.tag_name
    }
}

if ([string]::IsNullOrWhiteSpace($Version) -or $Version -eq "latest") {
    throw "Failed to resolve latest release tag for $Repo"
}

$Archive = "shellmind-vision-$Version-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Version"
$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("smv-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $Archive
    $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"

    Write-Host "Downloading $Archive..."
    $IwrParams = @{}
    if ($PSVersionTable.PSVersion.Major -lt 6) {
        $IwrParams["UseBasicParsing"] = $true
    }
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath @IwrParams
    Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath @IwrParams

    $EscapedArchive = [regex]::Escape($Archive)
    $SumLine = Get-Content $SumsPath | Where-Object { $_ -match ("^[0-9a-fA-F]{64}\s+\*?" + $EscapedArchive + "$") } | Select-Object -First 1
    if ([string]::IsNullOrWhiteSpace($SumLine)) {
        throw "Checksum entry for '$Archive' not found in SHA256SUMS.txt"
    }
    $Expected = ($SumLine -split "\s+")[0]
    $Actual = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash
    if ($Actual.ToLower() -ne $Expected.ToLower()) {
        throw "SHA-256 mismatch for $Archive (expected $Expected, got $Actual)"
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Expand-Archive -Path $ArchivePath -DestinationPath $InstallDir -Force
    $Bin = Join-Path $InstallDir "shellmind-vision.exe"
    Write-Host "Installed shellmind-vision.exe to $Bin"

    $PathParts = ($env:PATH -split ";") | ForEach-Object { $_.TrimEnd("\") }
    if ($PathParts -notcontains $InstallDir.TrimEnd("\")) {
        Write-Host ""
        Write-Host "NOTE: $InstallDir is not currently on your PATH. Add it for future terminals:"
        Write-Host "  [Environment]::SetEnvironmentVariable('PATH', `$env:PATH + ';$InstallDir', 'User')"
    }

    try { & $Bin up } catch {}
    try { & $Bin doctor } catch {}

    Write-Host ""
    Write-Host "Next step - install MCP + Skills + Rules into your AI coding host:"
    Write-Host "  `"$Bin`" install-plugin --target antigravity   # or claude | cursor | windsurf | zed | codex | all"
    Write-Host "Add any secondary OCR language on demand (124 catalog models supported):"
    Write-Host "  `"$Bin`" lang add ben   # Bengali (auto-activates ben+eng)"
} finally {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $TmpDir
}

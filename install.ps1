$ErrorActionPreference = "Stop"

$Repo = if ($env:SHELLMIND_VISION_REPO) { $env:SHELLMIND_VISION_REPO } else { "qira-dev/ShellMind-Vision" }
$Version = if ($env:SHELLMIND_VISION_VERSION) { $env:SHELLMIND_VISION_VERSION } else { "latest" }
$InstallDir = if ($env:SHELLMIND_VISION_INSTALL_DIR) { $env:SHELLMIND_VISION_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "ShellMindVision\bin" }

$Arch = if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq "Arm64") { "aarch64" } else { "x86_64" }
$Target = "$Arch-pc-windows-msvc"

if ($Version -eq "latest") {
    $Release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest"
    $Version = $Release.tag_name
}

$Archive = "shellmind-vision-$Version-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Version"
$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("smv-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $ArchivePath = Join-Path $TmpDir $Archive
    $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"

    Write-Host "Downloading $Archive..."
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
    Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $SumsPath

    $Expected = (Get-Content $SumsPath | Where-Object { $_ -match " $Archive$" } | Select-Object -First 1).Split(" ")[0]
    $Actual = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash
    if ($Actual.ToLower() -ne $Expected.ToLower()) {
        throw "SHA-256 mismatch for $Archive (expected $Expected, got $Actual)"
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Expand-Archive -Path $ArchivePath -DestinationPath $InstallDir -Force
    Write-Host "Installed shellmind-vision.exe to $InstallDir"

    & (Join-Path $InstallDir "shellmind-vision.exe") doctor
} finally {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $TmpDir
}

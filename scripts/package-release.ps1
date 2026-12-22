param(
    [Parameter(Mandatory = $true)]
    [string]$Version,
    [Parameter(Mandatory = $true)]
    [ValidateSet("windows", "macos", "linux")]
    [string]$Platform,
    [string]$MacosSigningIdentity = "",
    [switch]$MacosNotarize,
    [int]$MaxBinaryMiB = 60,
    [int]$MaxArchiveMiB = 100
)

$ErrorActionPreference = "Stop"
$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
$distRoot = Join-Path $repoRoot "dist"
# Build runs natively in release.yml; name artifacts after the actual Rust host.
$rustHost = (& rustc -vV | Select-String '^host: (.+)$').Matches.Groups[1].Value
if ($LASTEXITCODE -ne 0 -or $rustHost -notmatch '^(x86_64|aarch64)-') {
    throw "Unsupported Rust release host: $rustHost"
}
$architecture = $Matches[1]
$artifactName = "termior-$Version-$Platform-$architecture"
$stage = Join-Path $distRoot $artifactName
$binaryName = if ($Platform -eq "windows") { "termior.exe" } else { "termior" }
$binary = Join-Path $repoRoot "target/release/$binaryName"
if ($MacosNotarize -and ($Platform -ne "macos" -or -not $MacosSigningIdentity)) {
    throw "MacosNotarize requires the macOS platform and a signing identity"
}

function Set-TermiorReleaseSignature([string]$Path) {
    # Use a pre-provisioned Windows certificate, including hardware-backed keys.
    $thumbprint = $env:TERMIOR_WINDOWS_SIGNING_THUMBPRINT
    if (!$thumbprint) {
        Write-Warning "No Windows signing certificate configured. Unsigned artifact: $Path"
        return
    }
    if ($thumbprint -notmatch '^[0-9a-fA-F]{40}$') { throw 'Invalid signing thumbprint' }
    $signTool = (Get-Command signtool.exe -ErrorAction Stop).Source
    & $signTool sign /sha1 $thumbprint /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $Path
    if ($LASTEXITCODE -ne 0) { throw "Signing failed: $Path" }
    & $signTool verify /pa /all /tw $Path
    if ($LASTEXITCODE -ne 0 -or (Get-AuthenticodeSignature -LiteralPath $Path).SignerCertificate.Thumbprint -ne $thumbprint) {
        throw "Signature verification failed: $Path"
    }
}

function Find-Iscc {
    $cmd = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    foreach ($candidate in @(
        "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
        "C:\Program Files\Inno Setup 6\ISCC.exe",
        (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe")
    )) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    return $null
}

function Assert-SizeAndChecksum {
    param([string]$Path, [int]$MaxMiB)
    $info = Get-Item -LiteralPath $Path
    $mib = $info.Length / 1MB
    if ($mib -gt $MaxMiB) {
        throw ("{0} is {1:N2} MiB, above the {2} MiB release limit" -f $info.Name, $mib, $MaxMiB)
    }
    $hash = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    # Keep checksum records portable to Unix tools even when packaged on Windows.
    Set-Content -LiteralPath "$Path.sha256" -Value "$hash  $($info.Name)`n" -Encoding ascii -NoNewline
    Write-Output ("Packaged {0} ({1:N2} MiB)" -f $info.FullName, $mib)
    Write-Output $hash
}

if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) {
    throw "Release binary not found: $binary"
}
$binaryInfo = Get-Item -LiteralPath $binary
$binaryMiB = $binaryInfo.Length / 1MB
if ($binaryMiB -gt $MaxBinaryMiB) {
    throw ("Release binary is {0:N2} MiB, above the {1} MiB limit" -f $binaryMiB, $MaxBinaryMiB)
}
Write-Output ("Release binary: {0:N2} MiB" -f $binaryMiB)
New-Item -ItemType Directory -Force -Path $distRoot | Out-Null
if (Test-Path -LiteralPath $stage) {
    $resolvedStage = [System.IO.Path]::GetFullPath($stage)
    if (-not $resolvedStage.StartsWith($distRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing to replace staging directory outside dist: $resolvedStage"
    }
    Remove-Item -LiteralPath $resolvedStage -Recurse -Force
}
New-Item -ItemType Directory -Path $stage | Out-Null

$licenseSources = "LICENSE", "LICENSE-APACHE", "NOTICE", "target/release/THIRD-PARTY-NOTICES.txt", "target/release/RUST-STDLIB-COPYRIGHT.html" |
    ForEach-Object { Join-Path $repoRoot $_ }
Copy-Item -LiteralPath $licenseSources -Destination $stage
Copy-Item -LiteralPath (Join-Path $repoRoot "README.md") -Destination $stage

switch ($Platform) {
    "windows" {
        Copy-Item -LiteralPath $binary -Destination (Join-Path $stage "termior.exe")
        Set-TermiorReleaseSignature (Join-Path $stage "termior.exe")
        Copy-Item -LiteralPath (Join-Path $repoRoot "assets/icons/termior.ico") -Destination $stage
        $archive = Join-Path $distRoot "$artifactName.zip"
        if (Test-Path -LiteralPath $archive) { Remove-Item -LiteralPath $archive -Force }
        # Retain the enclosing folder and standard Deflate ZIP compatibility.
        [System.IO.Compression.ZipFile]::CreateFromDirectory(
            $stage, $archive, [System.IO.Compression.CompressionLevel]::SmallestSize, $true
        )
        Assert-SizeAndChecksum -Path $archive -MaxMiB $MaxArchiveMiB
        $iscc = Find-Iscc
        if (-not $iscc) {
            throw "Inno Setup 6 (ISCC.exe) not found; install it or add it to PATH (winget install JRSoftware.InnoSetup)"
        }
        $installerBuild = & $iscc "/DAppVersion=$Version" "/DAppArch=$architecture" (Join-Path $repoRoot "packaging/windows/termior.iss")
        $installerExit = $LASTEXITCODE
        $installerBuild | Write-Output
        if ($installerExit -ne 0) { throw "ISCC failed with exit code $installerExit" }
        # The executable on PATH can be a Chocolatey shim. The compiler's
        # own version banner identifies the engine that built the installer.
        if (-not ($installerBuild -match 'Compiler engine version: Inno Setup 6\.7\.1(?:\s|$)')) {
            throw "The Inno Setup compiler does not match the audited release compiler (6.7.1)"
        }
        Set-TermiorReleaseSignature (Join-Path $distRoot "$artifactName-setup.exe")
        Assert-SizeAndChecksum -Path (Join-Path $distRoot "$artifactName-setup.exe") -MaxMiB $MaxArchiveMiB
    }
    "macos" {
        $app = Join-Path $stage "Termior.app"
        $contents = Join-Path $app "Contents"
        $macos = Join-Path $contents "MacOS"
        $resources = Join-Path $contents "Resources"
        New-Item -ItemType Directory -Path $macos, $resources | Out-Null
        Copy-Item -LiteralPath $binary -Destination (Join-Path $macos "termior")
        & chmod +x (Join-Path $macos "termior")
        Copy-Item -LiteralPath (Join-Path $repoRoot "assets/icons/termior.icns") -Destination $resources
        Copy-Item -LiteralPath $licenseSources -Destination $resources
        $plist = @"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleDisplayName</key><string>Termior</string>
<key>CFBundleExecutable</key><string>termior</string>
<key>CFBundleIdentifier</key><string>app.termior.Termior</string>
<key>CFBundleIconFile</key><string>termior.icns</string>
<key>CFBundleName</key><string>Termior</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$Version</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
"@
        Set-Content -LiteralPath (Join-Path $contents "Info.plist") -Value $plist -Encoding utf8NoBOM
        if ($MacosSigningIdentity) {
            # Hardened runtime is required for notarization; notarytool checks are skipped when unsigned.
            & codesign --force --timestamp --options runtime --sign $MacosSigningIdentity $app
            if ($LASTEXITCODE -ne 0) { throw "codesign failed for $app" }
            & codesign --verify --strict --verbose=2 $app
            if ($LASTEXITCODE -ne 0) { throw "codesign verification failed for $app" }
            if ($MacosNotarize) {
                # Staple the app before either archive is created.
                & bash (Join-Path $repoRoot "scripts/notarize-macos.sh") $app
                if ($LASTEXITCODE -ne 0) { throw "notarization failed for $app" }
            }
        }
        $archive = Join-Path $distRoot "$artifactName.tar.gz"
        if (Test-Path -LiteralPath $archive) { Remove-Item -LiteralPath $archive -Force }
        & tar -C $distRoot -czf $archive $artifactName
        if ($LASTEXITCODE -ne 0) { throw "tar failed with exit code $LASTEXITCODE" }
        Assert-SizeAndChecksum -Path $archive -MaxMiB $MaxArchiveMiB
        $dmgStage = Join-Path $distRoot "$artifactName-dmg"
        if (Test-Path -LiteralPath $dmgStage) { Remove-Item -LiteralPath $dmgStage -Recurse -Force }
        New-Item -ItemType Directory -Path $dmgStage | Out-Null
        & ditto $app (Join-Path $dmgStage "Termior.app")
        if ($LASTEXITCODE -ne 0) { throw "ditto failed for $app" }
        & ln -s /Applications (Join-Path $dmgStage "Applications")
        $dmg = Join-Path $distRoot "$artifactName.dmg"
        if (Test-Path -LiteralPath $dmg) { Remove-Item -LiteralPath $dmg -Force }
        & hdiutil create -volname "Termior $Version" -srcfolder $dmgStage -ov -format UDZO $dmg
        if ($LASTEXITCODE -ne 0) { throw "hdiutil failed with exit code $LASTEXITCODE" }
        Remove-Item -LiteralPath $dmgStage -Recurse -Force
        if ($MacosSigningIdentity) {
            & codesign --force --timestamp --sign $MacosSigningIdentity $dmg
            if ($LASTEXITCODE -ne 0) { throw "codesign failed for $dmg" }
        }
        Assert-SizeAndChecksum -Path $dmg -MaxMiB $MaxArchiveMiB
    }
    "linux" {
        $binDir = Join-Path $stage "bin"
        $applications = Join-Path $stage "share/applications"
        $icons = Join-Path $stage "share/icons/hicolor"
        New-Item -ItemType Directory -Path $binDir, $applications, $icons | Out-Null
        Copy-Item -LiteralPath $binary -Destination (Join-Path $binDir "termior")
        & chmod +x (Join-Path $binDir "termior")
        Copy-Item -LiteralPath (Join-Path $repoRoot "packaging/linux/app.termior.Termior.desktop") -Destination $applications
        Copy-Item -Path (Join-Path $repoRoot "assets/icons/hicolor/*") -Destination $icons -Recurse
        $archive = Join-Path $distRoot "$artifactName.tar.gz"
        if (Test-Path -LiteralPath $archive) { Remove-Item -LiteralPath $archive -Force }
        & tar -C $distRoot -czf $archive $artifactName
        if ($LASTEXITCODE -ne 0) { throw "tar failed with exit code $LASTEXITCODE" }
        Assert-SizeAndChecksum -Path $archive -MaxMiB $MaxArchiveMiB
    }
}

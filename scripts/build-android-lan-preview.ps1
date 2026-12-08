# Build the Android LAN preview APK: package com.teymz.wealthfolio.lan,
# arm64, debug. This is the package identity used by the ad-hoc preview
# installs described in docs/build-and-install.md.
#
# The script encapsulates four Windows workarounds discovered while
# building this package:
#
#   1. Tauri's Android packaging creates symbolic links for native
#      libraries and fails on Windows without Developer Mode. The fallback
#      lets the Rust compile finish, copies the .so into Gradle's jniLibs,
#      and packages with Gradle directly, skipping the rustBuild task
#      (which needs the Tauri CLI options server and pnpm on PATH).
#   2. The Android project's Gradle wrapper rejects very new JDKs (Java 25
#      in recent Android Studio JBRs fails with IllegalArgumentException).
#      The script prefers a JDK 17-21 for the Gradle step.
#   3. MIUI/HyperOS phones block adb sideloads with
#      INSTALL_FAILED_USER_RESTRICTED until "Install via USB" is enabled in
#      developer options (a device-side step, noted here for awareness).
#   4. The vendored OpenSSL cross-build needs an MSYS2-style Perl and a GNU
#      make on PATH, and the generated Makefile must not carry
#      backslash-qualified tool paths; see the comments below.
#
# Usage:
#   .\scripts\build-android-lan-preview.ps1 [-WhatIf] [-Publish]
#
#   -WhatIf  Print the plan and exit without building (also a syntax check).
#   -Publish Copy the finished APK to target\lan-preview\Wealthfolio-LAN.apk.

param(
    [switch]$WhatIf,
    [switch]$Publish
)

$ErrorActionPreference = "Stop"
Set-Location (Split-Path -Parent $PSScriptRoot) # run from the repository root

$androidHome = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { "$env:LOCALAPPDATA\Android\Sdk" }
$env:ANDROID_HOME = $androidHome
$env:NDK_HOME = Join-Path $androidHome "ndk\28.2.13676358"
$env:PATH = "$androidHome\platform-tools;$env:PATH"

# The vendored OpenSSL cross-build needs Perl and make. Perl must be an
# MSYS2-style implementation (Git for Windows' usr\bin): OpenSSL's Configure
# rejects native-Win32 perls such as the Strawberry distribution under
# target\perl-portable when cross-building for a Unix target, so that
# directory must stay off PATH here. Make comes from the NDK's host prebuilt
# bin (GNU Make), which the Tauri CLI does not add to PATH; append it so
# nothing here shadows the tools earlier entries provide.
# docs/android-testing.md describes the setup for a fresh machine.
$gitUsrBin = "C:\Program Files\Git\usr\bin"
if (Test-Path $gitUsrBin) { $env:PATH = "$gitUsrBin;$env:PATH" }
if (Test-Path "target\perl-support") { $env:PERL5LIB = Join-Path $PWD "target\perl-support" }
$ndkHostBin = Join-Path $env:NDK_HOME "prebuilt\windows-x86_64\bin"
if (Test-Path $ndkHostBin) { $env:PATH = "$env:PATH;$ndkHostBin" }

# The Tauri CLI passes backslash-qualified tool paths to the cc crate, and
# OpenSSL's generated Makefile runs recipes under the MSYS sh from Git's
# usr\bin, which eats those backslashes as escapes. Export the NDK tools
# with forward slashes under the per-target variables the cc crate prefers
# over TARGET_*, so the Makefile's CC/AR/RANLIB commands survive the shell.
$ndkToolBin = Join-Path $env:NDK_HOME "toolchains\llvm\prebuilt\windows-x86_64\bin"
$ndkClang = Join-Path $ndkToolBin "clang.exe"
$ndkAr = Join-Path $ndkToolBin "llvm-ar.exe"
$ndkRanlib = Join-Path $ndkToolBin "llvm-ranlib.exe"
if ((Test-Path $ndkClang) -and (Test-Path $ndkAr) -and (Test-Path $ndkRanlib)) {
    $env:CC_aarch64_linux_android = $ndkClang.Replace('\', '/')
    $env:AR_aarch64_linux_android = $ndkAr.Replace('\', '/')
    $env:RANLIB_aarch64_linux_android = $ndkRanlib.Replace('\', '/')
}

function Get-JavaMajor([string]$javaHome) {
    $java = Join-Path $javaHome "bin\java.exe"
    if (-not (Test-Path $java)) { return $null }
    # java -version writes to stderr; do not let the script-wide Stop
    # preference turn that into a terminating error.
    $previous = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $first = & $java -version 2>&1 | Select-Object -First 1
    } finally {
        $ErrorActionPreference = $previous
    }
    if ($first -match '"(\d+)') { return [int]$Matches[1] }
    return $null
}

# Runs a native command with the script-wide Stop preference pinned to
# Continue for its duration: Windows PowerShell turns any stderr output
# (Gradle deprecation warnings, cargo progress) into a terminating
# NativeCommandError under Stop. Callers check $LASTEXITCODE afterwards.
function Invoke-Native([scriptblock]$command) {
    $previous = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try { & $command } finally { $ErrorActionPreference = $previous }
}

# Gradle JDK: an explicit JAVA_HOME within 17-21, then a Microsoft JDK 17/21
# install, then the Android Studio JBR (often too new for the wrapper).
$javaHome = $null
if ($env:JAVA_HOME) {
    $major = Get-JavaMajor $env:JAVA_HOME
    if ($major -ge 17 -and $major -le 21) { $javaHome = $env:JAVA_HOME }
    else {
        Write-Warning "Ignoring JAVA_HOME=$env:JAVA_HOME: the Gradle wrapper needs a JDK 17-21 at that path."
    }
}
if (-not $javaHome) {
    $candidate = Get-ChildItem "C:\Program Files\Microsoft" -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match "^jdk-(17|21)" } |
        Sort-Object Name -Descending |
        Select-Object -First 1
    if ($candidate) { $javaHome = $candidate.FullName }
}
if (-not $javaHome) { $javaHome = "C:\Program Files\Android\Android Studio\jbr" }
$env:JAVA_HOME = $javaHome
$javaMajor = Get-JavaMajor $javaHome
if ($null -eq $javaMajor -or $javaMajor -gt 21) {
    Write-Warning "JAVA_HOME is Java $javaMajor ($javaHome); the Gradle wrapper may reject it. Prefer a JDK 17-21."
}

$soPath = "target\aarch64-linux-android\debug\libwealthfolio_app_lib.so"
$jniLibsDir = "apps\tauri\gen\android\app\src\main\jniLibs\arm64-v8a"
$apkPath = "apps\tauri\gen\android\app\build\outputs\apk\arm64\debug\app-arm64-debug.apk"

if ($WhatIf) {
    Write-Host "Plan (no changes made):"
    Write-Host "  1. pnpm tauri android build --debug --apk --target aarch64"
    Write-Host "     (expected to fail at APK packaging on Windows; the Rust .so is still produced)"
    Write-Host "  2. Copy $soPath into $jniLibsDir"
    Write-Host "  3. gradlew :app:assembleArm64Debug -x :app:rustBuildArm64Debug (JAVA_HOME=$env:JAVA_HOME)"
    Write-Host "  4. Verify package ID and signing certificate with aapt and apksigner (gates -Publish)"
    if ($Publish) { Write-Host "  5. Copy the APK to target\lan-preview\Wealthfolio-LAN.apk" }
    $missing = @()
    if (-not (Test-Path $androidHome)) { $missing += "Android SDK at $androidHome" }
    if (-not (Test-Path $env:NDK_HOME)) { $missing += "Android NDK at $($env:NDK_HOME)" }
    if (-not (Get-Command pnpm -ErrorAction SilentlyContinue) -and
        -not (Get-Command corepack -ErrorAction SilentlyContinue)) { $missing += "pnpm (or corepack)" }
    if ($missing) {
        Write-Host "Missing prerequisites:"
        $missing | ForEach-Object { Write-Host "  - $_" }
    }
    exit 0
}

# Step 1: compile the Rust library. On Windows this can fail at Tauri's
# symbolic-link packaging step; the compiled .so above remains usable.
Write-Host "==> Step 1: Tauri Android build (Rust compile)"
$soBefore = (Get-Item $soPath -ErrorAction SilentlyContinue).LastWriteTime
Invoke-Native {
    if (Get-Command pnpm -ErrorAction SilentlyContinue) {
        & pnpm tauri android build --debug --apk --target aarch64
    } else {
        & corepack pnpm tauri android build --debug --apk --target aarch64
    }
}
$tauriExit = $LASTEXITCODE
if ($tauriExit -ne 0) {
    # A .so left over from an earlier build must not stand in for this one:
    # only accept a library this run actually refreshed.
    $soAfter = (Get-Item $soPath -ErrorAction SilentlyContinue).LastWriteTime
    if ($null -eq $soAfter -or ($null -ne $soBefore -and $soAfter -le $soBefore)) {
        throw "Tauri Android build failed and did not produce a fresh Rust library at $soPath. See docs/android-testing.md for the Android build environment."
    }
    Write-Host "Tauri build exited with $tauriExit (expected on Windows: symbolic-link packaging). Continuing with the Gradle fallback."
}

# Step 2: copy the native library where Gradle picks it up. The copy is
# removed again once packaging finishes: a leftover .so from a failed run
# would be silently packaged into a later APK built without this step.
Write-Host "==> Step 2: copy native library into jniLibs"
New-Item -ItemType Directory -Force -Path $jniLibsDir | Out-Null
$copiedSo = Join-Path $jniLibsDir (Split-Path -Leaf $soPath)
Copy-Item $soPath $copiedSo -Force

# Step 3: package with Gradle directly, skipping the Rust task (the library
# is already compiled and copied).
Write-Host "==> Step 3: Gradle packaging (JAVA_HOME=$env:JAVA_HOME)"
Push-Location "apps\tauri\gen\android"
try {
    Invoke-Native { & .\gradlew.bat :app:assembleArm64Debug -x :app:rustBuildArm64Debug }
    $gradleExit = $LASTEXITCODE
} finally {
    Pop-Location
    Remove-Item $copiedSo -Force -ErrorAction SilentlyContinue
}
if ($gradleExit -ne 0) { throw "Gradle packaging failed with exit code $gradleExit." }
if (-not (Test-Path $apkPath)) { throw "Gradle finished but the expected APK was not found at $apkPath." }

# Step 4: verify the package identity and the signing certificate. Publishing
# is gated on this: an APK with the wrong package or an unverifiable
# signature must never reach target\lan-preview.
Write-Host "==> Step 4: verify package identity and signing"
$buildTools = Get-ChildItem "$androidHome\build-tools" -Directory -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | Select-Object -First 1
if (-not $buildTools) { throw "No Android build-tools found under $androidHome\build-tools." }
$badging = Invoke-Native { & (Join-Path $buildTools.FullName "aapt.exe") dump badging $apkPath }
$badging | Select-String "package:|versionCode"
if (-not ($badging | Select-String "package: name='com\.teymz\.wealthfolio\.lan'")) {
    throw "The APK does not carry the expected package com.teymz.wealthfolio.lan."
}
Invoke-Native { & (Join-Path $buildTools.FullName "apksigner.bat") verify --print-certs $apkPath }
if ($LASTEXITCODE -ne 0) { throw "apksigner could not verify the APK signature." }

if ($Publish) {
    Write-Host "==> Step 5: publish to target\lan-preview"
    New-Item -ItemType Directory -Force -Path "target\lan-preview" | Out-Null
    Copy-Item $apkPath "target\lan-preview\Wealthfolio-LAN.apk" -Force
}

Write-Host ""
Write-Host "APK: $apkPath"
Write-Host "Install with: adb install -r $apkPath"
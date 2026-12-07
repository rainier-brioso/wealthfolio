# Building and installing the desktop and Android apps

How to produce a runnable Wealthfolio desktop package and an installable
Android APK from this checkout, and how to put the APK on a phone over Wi-Fi
without a USB cable. Pairing the built apps for Wi-Fi sync is covered by
[Local Wi-Fi device sync](architecture/lan-device-sync.md); the Android build
environment in detail is covered by [Android testing](android-testing.md).

Run commands from the repository root.

## Prerequisites

- Node.js at the version in `.node-version`, pnpm at the `packageManager`
  version in `package.json`, and Rust at the version in `rust-toolchain.toml`.
  If `pnpm` is not on PATH, run `corepack enable pnpm` or invoke
  `corepack pnpm ...`.
- `pnpm install --frozen-lockfile` and `pnpm build:types` before any build or
  standalone check.
- Windows desktop builds also need the
  [Tauri Windows prerequisites](https://v2.tauri.app/start/prerequisites/#windows):
  the Visual Studio C++ Build Tools workload and the WebView2 runtime.
- Android builds need Android Studio with SDK platform 36, platform tools, and
  NDK `28.2.13676358` (the version pinned by the Android project), plus
  `rustup target add aarch64-linux-android`. See
  [Android testing](android-testing.md) for the full setup and the ranlib
  background.

## Windows desktop app

Development run with the isolated development identity:

```powershell
pnpm tauri dev
```

Package an installable build:

```powershell
pnpm tauri build
```

Tauri writes the installers under `target/release/bundle/` (NSIS setup in
`nsis\`, MSI in `msi\`). The plain `pnpm tauri build` keeps the production
identity `com.teymz.wealthfolio`; for an isolated packaged debug build use the
development identity:

```powershell
pnpm tauri build --debug --config apps/tauri/tauri.dev.conf.json
```

Notes:

- The app identity selects the profile directory and the credential store
  entries; keep using one identity to keep accessing the same profiles
  (see the upstream README section on development builds).
- Build-time settings such as the Connect variables in `.env` are compiled in;
  changing them requires a rebuild. See
  [Connect in source builds](connect-source-builds.md).
- The configured desktop updater points at official Wealthfolio releases.
  Installing one can replace this fork's functionality; update from packages
  built from this fork instead.
- Wi-Fi sync listening is desktop-only, so the sync host must be a desktop
  build of this fork.

## Android app

On Windows, set the Android environment variables before building (adjust the
SDK path if Android Studio lives elsewhere):

```powershell
$env:JAVA_HOME = "C:\Program Files\Android\Android Studio\jbr"
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
$env:NDK_HOME = "$env:ANDROID_HOME\ndk\28.2.13676358"
$env:PATH = "$env:ANDROID_HOME\platform-tools;$env:PATH"
```

The pnpm Tauri launcher (`scripts/tauri.mjs`) configures the NDK's
`llvm-ranlib.exe` for Android commands automatically, so the bundled OpenSSL
build works without extra variables. Direct Cargo or Gradle invocations that
bypass the launcher need `RANLIB_aarch64_linux_android` set to that tool
(see [Android testing](android-testing.md)).

Build a debug ARM64 APK (the tracked identity is `com.teymz.wealthfolio`):

```powershell
pnpm tauri android build --debug --apk --target aarch64
```

The APK lands at
`apps/tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk`.
Use `--ci` for the CI-style build, and the `x86_64` Rust target for x86_64
emulators. Debug APKs are signed with a debug key: fine for sideloading, but
they cannot update a store install or an APK signed with a different key.

Windows packaging note: Tauri's APK packaging has previously failed on Windows
when creating the symbolic links it wants for native libraries. The fallback
used for the LAN preview packages was to compile the Rust library for
`aarch64-linux-android` and then run Gradle directly inside
`apps/tauri/gen/android`. Check whether the current Tauri CLI still hits this
before reinventing the fallback.

The local preview folder `target/lan-preview/` (described in the README) holds
ad-hoc packages: `Wealthfolio-LAN.apk` uses the separate identity
`com.teymz.wealthfolio.lan`, which is not part of the tracked build
configuration. An APK built with the tracked configuration
(`com.teymz.wealthfolio`) is a different app: it installs side by side but
cannot update the LAN preview install, and vice versa.

## Installing the APK over Wi-Fi

The phone and the build machine must be on the same network. Find the phone's
IP address under Settings > Wi-Fi > the connected network's details.

### Wireless debugging (Android 11+)

1. On the phone: Settings > Developer options > Wireless debugging > **Pair
   device with pairing code**. Note the IP, the pairing port, and the 6-digit
   code.
2. On the build machine:

   ```powershell
   adb pair <phone-ip>:<pairing-port>   # enter the code when prompted
   adb connect <phone-ip>:<connect-port> # the port shown on the Wireless
                                          # debugging screen
   ```

### Legacy method (any Android version, one USB hookup)

```powershell
adb tcpip 5555                # phone connected over USB
adb connect <phone-ip>:5555   # then the USB cable can be unplugged
```

### Install and launch

```powershell
adb devices -l
adb install -r apps\tauri\gen\android\app\build\outputs\apk\universal\debug\app-universal-debug.apk
adb shell am start -n com.teymz.wealthfolio/.MainActivity
```

If several devices are listed, target one with `adb -s <serial>`. Wireless
debugging pairings do not survive every phone reboot; re-pair when `adb
devices` no longer lists the phone.

After installing, pair the phone with the desktop host following
[Local Wi-Fi device sync](architecture/lan-device-sync.md). The apps exchange
sync data only over the local network; use test accounts and sample data for
sideloaded builds.
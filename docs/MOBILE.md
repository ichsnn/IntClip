# IntClip Mobile (Android First, iOS-Ready)

IntClip Mobile embeds `intclip-engine` directly in-process inside a Tauri v2 Mobile shell (`crates/intclip-mobile`) and pairs it with a pure-Rust local ad/tracker blocker and stream sniffer (`crates/intclip-shields`).

## Crate Layout

- **`crates/intclip-shields`**: Zero-telemetry local EasyList/EasyPrivacy filter engine, cosmetic ad-hiding CSS generator, Safari/iOS `WKContentRuleList` compiler, tracking parameter stripper (`utm_*`, `fbclid`, `gclid`, `si`, etc.), pop-up & `intent://`/`market://` redirect blocker, fail-closed WebView proxy policy, WebRTC IP-leak guard, and authorized unencrypted HLS/direct stream sniffer.
- **`crates/intclip-mobile`**: Tauri v2 Mobile Rust backend (`intclip_mobile_lib`), mobile-first strict-CSP vanilla UI (`frontend/`), thin Android Kotlin plugins (`android/`), and iOS Swift plugin blueprint (`ios/IntClipIosPlugin.swift`).

## Local Android Build Prerequisites

1. Install Rust Android targets:
   ```powershell
   rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
   ```
2. Install Tauri CLI v2:
   ```powershell
   cargo install tauri-cli --version "^2"
   ```
3. Ensure Android SDK + NDK r27+ (`ANDROID_HOME`, `NDK_HOME`) and JDK 17 (`JAVA_HOME`) are configured.
4. Initialize and build:
   ```powershell
   cd crates/intclip-mobile
   cargo tauri android init
   cargo tauri android build --apk
   ```

## GitHub Actions CI

`.github/workflows/android.yml` automatically:
1. Cross-checks `intclip-core`, `intclip-hls`, `intclip-engine`, and `intclip-shields` for `aarch64-linux-android` and `aarch64-apple-ios`.
2. Verifies mobile frontend JS syntax & strict WebView CSP.
3. Initializes the Android Gradle wrapper, overlays the Kotlin plugins (`DownloadForegroundService`, `AndroidKeyStoreManager`, `IsolatedMediaBrowser`, `AndroidMediaMuxer`, `IntClipAndroidPlugin`), builds `arm64-v8a` + universal APKs, and generates `SHA256SUMS.txt`.

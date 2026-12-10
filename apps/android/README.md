# Android app

The Cdm Android client is a Kotlin and Jetpack Compose app for M8. Its screen follows the visual reference at `D:\CIBI\Personal\Task`: system-aware grouped surfaces, large titles, rounded cards, and indigo accents. The app has a single filtered download list, Settings, and an add sheet.

The Rust `core-api` engine is connected through a versioned JSON JNI bridge. The app supports HTTP(S) downloads, magnet links, local and remote `.torrent` files, share intents, pause/resume/cancel, torrent restoration, Wi-Fi-only policy, foreground downloads, WorkManager recovery, SAF folder export, Media3 playback, torrent streaming, and picture-in-picture.

The in-app browser can open or search a page, capture direct download links, and probe the current page plus observed media URLs in the Video flavor. When yt-dlp finds supported downloadable media, Cdm shows the title and available quality choices. When it cannot, it explains that the site may be unsupported, require sign-in, or use protected media. WebView and yt-dlp do not share signed-in cookies, and DRM-protected media is not downloadable. Users should only save media they own or are authorized to download.

## Distribution flavors

| Variant | Application ID | Video-site downloads | Distribution use |
| --- | --- | --- | --- |
| `standard` | `com.cibi.cdm` | Excluded | F-Droid and direct APK; this is the no-video-site variant |
| `video` | `com.cibi.cdm.video` | yt-dlp plus FFmpeg | Direct sideload; do not publish this variant to Google Play |

The video flavor embeds the MIT `yt-dlp-android` library and the LGPL-3.0 `ffmpeg-kit-full` shared libraries. It offers 480p, 720p, and 1080p source selection, merges separate audio/video streams, and shows when a newer yt-dlp library version is available. The library does not support replacing yt-dlp in place; update the pinned dependency and publish a new Cdm Video APK. License and corresponding-source details are in `app/src/main/assets/opensource/THIRD-PARTY-NOTICES.txt` and `docs/adr/0001-license.md`.

## Build

Install JDK 17, Android SDK platform 36, Android NDK 27.2.12479018, Rust target `aarch64-linux-android`, and `cargo-ndk` 4.1.2 or newer. On Windows, set the SDK path and build either or both variants:

```powershell
$env:ANDROID_HOME = 'D:\Android\Sdk'
./gradlew.bat assembleStandardDebug
./gradlew.bat assembleVideoDebug
```

The Gradle `preBuild` task compiles and packages the Rust `arm64-v8a` library. Debug APKs are written to:

- `app/build/outputs/apk/standard/debug/app-standard-debug.apk`
- `app/build/outputs/apk/video/debug/app-video-debug.apk`

For signed release builds, set `CDM_ANDROID_KEYSTORE`, `CDM_ANDROID_STORE_PASSWORD`, `CDM_ANDROID_KEY_ALIAS`, and `CDM_ANDROID_KEY_PASSWORD` in the build environment, then run `assembleStandardRelease` or `assembleVideoRelease`. Without all four values, Gradle produces unsigned release APKs. Keep these values and the keystore outside the repository. F-Droid build metadata is provided for the standard flavor in `metadata/com.cibi.cdm.yml`.

## Checks

CI (`.github/workflows/android.yml`) runs these on every Android or Rust change:

```powershell
./gradlew.bat ktlintFormat                      # fix Kotlin formatting
./gradlew.bat ktlintCheck                       # verify Kotlin formatting and style
./gradlew.bat lintStandardDebug lintVideoDebug  # Android Lint
```

## Scope

Android phone-to-PC pairing, macOS/Linux ports, and the GPUI mobile experiment are M9 work, outside the M8 Android app.

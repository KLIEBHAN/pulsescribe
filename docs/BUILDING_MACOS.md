# Building PulseScribe on macOS

PulseScribe ships as a native Rust/Tauri v2 `.app` bundle and drag-and-drop `.dmg` (`apps/desktop`, bundle ID `com.kliebhan.pulsescribe`, minimum macOS 14.0). It combines a zero-build lazy WebView settings UI (0 MB WebView RAM when closed), a native monochrome template menu bar icon, and a native 60 FPS `NSPanel`/`CALayer` overlay.

## Prerequisites

- Rust toolchain (`rustc` ≥ 1.88, `aarch64-apple-darwin` target) and `cargo-tauri` v2 (`cargo install tauri-cli --version ^2 --locked` or prebuilt binary from `tauri-apps/tauri`)
- Xcode Command Line Tools (`xcrun`, `codesign`, `hdiutil`)
- **Full variant (`--features all-local`) only:**
  - `cmake` — for compiling `whisper.cpp` with Metal (`local-whisper`)
  - Xcode / Swift 6 toolchain (macOS 14+) — for building the statically linked `PulseScribeFluidBridge` SwiftPM wrapper around FluidAudio CoreML/ANE (`local-coreml`)

## Build Variants

```bash
# Release binaries only (Slim / cloud-only)
cargo build --release -p pulsescribe-desktop -p pulsescribe-cli

# Packaged .app bundle (Slim / cloud-only)
(cd apps/desktop && cargo tauri build --target aarch64-apple-darwin --bundles app)

# Packaged .app bundle (Full: static FluidAudio CoreML/ANE + static whisper-rs Metal + dynamic sherpa-onnx C-API)
(cd apps/desktop && cargo tauri build --target aarch64-apple-darwin --bundles app --features all-local)
```

- **Bundle metadata & entitlements:** `apps/desktop/tauri.conf.json` sets `minimumSystemVersion: "14.0"` and `hardenedRuntime: false`; `apps/desktop/Info.plist` carries `NSMicrophoneUsageDescription` and `NSAppleEventsUsageDescription`; `macos/entitlements.plist` supplies `com.apple.security.cs.disable-library-validation`.
- **FluidAudio CoreML/ANE bridge (Full):** `crates/local-asr/build.rs` compiles `PulseScribeFluidBridge` (`crates/local-asr/swift/`) as a static library and links `CoreML.framework`. Set `PULSESCRIBE_SWIFT_SCRATCH_DIR` optionally to reuse the SwiftPM build cache across builds.
- **`sherpa-onnx` runtime (Full):** `crates/local-asr` dynamically loads `libsherpa-onnx-c-api.dylib` (`2.0.x` ABI) from `$PULSESCRIBE_SHERPA_LIB_DIR`, `<exe_dir>`, `PulseScribe.app/Contents/Frameworks/`, `~/.pulsescribe/libs/`, or the OS loader path. A plain local `cargo tauri build --features all-local` does not bundle the dylibs automatically — download `sherpa-onnx-v2.0.2-osx-arm64-shared-no-tts-lib.tar.bz2` from `k2-fsa/sherpa-onnx` and place `libsherpa-onnx-c-api.dylib` and `libonnxruntime.dylib` in `~/.pulsescribe/libs/` (or set `PULSESCRIBE_SHERPA_LIB_DIR`). The CI Full build injects both dylibs directly into `Contents/Frameworks/`.
- **App & menu bar icons:** Checked-in icons live in `assets/` (`assets/icon.svg`, `assets/icon.icns`, `assets/icon.iconset/`, and `assets/icon_tray_macos_template.{svg,png}`). Normal builds consume them directly without regenerating them.

## CI Build

[`.github/workflows/rust-installers.yml`](../.github/workflows/rust-installers.yml) runs on `macos-15`:

- **Pull requests:** builds, packages, and verifies the **Full** DMG (`Slim` compilation is verified by [`.github/workflows/rust.yml`](../.github/workflows/rust.yml)).
- **`master` cache warmups:** runs the Full release build with `--no-bundle` to warm Cargo/SwiftPM caches without packaging or verifying a DMG.
- **`v*` release tags (and manual dispatches with `variant=all`):** builds, packages, and verifies both `PulseScribe-<version>-macOS-arm64-Slim.dmg` and `PulseScribe-<version>-macOS-arm64-Full.dmg` with per-asset `.sha256` files. Publishing runs (`v*` tags or `upload_to_release=true`) sign the releases with the pinned certificate and generate the aggregate `SHA256SUMS.txt`.

GitHub often has no free macOS runner and cancels the job after 15 minutes. [`.github/workflows/rerun-unacquired.yml`](../.github/workflows/rerun-unacquired.yml) then starts it again, up to 20 attempts. Runs with a real failure, outdated runs, and runs of closed pull requests are not repeated.

To rebuild an existing release manually:

```bash
gh workflow run rust-installers.yml \
  -f tag=vX.Y.Z \
  -f variant=all \
  -f upload_to_release=true
```

Existing assets are not overwritten by default. For an intentional replacement, add `-f replace_existing_assets=true`.

## Stable Signing Certificate

macOS stores Microphone, Accessibility, and Input Monitoring permissions per code signature. For an ad-hoc signed app, that is the hash of a single build, so every update would lose permissions. CI therefore signs published releases with the self-signed `"PulseScribe Code Signing"` certificate so macOS identifies the app by bundle ID and certificate across updates.

The secrets live in the GitHub environment `macos-signing`, which only admits `master` and `v*` tags:

| Environment secret | Content |
|--------------------|---------|
| `MACOS_CERTIFICATE_P12` | Base64 of the `.p12` with certificate and private key |
| `MACOS_CERTIFICATE_PASSWORD` | Password of the `.p12` |

The certificate's SHA-1 is pinned as `MACOS_SIGNING_CERT_SHA1` in `.github/workflows/rust-installers.yml`. Published releases fail without the secret, and the workflow verifies the signature against the pinned certificate. Pull request and other unpublished builds are ad-hoc signed.

Keep a backup of the `.p12` and its password. Signing a release with a new certificate requires users to grant permissions once more. To replace it, update both secrets and the pinned SHA-1 together.

### First Installation (Quarantine Note)

Because the self-signed certificate is not Apple-notarized, macOS Gatekeeper may block the first launch on a new machine. Verify that the DMG matches `SHA256SUMS.txt` from the official GitHub Release (`shasum -a 256 PulseScribe-<version>-macOS-arm64-*.dmg`), copy `PulseScribe.app` to `/Applications`, and clear the quarantine flag if needed. The command does so only if the app is signed with the pinned PulseScribe certificate:

```bash
codesign --verify --deep --strict \
  -R '=identifier "com.kliebhan.pulsescribe" and certificate leaf = H"7241eb994e2f876853beee24d56ef802f9ae2ab0"' \
  /Applications/PulseScribe.app && \
  xattr -dr com.apple.quarantine /Applications/PulseScribe.app
```

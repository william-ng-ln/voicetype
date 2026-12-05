# Packaging and releases

Everything needed to build, package and release VoiceType on Linux, Windows and macOS.

```
packaging/
├── packager.toml            cargo-packager config (Windows installers, macOS .app/.dmg)
├── icons/
│   ├── voicetype.svg        source icon (placeholder microphone glyph)
│   ├── generate.sh          regenerates every raster icon from the SVG
│   ├── png/NxN.png          16 … 1024 px
│   ├── voicetype.ico        Windows (16–256 px)
│   └── voicetype.icns       macOS (16–1024 px incl. @2x)
├── linux/install.sh         installer shipped in the Linux release tarball (prebuilt binaries)
├── macos/Info.plist         keys merged into the app's Info.plist
├── macos/entitlements.plist hardened-runtime entitlements
└── windows/
    ├── voicetype.exe.manifest  DPI awareness, asInvoker, UTF-8 code page
    └── voicetype.rc            icon + manifest resource script (see "Windows resources")
```

Which binaries ship where:

| Binary | Linux | Windows | macOS |
|---|---|---|---|
| `voicetype` (daemon + CLI) | ✅ | ✅ | ✅ |
| `voicetype-settings` (egui) | ✅ | ✅ | ✅ |
| `voicetype-im` (Wayland input method) | ✅ | – | – |
| fcitx5 addon (C++, built on the user's machine) | ✅ sources | – | – |

## CI (`.github/workflows/ci.yml`)

Runs on every push to any branch and on pull requests into `main`. A newer push to the
same branch cancels the older run.

- **rustfmt**: `cargo fmt --all --check` (Linux only; formatting doesn't depend on the OS).
- **Linux / Windows / macOS** (independent, `fail-fast: false`): `cargo clippy --workspace
  --all-targets --locked` (warnings are reported but don't fail the job yet, see the comment in
  ci.yml), `cargo build` with `RUSTFLAGS=-D warnings`, and `cargo test`. Uses `Swatinem/rust-cache`.
  The Linux job installs `pkg-config libasound2-dev libxkbcommon-dev libwayland-dev
  libfontconfig1-dev libdbus-1-dev`.
- **fcitx5 addon (Linux)**: CMake build against Ubuntu's `libfcitx5core-dev libfcitx5utils-dev
  libfcitx5config-dev fcitx5-modules-dev extra-cmake-modules`. Marked `continue-on-error`.

To check a port on a real OS, push a branch (for example `port/windows`) and watch the
matching job. `--locked` means `Cargo.lock` must be committed and up to date.

## Releasing

1. Bump `version` in the crates' `Cargo.toml` and commit.
2. `git tag v0.2.0 && git push origin v0.2.0`
3. `.github/workflows/release.yml` builds everything and creates the GitHub Release with
   generated notes and `SHA256SUMS.txt`. A tag with a suffix (`v0.2.0-rc.1`) becomes a pre-release.
   To rebuild an existing tag, run the workflow manually (*Actions → Release → Run workflow*)
   and enter the tag.

The workflow rewrites `version` in `packaging/packager.toml` from the tag, so that file's
version does not need bumping.

| OS | Runner | Artifacts |
|---|---|---|
| Linux | ubuntu-22.04 (older glibc → runs on more distros) | `voicetype-<ver>-linux-x86_64.tar.gz` |
| Windows | windows-latest | `VoiceType_<ver>_x64-setup.exe` (NSIS, per-user), `VoiceType_<ver>_x64_en-US.msi` (WiX), `voicetype-<ver>-windows-x86_64-portable.zip` |
| macOS | macos-latest (arm64, cross-builds x86_64) | `VoiceType_<ver>_universal.dmg` |

The installer file names come from cargo-packager and may differ slightly. The workflow
uploads whatever `.exe`/`.msi`/`.dmg` it produces.

### macOS signing and notarization

Configure these repository secrets (*Settings → Secrets and variables → Actions*):

| Secret | Purpose |
|---|---|
| `APPLE_CERTIFICATE` | base64 of the exported *Developer ID Application* `.p12` (`base64 -i cert.p12 \| pbcopy`) |
| `APPLE_CERTIFICATE_PASSWORD` | password of that `.p12` |
| `APPLE_ID` | Apple ID e-mail used for notarization |
| `APPLE_APP_PASSWORD` | app-specific password for that Apple ID (appleid.apple.com) |
| `APPLE_TEAM_ID` | 10-character team ID |
| `APPLE_SIGNING_IDENTITY` *(optional)* | exact identity name; defaults to matching `Developer ID Application` |

- Certificate secrets present: the app and DMG are signed with the Developer ID using the
  hardened runtime and `macos/entitlements.plist`.
- Notarization secrets also present: cargo-packager notarizes and staples the app.
- No secrets: the bundle is **ad-hoc signed** (`signing-identity = "-"`). It runs, but
  Gatekeeper blocks the first launch on other Macs. Users must right-click → **Open**, or run
  `xattr -dr com.apple.quarantine /Applications/VoiceType.app`.

### macOS permissions

`macos/Info.plist` adds:

- `NSMicrophoneUsageDescription`: text of the microphone prompt. Without it macOS kills
  the app on first capture.
- `LSUIElement = true`: menu-bar app with no Dock icon and no app menu.

`macos/entitlements.plist` adds `com.apple.security.device.audio-input`. The hardened
runtime blocks the microphone without it. The app is **not sandboxed**, because global
hotkeys and synthetic typing don't work from the App Sandbox.

Two more permissions have **no Info.plist key**. The user grants them in *System Settings →
Privacy & Security*, and the app should check for them and send the user there:

| Permission | Needed for | API to check / prompt |
|---|---|---|
| **Accessibility** | posting keystrokes / inserting text into other apps (CGEvent, AX) | `AXIsProcessTrustedWithOptions` with `kAXTrustedCheckOptionPrompt` |
| **Input Monitoring** | observing global key presses/releases (CGEventTap listen-only, IOHID) | `CGPreflightListenEventAccess` / `CGRequestListenEventAccess` |

Both grants are tied to the code signature. An ad-hoc signed build has a new identity
after every rebuild, so macOS asks again, or keeps a stale entry that you must remove and add
again. A stable Developer ID signature avoids this.

### Windows notes

- The NSIS installer installs **per user** (`%LOCALAPPDATA%`, no admin prompt). The MSI
  installs per machine (WiX default).
- cargo-packager downloads NSIS and WiX itself, so the runner needs no extra setup.
- Code signing isn't set up. To add it, set `certificate-thumbprint` (or `sign-command`) under
  `[windows]` in `packager.toml` and import the certificate in the workflow.

#### Windows resources (icon + manifest in the .exe)

`windows/voicetype.exe.manifest` declares per-monitor-v2 DPI awareness, `asInvoker` (no UAC),
the UTF-8 active code page and Common Controls v6. `windows/voicetype.rc` bundles it with
`icons/voicetype.ico`. They are embedded only when the crate that builds the binaries has
this build script:

```toml
# crates/<app crate>/Cargo.toml
[target.'cfg(windows)'.build-dependencies]
embed-resource = "3"
```

```rust
// crates/<app crate>/build.rs
fn main() {
    // Icon + application manifest for voicetype.exe / voicetype-settings.exe.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let rc = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging/windows/voicetype.rc");
        println!("cargo:rerun-if-changed={rc}");
        embed_resource::compile(rc, embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
```

(`embed-resource` uses `rc.exe` from the MSVC toolchain, which windows-latest has.) Without
this, the executables have the default Rust icon, and winit sets DPI awareness at run time
anyway, so the manifest is optional.

## Building locally

### Linux

```sh
cargo build --release            # all three binaries
./install.sh [--fcitx]           # from source, as in the main README
```

To reproduce the release tarball, run the "Assemble tarball" step of `release.yml` by hand.
Its `install.sh` (`packaging/linux/install.sh`) installs the prebuilt `bin/*` and does not need Rust.

### Windows compile checks from Linux (cargo-xwin)

To check that the Windows code compiles without a Windows machine, use
[cargo-xwin](https://github.com/rust-cross/cargo-xwin). It downloads the MSVC CRT and Windows SDK
headers and libraries on first use and cross-compiles with clang/lld:

```sh
cargo install --locked cargo-xwin
rustup target add x86_64-pc-windows-msvc
cargo xwin check --target x86_64-pc-windows-msvc --workspace
cargo xwin build --target x86_64-pc-windows-msvc -p voicetype --release   # optional
```

This only checks compilation. CI still builds and tests Windows natively on `windows-latest`,
and release installers are produced there, not with xwin.

### Windows (PowerShell)

```powershell
cargo install cargo-packager --locked
cargo build --release -p voicetype --bin voicetype --bin voicetype-settings
cargo packager --config packaging/packager.toml --formats nsis,wix
# output: target\packager\
```

### macOS

```sh
cargo install cargo-packager --locked
rustup target add aarch64-apple-darwin x86_64-apple-darwin
for t in aarch64-apple-darwin x86_64-apple-darwin; do
  cargo build --release --target $t -p voicetype --bin voicetype --bin voicetype-settings
done
mkdir -p target/universal-apple-darwin/release
for b in voicetype voicetype-settings; do
  lipo -create -output target/universal-apple-darwin/release/$b \
    target/{aarch64,x86_64}-apple-darwin/release/$b
done
# point binaries-dir at the universal build (or just build natively and skip lipo):
sed -i '' 's#^binaries-dir = .*#binaries-dir = "../target/universal-apple-darwin/release"#' packaging/packager.toml
cargo packager --config packaging/packager.toml --formats app,dmg
git checkout packaging/packager.toml
```

### Icons

`icons/voicetype.svg` is a placeholder. After editing it, run `packaging/icons/generate.sh`
(needs `rsvg-convert`, ImageMagick 7 `magick`, `python3`) and commit the regenerated files.

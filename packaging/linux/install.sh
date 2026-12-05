#!/usr/bin/env bash
# Installer shipped inside the Linux release tarball (voicetype-<version>-linux-x86_64.tar.gz).
# Unlike the repository's ./install.sh it does NOT build Rust code: it installs the prebuilt
# binaries from ./bin. The fcitx5 addon is still built from the bundled sources, because it
# must match the fcitx5 version of the user's distribution.
#
#   ./install.sh            daemon, settings, input method, autostart
#   ./install.sh --fcitx    also builds and installs the fcitx5 addon (needs cmake, fcitx5
#                           development headers, and sudo)
set -euo pipefail
cd "$(dirname "$0")"

BIN="$HOME/.local/bin"
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
AUTOSTART="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"
ICONS="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"

echo "==> Installing binaries to $BIN"
mkdir -p "$BIN" "$APPS" "$AUTOSTART"
for b in voicetype voicetype-settings voicetype-im; do
    install -m755 "bin/$b" "$BIN/$b"
done

echo "==> Installing icons"
for png in icons/*x*.png; do
    size="$(basename "$png" .png)"
    install -Dm644 "$png" "$ICONS/$size/apps/voicetype.png"
done
install -Dm644 icons/voicetype.svg "$ICONS/scalable/apps/voicetype.svg"

echo "==> Installing desktop entries"
cat > "$APPS/voicetype.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=VoiceType
Comment=Voice typing with ElevenLabs
Exec=$BIN/voicetype
Icon=voicetype
Categories=Utility;Accessibility;
Terminal=false
X-KDE-StartupNotify=false
DESKTOP

cat > "$APPS/voicetype-settings.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=VoiceType Settings
Name[ja]=VoiceType 設定
Name[vi]=Cài đặt VoiceType
Exec=$BIN/voicetype-settings
Icon=voicetype
Categories=Settings;Utility;
Terminal=false
DESKTOP

# Offered by KWin under System Settings → Keyboard → Virtual Keyboard.
cat > "$APPS/voicetype-im.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=VoiceType
Comment=VoiceType input method (use instead of fcitx5)
Exec=$BIN/voicetype-im
Icon=voicetype
NoDisplay=true
Terminal=false
X-KDE-Wayland-VirtualKeyboard=true
DESKTOP

cp "$APPS/voicetype.desktop" "$AUTOSTART/voicetype.desktop"
update-desktop-database "$APPS" 2>/dev/null || true
gtk-update-icon-cache -q "$ICONS" 2>/dev/null || true

if [[ "${1:-}" == "--fcitx" ]]; then
    echo "==> Building fcitx5 addon"
    cmake -S fcitx5-addon -B fcitx5-addon/build -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/usr
    cmake --build fcitx5-addon/build
    echo "==> Installing fcitx5 addon to /usr (sudo)"
    sudo cmake --install fcitx5-addon/build
    echo "==> Restarting fcitx5"
    (setsid fcitx5 -r -d >/dev/null 2>&1 &) || true
fi

if ! id -nG | tr ' ' '\n' | grep -qx input; then
    echo
    echo "!! Hotkeys need read access to /dev/input. Run:"
    echo "     sudo usermod -aG input \$USER"
    echo "   then log out and back in."
fi

echo
echo "Done. Start now with: $BIN/voicetype &"
echo "(It also starts automatically at login.)"

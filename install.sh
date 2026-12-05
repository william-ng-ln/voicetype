#!/usr/bin/env bash
# Builds and installs VoiceType for the current user.
#   ./install.sh            daemon, settings, input method, autostart
#   ./install.sh --fcitx    also builds and installs the fcitx5 addon (needs sudo)
set -euo pipefail
cd "$(dirname "$0")"

BIN="$HOME/.local/bin"
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
AUTOSTART="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"

echo "==> Building (release)"
cargo build --release

echo "==> Installing binaries to $BIN"
mkdir -p "$BIN" "$APPS" "$AUTOSTART"
for b in voicetype voicetype-settings voicetype-im; do
    install -m755 "target/release/$b" "$BIN/$b"
done

echo "==> Installing desktop entries"
cat > "$APPS/voicetype.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=VoiceType
Comment=Voice typing with ElevenLabs
Exec=$BIN/voicetype
Icon=audio-input-microphone
Categories=Utility;Accessibility;
Terminal=false
X-KDE-StartupNotify=false
DESKTOP

cat > "$APPS/voicetype-settings.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=VoiceType Settings
Name[vi]=Cài đặt VoiceType
Exec=$BIN/voicetype-settings
Icon=audio-input-microphone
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
Icon=audio-input-microphone
NoDisplay=true
Terminal=false
X-KDE-Wayland-VirtualKeyboard=true
DESKTOP

cp "$APPS/voicetype.desktop" "$AUTOSTART/voicetype.desktop"
update-desktop-database "$APPS" 2>/dev/null || true

if [[ "${1:-}" == "--fcitx" ]]; then
    echo "==> Building fcitx5 addon"
    cmake -S fcitx5-addon -B fcitx5-addon/build -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/usr
    cmake --build fcitx5-addon/build
    echo "==> Installing fcitx5 addon to /usr (sudo)"
    sudo cmake --install fcitx5-addon/build
    echo "==> Restarting fcitx5"
    # Under KWin, fcitx5 must be started by KWin (as its virtual keyboard) to
    # get the Wayland input-method connection; one started any other way
    # (`fcitx5 -r`, D-Bus activation) sees no keys. KWin doesn't restart it
    # after a clean exit, but does when its InputMethod setting changes.
    im=$(kreadconfig6 --file kwinrc --group Wayland --key InputMethod 2>/dev/null || true)
    if [[ "$im" == *fcitx* ]]; then
        kwriteconfig6 --notify --file kwinrc --group Wayland --key InputMethod ""
        sleep 2
        pkill -x fcitx5 || true  # in case it outlived the switch
        sleep 1
        kwriteconfig6 --notify --file kwinrc --group Wayland --key InputMethod "$im"
    else
        (setsid fcitx5 -r -d >/dev/null 2>&1 &) || true
    fi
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

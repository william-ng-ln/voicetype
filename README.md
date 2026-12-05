# VoiceType

[Tiếng Việt](README.vi.md)

Voice typing into any app. Hold a key and speak, or turn on realtime dictation, and the text is typed into whatever field has focus. Speech recognition uses [ElevenLabs Scribe](https://elevenlabs.io/speech-to-text). An optional LLM pass (OpenAI-compatible or Anthropic) fixes misheard words, punctuation and diacritics.

<p align="center">
  <img src="docs/images/pill_dictating.png" alt="Status pill showing a live Vietnamese transcript" width="640">
</p>

## Platform support

| Platform | Status |
|---|---|
| Linux: KDE Plasma 6 on Wayland | ✅ Available |
| macOS 11+ | 🧪 Beta: builds and passes tests in CI, not yet tested on real hardware |
| Windows 10/11 | 🧪 Beta: builds and passes tests in CI, not yet tested on real hardware |

The speech, LLM, audio, configuration and settings code is platform-independent. Each platform needs its own hotkeys, text insertion, tray and overlay window.

## Features

- **Hold to speak**: hold a shortcut, speak, release. The recording is transcribed with Scribe v3 and typed into the focused field.
- **Realtime dictation**: toggle it on and speak freely. The sentence being recognised appears live (underlined in the text field, and in the status pill), and each sentence is committed when you finish it. Uses Scribe v3 Live.
- **Languages**: Vietnamese, English, Japanese, or Auto (detected by ElevenLabs). Switch with a shortcut.
- **Localized interface**: settings, tray menu, notifications and the pill are available in English, Japanese and Vietnamese. By default the interface follows the system language (English if it is none of these); change it under *Settings → General → Interface language*. This is separate from the speech language above.
- **Optional LLM correction** (OpenAI-compatible or Anthropic API): fixes spelling, tone marks and punctuation without rewording. If the LLM fails or returns something odd, the raw transcript is used.
- **Status pill**: a small overlay above the panel, centred on screen. It shows the state, the microphone level, the live transcript and the current language. It never takes focus and clicks pass through it.
- **Tray icon** with language, LLM toggle and settings.
- **Settings window** for API keys, models, shortcuts, microphone, interface language, start at login and more.

<p align="center">
  <img src="docs/images/pill_listening.png" alt="Listening" width="420">
  <img src="docs/images/pill_processing.png" alt="Processing" width="420"><br>
  <img src="docs/images/lang_VI.png" alt="Language switcher: Vietnamese" width="420">
  <img src="docs/images/lang_JA.png" alt="Language switcher: Japanese" width="420">
</p>

## Default shortcuts

| Shortcut | Action |
|---|---|
| Hold `Alt+Meta` | Hold to speak. Release to transcribe and type |
| `Meta+Shift+T` | Start / stop realtime dictation |
| `Meta+Shift+L` | Cycle language: Auto → Vietnamese → English → Japanese |

Shortcuts can be changed in Settings (format: `Ctrl`/`Alt`/`Shift`/`Meta` + key, e.g. `Ctrl+F9`). Pressing another key while holding the hold-to-speak shortcut cancels the recording, so other shortcuts that share those modifiers still work.

## Linux (KDE Plasma, Wayland)

### How it works

| Component | Role |
|---|---|
| `voicetype` | Daemon: hotkeys, audio capture, ElevenLabs, LLM, tray, status pill |
| `voicetype-settings` | Settings window (egui) |
| `fcitx5-addon/` | **Output A**: an fcitx5 addon that shows the live transcript as preedit and commits text into the focused field |
| `voicetype-im` | **Output B**: a standalone Wayland input method (`zwp_input_method_v1`) for systems without fcitx5 |

- Hotkeys are read from `/dev/input` (evdev). This works on any Wayland compositor and can detect key releases and modifier-only shortcuts like `Alt+Meta`. Keys are observed, not grabbed.
- Both output backends expose the same D-Bus interface (`org.voicetype.Output1`). In the default Auto mode the daemon tries fcitx5 first, then VoiceType IM.
- The status pill is a `wlr-layer-shell` surface on the overlay layer.

### Requirements

- KDE Plasma 6 on Wayland (other compositors with layer-shell should work, but are untested)
- Rust (stable), CMake, and fcitx5 development headers for the addon
- PipeWire or PulseAudio with ALSA compatibility (`pipewire-alsa`)
- An [ElevenLabs API key](https://elevenlabs.io/app/settings/api-keys)

On Arch / CachyOS:

```sh
sudo pacman -S --needed rustup cmake extra-cmake-modules pkgconf fcitx5
rustup default stable
```

### Install

```sh
# Hotkeys need read access to /dev/input (once, then log out and back in)
sudo usermod -aG input $USER

git clone https://github.com/william-ng-ln/voicetype.git
cd voicetype
./install.sh --fcitx   # without --fcitx, the fcitx5 addon (which needs sudo) is skipped
~/.local/bin/voicetype &
```

`install.sh` builds a release, installs the binaries to `~/.local/bin`, adds desktop entries, and enables autostart at login (turn it off with *Settings → General → Start at login*). With `--fcitx`, it also builds the addon, installs it to `/usr` with `sudo`, and restarts fcitx5.

Then open **VoiceType Settings** (or click the tray icon), enter your ElevenLabs API key and press **Test ElevenLabs**.

**Without fcitx5:** select **VoiceType** under *System Settings → Keyboard → Virtual Keyboard*. KWin runs only one input method at a time, so this replaces fcitx5.

### Command line

The daemon can be controlled from the command line, e.g. to bind actions in *System Settings → Shortcuts → Custom Shortcuts*:

```sh
voicetype toggle-dictation | cycle-language | hold-start | hold-stop | reload | settings | quit
```

## Configuration

Settings are stored in `~/.config/voicetype/config.toml` (mode `600`, since it holds API keys). The Settings window edits this file and tells the daemon to reload it.

| Section | Key | Default | Notes |
|---|---|---|---|
| | `language` | `auto` | Speech language: `auto`, `vi`, `en`, `ja` |
| | `ui_language` | `auto` | Interface language: `auto` (system language, else English), `en`, `ja`, `vi` |
| `elevenlabs` | `api_key` | | |
| | `batch_model` | `scribe_v3` | Hold to speak |
| | `realtime_model` | `scribe_v3_live` | Dictation |
| | `commit_strategy` | `turn_prediction` | Or `vad`. Turn prediction needs Scribe v3 Live; other models fall back to `vad` |
| | `vad_silence_secs` | `1.0` | Silence that ends a sentence (0.2–3.0) |
| | `multilingual` | `false` | Follow language switches mid-sentence (Auto + v3 Live only) |
| | `secondary_languages` | `[]` | Other languages you mix in when a fixed language is selected, e.g. `["en"]` |
| | `keyterms` | `[]` | Names and jargon to bias recognition. **Billed extra by ElevenLabs** |
| `llm` | `enabled` | `false` | |
| | `provider` | `openai` | `openai` (any OpenAI-compatible API) or `anthropic` |
| | `base_url` | provider default | OpenAI-compatible: include `/v1`; requests go to `<base_url>/chat/completions`. Anthropic: requests go to `<base_url>/v1/messages` |
| | `api_key`, `model`, `prompt`, `timeout_secs` | | |
| `hotkeys` | `hold_to_speak`, `dictation`, `change_language` | see above | |
| `audio` | `device` | system default | |
| `output` | `backend` | `auto` | `auto`, `fcitx`, `im` |
| `overlay` | `enabled` | `true` | Status pill |

Models v2 (`scribe_v2`, `scribe_v2_realtime`) are still selectable; options they don't support are left out of requests automatically.

## Privacy and cost

- Audio is sent to ElevenLabs only while you are recording or dictating. ElevenLabs bills per hour of audio sent, silence included.
- With LLM correction enabled, transcripts (not audio) are sent to the LLM provider you configure.
- API keys stay in your local config file.

## Troubleshooting

- **Hotkeys don't work / "No permission to read the keyboard"** even after adding yourself to the `input` group: if your account has *lingering* enabled (`loginctl show-user $USER -p Linger`), the systemd user manager survives logout and keeps the old groups. Reboot, or run `sudo systemctl restart user@$(id -u)` from a TTY.
- **Text is not inserted:** check the tray tooltip, which shows which output backends are reachable. For fcitx5, make sure the addon is installed (`./install.sh --fcitx`) and fcitx5 was restarted.
- **Detailed logs:** `RUST_LOG=voicetype=debug ~/.local/bin/voicetype`.

## Development

```sh
cargo build
cargo test

# Render the status pill in every state to PNG files
# (Vietnamese texts; PILL_PREVIEW_LANG=en or ja for the other UI languages)
PILL_PREVIEW_DIR=/tmp/pill cargo test -p voicetype --lib preview -- --ignored
```

## License

[MIT](LICENSE)

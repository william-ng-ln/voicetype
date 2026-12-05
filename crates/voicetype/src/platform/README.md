# Platform layer

VoiceType is a single crate, `voicetype`, with two binaries:

- `voicetype`: the daemon, plus CLI commands (`voicetype reload`, ...);
- `voicetype-settings`: the egui settings window.

All OS-specific code lives under `src/platform/<os>/`. Exactly one of them
is compiled (`platform/mod.rs` selects it with `#[cfg(target_os)]` and
re-exports it). Everything outside `platform/` is shared and must compile
everywhere.

| Module | Shared logic |
|---|---|
| `app.rs` | The engine: state machine, recording, STT, LLM, output |
| `hotkeys.rs` | `Key` (platform-neutral key names), shortcut parsing, `Matcher` |
| `overlay/` | Pill state (`PillState`), drawing (`render`, `Scene`), fonts, `Overlay` handle |
| `tray.rs` | `TrayModel`: icon, tooltip text and menu tree; `StatusUi` handle |
| `ipc.rs` | `Command` (control channel), `local_socket` transport (named pipe / unix socket) |
| `text.rs` | Joining dictated segments (spacing, CJK) |
| `config.rs`, `audio.rs` (cpal), `stt.rs`, `llm.rs` | As named |

## What a platform must provide

Each `platform/<os>/mod.rs` exports:

```rust
pub const HAS_OUTPUT_BACKENDS: bool;     // show the fcitx5/IM choice in settings (Linux only)
pub fn run_main_loop<F>(daemon: F) -> anyhow::Result<()>
    where F: FnOnce() -> anyhow::Result<()> + Send + 'static;
pub async fn send_command(cmd: ipc::Command) -> anyhow::Result<()>;
pub fn autostart_enabled() -> bool;      // start at login: state read from the OS
pub fn set_autostart(enabled: bool) -> anyhow::Result<()>;
pub struct Platform;                     // implements platform::Backend
```

User-visible strings (warnings returned by `spawn_key_source`, `status()`,
error messages) go through `crate::i18n::tr()`; logs stay in English.

and `Platform` implements `platform::Backend` (the compiler checks the
signatures; see the docs in `platform/mod.rs`):

| Item | Contract |
|---|---|
| `start(events)` | Claim the single-instance lock and serve the control channel; commands become `AppEvent`s via `Command::event()`. `Err(StartError::AlreadyRunning)` if another daemon of this user runs. |
| `notifier()` | `Notify::notify(summary, body, replaces, timeout_ms) -> id`. Never fails (log instead). |
| `text_sink(cfg)` | `TextSink`: `commit(text)` types text into the focused field. `supports_preedit()`: `false` means the engine never calls `set_preedit`/`clear_preedit` and the live transcript is shown only in the pill. `status()` is one tooltip line. |
| `spawn_tray(model, events)` | Show the tray icon from `TrayModel` (`icon()`, `title()`, `tooltip()`, `menu()`); send the `AppEvent` of a chosen entry, and `activate_event()` on left click. Return a `StatusUi::new(|model| ...)` that queues updates (must not block). |
| `spawn_overlay(level)` | Create the pill window (hidden); return `Overlay::new(|msg| ...)` that queues `PillMsg`s to it. The window: transparent, always on top (above panels / taskbar / Dock), never focused or activated, click-through, `SURFACE_W`×`SURFACE_H` logical px centred horizontally with its bottom `MARGIN_BOTTOM` px above the work area's bottom. Drive it with `PillState` (see its doc comment for the loop) and draw with `overlay::render` into a `tiny_skia::Pixmap` (premultiplied RGBA) at the screen's scale factor, animating at roughly display rate while visible. `None` if impossible. |
| `spawn_key_source(keys, hotkeys)` | Deliver every global key press / release / autorepeat as `(hotkeys::Key, KeyAction)`; unknown keys as `Key::Other(code)`. Observe every key, except: swallow the press, autorepeats and release of a matched shortcut's main key (the `T` of `Meta+Shift+T`) where the platform can, as decided by `hotkeys::SwallowFilter` built from `hotkeys` (a `watch::Receiver<Hotkeys>` that follows shortcut changes). Never swallow modifiers. Return `Some(message)` for the user if it can't work (missing permission). The shared `hotkeys::spawn` does the matching. |

### Threading

`run_main_loop` gets the main thread. It must run `daemon` on another thread
(the daemon builds its own tokio runtime there) and run the platform's UI
event loop on the main thread until `daemon` returns, then return its result.
All the handles above are called from tokio worker threads, so they must hand
work to the UI thread without blocking. Linux has no main-thread
requirement and just calls `daemon()`.

## Status

Windows and macOS are implemented and pass CI (build, clippy, unit tests on
`windows-latest` / `macos-latest`), but have **not been tested on real
hardware yet**; see the testing checklists in the porting reports.

| | Linux | Windows | macOS |
|---|---|---|---|
| Control channel + single instance | D-Bus `org.voicetype.Daemon` | ✅ named pipe (`ipc::local_socket`) | ✅ unix socket in `$TMPDIR` (`ipc::local_socket`) |
| Main loop | not needed | ✅ message-only window + message pump | ✅ `NSApplication` (accessory policy), GCD main queue |
| Hotkeys | evdev | ✅ `WH_KEYBOARD_LL` hook | ✅ `CGEventTap` (Input Monitoring permission) |
| Swallow shortcut keys | fcitx5 addon (`SetShortcuts`), only in fields served by fcitx5; not with `voicetype-im` | ✅ hook returns 1 (+ Win mask key) | ✅ active tap returns NULL (Accessibility permission; falls back to listen-only) |
| Text output | fcitx5 addon / `voicetype-im` over D-Bus, with preedit | ✅ `SendInput` + `KEYEVENTF_UNICODE`, no preedit | ✅ `CGEventKeyboardSetUnicodeString`, no preedit (Accessibility permission) |
| Tray | ksni (StatusNotifierItem) | ✅ `tray-icon` + `muda` | ✅ `NSStatusItem` + `NSMenu` |
| Pill window | wlr-layer-shell | ✅ layered `WS_EX_TRANSPARENT \| WS_EX_NOACTIVATE \| WS_EX_TOPMOST` window above the taskbar | ✅ non-activating `NSPanel`, `ignoresMouseEvents`, above the Dock |
| Notifications | `org.freedesktop.Notifications` | ✅ WinRT toast (AppUserModelID in HKCU) | ✅ `UNUserNotificationCenter` (from the .app bundle only) |
| Start at login | `~/.config/autostart/voicetype.desktop` | ✅ `HKCU\…\Run` | ✅ `SMAppService` login item (macOS 13+) |
| Fonts for the pill | fontconfig (`fc-match`) | `%WINDIR%\Fonts` (Segoe UI, Yu Gothic / MS Gothic) | `/System/Library/Fonts` (SF, Helvetica, Hiragino) |

Keep each
platform's code inside its own directory so both can be developed in
parallel; platform-specific crates go in the matching
`[target.'cfg(target_os = "...")'.dependencies]` section of
`crates/voicetype/Cargo.toml`.

# VoiceType

Nhập liệu bằng giọng nói cho KDE Plasma (Wayland). Dùng ElevenLabs để chuyển giọng nói thành chữ, có thể bật LLM để sửa lỗi.

## Thành phần

| Thành phần | Vai trò |
|---|---|
| `voicetype` | Daemon chạy nền: tray, phím tắt (evdev), thu âm, ElevenLabs, LLM |
| `voicetype-settings` | Cửa sổ cài đặt (egui) |
| `fcitx5-addon/` | **Hướng A**: addon fcitx5, chèn chữ / preedit vào ô đang focus |
| `voicetype-im` | **Hướng B**: input method Wayland riêng, dùng khi không chạy fcitx5 |

Daemon gọi cả hai hướng qua cùng một interface D-Bus `org.voicetype.Output1`. Ở chế độ Auto, nó thử fcitx5 trước, rồi đến VoiceType IM.

## Cài đặt

```sh
sudo usermod -aG input $USER   # một lần, rồi đăng xuất/đăng nhập lại
./install.sh --fcitx           # build + cài daemon, settings, IM, autostart, addon fcitx5
~/.local/bin/voicetype &       # chạy ngay (lần sau tự chạy khi đăng nhập)
```

Sau đó mở **VoiceType Settings** (hoặc click icon tray) để nhập API key.

Muốn dùng hướng B thay cho fcitx5: vào System Settings → Keyboard → Virtual Keyboard → chọn **VoiceType**.

## Phím tắt mặc định

| Phím | Chức năng |
|---|---|
| Giữ `Alt+Meta` | Giữ để nói, nhả ra thì chữ được chèn |
| `Meta+Shift+T` | Bật/tắt đọc chính tả realtime (chữ tạm hiện gạch chân, chốt câu khi ngừng nói) |
| `Meta+Shift+L` | Đổi ngôn ngữ: Auto → Tiếng Việt → English → 日本語 |

Có thể điều khiển qua dòng lệnh, ví dụ để gán vào KDE Custom Shortcuts:

```sh
voicetype toggle-dictation | cycle-language | hold-start | hold-stop | reload | settings | quit
```

## Cấu hình

Tệp `~/.config/voicetype/config.toml` (quyền 600, vì chứa API key). LLM hỗ trợ:

- **OpenAI-compatible**: base URL gồm `/v1`, gọi `<URL>/chat/completions`.
- **Anthropic**: gọi `<URL>/v1/messages`.

Log chi tiết: `RUST_LOG=voicetype=debug voicetype`.

## License

MIT, xem [LICENSE](LICENSE).

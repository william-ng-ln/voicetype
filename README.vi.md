# VoiceType

[English](README.md)

Nhập liệu bằng giọng nói vào bất kỳ ứng dụng nào. Dùng ElevenLabs Scribe v3 để chuyển giọng nói thành chữ, có thể bật LLM để sửa lỗi.

<p align="center"><img src="docs/images/pill_dictating.png" alt="Pill hiển thị câu đang nhận dạng" width="640"></p>

| Nền tảng | Trạng thái |
|---|---|
| Linux: KDE Plasma 6 (Wayland) | ✅ Đã có |
| macOS 11+ | 🧪 Beta: build và test qua CI, chưa thử trên máy thật |
| Windows 10/11 | 🧪 Beta: build và test qua CI, chưa thử trên máy thật |

## Thành phần

| Thành phần | Vai trò |
|---|---|
| `voicetype` | Daemon chạy nền: tray, pill trạng thái, phím tắt (evdev), thu âm, ElevenLabs, LLM |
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

Giao diện (cài đặt, menu tray, thông báo, pill) có tiếng Anh, tiếng Nhật và tiếng Việt. Mặc định theo ngôn ngữ của hệ thống (nếu không thuộc ba thứ tiếng này thì dùng tiếng Anh); đổi trong Cài đặt → Chung → Ngôn ngữ giao diện. Đây là thiết lập riêng, khác với ngôn ngữ giọng nói dùng để nhận dạng. Cũng trong mục Chung có tuỳ chọn tự chạy khi đăng nhập.

Muốn dùng hướng B thay cho fcitx5: vào System Settings → Keyboard → Virtual Keyboard → chọn **VoiceType**.

## Phím tắt mặc định

| Phím | Chức năng |
|---|---|
| Giữ `Alt+Meta` | Giữ để nói, nhả ra thì chữ được chèn |
| `Meta+Shift+T` | Bật/tắt đọc chính tả realtime (chữ tạm hiện gạch chân, chốt câu khi ngừng nói) |
| `Meta+Shift+L` | Đổi ngôn ngữ giọng nói: Tự động → Tiếng Việt → English → 日本語 |

Có thể điều khiển qua dòng lệnh, ví dụ để gán vào KDE Custom Shortcuts:

```sh
voicetype toggle-dictation | cycle-language | hold-start | hold-stop | reload | settings | quit
```

## Pill trạng thái

Khi đang nghe, đọc chính tả hoặc xử lý, một pill nhỏ hiện ở giữa màn hình, ngay trên taskbar. Pill hiển thị trạng thái, mức âm lượng micro, câu đang nhận dạng và ngôn ngữ. Khi đổi ngôn ngữ, pill hiện tên ngôn ngữ mới. Pill không lấy focus và click xuyên qua được. Tắt trong Cài đặt → Hiển thị.

## Cấu hình

Tệp `~/.config/voicetype/config.toml` (quyền 600, vì chứa API key). `language` là ngôn ngữ giọng nói (`auto`, `vi`, `en`, `ja`), `ui_language` là ngôn ngữ giao diện (`auto`, `en`, `ja`, `vi`). LLM hỗ trợ:

- **OpenAI-compatible**: base URL gồm `/v1`, gọi `<URL>/chat/completions`.
- **Anthropic**: gọi `<URL>/v1/messages`.

Log chi tiết: `RUST_LOG=voicetype=debug voicetype`.

## License

MIT, xem [LICENSE](LICENSE).

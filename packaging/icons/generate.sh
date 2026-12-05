#!/usr/bin/env bash
# Regenerates every raster icon from voicetype.svg.
# Needs: rsvg-convert (librsvg), ImageMagick 7 (`magick`) and python3 (stdlib only).
set -euo pipefail
cd "$(dirname "$0")"

SVG=voicetype.svg
mkdir -p png
for s in 16 24 32 48 64 128 256 512 1024; do
    rsvg-convert -w "$s" -h "$s" "$SVG" -o "png/${s}x${s}.png"
done

# Windows: multi-resolution .ico (PNG-compressed 256 entry, BMP for the small ones).
magick png/16x16.png png/24x24.png png/32x32.png png/48x48.png png/64x64.png \
    png/256x256.png voicetype.ico

# macOS: .icns built from PNG entries. ImageMagick cannot write ICNS, and the format is
# simple: a header plus (OSType, length, PNG bytes) records.
python3 - <<'PY'
import struct, pathlib
entries = [  # OSType -> pixel size (retina variants reuse the larger PNG)
    ("icp4", 16), ("icp5", 32), ("ic11", 32), ("icp6", 64), ("ic12", 64),
    ("ic07", 128), ("ic08", 256), ("ic13", 256), ("ic09", 512), ("ic14", 512),
    ("ic10", 1024),
]
body = b""
for ostype, size in entries:
    data = pathlib.Path(f"png/{size}x{size}.png").read_bytes()
    body += ostype.encode() + struct.pack(">I", len(data) + 8) + data
pathlib.Path("voicetype.icns").write_bytes(b"icns" + struct.pack(">I", len(body) + 8) + body)
PY

echo "Icons written to $(pwd)"

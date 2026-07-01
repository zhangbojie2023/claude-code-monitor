#!/usr/bin/env python3
"""Generate placeholder PNG icons for Tauri without third-party deps.

Writes solid-color RGBA PNGs at 32x32, 128x128, and 512x512. Tauri's icon
decoder rejects 1x1 transparent placeholders, so we emit real pixel data.
"""
import struct
import zlib
from pathlib import Path

ICON_DIR = Path(__file__).resolve().parent.parent / "src-tauri" / "icons"

# dark gray, matches the monitor's container vibe
PIXEL = (28, 28, 30, 255)


def write_png(path: Path, w: int, h: int, pixel=PIXEL) -> None:
    sig = b"\x89PNG\r\n\x1a\n"

    def chunk(tag: bytes, data: bytes) -> bytes:
        return (
            struct.pack(">I", len(data))
            + tag
            + data
            + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
        )

    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)  # 8-bit RGBA
    raw = bytearray()
    for _ in range(h):
        raw.append(0)  # filter: none
        raw.extend(pixel * w)
    idat = zlib.compress(bytes(raw), 9)

    path.write_bytes(sig + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b""))


def main() -> None:
    ICON_DIR.mkdir(parents=True, exist_ok=True)
    write_png(ICON_DIR / "32x32.png", 32, 32)
    write_png(ICON_DIR / "128x128.png", 128, 128)
    write_png(ICON_DIR / "icon.png", 512, 512)
    print(f"wrote icons to {ICON_DIR}")


if __name__ == "__main__":
    main()

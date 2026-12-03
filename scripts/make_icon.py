#!/usr/bin/env python3
"""Generate a deterministic 64x64 RGBA PNG icon for `rescue` (stdlib only)."""

import struct
import sys
import zlib
from pathlib import Path


def png_chunk(kind: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(kind + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", crc)


def make_icon(out_path: Path, size: int = 64) -> None:
    rows = bytearray()
    cx = (size - 1) / 2.0
    cy = (size - 1) / 2.0
    r_outer = size * 0.44
    r_inner = size * 0.24

    for y in range(size):
        rows.append(0)  # filter type 0
        for x in range(size):
            dx = x - cx
            dy = y - cy
            dist = (dx * dx + dy * dy) ** 0.5
            if dist > r_outer:
                rows.extend((0, 0, 0, 0))
            elif dist > r_outer - 3.0:
                rows.extend((240, 200, 64, 255))
            elif abs(dx) < 5.0 and abs(dy) < r_inner:
                rows.extend((240, 200, 64, 255))
            elif abs(dy) < 5.0 and abs(dx) < r_inner:
                rows.extend((240, 200, 64, 255))
            else:
                rows.extend((24, 32, 72, 255))

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(rows), level=9)
    png = (
        b"\x89PNG\r\n\x1a\n"
        + png_chunk(b"IHDR", ihdr)
        + png_chunk(b"IDAT", idat)
        + png_chunk(b"IEND", b"")
    )
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_bytes(png)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        print(f"usage: {sys.argv[0]} <output.png>", file=sys.stderr)
        sys.exit(2)
    make_icon(Path(sys.argv[1]))

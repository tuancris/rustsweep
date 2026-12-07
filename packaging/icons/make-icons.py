"""Render the RustSweep icon without third-party packages.

Writes rustsweep.png (1024 px), rustsweep.ico (16-256 px) and rustsweep.icns.
Run from the repository root:  python packaging/icons/make-icons.py
"""
import math
import struct
import zlib
from pathlib import Path

OUT = Path(__file__).resolve().parent
BASE = 512          # render size; 2x2 supersampling per pixel
SS = 3


def lerp(a, b, t):
    return a + (b - a) * t


def rounded_rect(x, y, inset, radius):
    qx = abs(x - 0.5) - (0.5 - inset - radius)
    qy = abs(y - 0.5) - (0.5 - inset - radius)
    outside = math.hypot(max(qx, 0.0), max(qy, 0.0))
    return outside + min(max(qx, qy), 0.0) - radius


def capsule(x, y, ax, ay, bx, by, r):
    px, py = x - ax, y - ay
    dx, dy = bx - ax, by - ay
    h = max(0.0, min(1.0, (px * dx + py * dy) / (dx * dx + dy * dy)))
    return math.hypot(px - dx * h, py - dy * h) - r


def sparkle(x, y, cx, cy, r):
    u, v = abs(x - cx) / r, abs(y - cy) / r
    return math.sqrt(u) + math.sqrt(v) - 1.0


STREAKS = [
    (0.25, 0.40, 0.60, 0.40, 0.048, 1.00),
    (0.19, 0.53, 0.70, 0.53, 0.048, 1.00),
    (0.31, 0.66, 0.55, 0.66, 0.048, 0.78),
]


def shade(x, y):
    """Return premultiplied-free RGBA in 0..1 for a point in the unit square."""
    bg = rounded_rect(x, y, 0.07, 0.19)
    if bg > 0:
        return (0.0, 0.0, 0.0, 0.0)
    t = max(0.0, min(1.0, (x * 0.55 + y * 0.45 - 0.1) / 0.85))
    r = lerp(0.97, 0.66, t)
    g = lerp(0.48, 0.20, t)
    b = lerp(0.23, 0.06, t)
    # soft top highlight
    hl = max(0.0, 0.18 - y * 0.35)
    r, g, b = min(1, r + hl), min(1, g + hl), min(1, b + hl)
    for ax, ay, bx, by, rad, alpha in STREAKS:
        if capsule(x, y, ax, ay, bx, by, rad) <= 0:
            r, g, b = lerp(r, 1, alpha), lerp(g, 0.98, alpha), lerp(b, 0.96, alpha)
    if sparkle(x, y, 0.745, 0.285, 0.13) <= 0 or sparkle(x, y, 0.80, 0.70, 0.06) <= 0:
        r, g, b = 1.0, 0.97, 0.90
    return (r, g, b, 1.0)


def render(size):
    pixels = bytearray()
    step = 1.0 / (size * SS)
    for py in range(size):
        pixels.append(0)  # PNG filter byte
        for px in range(size):
            acc = [0.0, 0.0, 0.0, 0.0]
            for sy in range(SS):
                for sx in range(SS):
                    x = (px * SS + sx + 0.5) * step
                    y = (py * SS + sy + 0.5) * step
                    c = shade(x, y)
                    acc[0] += c[0] * c[3]
                    acc[1] += c[1] * c[3]
                    acc[2] += c[2] * c[3]
                    acc[3] += c[3]
            n = SS * SS
            a = acc[3] / n
            if a > 0:
                rgb = [int(round(min(1.0, v / acc[3]) * 255)) for v in acc[:3]]
            else:
                rgb = [0, 0, 0]
            pixels.extend(rgb + [int(round(a * 255))])
    return bytes(pixels)


def downscale(raw, size, target):
    stride = size * 4 + 1
    factor = size // target
    out = bytearray()
    for ty in range(target):
        out.append(0)
        for tx in range(target):
            acc = [0, 0, 0, 0]
            for dy in range(factor):
                row = (ty * factor + dy) * stride + 1
                for dx in range(factor):
                    i = row + (tx * factor + dx) * 4
                    a = raw[i + 3]
                    acc[0] += raw[i] * a
                    acc[1] += raw[i + 1] * a
                    acc[2] += raw[i + 2] * a
                    acc[3] += a
            n = factor * factor
            if acc[3]:
                out.extend([acc[0] // acc[3], acc[1] // acc[3], acc[2] // acc[3], acc[3] // n])
            else:
                out.extend([0, 0, 0, 0])
    return bytes(out)


def png(raw, size):
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b""))


def upscale(raw, size, target):
    stride = size * 4 + 1
    factor = target // size
    out = bytearray()
    for ty in range(target):
        out.append(0)
        row = (ty // factor) * stride + 1
        for tx in range(target):
            i = row + (tx // factor) * 4
            out.extend(raw[i:i + 4])
    return bytes(out)


def main():
    master = render(BASE)
    sizes = {}
    for s in (16, 32, 64, 128, 256, 512):
        sizes[s] = master if s == BASE else downscale(master, BASE, s)
    for s in (24, 48):
        sizes[s] = downscale(master, BASE, s) if BASE % s == 0 else downscale(upscale(master, BASE, 1536), 1536, s)
    big = render(1024)
    sizes[1024] = big
    pngs = {s: png(r, s) for s, r in sizes.items()}

    (OUT / "rustsweep.png").write_bytes(pngs[1024])

    ico_sizes = [16, 24, 32, 48, 64, 128, 256]
    header = struct.pack("<HHH", 0, 1, len(ico_sizes))
    offset = 6 + 16 * len(ico_sizes)
    entries, blobs = b"", b""
    for s in ico_sizes:
        data = pngs[s]
        entries += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
        blobs += data
    (OUT / "rustsweep.ico").write_bytes(header + entries + blobs)

    icns = b""
    for kind, s in ((b"ic07", 128), (b"ic08", 256), (b"ic09", 512), (b"ic10", 1024),
                    (b"ic11", 32), (b"ic12", 64), (b"ic13", 256), (b"ic14", 512)):
        icns += kind + struct.pack(">I", len(pngs[s]) + 8) + pngs[s]
    (OUT / "rustsweep.icns").write_bytes(b"icns" + struct.pack(">I", len(icns) + 8) + icns)
    print("wrote icons to", OUT)


if __name__ == "__main__":
    main()

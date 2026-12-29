#!/usr/bin/env python3
"""Regenerates every derived icon file from the master design, glint.svg.

Needs Pillow plus rsvg-convert (librsvg) or the cairosvg module.
Run from anywhere: python3 app/assets/make_icon.py

40 px and up are rendered from glint.svg. 16, 20, 24 and 32 px use the simplified
drawings in SMALL, laid out on that size's own pixel grid: full-bleed tile, flat
colours, a proportionally wider band of light.
"""
import io
import re
import shutil
import struct
import subprocess
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).resolve().parent
DOCS = HERE.parent.parent / "docs" / "icon"
MASTER = HERE / "glint.svg"
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
RUNTIME_SIZE = 64  # raw RGBA for app/src/icon.rs

SKY, HILL, LIGHT = "#FDAE2F", "#853910", "#FFF9E8"

# Per size, in its own pixels: corner radius, peak (x, y), height of the ridge where it
# meets the left and right edges, and the widest reach of the light below the ridge.
SMALL = {
    16: (3.5, (11, 3), 14, 9, (11, 12.6)),
    20: (4.5, (14, 4), 17, 11.5, (13.8, 15.2)),
    24: (5.5, (17, 5), 21, 14, (16.5, 17.5)),
    32: (7, (22, 7), 28, 18, (21.3, 23)),
}


def small_svg(n):
    radius, (px, py), left, right, (bx, by) = SMALL[n]
    # Ridge from the left edge up to the peak, and the light's lower edge back down.
    up = f"C{px * 0.41} {left - n * 0.11} {px * 0.74} {py + (left - py) * 0.48} {px} {py}"
    down = f"C{bx} {by} {px * 0.57} {left + n * 0.02} 0 {left}Z"
    slope = f"C{px + n * 0.08} {py + (right - py) * 0.42} {px + n * 0.18} {py + (right - py) * 0.73} {n} {right}"
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {n} {n}">'
        f'<clipPath id="t"><rect width="{n}" height="{n}" rx="{radius}"/></clipPath>'
        f'<g clip-path="url(#t)">'
        f'<path d="M0 0H{n}V{right + n * 0.1}L{px * 0.98} {py + n * 0.14}'
        f'C{px * 0.84} {py + (left - py) * 0.6} {px * 0.48} {left - n * 0.05} 0 {left}Z" fill="{SKY}"/>'
        f'<path d="M0 {left}C{px * 0.55} {left - n * 0.03} {px * 0.9} {py + (left - py) * 0.62} {px} {py}'
        f'{slope}V{n}H0Z" fill="{HILL}"/>'
        f'<path d="M0 {left}{up}{down}" fill="{LIGHT}"/></g></svg>'
    )


def master_svg(n):
    """The master; at 40 and 48 px the view is nudged so the tile edge is exactly 1 px in."""
    svg = MASTER.read_text()
    if n in (40, 48):
        unit = 240 / (n - 2)
        svg = re.sub(r'viewBox="[^"]*"', f'viewBox="{8 - unit} {8 - unit} {n * unit} {n * unit}"', svg, count=1)
    return svg


def rasterise(svg, n):
    if shutil.which("rsvg-convert"):
        cmd = ["rsvg-convert", "-w", str(n), "-h", str(n)]
        png = subprocess.run(cmd, input=svg.encode(), capture_output=True, check=True).stdout
    else:
        import cairosvg
        png = cairosvg.svg2png(svg.encode(), output_width=n, output_height=n)
    return Image.open(io.BytesIO(png)).convert("RGBA")


def render(n):
    return rasterise(small_svg(n) if n in SMALL else master_svg(n), n)


def png_bytes(im):
    buf = io.BytesIO()
    im.save(buf, "PNG", optimize=True)
    return buf.getvalue()


def dib_bytes(im):
    """32-bit BGRA bitmap plus a 1-bit mask, bottom-up, the classic ICO payload."""
    w, h = im.size
    stride = (w + 31) // 32 * 4
    head = struct.pack("<IiiHHIIiiII", 40, w, h * 2, 1, 32, 0, w * h * 4 + stride * h, 0, 0, 0, 0)
    flipped = im.transpose(Image.Transpose.FLIP_TOP_BOTTOM)
    alpha = flipped.getchannel("A").tobytes()
    mask = bytearray(stride * h)
    for y in range(h):
        for x in range(w):
            if alpha[y * w + x] == 0:
                mask[y * stride + x // 8] |= 0x80 >> (x % 8)
    return head + flipped.tobytes("raw", "BGRA") + bytes(mask)


def write_ico(path, images):
    blobs = [png_bytes(im) if im.width >= 256 else dib_bytes(im) for im in images]
    out = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    for im, blob in zip(images, blobs):
        out += struct.pack("<BBBBHHII", im.width % 256, im.height % 256, 0, 0, 1, 32, len(blob), offset)
        offset += len(blob)
    path.write_bytes(out + b"".join(blobs))


def write_sheet(path, images):
    sizes = [256, 128, 64, 48, 32, 24, 20, 16]
    by_size = {im.width: im for im in images}
    pad, gap, row = 56, 40, 360
    width = pad * 2 + sum(sizes) + gap * (len(sizes) - 1)
    sheet = Image.new("RGB", (width, row * 2), "#1F1F1F")
    draw = ImageDraw.Draw(sheet)
    draw.rectangle((0, row, width, row * 2), fill="#F3F3F3")
    font = ImageFont.load_default(13)
    for top, ink in ((0, "#A8A29A"), (row, "#6A645C")):
        x, base = pad, top + 40 + 256
        for n in sizes:
            sheet.paste(by_size[n], (x, base - n), by_size[n])
            draw.text((x + n / 2, base + 24), str(n), fill=ink, font=font, anchor="mm")
            x += n + gap
    sheet.save(path, optimize=True)


def main():
    (HERE / "icon").mkdir(exist_ok=True)
    DOCS.mkdir(parents=True, exist_ok=True)
    images = [render(n) for n in SIZES]
    for im in images:
        (HERE / "icon" / f"glint-{im.width}.png").write_bytes(png_bytes(im))
        if im.width == RUNTIME_SIZE:
            (HERE / "icon" / f"glint-{im.width}.rgba").write_bytes(im.tobytes())
    write_ico(HERE / "glint.ico", images)
    for n in (256, 512):
        (DOCS / f"glint-{n}.png").write_bytes(png_bytes(render(n)))
    write_sheet(DOCS / "icon-sheet.png", images)


if __name__ == "__main__":
    main()

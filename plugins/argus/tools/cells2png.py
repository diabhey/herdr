# /// script
# requires-python = ">=3.10"
# dependencies = ["pillow>=10"]
# ///
"""Render an argus office-snapshot JSON file with uv run tools/cells2png.py in.json out.png."""

import argparse
import json
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

FONTS = (
    "/System/Library/Fonts/Menlo.ttc",
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf",
)
WIDTH, HEIGHT = 10, 20
COLORS = dict(zip(
    "Black Red Green Yellow Blue Magenta Cyan Gray DarkGray LightRed LightGreen LightYellow LightBlue LightMagenta LightCyan White".split(),
    "#000000 #aa0000 #00aa00 #aa5500 #0000aa #aa00aa #00aaaa #aaaaaa #555555 #ff5555 #55ff55 #ffff55 #5555ff #ff55ff #55ffff #ffffff".split(),
))


def render(rows, font):
    if not rows or not rows[0] or any(len(row) != len(rows[0]) for row in rows):
        raise ValueError("Expected a nonempty rectangle of terminal cells")
    image = Image.new("RGB", (len(rows[0]) * WIDTH, len(rows) * HEIGHT))
    draw = ImageDraw.Draw(image)
    # Menlo lacks the working-session waveform. Terminals fall back to a
    # symbols font for it, but Pillow uses only the font we pass.
    symbols = Path("/System/Library/Fonts/Apple Symbols.ttf")
    fallback = ImageFont.truetype(str(symbols), 18) if symbols.exists() else font
    for row_index, row in enumerate(rows):
        for column, cell in enumerate(row):
            symbol, foreground, background = cell
            fg = COLORS.get(foreground, foreground) or "#edd4d8"
            bg = COLORS.get(background, background) or "#100a12"
            x, y = column * WIDTH, row_index * HEIGHT
            image.paste(bg, (x, y, x + WIDTH, y + HEIGHT))
            # Paint blocks edge to edge, independently of font metrics.
            if symbol in ("▀", "▄", "█"):
                top = HEIGHT // 2 if symbol == "▄" else 0
                bottom = HEIGHT // 2 if symbol == "▀" else HEIGHT
                image.paste(fg, (x, y + top, x + WIDTH, y + bottom))
            elif symbol.strip():
                glyph_font = fallback if symbol == "∿" else font
                draw.text((x + WIDTH // 2, y + HEIGHT // 2), symbol, font=glyph_font,
                          anchor="mm", fill=fg)
    return image


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshot", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--font", type=Path, default=next((Path(f) for f in FONTS if Path(f).is_file()), None))
    args = parser.parse_args()
    if not args.font:
        parser.error("Pass --font with a monospace font file")
    font = ImageFont.truetype(str(args.font), 16)
    render(json.loads(args.snapshot.read_text(encoding="utf-8")), font).save(args.output, "PNG")


if __name__ == "__main__":
    main()

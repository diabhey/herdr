"""Turn a pane's screen into a PNG, to look at what a herdr client really drew.

    herdr pane read <pane> --source visible --format ansi > screen.ansi
    python3 tools/ansi2png.py screen.ansi screen.png [x0,y0,x1,y1]

The optional last argument crops to a rectangle of cells. A half block keeps
its two colours, so the office's pictures come out as drawn. Text cells are a
solid block in a dimmed colour: enough to see layout, not to read. No
third-party libraries.
"""
import re, struct, sys, zlib

def parse(text, default_fg=(200, 200, 200), default_bg=(16, 16, 20)):
    rows = []
    for line in text.split("\n"):
        cells, fg, bg, i = [], default_fg, default_bg, 0
        while i < len(line):
            ch = line[i]
            if ch == "\x1b":
                m = re.match(r"\x1b\[([0-9;:]*)m", line[i:])
                if m:
                    p = [x for x in re.split("[;:]", m.group(1)) if x != ""]
                    p = [int(x) for x in p] or [0]
                    k = 0
                    while k < len(p):
                        c = p[k]
                        if c == 0: fg, bg = default_fg, default_bg
                        elif c == 39: fg = default_fg
                        elif c == 49: bg = default_bg
                        elif c in (38, 48) and k + 1 < len(p) and p[k + 1] == 2 and k + 4 < len(p):
                            rgb = tuple(p[k + 2:k + 5])
                            if c == 38: fg = rgb
                            else: bg = rgb
                            k += 4
                        elif c in (38, 48) and k + 2 < len(p) and p[k + 1] == 5:
                            n = p[k + 2]
                            if n < 16:
                                base = [(0,0,0),(170,0,0),(0,170,0),(170,85,0),(0,0,170),(170,0,170),(0,170,170),(170,170,170),(85,85,85),(255,85,85),(85,255,85),(255,255,85),(85,85,255),(255,85,255),(85,255,255),(255,255,255)][n]
                            elif n < 232:
                                n -= 16; base = tuple(0 if v == 0 else 55 + 40 * v for v in (n // 36, n // 6 % 6, n % 6))
                            else:
                                g = 8 + 10 * (n - 232); base = (g, g, g)
                            if c == 38: fg = base
                            else: bg = base
                            k += 2
                        k += 1
                    i += m.end(); continue
                m = re.match(r"\x1b[\[\]][^a-zA-Z\x07]*[a-zA-Z\x07]", line[i:])
                i += m.end() if m else 1
                continue
            cells.append((ch, fg, bg)); i += 1
        rows.append(cells)
    return rows

def render(rows, path, crop=None):
    if crop:
        x0, y0, x1, y1 = crop
        rows = [r[x0:x1] for r in rows[y0:y1]]
    w = max((len(r) for r in rows), default=1); h = len(rows)
    sx, sy = 4, 8
    img = [[(16, 16, 20)] * (w * sx) for _ in range(h * sy)]
    for y, r in enumerate(rows):
        for x, (ch, fg, bg) in enumerate(r):
            if ch == "▀": top, bot = fg, bg
            elif ch == "▄": top, bot = bg, fg
            elif ch == "█": top = bot = fg
            elif ch == " ": top = bot = bg
            else:
                mix = tuple((a + 2 * b) // 3 for a, b in zip(fg, bg)); top = bot = mix
            for dy in range(sy):
                c = top if dy < sy // 2 else bot
                row = img[y * sy + dy]
                for dx in range(sx): row[x * sx + dx] = c
    raw = b"".join(b"\x00" + bytes(v for px in row for v in px) for row in img)
    def chunk(t, d): return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w * sx, h * sy, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b"")
    open(path, "wb").write(png)
    print(path, w, "x", h, "cells")

if __name__ == "__main__":
    src, dst = sys.argv[1], sys.argv[2]
    crop = tuple(int(v) for v in sys.argv[3].split(",")) if len(sys.argv) > 3 else None
    render(parse(open(src, encoding="utf-8", errors="replace").read()), dst, crop)

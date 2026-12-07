#!/usr/bin/env python3
"""Draws the README art from the same pixel grid the app uses (src/mascot.rs).

    python3 scripts/make-art.py      # writes assets/*.svg
"""
import os

BASE = ["..LLLLLLL..", ".LVVVVVVVL.", ".LVEVVVEVL.", ".LVVVVVVVL.", "..LLLLLLL..",
        "...GGGGG...", "..aGYGGGa..", "..aGGGGGa..", "...GGGGG..."]

def g(v): return (v, v, v)

def palette(theme="standard", eye=None):
    p = {"L": g(168), "V": g(18), "E": g(238), "G": g(138), "Y": (255, 215, 0), "a": g(168), "l": g(118),
         "K": (135, 95, 0), "P": g(238), "S": (215, 175, 95), "C": (0, 255, 255)}
    if theme == "noir": p["Y"] = g(238)
    if theme == "cyberpunk":
        p.update(L=(175, 0, 255), a=(175, 0, 255), G=g(58), Y=(255, 0, 175), E=(0, 255, 255))
    if theme == "martian":
        p.update(L=(215, 95, 0), a=(215, 95, 0), G=(135, 95, 0), V=(95, 0, 0), Y=(255, 175, 0), E=(255, 175, 0))
    if theme == "contrast":
        p.update(L=g(238), a=g(238), V=(0, 0, 0), G=g(168), Y=(255, 255, 0), E=(255, 255, 0))
    if eye: p["E"] = eye
    return p

def pose(name):
    rows = [list(r) for r in BASE]
    def eyes(row, cols, c="E"):
        for x in (3, 7): rows[2][x] = "V"
        for x in cols: rows[row][x] = c
    if name == "read":
        eyes(3, (3, 7)); rows[6] = list("..aKPPPKa.."); rows[7] = list("..aKPPPKa..")
    elif name == "scan": eyes(2, (3, 7), "C")
    elif name == "nap": eyes(2, (3, 7), "l")
    elif name == "sweep":
        rows = [r + list("..") for r in rows]
        rows[5][11] = "K"; rows[6][10] = "K"; rows[7][10] = "K"
        rows[8][9] = rows[8][10] = rows[8][11] = "S"; rows[6][8] = "a"
    return ["".join(r) for r in rows]

def bot(x0, y0, px, grid=BASE, pal=None, mono=None, skip=""):
    pal = pal or palette()
    out = []
    for y, row in enumerate(grid):
        for x, ch in enumerate(row):
            if ch == "." or ch in skip: continue
            c = mono or "#%02x%02x%02x" % pal[ch]
            out.append(f'<rect x="{x0 + x * px}" y="{y0 + y * px}" width="{px}" height="{px}" fill="{c}"/>')
    return "".join(out)

MONO = "ui-monospace,SFMono-Regular,JetBrains Mono,Menlo,monospace"
SANS = "-apple-system,BlinkMacSystemFont,Segoe UI,Helvetica,Arial,sans-serif"

def svg(w, h, body):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" '
            f'shape-rendering="crispEdges">{body}</svg>\n')

def write(name, s):
    os.makedirs("assets", exist_ok=True)
    with open(os.path.join("assets", name), "w", encoding="utf-8") as f:
        f.write(s)
    print("wrote assets/" + name)

# 1. The robot alone (small, for anywhere).
write("balle.svg", svg(132, 108, bot(0, 0, 12)))

# 2. Banner: robot sweeping a pile of agent exhaust.
pile = ""
blocks = [(0, 3), (1, 3), (2, 3), (3, 3), (4, 3), (1, 2), (2, 2), (3, 2), (2, 1), (5, 3), (4, 2)]
cols = ["#d75f00", "#5f87d7", "#6edcba", "#d7af5f", "#cd91fa", "#d75f00", "#8a8a8a", "#d7af5f", "#5f87d7", "#6edcba", "#d75f00"]
for (bx, by), c in zip(blocks, cols):
    pile += f'<rect x="{560 + bx * 18}" y="{120 + by * 18}" width="16" height="16" rx="2" fill="{c}" opacity="0.85"/>'
labels = (f'<text x="610" y="100" text-anchor="middle" font-family="{MONO}" font-size="12" fill="#8a8a8a">tmp_pack_*</text>'
          f'<text x="610" y="116" text-anchor="middle" font-family="{MONO}" font-size="12" fill="#8a8a8a">/tmp scratch</text>')
banner = (
    '<rect width="720" height="220" rx="16" fill="#16161a"/>'
    + '<rect x="0" y="192" width="720" height="28" fill="#1f1f25"/>'
    + bot(376, 66, 14, pose("sweep"))
    + pile + labels
    + f'<text x="40" y="96" font-family="{MONO}" font-weight="700" font-size="56" fill="#f2f2f2">balle</text>'
    + f'<text x="42" y="130" font-family="{SANS}" font-size="17" fill="#b0b0b0">cleans up after your</text>'
    + f'<text x="42" y="152" font-family="{SANS}" font-size="17" fill="#b0b0b0">coding agents · Linux &amp; macOS</text>'
)
write("banner.svg", svg(720, 220, banner))

# 3. Themes.
themes = ["standard", "noir", "cyberpunk", "martian", "contrast"]
body = '<rect width="660" height="170" rx="14" fill="#16161a"/>'
for i, t in enumerate(themes):
    x = 30 + i * 126
    body += bot(x + 12, 24, 8, pal=palette(t))
    body += f'<text x="{x + 56}" y="146" text-anchor="middle" font-family="{MONO}" font-size="13" fill="#c8c8c8">{t}</text>'
write("themes.svg", svg(660, 170, body))

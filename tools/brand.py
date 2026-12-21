"""Make every logo file in assets/brand from the two SVG marks.

    pip install resvg_py fonttools pillow
    python tools/brand.py

twinhaus-mark.svg is the logo. twinhaus-icon.svg is the logo on a tile, for the
places that need one: the exe, taskbar, favicon and home screens.
"""

import io
import pathlib

import resvg_py
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parent.parent
BRAND = ROOT / "assets" / "brand"
FONT = TTFont(ROOT / "assets" / "fonts" / "IBMPlexSans-Medium.ttf")


def render(svg, width):
    return Image.open(io.BytesIO(bytes(resvg_py.svg_to_bytes(svg_string=svg, width=width)))).convert("RGBA")


def text(s, size, x, baseline, fill, spacing=0.0):
    """Outlined text, so the files need no installed font. Returns markup and end x."""
    glyphs, cmap = FONT.getGlyphSet(), FONT.getBestCmap()
    k, out = size / FONT["head"].unitsPerEm, []
    for ch in s:
        name = cmap[ord(ch)]
        pen = SVGPathPen(glyphs, ntos=lambda v: f"{v:.2f}".rstrip("0").rstrip("."))
        glyphs[name].draw(TransformPen(pen, (k, 0, 0, -k, x, baseline)))
        out.append(pen.getCommands())
        x += glyphs[name].width * k + spacing
    return f'<path d="{"".join(out)}" fill="{fill}"/>', x


def inner(svg):
    return svg[svg.index(">", svg.index("<svg")) + 1 : svg.rindex("</svg>")]


def lockup(mark, ink):
    word, end = text("Twinhaus", 104, 128, 101, ink, -2.5)
    w = round(end + 6)
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} 128" width="{w}" height="128" role="img" aria-label="Twinhaus"><svg y="7" width="112" height="112" viewBox="0 0 512 512">{inner(mark)}</svg>{word}</svg>\n'


def main():
    mark = (BRAND / "twinhaus-mark.svg").read_text(encoding="utf-8")
    icon = (BRAND / "twinhaus-icon.svg").read_text(encoding="utf-8")
    for size in (1024, 256):
        render(icon, size).save(BRAND / f"twinhaus-mark-{size}.png", optimize=True)
    # Shown at 26 px in the app, drawn at twice that for high-density screens.
    render(mark, 52).save(BRAND / "twinhaus-mark-52.png", optimize=True)
    # The smallest icons give the house all the room there is.
    tight = icon.replace("translate(41 41) scale(.84)", "")
    frames = [render(tight if s <= 24 else icon, s) for s in (16, 20, 24, 32, 40, 48, 64, 96, 128, 256)]
    frames[-1].save(BRAND / "twinhaus.ico", sizes=[f.size for f in frames], append_images=frames[:-1])
    # iOS rounds the corners itself.
    render(icon.replace(' rx="104"', ""), 180).convert("RGB").save(BRAND / "apple-touch-icon.png", optimize=True)
    for name, ink in (("dark", "#fbf3ea"), ("light", "#1d130c")):
        (BRAND / f"twinhaus-lockup-{name}.svg").write_text(lockup(mark, ink), encoding="utf-8", newline="\n")
    house = ROOT / "docs" / "media" / "house.jpg"
    if house.exists():
        # Social preview, 1280x640: the size GitHub asks for.
        photo = Image.open(house).convert("RGB")
        card = photo.resize((1280, 720), Image.LANCZOS).crop((0, 60, 1280, 700)).convert("RGBA")
        logo = render(lockup(mark, "#fbf3ea"), 430)
        line, _ = text("Your place, in miniature", 33, 0, 36, "#fbf3ea")
        shade = '<svg xmlns="http://www.w3.org/2000/svg" width="1280" height="640"><defs><linearGradient id="g" x1="0" y1="1" x2=".62" y2=".25"><stop offset="0" stop-color="#0d0907" stop-opacity=".94"/><stop offset="1" stop-color="#0d0907" stop-opacity="0"/></linearGradient></defs><rect width="1280" height="640" fill="url(#g)"/></svg>'
        card.alpha_composite(render(shade, 1280))
        card.alpha_composite(logo, (56, 462))
        card.alpha_composite(render(f'<svg xmlns="http://www.w3.org/2000/svg" width="600" height="50">{line}</svg>', 600), (60, 565))
        card.convert("RGB").save(ROOT / "docs" / "media" / "social-preview.jpg", quality=92)
    print("Brand files written to", BRAND)


main()

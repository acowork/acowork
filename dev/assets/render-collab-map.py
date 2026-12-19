#!/usr/bin/env python3
"""Render the collaboration map PNGs from the website SVG sources.

The website serves the map as SVG (light + dark), but `og:image` and
`twitter:image` need a raster. This renders both variants at exactly the
size the hero shows them — the crop lives in each SVG's root `viewBox`, so
the raster is the source's own `width`/`height`, nothing cut afterwards.

Rendering goes through Chromium (Playwright) because the raster must match
what a browser draws on the page.

Usage:
  python dev/assets/render-collab-map.py \
      --site ../ACoworkWebSite/assets \
      --out  ../ACoworkWebSite/assets
"""

from __future__ import annotations

import argparse
import os
import re
import tempfile

from playwright.sync_api import sync_playwright


THEMES = {
    "light": {
        "svg": "collab-map.svg",
        "png": "collab-map.png",
        "bg": "#FFFFFF",
    },
    "dark": {
        "svg": "collab-map-dark.svg",
        "png": "collab-map-dark.png",
        "bg": "#0D0E10",
    },
}


def viewport_of(svg_text: str) -> tuple[int, int]:
    """The on-screen size of the SVG root — the crop is already baked into
    its `viewBox`, so the raster is that same box."""
    head = svg_text[: svg_text.find(">") + 1]
    view_box = re.search(r'\bviewBox="([-\d.\s]+)"', head)
    width = re.search(r'\bwidth="([\d.]+)"', head)
    height = re.search(r'\bheight="([\d.]+)"', head)
    if view_box and len(view_box.group(1).split()) == 4:
        _, _, w, h = (float(x) for x in view_box.group(1).split())
    else:
        w = float(width.group(1)) if width else 1600
        h = float(height.group(1)) if height else 1230
    return round(w), round(h)


def render(svg_text: str, bg: str, png_path: str, scale: float = 1.0) -> tuple[int, int]:
    """Screenshot the SVG inline in a bare page, at its own box."""
    w, h = viewport_of(svg_text)
    page_html = (
        '<!doctype html><meta charset="utf-8">'
        f'<style>html,body{{margin:0;padding:0;background:{bg}}}svg{{display:block}}</style>'
        + svg_text
    )
    with tempfile.TemporaryDirectory() as tmp:
        html_path = os.path.join(tmp, "map.html")
        with open(html_path, "w", encoding="utf-8") as f:
            f.write(page_html)
        with sync_playwright() as p:
            browser = p.chromium.launch()
            page = browser.new_page(
                viewport={"width": w, "height": h}, device_scale_factor=scale
            )
            page.goto("file:///" + html_path.replace("\\", "/"))
            page.wait_for_timeout(300)
            page.screenshot(path=png_path, clip={"x": 0, "y": 0, "width": w, "height": h})
            browser.close()
    return w, h


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--site", required=True, help="directory holding the source SVGs")
    ap.add_argument("--out", required=True, help="directory to write the PNGs into")
    ap.add_argument("--scale", type=float, default=1.5,
                    help="device scale factor; 1.5 keeps the og:image crisp")
    args = ap.parse_args()

    for name, cfg in THEMES.items():
        svg_path = os.path.join(args.site, cfg["svg"])
        with open(svg_path, encoding="utf-8") as f:
            svg_text = f.read()
        png_path = os.path.join(args.out, cfg["png"])
        w, h = render(svg_text, cfg["bg"], png_path, args.scale)
        print(f"rendered {name} {w}x{h} -> {png_path}")


if __name__ == "__main__":
    main()

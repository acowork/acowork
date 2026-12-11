#!/usr/bin/env python3
"""Render the collaboration map PNGs from the website SVG sources.

The website serves the map as SVG (light + dark), but `og:image` and
`twitter:image` need a raster. This renders both variants with the same
cropping the hero shows — the title band is cut away, so the picture is
1600x1230 — and writes them next to their SVG source.

Rendering goes through Chromium (Playwright) because the map uses color
emoji and `prefers-color-scheme`; the raster must match what a browser
draws on the page.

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

WIDTH = 1600
HEIGHT = 1230
TITLE_BAND = 130  # the headline block the hero crops away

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


def viewport_of(svg_text: str) -> tuple[int, int, bool]:
    """The on-screen size of the SVG root, and whether it still carries the
    title band (the light file does, the dark one is already cropped)."""
    head = svg_text[: svg_text.find(">") + 1]
    width = re.search(r'\bwidth="([\d.]+)"', head)
    height = re.search(r'\bheight="([\d.]+)"', head)
    view_box = re.search(r'\bviewBox="([-\d.\s]+)"', head)
    w = int(float(width.group(1))) if width else WIDTH
    h = int(float(height.group(1))) if height else HEIGHT
    has_title = True
    if view_box:
        parts = view_box.group(1).split()
        if len(parts) == 4:
            has_title = float(parts[1]) == 0 and float(parts[3]) > h - 1
    return w, h, has_title


def render(svg_text: str, bg: str, png_path: str) -> None:
    """Screenshot the SVG inline in a bare page, then crop the title band."""
    w, h, has_title = viewport_of(svg_text)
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
                viewport={"width": w, "height": h}, device_scale_factor=1
            )
            page.goto("file:///" + html_path.replace("\\", "/"))
            page.wait_for_timeout(300)
            page.screenshot(path=png_path, clip={"x": 0, "y": 0, "width": w, "height": h})
            browser.close()

    # The hero crops the headline band; the raster must match.
    if not has_title:
        return
    try:
        from PIL import Image

        with Image.open(png_path) as im:
            cropped = im.crop((0, TITLE_BAND, im.width, im.height))
            cropped.save(png_path)
    except ImportError:
        pass


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--site", required=True, help="directory holding the source SVGs")
    ap.add_argument("--out", required=True, help="directory to write the PNGs into")
    args = ap.parse_args()

    for name, cfg in THEMES.items():
        svg_path = os.path.join(args.site, cfg["svg"])
        with open(svg_path, encoding="utf-8") as f:
            svg_text = f.read()
        png_path = os.path.join(args.out, cfg["png"])
        render(svg_text, cfg["bg"], png_path)
        print("rendered", name, "->", png_path)


if __name__ == "__main__":
    main()

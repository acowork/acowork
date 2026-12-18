#!/usr/bin/env python3
"""Adaptive-icon safe-zone fix for the Android icons produced by `tauri icon`.

Why: `tauri icon` renders the master full-bleed into ic_launcher_foreground.png,
but an Android adaptive icon is masked to a circle/squircle and only guarantees
the central 66dp as visible. A full-bleed foreground therefore gets its edges
clipped by the launcher, the mark looks oversized, and (with the default white
background) the cropped corners show white. This post-processor:

  1. scales each mipmap-*/ic_launcher_foreground.png down into the safe zone,
  2. rewrites mipmap-anydpi-v26/ic_launcher.xml so its background stays
     TRANSPARENT. `tauri icon` writes @color/ic_launcher_background there, and
     the foreground already carries the whole artwork (the yellow tile with the
     A knocked out of it) - a second yellow behind it fills the A back in and
     the launcher shows a flat square. check_android_icon.py fails the build on
     exactly this, so the step that regenerates icons must undo it too.

It is invoked by dev/common/gen_icons.(ps1|sh) right after `tauri icon` and
before the icons are synced into the checked-out gen res. Requires Pillow.
"""
import os
import sys

from PIL import Image

# 0.70 brings the mark's bounding half-diagonal (43.9% of canvas) inside the
# 66dp adaptive safe circle (30.6% of canvas).
FG_SCALE = 0.70

ADAPTIVE_XML = """<?xml version="1.0" encoding="utf-8"?>
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
  <foreground android:drawable="@mipmap/ic_launcher_foreground"/>
  <background android:drawable="@android:color/transparent"/>
</adaptive-icon>
"""


def fix(android_dir: str) -> int:
    scaled = 0
    for entry in sorted(os.listdir(android_dir)):
        if not entry.startswith("mipmap-"):
            continue
        fg = os.path.join(android_dir, entry, "ic_launcher_foreground.png")
        if not os.path.isfile(fg):
            continue
        im = Image.open(fg).convert("RGBA")
        w, h = im.size
        nw, nh = round(w * FG_SCALE), round(h * FG_SCALE)
        small = im.resize((nw, nh), Image.LANCZOS)
        canvas = Image.new("RGBA", (w, h), (0, 0, 0, 0))
        canvas.paste(small, ((w - nw) // 2, (h - nh) // 2), small)
        canvas.save(fg)
        scaled += 1

    wrapper_dir = os.path.join(android_dir, "mipmap-anydpi-v26")
    if os.path.isdir(wrapper_dir):
        with open(os.path.join(wrapper_dir, "ic_launcher.xml"), "w",
                  encoding="utf-8", newline="\n") as fh:
            fh.write(ADAPTIVE_XML)

    print(f"  [android] {scaled} foreground(s) scaled to {FG_SCALE}; background kept transparent")
    return scaled


if __name__ == "__main__":
    if len(sys.argv) != 2 or not os.path.isdir(sys.argv[1]):
        print("usage: gen_icons_android.py <icons/android dir>", file=sys.stderr)
        sys.exit(2)
    fix(sys.argv[1])

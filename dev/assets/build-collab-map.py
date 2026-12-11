#!/usr/bin/env python3
"""Build the theme-adaptive collaboration map used by the README.

The design source lives in the website repository
(`ACoworkWebSite/assets/collab-map.svg` and `collab-map-dark.svg`): two files
with identical geometry but different palettes, the dark one cropped to skip
the title band.

This script merges them into ONE svg whose colors switch on
`prefers-color-scheme`. The README then embeds it with a plain `<img>`: a
`<picture>` block is stripped by some markdown renderers (the VS Code preview
does not allow the `picture` tag), which breaks the image.

Usage:
  python dev/assets/build-collab-map.py \
      --light ACoworkWebSite/assets/collab-map.svg \
      --dark  ACoworkWebSite/assets/collab-map-dark.svg \
      --out   assets/collab-map.svg
"""

from __future__ import annotations

import argparse
import difflib
import xml.etree.ElementTree as ET

SVG_NS = "http://www.w3.org/2000/svg"
SVG = "{%s}" % SVG_NS

# Attributes that carry a palette color and therefore need a theme switch.
COLOR_ATTRS = ("fill", "stroke", "stop-color", "flood-color")

# Elements that exist only in the light file (the title band the dark variant
# crops away) get their dark counterpart from this table.
EXTRA_DARK_COLORS = {
    "#111827": "#E7EBF2",
    "#7A8699": "#98A2B3",
}

# Class name prefix per color attribute, so one class never means two things.
CLASS_PREFIX = {
    "fill": "f",
    "stroke": "s",
    "stop-color": "sc",
    "flood-color": "fc",
}


def signature(el: ET.Element) -> tuple:
    """Identity of an element for pairing: tag plus everything but the color."""
    geo = tuple(
        sorted(
            (k, v)
            for k, v in el.attrib.items()
            if k not in COLOR_ATTRS
        )
    )
    return (el.tag, geo)


def align(light: ET.Element, dark: ET.Element) -> dict[int, int]:
    """Map indices of `light` children to indices of `dark` children."""
    l_sig = [signature(c) for c in light]
    d_sig = [signature(c) for c in dark]
    pairs: dict[int, int] = {}
    matcher = difflib.SequenceMatcher(a=l_sig, b=d_sig, autojunk=False)
    for block in matcher.get_matching_blocks():
        for offset in range(block.size):
            pairs[block.a + offset] = block.b + offset
    return pairs


class Themer:
    """Collects (attribute, light value, dark value) -> css class."""

    def __init__(self) -> None:
        self.classes: dict[tuple[str, str, str], str] = {}
        self.rules: dict[str, dict[str, str]] = {}

    def class_for(self, attr: str, light: str, dark: str) -> str:
        key = (attr, light, dark)
        if key not in self.classes:
            name = "%s%d" % (CLASS_PREFIX[attr], len(self.classes) + 1)
            self.classes[key] = name
            self.rules.setdefault(name, {})[attr] = light
            self.rules.setdefault(name + "@dark", {})[attr] = dark
        return self.classes[key]

    def css(self) -> str:
        light_rules = []
        dark_rules = []
        for name, decls in self.rules.items():
            if name.endswith("@dark"):
                continue
            body = ";".join("%s:%s" % (k, v) for k, v in decls.items())
            light_rules.append(".%s{%s}" % (name, body))
            dark_body = self.rules.get(name + "@dark", {})
            if dark_body:
                body = ";".join("%s:%s" % (k, v) for k, v in dark_body.items())
                dark_rules.append(".%s{%s}" % (name, body))
        out = "\n".join(light_rules)
        if dark_rules:
            out += "\n@media (prefers-color-scheme: dark){\n"
            out += "\n".join(dark_rules)
            out += "\n}"
        return out


def apply_pair(light: ET.Element, dark: ET.Element, themer: Themer) -> None:
    for attr in COLOR_ATTRS:
        l_val = light.get(attr)
        d_val = dark.get(attr)
        if l_val is None or d_val is None or l_val == d_val:
            continue
        if l_val.startswith("url(") or d_val.startswith("url("):
            continue
        name = themer.class_for(attr, l_val, d_val)
        del light.attrib[attr]
        classes = light.get("class", "").split()
        if name not in classes:
            classes.append(name)
        light.set("class", " ".join(classes))


def merge(light: ET.Element, dark: ET.Element, themer: Themer) -> None:
    """Recursively theme `light` in place, using `dark` as the dark palette."""
    pairs = align(light, dark)
    d_children = list(dark)
    for i, child in enumerate(list(light)):
        if i in pairs:
            apply_pair(child, d_children[pairs[i]], themer)
            merge(child, d_children[pairs[i]], themer)
        else:
            # Light-only element (title band): map its colors to the dark ones.
            for attr in COLOR_ATTRS:
                val = child.get(attr)
                if val in EXTRA_DARK_COLORS:
                    name = themer.class_for(attr, val, EXTRA_DARK_COLORS[val])
                    del child.attrib[attr]
                    classes = child.get("class", "").split()
                    if name not in classes:
                        classes.append(name)
                    child.set("class", " ".join(classes))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--light", required=True)
    parser.add_argument("--dark", required=True)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()

    ET.register_namespace("", SVG_NS)
    light_tree = ET.parse(args.light)
    dark_tree = ET.parse(args.dark)
    light_root = light_tree.getroot()
    dark_root = dark_tree.getroot()

    themer = Themer()
    merge(light_root, dark_root, themer)

    style = ET.Element(SVG + "style")
    style.text = "\n" + themer.css() + "\n"
    light_root.insert(0, style)

    header = (
        "<!-- Generated by dev/assets/build-collab-map.py - do not edit by hand.\n"
        "     Source: the light and dark variants of the collaboration map in the\n"
        "     website repository (ACoworkWebSite/assets/collab-map{,-dark}.svg).\n"
        "     One file, two palettes: colors switch on prefers-color-scheme, so the\n"
        "     README can embed it with a plain <img> (a <picture> block is stripped\n"
        "     by some markdown renderers, e.g. the VS Code preview). -->\n"
    )
    body = ET.tostring(light_root, encoding="unicode")
    with open(args.out, "w", encoding="utf-8") as fh:
        fh.write('<?xml version="1.0" encoding="UTF-8"?>\n' + header + body + "\n")
    print("wrote %s (%d themed classes)" % (args.out, len(themer.classes)))


if __name__ == "__main__":
    main()

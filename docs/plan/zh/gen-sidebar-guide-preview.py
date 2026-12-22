"""Generate sidebar-guide-preview.html from the geometry the code ships.

Coordinates are measured from the left edge of the section's own row box, so the
numbers here are the same constants as treeGuide.tsx:

  L1 header   px-3 (12) + a 26px icon slot centring a 14px glyph -> glyph edge 18
  nest        TREE_NEST_CN = pl-3  -> child rows start at 12
  rail        TREE_GUIDE_NEST_CN   -> 1px line at 18 = the parent glyph's edge
  child row   SIDE_GUIDE_ROW_PAD_CN = pl-4 + SidebarEntityRow's own px-2
              -> mark at 12 + 16 = 28; elbow SIDE_GUIDE_ROW = 6 -> 16 (row coords)
  docs tree   nest 12 + tree px-1 4 -> library row at 16, mark at 24;
              elbow 2 -> 8; the library's own subtree rail = 8 (row coords)
  docs child  rowIndent(d) = d*14 + 4 -> rail at (d-1)*14 + 4, elbow 14 wide

Rerun after any change to those constants, then re-screenshot:
  python docs/plan/zh/gen-sidebar-guide-preview.py
"""
import io
import os

R = 4  # TreeGuideBranch corner radius
DIVIDER = "#DFDFE2"

out = []


def elbow(row_left, rail, mark):
    """SVG elbow in a row's own coordinates: rail drops, turns right into the mark.

    All three arguments are x measured from the sidebar's content edge; the row
    box is `row_left`, so the branch is drawn at `rail - row_left` and runs to the
    parent's / own mark edge — the same arithmetic TreeGuideBranch does.
    """
    f = rail - row_left
    t = mark - row_left
    w = t - f
    if w <= R:
        return ""
    return (
        f'<svg class="elbow" width="{w}" height="5" viewBox="0 0 {w} 5" '
        f'style="left:{f}px"><path d="M0.5 0 V0.5 Q0.5 {R} {R} {R} H{w}"/></svg>'
    )


def rail(depth_rows):
    return ""


def nest_open(indent_px, rail_x):
    out.append(
        f'<div class="nest" style="padding-left:{indent_px}px">'
        f'<span class="rail" style="left:{rail_x}px"></span>'
    )


def row(indent, label, sub, avatar, selected=False, tail=""):
    cls = "row sel" if selected else "row"
    out.append(
        f'<div class="{cls}" style="padding-left:{indent}px">'
        f"{avatar}{label}"
        f'<span class="sub">{sub}</span>{tail}</div>'
    )


AV = '<span class="av"></span>'
AVS = '<span class="av sel"></span>'

# ── L1: Dashboard (plain row, no children) ───────────────────────────────────
out.append('<div class="l1"><span class="gl">▦</span>Dashboard</div>')

# ── Projects (L1 with a nest) ────────────────────────────────────────────────
out.append('<div class="l1"><span class="gl">▤</span>Projects<span class="cnt pill">5</span></div>')
nest_open(12, 18)
for name, sub, sel in [
    ("ACowork", "ACowork core project", True),
    ("ACoworkWebSite", "acowork.ai website", False),
    ("ACoworkBotHub", "acowork.ai bot hub", False),
]:
    out.append(
        f'<div class="row{" sel" if sel else ""}" style="padding-left:16px">'
        + elbow(12, 18, 28)
        + f'{AVS if sel else AV}<span class="nm">{name}</span><span class="sub">{sub}</span></div>'
    )
out.append("</div>")

# ── Workflows ────────────────────────────────────────────────────────────────
out.append('<div class="l1"><span class="gl">✦</span>Workflows<span class="cnt pill">2</span></div>')
nest_open(12, 18)
for name, sub in [("发布流程", "release pipeline"), ("日报汇总", "daily digest")]:
    out.append(
        '<div class="row" style="padding-left:16px">'
        + elbow(12, 18, 28)
        + f'{AV}<span class="nm">{name}</span><span class="sub">{sub}</span></div>'
    )
out.append("</div>")

# ── Docs (embedded: the tree adds its own px-1) ──────────────────────────────
out.append('<div class="l1"><span class="gl">📄</span>Docs</div>')
nest_open(12, 18)
out.append('<div class="dtree">')
# library rows: row box at 12+4=16, mark at px-2 = 8 into it
out.append(
    '<div class="row" style="padding-left:8px">'
    + elbow(16, 18, 24)
    + f'{AV}<span class="nm">设计</span><span class="cnt plain">12</span></div>'
)
# the library's own subtree: rail at 8 (its mark edge), rows indent d*14+4
out.append('<span class="rail2" style="left:12px"></span>')
out.append(
    '<div class="row" style="padding-left:18px">'
    + elbow(16, 24, 34)
    + '<span class="gl sm">▸</span><span class="nm">研发</span></div>'
)
out.append(
    '<div class="row" style="padding-left:32px">'
    + elbow(16, 34, 48)
    + '<span class="gl sm">▸</span><span class="nm">PRD</span></div>'
)
out.append("</div></div>")

# ── Apps (extensions) ────────────────────────────────────────────────────────
out.append('<div class="l1"><span class="gl">▣</span>Apps</div>')
nest_open(12, 18)
for name, sub in [("设备运维", "手机/外设的开关、配对、诊断…"), ("翻译", "translate")]:
    out.append(
        '<div class="row" style="padding-left:16px">'
        + elbow(12, 18, 28)
        + f'{AV}<span class="nm">{name}</span><span class="sub">{sub}</span></div>'
    )
out.append("</div>")

body = "\n".join(out)

html = f"""<!doctype html>
<!-- Generated by gen-sidebar-guide-preview.py — edit that script, not this file.
     Mirrors treeGuide.tsx geometry (rail = parent glyph's left edge, elbow R={R}). -->
<html lang="zh">
<head>
<meta charset="utf-8">
<title>侧栏引导线 — 实现几何</title>
<style>
  :root {{ --divider:{DIVIDER}; }}
  * {{ box-sizing:border-box; }}
  body {{ margin:0; background:#fff; font:12.5px/1.4 -apple-system,"Segoe UI",Roboto,"PingFang SC",sans-serif; color:#3f3f46; }}
  .side {{ width:260px; padding:8px 0; }}
  .l1 {{ display:flex; align-items:center; gap:8px; height:30px; padding:0 12px; font-weight:500; color:#52525b; }}
  .gl {{ width:14px; text-align:center; color:#71717a; }}
  .gl.sm {{ width:14px; color:#a1a1aa; }}
  .nest {{ position:relative; padding-left:12px; }}
  .rail {{ position:absolute; top:0; bottom:0; width:1px; background:var(--divider); }}
  .dtree {{ position:relative; padding-left:4px; }}
  .rail2 {{ position:absolute; top:0; bottom:0; width:1px; background:var(--divider); }}
  .row {{ position:relative; display:flex; align-items:center; gap:8px; height:44px; padding:0 8px 0 8px; }}
  .row.sel {{ background:rgba(0,0,0,.12); border-radius:6px; }}
  .elbow {{ position:absolute; top:calc(50% - 4px); height:5px; overflow:visible; }}
  .elbow path {{ fill:none; stroke:var(--divider); stroke-width:1; }}
  .av {{ width:28px; height:28px; flex:none; border-radius:8px; background:#ececf1; }}
  .av.sel {{ background:#dcdce3; }}
  .nm {{ flex:none; max-width:120px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }}
  .sub {{ color:#a1a1aa; font-size:11px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }}
  .cnt {{ margin-left:auto; margin-right:8px; font-size:10px; }}
  .cnt.pill {{ background:#f1f1f3; border-radius:999px; padding:1px 6px; color:#71717a; }}
  .cnt.plain {{ color:#a1a1aa; }}
  .note {{ margin:14px 12px; color:#a1a1aa; font-size:11px; line-height:1.7; }}
  .note b {{ color:#52525b; }}
</style>
</head>
<body>
<div class="side">
{body}
</div>
<p class="note">
rail = 1px <b>{DIVIDER}</b>，落在父级图标左沿（L1 <b>18</b> · 库行 <b>8</b>）·
肘形 = 5px 下沉 + <b>{R}px</b> 圆角，接入本行头像左沿 ·
被引导行 <b>pl-4</b>（docs 库行除外，沿用树自己的 14px 步进）·
一级计数保留灰药丸，二级计数为纯文字
</p>
</body>
</html>
"""

here = os.path.dirname(os.path.abspath(__file__))
io.open(os.path.join(here, "sidebar-guide-preview.html"), "w", encoding="utf-8").write(html)
print("wrote sidebar-guide-preview.html")

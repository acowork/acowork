import type { Annotation, FramePayload, SelectionRect } from "./types";

/**
 * Rasterize the selected region of the virtual-desktop frame plus vector
 * annotations into a PNG blob. Selection and annotations are in overlay-local
 * logical CSS pixels (origin = top-left of the virtual desktop).
 *
 * Export resolution follows the maximum scale factor overlapping the
 * selection so a 150% DPI monitor does not look soft.
 */
export async function composeSelectionPng(
  frame: FramePayload,
  selection: SelectionRect,
  annotations: Annotation[],
  loadImage: (mon: { path: string }) => Promise<HTMLImageElement>,
): Promise<Blob> {
  const scale = maxScaleInSelection(frame, selection);
  const outW = Math.max(1, Math.round(selection.w * scale));
  const outH = Math.max(1, Math.round(selection.h * scale));

  const canvas = document.createElement("canvas");
  canvas.width = outW;
  canvas.height = outH;
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("Canvas 2D unavailable");

  // Draw each monitor image clipped to the selection.
  for (const mon of frame.monitors) {
    const inter = intersectRect(selection, {
      x: mon.x,
      y: mon.y,
      w: mon.width,
      h: mon.height,
    });
    if (!inter) continue;

    const img = await loadImage(mon);
    // Source rect in the monitor's own bitmap (physical pixels).
    const srcX = ((inter.x - mon.x) / mon.width) * img.naturalWidth;
    const srcY = ((inter.y - mon.y) / mon.height) * img.naturalHeight;
    const srcW = (inter.w / mon.width) * img.naturalWidth;
    const srcH = (inter.h / mon.height) * img.naturalHeight;

    const dstX = (inter.x - selection.x) * scale;
    const dstY = (inter.y - selection.y) * scale;
    const dstW = inter.w * scale;
    const dstH = inter.h * scale;

    ctx.drawImage(img, srcX, srcY, srcW, srcH, dstX, dstY, dstW, dstH);
  }

  // Annotations are stored in overlay-local coords; shift into selection space
  // then scale to the export canvas.
  ctx.save();
  ctx.scale(scale, scale);
  ctx.translate(-selection.x, -selection.y);
  for (const ann of annotations) {
    paintAnnotation(ctx, ann);
  }
  ctx.restore();

  return new Promise((resolve, reject) => {
    canvas.toBlob(
      (blob) => (blob ? resolve(blob) : reject(new Error("PNG encode failed"))),
      "image/png",
    );
  });
}

function maxScaleInSelection(frame: FramePayload, sel: SelectionRect): number {
  let max = 1;
  for (const mon of frame.monitors) {
    if (
      intersectRect(sel, {
        x: mon.x,
        y: mon.y,
        w: mon.width,
        h: mon.height,
      })
    ) {
      max = Math.max(max, mon.scaleFactor || 1);
    }
  }
  return max;
}

function intersectRect(
  a: SelectionRect,
  b: SelectionRect,
): SelectionRect | null {
  const x1 = Math.max(a.x, b.x);
  const y1 = Math.max(a.y, b.y);
  const x2 = Math.min(a.x + a.w, b.x + b.w);
  const y2 = Math.min(a.y + a.h, b.y + b.h);
  if (x2 <= x1 || y2 <= y1) return null;
  return { x: x1, y: y1, w: x2 - x1, h: y2 - y1 };
}

function paintAnnotation(ctx: CanvasRenderingContext2D, ann: Annotation): void {
  if (ann.kind === "rect") {
    ctx.strokeStyle = ann.color;
    ctx.lineWidth = ann.stroke;
    ctx.strokeRect(ann.x, ann.y, ann.w, ann.h);
    return;
  }
  if (ann.kind === "arrow") {
    drawArrow(ctx, ann.x1, ann.y1, ann.x2, ann.y2, ann.color, ann.stroke);
    return;
  }
  ctx.fillStyle = ann.color;
  ctx.font = `${ann.fontSize}px sans-serif`;
  ctx.textBaseline = "top";
  ctx.fillText(ann.text, ann.x, ann.y);
}

function drawArrow(
  ctx: CanvasRenderingContext2D,
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  color: string,
  stroke: number,
): void {
  const dx = x2 - x1;
  const dy = y2 - y1;
  const len = Math.hypot(dx, dy);
  if (len < 4) return;

  const headLen = Math.max(10, stroke * 3.5);
  const angle = Math.atan2(dy, dx);
  // Same rule the SVG preview draws (see `AnnotationSvg`): stop the shaft at
  // the head's midpoint — stroked to the tip, the round cap's nose covers the
  // apex and the point reads blunt.
  const shaftEnd = headLen / 2;

  ctx.strokeStyle = color;
  ctx.fillStyle = color;
  ctx.lineWidth = stroke;
  ctx.lineCap = "round";
  ctx.lineJoin = "round";

  ctx.beginPath();
  ctx.moveTo(x1, y1);
  ctx.lineTo(x2 - shaftEnd * Math.cos(angle), y2 - shaftEnd * Math.sin(angle));
  ctx.stroke();

  ctx.beginPath();
  ctx.moveTo(x2, y2);
  ctx.lineTo(
    x2 - headLen * Math.cos(angle - Math.PI / 7),
    y2 - headLen * Math.sin(angle - Math.PI / 7),
  );
  ctx.lineTo(
    x2 - headLen * Math.cos(angle + Math.PI / 7),
    y2 - headLen * Math.sin(angle + Math.PI / 7),
  );
  ctx.closePath();
  ctx.fill();
}

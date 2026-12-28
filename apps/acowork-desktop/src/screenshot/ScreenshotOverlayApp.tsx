import { Check, Undo2, X } from "lucide-react";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { composeSelectionPng } from "./compose";
import {
  COLOR_PRESETS,
  STROKE_PRESETS,
  clampToolbar,
  toolbarAnchor,
  type AnnotTool,
  type Annotation,
  type FramePayload,
  type SelectionRect,
  type TextAnnotation,
} from "./types";

type Mode = "loading" | "region" | "annotate" | "busy" | "error";

const MIN_SEL = 4;
const UNDO_CAP = 50;
/** Matches `DEFAULT_ACCENT_COLOR` — used until `screenshot_get_frame` returns. */
const FALLBACK_ACCENT = "#3b82f6";
/**
 * How long "Capturing…" may hang before the overlay closes itself.
 *
 * The click handler covers the user who wants out; this covers the case where
 * nobody is there to click — the sheet is an always-on-top window across the
 * whole desktop, and the frame-ready wake-up is an `eval` into a webview that
 * may not have mounted yet. Ten seconds is well past the slowest capture
 * (three Retina monitors are ~100 MB of BMP to write and decode) and short
 * enough that a stuck box is a blink.
 */
const LOADING_TIMEOUT_MS = 10_000;

function normalizeRect(x0: number, y0: number, x1: number, y1: number): SelectionRect {
  const x = Math.min(x0, x1);
  const y = Math.min(y0, y1);
  return { x, y, w: Math.abs(x1 - x0), h: Math.abs(y1 - y0) };
}

function blobToBase64(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const dataUrl = String(reader.result ?? "");
      const i = dataUrl.indexOf(",");
      resolve(i >= 0 ? dataUrl.slice(i + 1) : dataUrl);
    };
    reader.onerror = () => reject(reader.error ?? new Error("read failed"));
    reader.readAsDataURL(blob);
  });
}

export function ScreenshotOverlayApp() {
  const [mode, setMode] = useState<Mode>("loading");
  const [error, setError] = useState<string | null>(null);
  const [frame, setFrame] = useState<FramePayload | null>(null);
  const [accentColor, setAccentColor] = useState(FALLBACK_ACCENT);
  const [selection, setSelection] = useState<SelectionRect | null>(null);
  const [draft, setDraft] = useState<SelectionRect | null>(null);
  // WeChat-style: start with a full-desktop selection frame so the user
  // immediately sees that screenshot mode is armed. First rubber-band
  // replaces it; Done without dragging captures the whole desktop.
  const [defaultFull, setDefaultFull] = useState(false);
  const [tool, setTool] = useState<AnnotTool>("rect");
  const [color, setColor] = useState<string>(COLOR_PRESETS[0]);
  const [stroke, setStroke] = useState<number>(STROKE_PRESETS[1]);
  const [annotations, setAnnotations] = useState<Annotation[]>([]);
  const [textDraft, setTextDraft] = useState<{ x: number; y: number; value: string } | null>(
    null,
  );
  const textInputRef = useRef<HTMLInputElement | null>(null);
  const textOpen = textDraft !== null;

  // Escape hatch for the "Capturing…" screen: the deadline is armed when Rust
  // announces a shot and cleared the moment a frame lands, so an idle warm
  // overlay (Windows keeps one alive) never arms it.
  const loadingTimer = useRef<number | null>(null);
  const clearLoadingDeadline = useCallback(() => {
    if (loadingTimer.current !== null) {
      window.clearTimeout(loadingTimer.current);
      loadingTimer.current = null;
    }
  }, []);
  const armLoadingDeadline = useCallback(() => {
    clearLoadingDeadline();
    loadingTimer.current = window.setTimeout(() => {
      loadingTimer.current = null;
      console.warn("[screenshot overlay] no frame within deadline; closing");
      void invoke("screenshot_cancel").catch(() => undefined);
    }, LOADING_TIMEOUT_MS);
  }, [clearLoadingDeadline]);
  useEffect(() => clearLoadingDeadline, [clearLoadingDeadline]);
  // Focus the editor ourselves instead of relying on `autoFocus`. The input
  // mounts under a live pointer in a window that has just been shown, and a
  // focus() issued during that event is what WebView2 loses; one frame later
  // the click is fully dispatched and the focus sticks. Keyed on the editor
  // OPENING, so typing does not re-run it.
  useEffect(() => {
    if (!textOpen) return;
    const id = requestAnimationFrame(() => textInputRef.current?.focus());
    return () => cancelAnimationFrame(id);
  }, [textOpen]);
  const [annotPreview, setAnnotPreview] = useState<{
    x1: number;
    y1: number;
    x2: number;
    y2: number;
  } | null>(null);

  const dragRef = useRef<{
    kind: "select" | "move" | "resize" | "annot";
    startX: number;
    startY: number;
    orig?: SelectionRect;
    handle?: string;
    annotStart?: { x: number; y: number };
    /** Rubber-band started from the default full-screen frame — restore on abort. */
    restoreFullOnAbort?: boolean;
  } | null>(null);

  const imageCache = useRef(new Map<string, HTMLImageElement>());
  const [confirmError, setConfirmError] = useState<string | null>(null);

  // Object URLs — fetch via convertFileSrc as blob so the canvas is not
  // tainted (direct <img src=asset://> would break Done / toBlob).
  const objectUrls = useRef<string[]>([]);
  const [frameSrcs, setFrameSrcs] = useState<Record<string, string>>({});

  const loadImage = useCallback(async (mon: { path: string }) => {
    const key = mon.path;
    const cached = imageCache.current.get(key);
    if (cached) return cached;

    const resp = await fetch(convertFileSrc(mon.path));
    if (!resp.ok) {
      throw new Error(`Failed to load capture frame (${resp.status})`);
    }
    const blob = await resp.blob();
    const url = URL.createObjectURL(blob);
    objectUrls.current.push(url);

    const img = new Image();
    img.decoding = "async";
    img.src = url;
    await img.decode();
    imageCache.current.set(key, img);
    return img;
  }, []);

  const resetForCapture = useCallback(() => {
    for (const url of objectUrls.current) URL.revokeObjectURL(url);
    objectUrls.current = [];
    imageCache.current.clear();
    setFrameSrcs({});
    setFrame(null);
    setSelection(null);
    setDraft(null);
    setDefaultFull(false);
    setAnnotations([]);
    setTextDraft(null);
    setAnnotPreview(null);
    setConfirmError(null);
    setError(null);
    setMode("loading");
  }, []);

  const loadFrame = useCallback(async () => {
    try {
      const payload = await invoke<FramePayload>("screenshot_get_frame");
      const srcs: Record<string, string> = {};
      for (const m of payload.monitors) {
        await loadImage(m);
        // The object URL is the last one we pushed for this path.
        const img = imageCache.current.get(m.path);
        if (img?.src) srcs[m.path] = img.src;
      }
      setFrameSrcs(srcs);
      setFrame(payload);
      const accent =
        typeof payload.accentColor === "string" && payload.accentColor.trim()
          ? payload.accentColor.trim()
          : FALLBACK_ACCENT;
      setAccentColor(accent);
      // Default selection = entire virtual desktop (WeChat-style full-screen frame).
      setSelection({ x: 0, y: 0, w: payload.width, h: payload.height });
      setDefaultFull(true);
      setDraft(null);
      setAnnotations([]);
      setConfirmError(null);
      setError(null);
      clearLoadingDeadline();
      setMode("region");
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      // Session not ready yet — stay on Capturing…; Rust will call
      // onFrameReady via eval when the frame lands. Only real failures
      // (permissions etc.) go to the error screen.
      if (/no active screenshot session/i.test(msg)) {
        setMode("loading");
        return;
      }
      clearLoadingDeadline();
      setError(msg);
      setMode("error");
    }
  }, [clearLoadingDeadline, loadImage]);

  useEffect(() => {
    const api = {
      onCapturing: () => {
        armLoadingDeadline();
        resetForCapture();
      },
      onFrameReady: () => {
        armLoadingDeadline();
        void loadFrame();
      },
    };
    (window as unknown as { __acoworkScreenshot?: typeof api }).__acoworkScreenshot = api;

    // Fallback listen in case eval is blocked; primary path is eval from Rust.
    let unlisteners: Array<() => void> = [];
    void (async () => {
      try {
        const offCapturing = await listen("screenshot://capturing", () => {
          armLoadingDeadline();
          resetForCapture();
        });
        const offReady = await listen("screenshot://frame-ready", () => {
          armLoadingDeadline();
          void loadFrame();
        });
        unlisteners = [offCapturing, offReady];
      } catch (e) {
        console.warn("[screenshot overlay] event subscribe failed", e);
      }
    })();

    // Mount is the readiness handshake: the window is created by the shot that
    // needs it, so the frame-ready `eval` can land before this webview mounts.
    // `loadFrame` reads "no active screenshot session" as "keep waiting", which
    // is exactly an idle warm overlay (Windows) — it stays on Capturing….
    void loadFrame();
    return () => {
      delete (window as unknown as { __acoworkScreenshot?: typeof api }).__acoworkScreenshot;
      for (const off of unlisteners) off();
    };
  }, [armLoadingDeadline, loadFrame, resetForCapture]);

  const cancel = useCallback(() => {
    void invoke("screenshot_cancel").catch(() => undefined);
  }, []);

  const confirm = useCallback(async () => {
    if (!frame || !selection || selection.w < MIN_SEL || selection.h < MIN_SEL) {
      setConfirmError("Select a region first");
      return;
    }
    setConfirmError(null);
    setMode("busy");
    try {
      const blob = await composeSelectionPng(frame, selection, annotations, loadImage);
      const b64 = await blobToBase64(blob);
      await invoke("screenshot_confirm", { pngBase64: b64 });
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      console.error("[screenshot overlay] confirm failed:", e);
      setConfirmError(msg || "Save failed");
      setMode("annotate");
    }
  }, [annotations, frame, loadImage, selection]);

  const pushAnnotation = useCallback((ann: Annotation) => {
    setAnnotations((prev) => {
      const next = [...prev, ann];
      return next.length > UNDO_CAP ? next.slice(next.length - UNDO_CAP) : next;
    });
  }, []);

  const undo = useCallback(() => {
    setAnnotations((prev) => prev.slice(0, -1));
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        if (textDraft) {
          setTextDraft(null);
          return;
        }
        if (mode === "annotate") {
          setAnnotations([]);
          setMode("region");
          return;
        }
        cancel();
        return;
      }
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "z") {
        e.preventDefault();
        undo();
        return;
      }
      if (e.key === "Enter" && mode === "annotate" && !textDraft) {
        e.preventDefault();
        void confirm();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [cancel, confirm, mode, textDraft, undo]);

  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (mode !== "region" && mode !== "annotate") return;
    if (e.button === 2) {
      e.preventDefault();
      cancel();
      return;
    }
    if (e.button !== 0) return;
    if (textDraft) return;

    const rect = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;

    if (mode === "region") {
      // Default full-screen frame: any drag starts a new rubber-band and
      // drops the full frame (WeChat). Handle resize still allowed so the
      // user can shrink from an edge without redrawing.
      if (defaultFull) {
        if (selection) {
          const handle = hitHandle(selection, x, y);
          if (handle) {
            dragRef.current = {
              kind: "resize",
              startX: x,
              startY: y,
              orig: selection,
              handle,
            };
            setDefaultFull(false);
            e.currentTarget.setPointerCapture(e.pointerId);
            return;
          }
        }
        dragRef.current = {
          kind: "select",
          startX: x,
          startY: y,
          restoreFullOnAbort: true,
        };
        setSelection(null);
        setDefaultFull(false);
        setDraft({ x, y, w: 0, h: 0 });
        e.currentTarget.setPointerCapture(e.pointerId);
        return;
      }

      // Clicking inside an existing selection starts a move; on a handle → resize.
      if (selection) {
        const handle = hitHandle(selection, x, y);
        if (handle) {
          dragRef.current = {
            kind: "resize",
            startX: x,
            startY: y,
            orig: selection,
            handle,
          };
          e.currentTarget.setPointerCapture(e.pointerId);
          return;
        }
        if (pointInRect(selection, x, y)) {
          dragRef.current = {
            kind: "move",
            startX: x,
            startY: y,
            orig: selection,
          };
          e.currentTarget.setPointerCapture(e.pointerId);
          return;
        }
      }
      dragRef.current = { kind: "select", startX: x, startY: y };
      setDraft({ x, y, w: 0, h: 0 });
      e.currentTarget.setPointerCapture(e.pointerId);
      return;
    }

    // annotate mode
    // The text tool places its caret on RELEASE (`onPointerUp`), not here: the
    // editor mounts focused, and mounting it during the press races the
    // mousedown default action, which retargets focus to whatever now sits
    // under the pointer — the box blurred shut the instant it appeared.
    if (tool === "text") return;
    dragRef.current = {
      kind: "annot",
      startX: x,
      startY: y,
      annotStart: { x, y },
    };
    e.currentTarget.setPointerCapture(e.pointerId);
  };

  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag) return;
    const rect = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;

    if (drag.kind === "select") {
      setDraft(normalizeRect(drag.startX, drag.startY, x, y));
      return;
    }
    if (drag.kind === "move" && drag.orig) {
      const dx = x - drag.startX;
      const dy = y - drag.startY;
      setSelection({
        ...drag.orig,
        x: drag.orig.x + dx,
        y: drag.orig.y + dy,
      });
      return;
    }
    if (drag.kind === "resize" && drag.orig && drag.handle) {
      setSelection(resizeByHandle(drag.orig, drag.handle, x, y));
      return;
    }
    if (drag.kind === "annot" && drag.annotStart) {
      setAnnotPreview({
        x1: drag.annotStart.x,
        y1: drag.annotStart.y,
        x2: x,
        y2: y,
      });
    }
  };

  const onPointerUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    dragRef.current = null;

    const rect = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;

    if (!drag) {
      // A click with the text tool (no drag was started on the press) drops a
      // fresh editor here. A click elsewhere also MOVES an empty one, because
      // this line runs after its blur closed the previous, empty editor.
      if (tool === "text" && mode === "annotate" && e.button === 0) {
        setTextDraft({ x, y, value: "" });
      }
      return;
    }

    if (drag.kind === "select") {
      const sel = normalizeRect(drag.startX, drag.startY, x, y);
      setDraft(null);
      if (sel.w >= MIN_SEL && sel.h >= MIN_SEL) {
        setSelection(sel);
        setDefaultFull(false);
        setMode("annotate");
      } else if (drag.restoreFullOnAbort && frame) {
        // Click / tiny drag — keep the WeChat full-screen default frame.
        setSelection({ x: 0, y: 0, w: frame.width, h: frame.height });
        setDefaultFull(true);
      }
      return;
    }
    if (drag.kind === "annot" && drag.annotStart && mode === "annotate") {
      setAnnotPreview(null);
      if (tool === "rect") {
        const r = normalizeRect(drag.annotStart.x, drag.annotStart.y, x, y);
        if (r.w >= 2 && r.h >= 2) {
          pushAnnotation({
            kind: "rect",
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
            color,
            stroke,
          });
        }
      } else if (tool === "arrow") {
        if (Math.hypot(x - drag.annotStart.x, y - drag.annotStart.y) >= 4) {
          pushAnnotation({
            kind: "arrow",
            x1: drag.annotStart.x,
            y1: drag.annotStart.y,
            x2: x,
            y2: y,
            color,
            stroke,
          });
        }
      }
    }
  };

  const onDoubleClick = () => {
    if (mode === "annotate") void confirm();
  };

  const commitText = () => {
    if (!textDraft) return;
    const text = textDraft.value.trim();
    if (text) {
      const fontSize = Math.max(14, stroke * 5);
      const ann: TextAnnotation = {
        kind: "text",
        x: textDraft.x,
        y: textDraft.y,
        text,
        color,
        fontSize,
      };
      pushAnnotation(ann);
    }
    setTextDraft(null);
  };

  const liveSelection = draft && mode === "region" ? draft : selection;

  const dimPath = useMemo(() => {
    if (!frame) return null;
    const W = frame.width;
    const H = frame.height;
    if (!liveSelection) {
      return `M0 0H${W}V${H}H0Z`;
    }
    const { x, y, w, h } = liveSelection;
    // Outer rect clockwise, hole counter-clockwise (evenodd).
    return `M0 0H${W}V${H}H0Z M${x} ${y}V${y + h}H${x + w}V${y}Z`;
  }, [frame, liveSelection]);

  if (mode === "loading") {
    // The dim sheet is the whole window, so a click anywhere is the "get this
    // off my screen" gesture — the loading state used to offer nothing but an
    // Escape key it had no focus to receive.
    return (
      <div
        style={{ ...fullscreenCenter, cursor: "default" }}
        onClick={cancel}
        onContextMenu={(e) => {
          e.preventDefault();
          cancel();
        }}
      >
        <span style={{ color: "#fff", fontSize: 13 }}>Capturing…</span>
      </div>
    );
  }

  if (mode === "error" || !frame) {
    return (
      <div style={fullscreenCenter} onClick={cancel} onContextMenu={(e) => e.preventDefault()}>
        <div style={{ color: "#fff", fontSize: 13, textAlign: "center", maxWidth: 360 }}>
          <div style={{ marginBottom: 8 }}>{error ?? "Screenshot failed"}</div>
          <button type="button" onClick={cancel} className="acw-btn acw-btn--primary">
            Close
          </button>
        </div>
      </div>
    );
  }

  return (
    <div
      style={{
        position: "fixed",
        inset: 0,
        width: frame.width,
        height: frame.height,
        overflow: "hidden",
        cursor: mode === "annotate" && tool === "text" ? "text" : "crosshair",
      }}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onDoubleClick={onDoubleClick}
      onContextMenu={(e) => {
        e.preventDefault();
        cancel();
      }}
    >
      {/* Monitor bitmaps */}
      {frame.monitors.map((m) => (
        <img
          key={m.path}
          src={frameSrcs[m.path] || convertFileSrc(m.path)}
          alt=""
          draggable={false}
          style={{
            position: "absolute",
            left: m.x,
            top: m.y,
            width: m.width,
            height: m.height,
            pointerEvents: "none",
            userSelect: "none",
          }}
        />
      ))}

      {/* Dim overlay with selection hole */}
      <svg
        width={frame.width}
        height={frame.height}
        style={{ position: "absolute", inset: 0, pointerEvents: "none" }}
      >
        {dimPath && (
          <path d={dimPath} fill="rgba(0,0,0,0.45)" fillRule="evenodd" />
        )}
        {liveSelection && (
          <rect
            x={liveSelection.x}
            y={liveSelection.y}
            width={liveSelection.w}
            height={liveSelection.h}
            fill="none"
            stroke={accentColor}
            strokeWidth={2}
          />
        )}
        {annotations.map((ann, i) => (
          <AnnotationSvg key={i} ann={ann} />
        ))}
        {annotPreview && mode === "annotate" && tool === "rect" && (
          <rect
            x={Math.min(annotPreview.x1, annotPreview.x2)}
            y={Math.min(annotPreview.y1, annotPreview.y2)}
            width={Math.abs(annotPreview.x2 - annotPreview.x1)}
            height={Math.abs(annotPreview.y2 - annotPreview.y1)}
            fill="none"
            stroke={color}
            strokeWidth={stroke}
          />
        )}
        {annotPreview && mode === "annotate" && tool === "arrow" && (
          <line
            x1={annotPreview.x1}
            y1={annotPreview.y1}
            x2={annotPreview.x2}
            y2={annotPreview.y2}
            stroke={color}
            strokeWidth={stroke}
          />
        )}
      </svg>

      {/* Resize handles in region mode (also briefly before annotate) */}
      {selection && mode === "region" && <Handles sel={selection} accent={accentColor} />}

      {/* Size badge — skip for the default full-screen frame (noise). */}
      {liveSelection && liveSelection.w >= MIN_SEL && !defaultFull && (
        <div
          style={{
            position: "absolute",
            left: liveSelection.x,
            top: Math.max(0, liveSelection.y - 22),
            background: "rgba(0,0,0,0.7)",
            color: "#fff",
            fontSize: 11,
            padding: "2px 6px",
            borderRadius: 3,
            pointerEvents: "none",
            fontFamily: "system-ui, sans-serif",
          }}
        >
          {Math.round(liveSelection.w)} × {Math.round(liveSelection.h)}
        </div>
      )}

      {/* Toolbar — visible as soon as a selection exists (incl. default full). */}
      {(mode === "annotate" || mode === "busy" || (mode === "region" && selection)) &&
        selection && (
        <Toolbar
          selection={selection}
          tool={tool}
          color={color}
          stroke={stroke}
          busy={mode === "busy"}
          error={confirmError}
          onTool={(t) => {
            setTool(t);
            setDefaultFull(false);
            setMode("annotate");
          }}
          onColor={setColor}
          onStroke={setStroke}
          onUndo={undo}
          onConfirm={() => void confirm()}
          onCancel={cancel}
        />
      )}

      {/* Inline text editor — chrome loud enough to find on a dimmed capture. */}
      {textDraft && (
        <input
          ref={textInputRef}
          placeholder="Text"
          spellCheck={false}
          value={textDraft.value}
          onChange={(e) => setTextDraft({ ...textDraft, value: e.target.value })}
          onBlur={commitText}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              commitText();
            } else if (e.key === "Escape") {
              e.preventDefault();
              setTextDraft(null);
            }
          }}
          style={{
            position: "absolute",
            left: textDraft.x,
            top: textDraft.y,
            minWidth: 160,
            background: "rgba(0,0,0,0.72)",
            color,
            caretColor: color,
            border: `1px solid ${color}`,
            borderRadius: 4,
            outline: `2px solid rgba(255,255,255,0.35)`,
            fontSize: Math.max(14, stroke * 5),
            padding: "4px 6px",
            fontFamily: "system-ui, sans-serif",
            // Above the toolbar (z-index 10) so a caret dropped near it is
            // never hidden under the banner.
            zIndex: 11,
          }}
        />
      )}

      {mode === "busy" && (
        <div style={{ ...fullscreenCenter, background: "rgba(0,0,0,0.25)", pointerEvents: "none" }}>
          <span style={{ color: "#fff", fontSize: 13 }}>Saving…</span>
        </div>
      )}
    </div>
  );
}

function AnnotationSvg({ ann }: { ann: Annotation }) {
  if (ann.kind === "rect") {
    return (
      <rect
        x={ann.x}
        y={ann.y}
        width={ann.w}
        height={ann.h}
        fill="none"
        stroke={ann.color}
        strokeWidth={ann.stroke}
      />
    );
  }
  if (ann.kind === "arrow") {
    const dx = ann.x2 - ann.x1;
    const dy = ann.y2 - ann.y1;
    const angle = Math.atan2(dy, dx);
    const head = Math.max(10, ann.stroke * 3.5);
    // The shaft stops INSIDE the head, not at the tip: stroked to the tip with
    // a round cap, its half-stroke nose pokes past the apex and rounds the
    // point off. Half the head back, the cap fits inside the triangle
    // (head/2 * sin(π/7) = 0.76 * stroke > the 0.5 * stroke cap radius).
    const shaftEnd = head / 2;
    const sx = ann.x2 - shaftEnd * Math.cos(angle);
    const sy = ann.y2 - shaftEnd * Math.sin(angle);
    const hx1 = ann.x2 - head * Math.cos(angle - Math.PI / 7);
    const hy1 = ann.y2 - head * Math.sin(angle - Math.PI / 7);
    const hx2 = ann.x2 - head * Math.cos(angle + Math.PI / 7);
    const hy2 = ann.y2 - head * Math.sin(angle + Math.PI / 7);
    return (
      <g>
        <line
          x1={ann.x1}
          y1={ann.y1}
          x2={sx}
          y2={sy}
          stroke={ann.color}
          strokeWidth={ann.stroke}
          strokeLinecap="round"
        />
        <polygon
          points={`${ann.x2},${ann.y2} ${hx1},${hy1} ${hx2},${hy2}`}
          fill={ann.color}
        />
      </g>
    );
  }
  return (
    <text
      x={ann.x}
      y={ann.y}
      fill={ann.color}
      fontSize={ann.fontSize}
      fontFamily="system-ui, sans-serif"
      dominantBaseline="hanging"
    >
      {ann.text}
    </text>
  );
}

function Handles({ sel, accent }: { sel: SelectionRect; accent: string }) {
  const pts: Array<[number, number, string]> = [
    [sel.x, sel.y, "nw"],
    [sel.x + sel.w / 2, sel.y, "n"],
    [sel.x + sel.w, sel.y, "ne"],
    [sel.x + sel.w, sel.y + sel.h / 2, "e"],
    [sel.x + sel.w, sel.y + sel.h, "se"],
    [sel.x + sel.w / 2, sel.y + sel.h, "s"],
    [sel.x, sel.y + sel.h, "sw"],
    [sel.x, sel.y + sel.h / 2, "w"],
  ];
  return (
    <>
      {pts.map(([x, y, k]) => (
        <div
          key={k}
          data-handle={k}
          style={{
            position: "absolute",
            left: x - 4,
            top: y - 4,
            width: 8,
            height: 8,
            background: accent,
            border: "1px solid rgba(0,0,0,0.45)",
            boxSizing: "border-box",
            pointerEvents: "none",
          }}
        />
      ))}
    </>
  );
}

function Toolbar({
  selection,
  tool,
  color,
  stroke,
  busy,
  error,
  onTool,
  onColor,
  onStroke,
  onUndo,
  onConfirm,
  onCancel,
}: {
  selection: SelectionRect;
  tool: AnnotTool;
  color: string;
  stroke: number;
  busy: boolean;
  error: string | null;
  onTool: (t: AnnotTool) => void;
  onColor: (c: string) => void;
  onStroke: (s: number) => void;
  onUndo: () => void;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  // The banner is content-wide (one row) and clamped by its MEASURED size: a
  // fixed max-width cap either forced a wrap or let the bar run off the right
  // edge. The measurement settles in one extra render after mount; until then
  // `0` simply leaves the bar at the selection's x.
  const boxRef = useRef<HTMLDivElement | null>(null);
  const [box, setBox] = useState({ width: 0, height: 0 });
  // deps-less-ok: measures the banner so the anchor can clamp by its real size;
  // the size follows any content change (error text, tool state), and `setBox`
  // is equality-guarded, so this settles after one extra render.
  useLayoutEffect(() => {
    const el = boxRef.current;
    if (!el) return;
    const { width, height } = el.getBoundingClientRect();
    setBox((prev) => (prev.width === width && prev.height === height ? prev : { width, height }));
  });
  const viewport = { width: window.innerWidth, height: window.innerHeight };
  const anchor = toolbarAnchor(selection, box, viewport);

  // Dragging: the bar follows the pointer from wherever it was dropped, so it
  // can be moved off the region about to be annotated. Only the bar's own
  // surface starts a drag — a press on a button stays a click.
  const dragRef = useRef<{ px: number; py: number; left: number; top: number } | null>(null);
  const [dragPos, setDragPos] = useState<{ left: number; top: number } | null>(null);
  const [dragging, setDragging] = useState(false);
  const { left, top } = dragPos ? clampToolbar(dragPos, box, viewport) : anchor;

  const startDrag = (e: ReactPointerEvent<HTMLDivElement>) => {
    e.stopPropagation();
    if ((e.target as HTMLElement).closest("button")) return;
    dragRef.current = { px: e.clientX, py: e.clientY, left, top };
    setDragging(true);
    e.currentTarget.setPointerCapture(e.pointerId);
  };
  const moveDrag = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = dragRef.current;
    if (!d) return;
    setDragPos({ left: d.left + (e.clientX - d.px), top: d.top + (e.clientY - d.py) });
  };
  const endDrag = () => {
    dragRef.current = null;
    setDragging(false);
  };

  return (
    <div
      ref={boxRef}
      role="toolbar"
      aria-label="Annotation tools — drag to move"
      onPointerDown={startDrag}
      onPointerMove={moveDrag}
      onPointerUp={endDrag}
      onPointerCancel={endDrag}
      style={{
        position: "absolute",
        left,
        top,
        display: "flex",
        flexDirection: "column",
        gap: 6,
        padding: 8,
        background: "rgba(28,28,30,0.92)",
        borderRadius: 14,
        border: "1px solid rgba(255,255,255,0.12)",
        boxShadow: "0 4px 16px rgba(0,0,0,0.35)",
        fontFamily: "system-ui, sans-serif",
        zIndex: 10,
        pointerEvents: "auto",
        // Safety net only: the row wraps if the viewport is narrower than the
        // bar's content, instead of spilling buttons outside the dark panel.
        maxWidth: "calc(100vw - 16px)",
        cursor: dragging ? "grabbing" : "grab",
        userSelect: "none",
        touchAction: "none",
      }}
    >
      {error && (
        <div
          style={{
            color: "#ff8f8f",
            fontSize: 11,
            lineHeight: 1.35,
            padding: "2px 2px 4px",
            wordBreak: "break-word",
          }}
        >
          {error}
        </div>
      )}
      <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
      {(["rect", "arrow", "text"] as AnnotTool[]).map((t) => (
        <button
          key={t}
          type="button"
          disabled={busy}
          onClick={() => onTool(t)}
          title={t}
          aria-pressed={tool === t}
          className="acw-btn acw-btn--icon"
        >
          {t === "rect" ? "▭" : t === "arrow" ? "→" : "A"}
        </button>
      ))}
      <Sep />
      {COLOR_PRESETS.map((c) => (
        <button
          key={c}
          type="button"
          disabled={busy}
          onClick={() => onColor(c)}
          aria-label={c}
          aria-pressed={color === c}
          className="acw-btn acw-btn--swatch"
        >
          {/* Ring in the swatch's own color, offset from the panel the way
              `AccentSwatches` marks the active accent — drawn on the disc, not
              on the 32px target, so a selected disc keeps a margin. */}
          <span
            className="acw-swatch-disc"
            style={{
              background: c,
              boxShadow:
                color === c
                  ? `0 0 0 2px rgba(28,28,30,0.92), 0 0 0 4px ${c}`
                  : "inset 0 0 0 1px rgba(255,255,255,0.35)",
            }}
          />
        </button>
      ))}
      <Sep />
      {STROKE_PRESETS.map((s) => (
        <button
          key={s}
          type="button"
          disabled={busy}
          onClick={() => onStroke(s)}
          aria-pressed={stroke === s}
          className="acw-btn"
          style={{ padding: "0 10px" }}
        >
          {s}px
        </button>
      ))}
      <Sep />
      {/* Icon-only, the way the WeChat capture bar ends: undo, a red ✕, a
          green ✓ — glyphs, so no label is translated or truncated. The
          accessible name lives on `aria-label`; `title` is the hover hint. */}
      <button
        type="button"
        disabled={busy}
        onClick={onUndo}
        aria-label="Undo"
        title="Undo"
        className="acw-btn acw-btn--icon"
      >
        <Undo2 size={18} strokeWidth={1.75} aria-hidden="true" />
      </button>
      <button
        type="button"
        disabled={busy}
        onClick={onCancel}
        aria-label="Cancel"
        title="Cancel"
        className="acw-btn acw-btn--icon acw-btn--danger"
      >
        <X size={18} strokeWidth={1.75} aria-hidden="true" />
      </button>
      <button
        type="button"
        disabled={busy}
        onClick={onConfirm}
        aria-label="Done"
        title="Done"
        className="acw-btn acw-btn--icon acw-btn--ok"
      >
        <Check size={18} strokeWidth={2} aria-hidden="true" />
      </button>
      </div>
    </div>
  );
}

function Sep() {
  return (
    <div
      style={{
        width: 1,
        height: 20,
        background: "rgba(255,255,255,0.15)",
        margin: "0 4px",
      }}
    />
  );
}

function pointInRect(r: SelectionRect, x: number, y: number): boolean {
  return x >= r.x && y >= r.y && x <= r.x + r.w && y <= r.y + r.h;
}

function hitHandle(sel: SelectionRect, x: number, y: number): string | null {
  const hits: Array<[string, number, number]> = [
    ["nw", sel.x, sel.y],
    ["n", sel.x + sel.w / 2, sel.y],
    ["ne", sel.x + sel.w, sel.y],
    ["e", sel.x + sel.w, sel.y + sel.h / 2],
    ["se", sel.x + sel.w, sel.y + sel.h],
    ["s", sel.x + sel.w / 2, sel.y + sel.h],
    ["sw", sel.x, sel.y + sel.h],
    ["w", sel.x, sel.y + sel.h / 2],
  ];
  const pad = 8;
  for (const [name, hx, hy] of hits) {
    if (Math.abs(x - hx) <= pad && Math.abs(y - hy) <= pad) return name;
  }
  return null;
}

function resizeByHandle(
  orig: SelectionRect,
  handle: string,
  x: number,
  y: number,
): SelectionRect {
  let { x: l, y: t, w, h } = orig;
  let r = l + w;
  let b = t + h;
  if (handle.includes("n")) t = y;
  if (handle.includes("s")) b = y;
  if (handle.includes("w")) l = x;
  if (handle.includes("e")) r = x;
  return normalizeRect(l, t, r, b);
}

const fullscreenCenter: CSSProperties = {
  position: "fixed",
  inset: 0,
  display: "flex",
  alignItems: "center",
  justifyContent: "center",
  background: "rgba(0,0,0,0.45)",
  fontFamily: "system-ui, sans-serif",
};


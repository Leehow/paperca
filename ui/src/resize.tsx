// Drag handles that set the widths of the side panes: the left sidebar, the detail panel on
// the library tab and the assistant side panel. Widths are CSS variables on the shell and are
// remembered with the window state (uistate.ts).

import { useCallback, useState, type CSSProperties } from "react";
import { uiGet, uiSet } from "./uistate";

export type Pane = "sidebar" | "side" | "agent";

/** Window event while a handle is dragged (`detail`: true at start, false at the end). The
 * built-in browser's native pages hide meanwhile, or they would swallow the pointer. */
export const RESIZING = "paperca-resizing";

const LIMITS: Record<Pane, { min: number; max: number; initial: number }> = {
  sidebar: { min: 180, max: 420, initial: 236 },
  side: { min: 240, max: 640, initial: 340 },
  agent: { min: 320, max: 760, initial: 400 },
};
const KEY = "paneWidths";

const clamp = (p: Pane, w: number) => Math.round(Math.min(LIMITS[p].max, Math.max(LIMITS[p].min, w)));

function load(): Record<Pane, number> {
  const out = { sidebar: LIMITS.sidebar.initial, side: LIMITS.side.initial, agent: LIMITS.agent.initial };
  try {
    const saved = uiGet<Partial<Record<Pane, number>>>(KEY) ?? {};
    for (const p of Object.keys(out) as Pane[]) if (typeof saved[p] === "number") out[p] = clamp(p, saved[p]!);
  } catch {
    /* defaults */
  }
  return out;
}

/** The widths as CSS variables for the shell, and a setter for the handles. */
export function usePaneWidths() {
  const [w, setW] = useState(load);
  const set = useCallback((p: Pane, px: number) => {
    setW((cur) => {
      const next = { ...cur, [p]: clamp(p, px) };
      uiSet(KEY, next);
      return next;
    });
  }, []);
  const style = { "--sidebar-w": `${w.sidebar}px`, "--side-w": `${w.side}px`, "--agent-w": `${w.agent}px` } as CSSProperties;
  return { widths: w, set, style };
}

/**
 * A handle on a pane's edge. `edge: "right"` grows the pane when dragged right (the left
 * sidebar); `"left"` grows it when dragged left (panes on the right). Double-click resets.
 */
export function Resizer(props: { pane: Pane; edge: "left" | "right"; width: number; onWidth: (p: Pane, px: number) => void }) {
  const { pane, edge, width, onWidth } = props;
  const sign = edge === "right" ? 1 : -1;
  return (
    <div
      className={`resizer resizer-${edge}`}
      role="separator"
      aria-orientation="vertical"
      aria-label="拖动调整宽度，双击恢复"
      aria-valuenow={width}
      aria-valuemin={LIMITS[pane].min}
      aria-valuemax={LIMITS[pane].max}
      tabIndex={0}
      onDoubleClick={() => onWidth(pane, LIMITS[pane].initial)}
      onKeyDown={(e) => {
        if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
          e.preventDefault();
          onWidth(pane, width + (e.key === "ArrowRight" ? 16 : -16) * sign);
        }
      }}
      onPointerDown={(e) => {
        e.preventDefault();
        const el = e.currentTarget;
        el.setPointerCapture(e.pointerId);
        const x0 = e.clientX;
        const w0 = width;
        document.body.classList.add("resizing");
        window.dispatchEvent(new CustomEvent(RESIZING, { detail: true }));
        const move = (ev: PointerEvent) => onWidth(pane, w0 + (ev.clientX - x0) * sign);
        const up = () => {
          document.body.classList.remove("resizing");
          window.dispatchEvent(new CustomEvent(RESIZING, { detail: false }));
          el.removeEventListener("pointermove", move);
          el.removeEventListener("pointerup", up);
          el.removeEventListener("pointercancel", up);
        };
        el.addEventListener("pointermove", move);
        el.addEventListener("pointerup", up);
        el.addEventListener("pointercancel", up);
      }}
    />
  );
}

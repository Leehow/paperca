// The knowledge graph (DESIGN §9.4): research topics and concepts on the left; in the middle a
// paper's neighbourhood (citations within the library and similar papers, two hops) or a
// topic's papers, laid out by a small force simulation. Click a paper to see it in the side
// panel, double-click to read it, 「以此为中心」 to walk the graph. Drag the empty background
// to pan; a mouse wheel or trackpad pinch zooms around the pointer; two-finger scroll pans.
// 「适合窗口」 and a double-click on the background fit the layout back into the pane.

import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { api, errText, type Concept, type Subgraph, type Topic, type WorkSummary } from "./api";
import { authorLine, count } from "./format";
import { openWork } from "./works";

export type GraphFocus =
  | { kind: "topic"; id: number }
  | { kind: "concept"; id: number; name: string }
  | { kind: "work"; id: number };

/** Muted hues that sit with the app's teal ink; topics cycle through them. */
const HUES = [178, 28, 212, 340, 96, 262, 48, 300, 132, 8];
export const topicColor = (topicId: number | null) =>
  topicId === null ? "var(--ink-faint)" : `hsl(${HUES[topicId % HUES.length]} 42% 46%)`;

type P = { x: number; y: number; vx: number; vy: number };

/** Positions in the unit square (0..1 both ways). Deterministic: starts from the ids, a fixed
 * number of steps. */
function layout(sub: Subgraph, centre: number | null): Map<number, { x: number; y: number }> {
  const ids = sub.nodes.map((n) => n.work.id);
  const idx = new Map(ids.map((id, i) => [id, i]));
  const p: P[] = ids.map((id, i) => {
    const a = (id * 2.399963) % (2 * Math.PI);
    const r = 0.25 + ((id * 7919) % 100) / 200 + (i % 3) * 0.05;
    return { x: Math.cos(a) * r, y: Math.sin(a) * r, vx: 0, vy: 0 };
  });
  const springs: [number, number, number][] = [];
  for (const e of sub.edges) {
    const a = idx.get(e.src);
    const b = idx.get(e.dst);
    if (a !== undefined && b !== undefined) springs.push([a, b, e.kind === "cites" ? 0.18 : 0.26]);
  }
  const n = p.length;
  const rep = 0.012 / Math.max(1, Math.sqrt(n / 20));
  const ci = centre === null ? -1 : idx.get(centre) ?? -1;
  for (let step = 0; step < 360; step++) {
    const cool = 1 - step / 400;
    for (let i = 0; i < n; i++) {
      for (let j = i + 1; j < n; j++) {
        let dx = p[i].x - p[j].x;
        let dy = p[i].y - p[j].y;
        let d2 = dx * dx + dy * dy;
        if (d2 < 1e-6) {
          dx = 0.01 * (i - j);
          dy = 0.01;
          d2 = 1e-4;
        }
        const f = rep / d2;
        p[i].vx += dx * f;
        p[i].vy += dy * f;
        p[j].vx -= dx * f;
        p[j].vy -= dy * f;
      }
    }
    for (const [a, b, len] of springs) {
      const dx = p[b].x - p[a].x;
      const dy = p[b].y - p[a].y;
      const d = Math.sqrt(dx * dx + dy * dy) || 1e-3;
      const f = (d - len) * 0.06;
      p[a].vx += (dx / d) * f;
      p[a].vy += (dy / d) * f;
      p[b].vx -= (dx / d) * f;
      p[b].vy -= (dy / d) * f;
    }
    for (let i = 0; i < n; i++) {
      p[i].vx -= p[i].x * 0.012;
      p[i].vy -= p[i].y * 0.012;
      p[i].x += Math.max(-0.05, Math.min(0.05, p[i].vx)) * cool;
      p[i].y += Math.max(-0.05, Math.min(0.05, p[i].vy)) * cool;
      p[i].vx *= 0.6;
      p[i].vy *= 0.6;
    }
    if (ci >= 0) {
      p[ci].x = 0;
      p[ci].y = 0;
    }
  }
  const xs = p.map((q) => q.x);
  const ys = p.map((q) => q.y);
  const [x0, x1, y0, y1] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
  const out = new Map<number, { x: number; y: number }>();
  ids.forEach((id, i) => {
    out.set(id, { x: (p[i].x - x0) / Math.max(1e-3, x1 - x0), y: (p[i].y - y0) / Math.max(1e-3, y1 - y0) });
  });
  return out;
}

/** The pixel size of an element, kept current. */
function useSize<T extends HTMLElement>() {
  const ref = useRef<T>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(([e]) => setSize({ w: e.contentRect.width, h: e.contentRect.height }));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, size] as const;
}

const short = (t: string, n: number) => (t.length > n ? t.slice(0, n - 1) + "…" : t);

type Cam = { x: number; y: number; k: number };
type Pt = { x: number; y: number };

const MIN_K = 0.2;
const MAX_K = 4;
const ZOOM_STEP = 1.25;
const IDENT: Cam = { x: 0, y: 0, k: 1 };
/** How long a gesture pauses before the camera is committed and the picture redrawn. */
const COMMIT_MS = 140;

const clampK = (k: number) => Math.min(MAX_K, Math.max(MIN_K, k));

/** Zoom keeping the world point under the pixel (px, py) fixed there. */
function zoomAt(cam: Cam, px: number, py: number, nextK: number): Cam {
  const k = clampK(nextK);
  if (Math.abs(k - cam.k) < 1e-4) return cam;
  const ratio = k / cam.k;
  return { k, x: px - (px - cam.x) * ratio, y: py - (py - cam.y) * ratio };
}

type WheelLegacy = WheelEvent & { wheelDeltaX?: number; wheelDeltaY?: number };

/** Pinch (ctrl/⌘ + wheel, which is how Chrome and Firefox report a trackpad pinch)
 * and a notched mouse wheel zoom. A two-finger slide does not: it is a run of pixel
 * deltas, often sideways. Firefox uses line units for the mouse and pixels for the pad. */
function wheelZooms(e: WheelEvent): boolean {
  if (e.ctrlKey || e.metaKey) return true;
  if (e.deltaMode !== WheelEvent.DOM_DELTA_PIXEL) return true;
  const w = e as WheelLegacy;
  const wx = w.wheelDeltaX ?? 0;
  const wy = w.wheelDeltaY ?? 0;
  if (wx !== 0 || wy === 0 || Math.abs(wy) % 120 !== 0) return false;
  return Math.abs(e.deltaX) < 0.5;
}

/** Multiplicative zoom for one wheel event. A notch is a fixed step; a pinch is a
 * small exponential of deltaY, same shape as the PDF reader. */
function wheelZoomFactor(e: WheelEvent): number {
  const w = e as WheelLegacy;
  const wy = w.wheelDeltaY;
  const notch = !e.ctrlKey && !e.metaKey && e.deltaMode === WheelEvent.DOM_DELTA_PIXEL && wy !== undefined && wy !== 0 && Math.abs(wy) % 120 === 0 && Math.abs(e.deltaX) < 0.5;
  if (notch) return Math.pow(ZOOM_STEP, wy / 120);
  const unit = e.deltaMode === WheelEvent.DOM_DELTA_LINE ? 0.18 : e.deltaMode === WheelEvent.DOM_DELTA_PAGE ? 0.8 : e.ctrlKey || e.metaKey ? 0.004 : 0.01;
  return Math.exp(-e.deltaY * unit);
}

function wheelPan(e: WheelEvent, el: HTMLElement): Pt {
  if (e.deltaMode === WheelEvent.DOM_DELTA_LINE) return { x: e.deltaX * 16, y: e.deltaY * 16 };
  if (e.deltaMode === WheelEvent.DOM_DELTA_PAGE) return { x: e.deltaX * el.clientWidth, y: e.deltaY * el.clientHeight };
  return { x: e.deltaX, y: e.deltaY };
}

function ForceGraph(props: {
  sub: Subgraph;
  centre: number | null;
  selectedId: number | null;
  onSelect: (id: number) => void;
}) {
  const { sub } = props;
  const unit = useMemo(() => layout(sub, props.centre), [sub, props.centre]);
  const [box, { w: W, h: H }] = useSize<HTMLDivElement>();
  // Unit square -> pixels, with room for labels at the edges; a small graph is not stretched.
  // This is the fitted layout. Once the user pans or zooms, those pixels are frozen so a
  // resize does not slide the picture out from under the camera; 「适合窗口」 thaws them.
  const livePos = useMemo(() => {
    const m = new Map<number, Pt>();
    const padX = Math.min(110, W * 0.15);
    const padY = 34;
    const spread = Math.min(1, 0.35 + sub.nodes.length / 30);
    const cw = (W - 2 * padX) * spread;
    const ch = (H - 2 * padY) * spread;
    for (const [id, q] of unit) m.set(id, { x: W / 2 + (q.x - 0.5) * cw, y: H / 2 + (q.y - 0.5) * ch });
    return m;
  }, [unit, W, H, sub.nodes.length]);
  const liveRef = useRef({ pos: livePos, w: W, h: H });
  liveRef.current = { pos: livePos, w: W, h: H };
  // Bumped when the picture is replaced or fitted, so a wheel frame or pinch already
  // in flight cannot drag the new view back out.
  const gestureEpoch = useRef(0);
  const dropGesture = useRef<() => void>(() => {});
  const [view, setView] = useState<{ cam: Cam; held: Map<number, Pt> | null }>({ cam: IDENT, held: null });
  // While a gesture runs, the drawn picture is moved as a whole by a CSS transform of the svg,
  // which the GPU composites without redrawing anything; `pending` is where the camera is
  // heading. When the gesture ends or pauses, the camera is committed and the picture redrawn
  // sharp at the new scale.
  const svgRef = useRef<SVGSVGElement>(null);
  const pending = useRef<Cam | null>(null);
  const commitTimer = useRef(0);
  const [grabbing, setGrabbing] = useState(false);
  // A new layout (other topic, or a different centre) starts fitted. The camera is not part
  // of that layout, so it must not survive the change.
  const [seenUnit, setSeenUnit] = useState(unit);
  if (seenUnit !== unit) {
    gestureEpoch.current += 1;
    pending.current = null;
    setSeenUnit(unit);
    setGrabbing(false);
    setView({ cam: IDENT, held: null });
  }
  const cam = view.cam;
  const pos = view.held ?? livePos;
  const camRef = useRef(cam);
  camRef.current = cam;
  const applyCam = useCallback((reduce: (cam: Cam) => Cam) => {
    setView((v) => {
      const next = reduce(v.cam);
      if (next === v.cam) return v;
      const snap = liveRef.current;
      return { cam: next, held: v.held ?? (snap.w > 0 && snap.h > 0 ? snap.pos : null) };
    });
  }, []);
  // The svg's transform from the committed camera to the pending one (none when caught up).
  const showPending = useCallback(() => {
    const svg = svgRef.current;
    if (!svg) return;
    const to = pending.current;
    const from = camRef.current;
    if (!to) return void (svg.style.transform = "");
    const sc = to.k / from.k;
    svg.style.transform = `matrix(${sc}, 0, 0, ${sc}, ${to.x - sc * from.x}, ${to.y - sc * from.y})`;
  }, []);
  const commit = useCallback(() => {
    window.clearTimeout(commitTimer.current);
    const to = pending.current;
    if (!to) return;
    pending.current = null;
    applyCam(() => to);
  }, [applyCam]);
  /** Move the camera during a gesture: shown at once on the GPU, committed when it pauses. */
  const preview = useCallback((reduce: (cam: Cam) => Cam) => {
    const from = pending.current ?? camRef.current;
    const to = reduce(from);
    if (to === from) return;
    pending.current = to;
    showPending();
    window.clearTimeout(commitTimer.current);
    commitTimer.current = window.setTimeout(commit, COMMIT_MS);
  }, [commit, showPending]);
  // After each redraw: the committed camera has caught up (or a gesture went on meanwhile).
  useLayoutEffect(showPending, [cam, showPending]);
  useEffect(() => () => window.clearTimeout(commitTimer.current), []);
  const fit = useCallback(() => {
    window.clearTimeout(commitTimer.current);
    pending.current = null;
    gestureEpoch.current += 1;
    dropGesture.current();
    setGrabbing(false);
    setView((v) => (v.held === null && v.cam.x === 0 && v.cam.y === 0 && v.cam.k === 1 ? v : { cam: IDENT, held: null }));
  }, []);
  const zoomBy = useCallback((factor: number) => {
    const el = box.current;
    if (!el) return;
    commit();
    applyCam((c) => zoomAt(c, el.clientWidth / 2, el.clientHeight / 2, c.k * factor));
  }, [applyCam, box, commit]);

  // Pointer, wheel and WebKit gesture listeners have to be non-passive so a pinch does not
  // zoom the whole window, and so a drag can be told apart from a click.
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const point = (clientX: number, clientY: number) => {
      const r = el.getBoundingClientRect();
      return { x: clientX - r.left, y: clientY - r.top };
    };
    const onNode = (target: EventTarget | null) => {
      const t = target as Element | null;
      return !!t?.closest?.(".graph-node, .graph-zoom");
    };

    let drag: { x: number; y: number; cam: Cam; moved: boolean; id: number; epoch: number } | null = null;
    let pinch: { cam: Cam; epoch: number } | null = null;
    // WebKit fires ctrl+wheel for the same pinch as gesture*. Ignore that echo, and a
    // short tail after gestureend, so one pinch does not zoom twice. If gestureend
    // never arrives, the timer lets the wheel work again.
    let gestureQuietUntil = 0;
    let pinchTimer = 0;
    let suppressClick = false;
    let dragged = false;
    let quietTimer = 0;
    let lastWheelAt = 0;
    let lastZoom = false;
    let acc = 1;
    let accX = 0;
    let accY = 0;
    let accZoom = false;
    let accPx = 0;
    let accPy = 0;
    let frame = 0;
    let scheduledEpoch = 0;

    const resetAcc = () => {
      acc = 1;
      accX = 0;
      accY = 0;
      accZoom = false;
    };
    const clearFrame = () => {
      if (frame) cancelAnimationFrame(frame);
      frame = 0;
      resetAcc();
    };
    const releaseDrag = () => {
      if (drag && el.hasPointerCapture(drag.id)) el.releasePointerCapture(drag.id);
      drag = null;
    };
    const endPinch = () => {
      window.clearTimeout(pinchTimer);
      pinch = null;
      gestureQuietUntil = performance.now() + 80;
    };
    const notePinch = () => {
      window.clearTimeout(pinchTimer);
      pinchTimer = window.setTimeout(endPinch, 1000);
    };
    dropGesture.current = () => {
      clearFrame();
      endPinch();
      if (drag?.moved) suppressClick = true;
      releaseDrag();
    };

    const flush = () => {
      frame = 0;
      if (scheduledEpoch !== gestureEpoch.current) {
        resetAcc();
        return;
      }
      if (accZoom) {
        const factor = acc;
        const px = accPx;
        const py = accPy;
        resetAcc();
        if (Math.abs(factor - 1) > 1e-4) preview((c) => zoomAt(c, px, py, c.k * factor));
      } else if (accX !== 0 || accY !== 0) {
        const dx = accX;
        const dy = accY;
        resetAcc();
        preview((c) => ({ ...c, x: c.x - dx, y: c.y - dy }));
      }
    };
    const schedule = () => {
      if (frame) return;
      scheduledEpoch = gestureEpoch.current;
      frame = requestAnimationFrame(flush);
    };
    const armSuppress = () => {
      // Click follows pointerup. dblclick can follow a drag that finished a
      // double-click; that must not open a paper or fit the view.
      suppressClick = true;
      dragged = true;
      window.clearTimeout(quietTimer);
      quietTimer = window.setTimeout(() => {
        dragged = false;
      }, 500);
    };

    const onWheel = (e: WheelEvent) => {
      if (el.clientWidth < 2 || el.clientHeight < 2) return;
      e.preventDefault();
      if (pinch) return;
      if ((e.ctrlKey || e.metaKey) && performance.now() < gestureQuietUntil) return;
      const now = performance.now();
      const burst = now - lastWheelAt < 50;
      lastWheelAt = now;
      const zoom = e.ctrlKey || e.metaKey ? true : burst ? lastZoom : wheelZooms(e);
      lastZoom = zoom;
      const p = point(e.clientX, e.clientY);
      if (zoom) {
        if (!accZoom && (accX !== 0 || accY !== 0)) flush();
        accZoom = true;
        acc *= wheelZoomFactor(e);
        accPx = p.x;
        accPy = p.y;
      } else {
        if (accZoom) flush();
        accZoom = false;
        const d = wheelPan(e, el);
        accX += d.x;
        accY += d.y;
      }
      schedule();
    };

    type GestureEv = Event & { scale: number; clientX: number; clientY: number };
    const onGestureStart = (e: Event) => {
      e.preventDefault();
      clearFrame();
      pinch = { cam: pending.current ?? camRef.current, epoch: gestureEpoch.current };
      gestureQuietUntil = Number.POSITIVE_INFINITY;
      notePinch();
    };
    const onGestureChange = (e: Event) => {
      e.preventDefault();
      notePinch();
      const g = e as GestureEv;
      if (!pinch || pinch.epoch !== gestureEpoch.current || !(g.scale > 0) || !Number.isFinite(g.scale)) return;
      if (el.clientWidth < 2) return;
      const p = point(g.clientX, g.clientY);
      const base = pinch.cam;
      preview(() => zoomAt(base, p.x, p.y, base.k * g.scale));
    };
    const onGestureEnd = (e: Event) => {
      e.preventDefault();
      endPinch();
      commit();
    };

    const onDown = (e: PointerEvent) => {
      if (e.button !== 0) return;
      // The click/dblclick that belongs to a drag is dispatched after pointerup,
      // before the next pointerdown. Clearing here only drops a suppressor whose
      // click never arrived, so the next press on a node still selects and opens.
      suppressClick = false;
      dragged = false;
      window.clearTimeout(quietTimer);
      if (onNode(e.target)) return;
      drag = { x: e.clientX, y: e.clientY, cam: pending.current ?? camRef.current, moved: false, id: e.pointerId, epoch: gestureEpoch.current };
      el.setPointerCapture(e.pointerId);
    };
    const onMove = (e: PointerEvent) => {
      if (!drag || e.pointerId !== drag.id) return;
      if (drag.epoch !== gestureEpoch.current) {
        if (drag.moved) armSuppress();
        releaseDrag();
        return;
      }
      const dx = e.clientX - drag.x;
      const dy = e.clientY - drag.y;
      if (!drag.moved) {
        if (Math.hypot(dx, dy) < 4) return;
        drag.moved = true;
        setGrabbing(true);
      }
      const base = drag.cam;
      preview(() => ({ ...base, x: base.x + dx, y: base.y + dy }));
    };
    const onClick = (c: Event) => {
      if (!suppressClick) return;
      suppressClick = false;
      c.preventDefault();
      c.stopPropagation();
    };
    const onUp = (e: PointerEvent) => {
      if (!drag || e.pointerId !== drag.id) return;
      const moved = drag.moved;
      // Arm before releasing capture: the click is hit-tested after pointerup,
      // and a throw from release must not let that click select a node.
      if (moved) armSuppress();
      releaseDrag();
      setGrabbing(false);
      commit();
    };

    const onDblClick = (e: MouseEvent) => {
      if (dragged) {
        dragged = false;
        e.preventDefault();
        e.stopPropagation();
        return;
      }
      if (onNode(e.target)) return;
      e.preventDefault();
      fit();
    };

    el.addEventListener("wheel", onWheel, { passive: false });
    el.addEventListener("pointerdown", onDown);
    el.addEventListener("pointermove", onMove);
    el.addEventListener("pointerup", onUp);
    el.addEventListener("pointercancel", onUp);
    el.addEventListener("click", onClick, true);
    el.addEventListener("dblclick", onDblClick);
    el.addEventListener("gesturestart", onGestureStart);
    el.addEventListener("gesturechange", onGestureChange);
    el.addEventListener("gestureend", onGestureEnd);
    return () => {
      dropGesture.current = () => {};
      window.clearTimeout(quietTimer);
      window.clearTimeout(pinchTimer);
      clearFrame();
      el.removeEventListener("wheel", onWheel);
      el.removeEventListener("pointerdown", onDown);
      el.removeEventListener("pointermove", onMove);
      el.removeEventListener("pointerup", onUp);
      el.removeEventListener("pointercancel", onUp);
      el.removeEventListener("click", onClick, true);
      el.removeEventListener("dblclick", onDblClick);
      el.removeEventListener("gesturestart", onGestureStart);
      el.removeEventListener("gesturechange", onGestureChange);
      el.removeEventListener("gestureend", onGestureEnd);
    };
  }, [preview, commit, box, fit]);

  const [hover, setHover] = useState<number | null>(null);
  const degree = useMemo(() => {
    const d = new Map<number, number>();
    for (const e of sub.edges) {
      d.set(e.src, (d.get(e.src) ?? 0) + 1);
      d.set(e.dst, (d.get(e.dst) ?? 0) + 1);
    }
    return d;
  }, [sub]);
  const near = useMemo(() => {
    const focus = hover ?? props.selectedId;
    if (focus === null) return null;
    const s = new Set([focus]);
    for (const e of sub.edges) {
      if (e.src === focus) s.add(e.dst);
      if (e.dst === focus) s.add(e.src);
    }
    return s;
  }, [hover, props.selectedId, sub]);
  const showAll = sub.nodes.length <= 10;
  // Big graphs get small nodes; the size still grows a little with the number of links.
  const big = sub.nodes.length > 25;
  const nodeRadius = (id: number, centre: boolean, big: boolean) =>
    big ? (centre ? 8 : 4) + Math.min(4, (degree.get(id) ?? 0) * 0.5) : (centre ? 11 : 7) + Math.min(6, degree.get(id) ?? 0);
  // Screen pixels, expressed in the camera's world (the group is scaled by k).
  const px = (screen: number) => screen / cam.k;
  return (
    <div ref={box} className={grabbing ? "graph-box grabbing" : "graph-box"}>
    {W > 0 && H > 0 && (
    <svg ref={svgRef} className="graph-svg" width={W} height={H} role="img" aria-label="论文关系图">
      <defs>
        <marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth={px(7)} markerHeight={px(7)} markerUnits="userSpaceOnUse" orient="auto-start-reverse">
          <path d="M0 0 L10 5 L0 10 z" className="graph-arrow" />
        </marker>
      </defs>
      <g className="graph-camera" transform={`translate(${cam.x} ${cam.y}) scale(${cam.k})`}>
      {sub.edges.map((e, i) => {
        const a = pos.get(e.src);
        const b = pos.get(e.dst);
        if (!a || !b) return null;
        const dim = near !== null && !(near.has(e.src) && near.has(e.dst));
        // Stop the arrow at the node's rim, plus a couple of screen pixels.
        const dx = b.x - a.x;
        const dy = b.y - a.y;
        const d = Math.sqrt(dx * dx + dy * dy) || 1;
        const rb = nodeRadius(e.dst, e.dst === props.centre, big);
        return (
          <line
            key={i}
            x1={a.x}
            y1={a.y}
            x2={b.x - (dx / d) * (rb + px(2))}
            y2={b.y - (dy / d) * (rb + px(2))}
            className={`graph-edge ${e.kind}${dim ? " dim" : ""}`}
            markerEnd={e.kind === "cites" ? "url(#arrow)" : undefined}
            // The stylesheet dash is in user units and would grow with the camera.
            // non-scaling-stroke does not reliably freeze dash length, so similar
            // edges counter-scale width and dash themselves and opt out of it.
            style={e.kind === "similar" ? { vectorEffect: "none", strokeWidth: px(1.1), strokeDasharray: `${px(4)} ${px(4)}` } : undefined}
          />
        );
      })}
      {sub.nodes.map((n) => {
        const q = pos.get(n.work.id);
        if (!q) return null;
        const id = n.work.id;
        const r = nodeRadius(id, id === props.centre, big);
        const on = id === props.selectedId;
        const dim = near !== null && !near.has(id);
        const label = showAll || id === props.centre || on || id === hover;
        return (
          <g
            key={id}
            className={`graph-node${on ? " on" : ""}${dim ? " dim" : ""}`}
            transform={`translate(${q.x} ${q.y})`}
            onClick={() => props.onSelect(id)}
            onDoubleClick={() => void openWork(id).catch(() => {})}
            onMouseEnter={() => setHover(id)}
            onMouseLeave={() => setHover((h) => (h === id ? null : h))}
          >
            <title>{`${n.work.title}\n${authorLine(n.work)}${n.work.year ? `，${n.work.year}` : ""}`}</title>
            <circle r={r} style={{ fill: topicColor(n.topic_id) }} />
            {id === props.centre && (
              <circle
                r={r + px(4)}
                className="graph-centre"
                style={{ vectorEffect: "none", strokeWidth: px(1.2), strokeDasharray: `${px(2)} ${px(3)}` }}
              />
            )}
            {label && (
              // Counter-scale so the words stay the same size on screen as the camera zooms.
              // The baseline sits a fixed screen gap under the circle.
              <text textAnchor="middle" className="graph-label" transform={`translate(0 ${r + px(15)}) scale(${1 / cam.k})`}>
                {short(n.work.title, 26)}
              </text>
            )}
          </g>
        );
      })}
      </g>
    </svg>
    )}
    <div className="graph-zoom" role="group" aria-label="缩放">
      <button onClick={() => zoomBy(1 / ZOOM_STEP)} disabled={cam.k <= MIN_K} aria-label="缩小" title="缩小">−</button>
      <button onClick={() => zoomBy(ZOOM_STEP)} disabled={cam.k >= MAX_K} aria-label="放大" title="放大">+</button>
      <button className="graph-fit" onClick={fit}>适合窗口</button>
    </div>
    </div>
  );
}

function WorkRows(props: { works: WorkSummary[]; selectedId: number | null; onSelect: (id: number) => void }) {
  return (
    <ul className="graph-list">
      {props.works.map((w) => (
        <li key={w.id} className={w.id === props.selectedId ? "on" : ""}>
          <button className="link" onClick={() => props.onSelect(w.id)} onDoubleClick={() => void openWork(w.id).catch(() => {})}>
            <span className="graph-list-title">{w.title}</span>
            <span className="faint small">{authorLine(w)}{w.year ? `，${w.year}` : ""}</span>
          </button>
        </li>
      ))}
    </ul>
  );
}

export function GraphView(props: {
  focus: GraphFocus | null;
  onFocus: (f: GraphFocus) => void;
  selectedId: number | null;
  onSelect: (id: number | null) => void;
  tick: number;
}) {
  const [tab, setTab] = useState<"topics" | "concepts">("topics");
  const [topics, setTopics] = useState<Topic[] | null>(null);
  const [concepts, setConcepts] = useState<Concept[] | null>(null);
  const [sub, setSub] = useState<Subgraph | null>(null);
  const [works, setWorks] = useState<WorkSummary[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const seq = useRef(0);

  useEffect(() => {
    api.graphTopics().then(setTopics, (e) => setError(errText(e)));
    api.graphConcepts(300).then(setConcepts, () => setConcepts([]));
  }, [props.tick]);

  // Default focus: the largest topic.
  const { focus, onFocus } = props;
  useEffect(() => {
    if (!focus && topics && topics.length > 0) onFocus({ kind: "topic", id: topics[0].id });
  }, [focus, topics, onFocus]);

  useEffect(() => {
    if (!focus) return;
    const s = ++seq.current;
    setError(null);
    setSub(null);
    setWorks(null);
    const fail = (e: unknown) => s === seq.current && setError(errText(e));
    if (focus.kind === "concept") {
      api.conceptWorks(focus.id).then((w) => s === seq.current && setWorks(w), fail);
    } else {
      (focus.kind === "topic" ? api.graphTopic(focus.id) : api.graphNeighborhood(focus.id, 2)).then(
        (g) => s === seq.current && setSub(g),
        fail,
      );
    }
  }, [focus, props.tick]);

  const topic = focus?.kind === "topic" ? topics?.find((t) => t.id === focus.id) : undefined;
  const centreTitle = focus?.kind === "work" ? sub?.nodes.find((n) => n.depth === 0)?.work.title : undefined;
  const shownTopics = useMemo(() => {
    const ids = new Set((sub?.nodes ?? []).map((n) => n.topic_id).filter((x): x is number => x !== null));
    return (topics ?? []).filter((t) => ids.has(t.id));
  }, [sub, topics]);

  return (
    <section className="library graph-view">
      <header className="library-head">
        <div className="library-title">
          <h2>图谱</h2>
          {topics && <span className="faint">{count(topics.length)} 个主题</span>}
        </div>
      </header>
      {topics !== null && topics.length === 0 ? (
        <div className="empty">
          <h2>还没有图谱</h2>
          <p className="muted">扫描时会根据库内引用和语义相似把论文连起来、分成主题，并给每篇写一张论文卡。跑完一次扫描再来看。</p>
        </div>
      ) : (
        <div className="graph-body">
          <nav className="graph-side" aria-label="主题和概念">
            <div className="sort" role="tablist">
              <button role="tab" aria-selected={tab === "topics"} className={tab === "topics" ? "on" : ""} onClick={() => setTab("topics")}>主题</button>
              <button role="tab" aria-selected={tab === "concepts"} className={tab === "concepts" ? "on" : ""} onClick={() => setTab("concepts")}>概念</button>
            </div>
            <ul className="graph-side-list">
              {tab === "topics"
                ? (topics ?? []).map((t) => (
                    <li key={t.id}>
                      <button
                        className={focus?.kind === "topic" && focus.id === t.id ? "on" : ""}
                        onClick={() => onFocus({ kind: "topic", id: t.id })}
                        title={t.description ?? t.name}
                      >
                        <i className="graph-dot" style={{ background: topicColor(t.id) }} />
                        <span className="graph-side-name">{t.name}</span>
                        <span className="faint small tabular">{t.size}</span>
                      </button>
                    </li>
                  ))
                : (concepts ?? []).map((c) => (
                    <li key={c.id}>
                      <button
                        className={focus?.kind === "concept" && focus.id === c.id ? "on" : ""}
                        onClick={() => onFocus({ kind: "concept", id: c.id, name: c.name })}
                      >
                        <span className="graph-side-name">{c.name}</span>
                        <span className="faint small tabular">{c.works}</span>
                      </button>
                    </li>
                  ))}
            </ul>
          </nav>
          <div className="graph-main">
            <div className="graph-caption">
              {focus?.kind === "topic" && topic && (
                <>
                  <strong>{topic.name}</strong>
                  {topic.description && <span className="muted small">{topic.description}</span>}
                </>
              )}
              {focus?.kind === "concept" && (
                <>
                  <strong>概念：{focus.name}</strong>
                  {works && <span className="muted small">{works.length} 篇论文提到它</span>}
                </>
              )}
              {focus?.kind === "work" && (
                <>
                  <strong>以「{centreTitle ? short(centreTitle, 40) : "…"}」为中心</strong>
                  <span className="muted small">库内引用和内容相似，两跳以内</span>
                </>
              )}
              {props.selectedId !== null && !(focus?.kind === "work" && focus.id === props.selectedId) && focus?.kind !== "concept" && (
                <button className="link small" onClick={() => onFocus({ kind: "work", id: props.selectedId! })}>以选中的为中心</button>
              )}
            </div>
            {error ? (
              <div className="empty"><p className="error">{error}</p></div>
            ) : focus?.kind === "concept" ? (
              works ? <WorkRows works={works} selectedId={props.selectedId} onSelect={props.onSelect} /> : <div className="list-pending" />
            ) : sub === null ? (
              <div className="list-pending" />
            ) : sub.nodes.length <= 1 ? (
              <div className="empty">
                <p className="muted">这篇在库里还没有引用或相似的论文。</p>
              </div>
            ) : (
              <>
                <ForceGraph sub={sub} centre={focus?.kind === "work" ? focus.id : null} selectedId={props.selectedId} onSelect={props.onSelect} />
                <p className="graph-legend faint small">
                  <span><svg viewBox="0 0 30 8" aria-hidden><line x1="0" y1="4" x2="30" y2="4" className="graph-edge cites" /></svg>引用</span>
                  <span><svg viewBox="0 0 30 8" aria-hidden><line x1="0" y1="4" x2="30" y2="4" className="graph-edge similar" /></svg>内容相似</span>
                  {shownTopics.slice(0, 6).map((t) => (
                    <span key={t.id}><i className="graph-dot" style={{ background: topicColor(t.id) }} />{t.name}</span>
                  ))}
                  <span>单击看详情，双击打开</span>
                  <span>拖动空白处移动，滚轮或捏合缩放</span>
                </p>
              </>
            )}
          </div>
        </div>
      )}
    </section>
  );
}

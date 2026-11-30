// One PDF rendered with pdf.js: page thumbnails on the left, the continuous page view with
// selectable text on the right. ⌘/Ctrl + wheel, trackpad pinch and the zoom buttons all zoom
// around the middle of the view, so what you were reading stays in place.
// Bytes come from `paper://localhost/<sha256>` (src-tauri/src/paper_protocol.rs); WebView2
// serves custom schemes as `http://<scheme>.localhost/` instead.

import { useEffect, useRef, useState, type RefObject } from "react";
import { createPortal } from "react-dom";
import { loadPdfLib, openPdf, type PdfDoc, type PdfTask } from "./pdf";
import { IS_MAC, OPEN_DEFAULT } from "./format";
import { api, type Translation } from "./api";
import { isRemote, remotePaperBytes } from "./remote";
import { boxText, TranslatePop, regionOf, type Region } from "./Translate";
import { canvasLost, watchCanvasLoss } from "./canvasLoss";

export const paperUrl = (sha: string) => (IS_MAC ? `paper://localhost/${sha}` : `http://paper.localhost/${sha}`);

export type ZoomPreset = "page-width" | "page-fit";
export type PdfTool = "hand" | "text" | "translate";
export type PdfStatus = { page: number; pages: number; scale: number; preset: ZoomPreset | null };
export type PdfControls = {
  zoomBy: (factor: number) => void;
  zoomTo: (z: ZoomPreset | number) => void;
  goto: (page: number) => void;
  /** Plain text of a 1-based page. */
  pageText: (page: number) => Promise<string>;
};

type Load = "checking" | "waiting" | "denied" | "missing" | "broken" | "ready";
type Viewer = InstanceType<Awaited<ReturnType<typeof loadPdfLib>>["viewer"]["PDFViewer"]>;

const MIN_SCALE = 0.25;
const MAX_SCALE = 6;
const clamp = (s: number) => Math.min(MAX_SCALE, Math.max(MIN_SCALE, s));

/**
 * Zoom to `target` keeping the middle of the scroller still. The point under the centre is
 * kept as a fraction of the scrolled content (pdf.js's own `origin` math ignores the margins
 * around a page narrower than the view, so it drifts sideways).
 */
function zoomCentered(viewer: Viewer, box: HTMLElement, target: number) {
  const scale = clamp(target);
  if (Math.abs(scale / viewer.currentScale - 1) < 1e-3) return;
  const fx = (box.scrollLeft + box.clientWidth / 2) / box.scrollWidth;
  const fy = (box.scrollTop + box.clientHeight / 2) / box.scrollHeight;
  viewer.currentScale = scale;
  box.scrollLeft = fx * box.scrollWidth - box.clientWidth / 2;
  box.scrollTop = fy * box.scrollHeight - box.clientHeight / 2;
}

/**
 * Fetch and parse the file. Reading a file in Desktop/Documents/Downloads can block on a
 * macOS access prompt or be refused (403); both get their own message instead of a blank view.
 */
function usePdf(sha: string): { load: Load; doc: PdfDoc | null; error: string | null } {
  const [state, setState] = useState<{ load: Load; doc: PdfDoc | null; error: string | null }>({ load: "checking", doc: null, error: null });
  useEffect(() => {
    let live = true;
    let task: PdfTask | null = null;
    let figuresTimer: ReturnType<typeof setTimeout> | undefined;
    setState({ load: "checking", doc: null, error: null });
    const slow = setTimeout(() => live && setState((s) => (s.load === "checking" ? { ...s, load: "waiting" } : s)), 1500);
    (async () => {
      let bytes: ArrayBuffer;
      if (isRemote) {
        // Over the relay, in pieces; "denied" / "missing" come back as the error text.
        try {
          bytes = await remotePaperBytes(sha);
        } catch (e) {
          if (e === "denied" || e === "missing") return live && setState({ load: e, doc: null, error: null });
          throw e;
        }
      } else {
        const r = await fetch(paperUrl(sha));
        if (!r.ok) return live && setState({ load: r.status === 403 ? "denied" : "missing", doc: null, error: null });
        bytes = await r.arrayBuffer();
      }
      task = await openPdf(bytes);
      if (!live) return void task.destroy();
      const doc = await task.promise;
      if (!live) return;
      setState({ load: "ready", doc, error: null });
      // Reading comes first: the paper's pictures are cut a moment later, on a background thread.
      figuresTimer = setTimeout(() => void api.extractFigures(sha).catch(() => {}), 2000);
    })().catch((e) => live && setState({ load: "broken", doc: null, error: e instanceof Error ? e.message : String(e) }));
    return () => {
      live = false;
      clearTimeout(slow);
      clearTimeout(figuresTimer);
      void task?.destroy();
    };
  }, [sha]);
  return state;
}

export function PdfView(props: {
  sha: string;
  /** Jump request: 1-based page; a new nonce repeats the jump. */
  page: number | null;
  nonce: number;
  thumbs: boolean;
  /** This tab is the one on screen (keyboard zoom only acts on it). */
  active: boolean;
  controls: RefObject<PdfControls | null>;
  onStatus: (s: PdfStatus) => void;
  onLink: (url: string) => void;
  onPrivacy: () => void;
  /** "hand": drag to move around (default); "text": select text; "translate": draw a box to
   *  translate what is in it. */
  tool: PdfTool;
  /** The user pressed in the pages (any tool): the shell folds the sidebar and assistant. */
  onEngage?: () => void;
}) {
  const { load, doc, error } = usePdf(props.sha);
  const scroller = useRef<HTMLDivElement>(null);
  const pagesEl = useRef<HTMLDivElement>(null);
  const viewerRef = useRef<Viewer | null>(null);
  const [status, setStatus] = useState<PdfStatus>({ page: 1, pages: 0, scale: 1, preset: "page-width" });
  const statusCb = useRef(props.onStatus);
  statusCb.current = props.onStatus;
  const linkCb = useRef(props.onLink);
  linkCb.current = props.onLink;
  const wanted = useRef<number | null>(props.page);
  // Fit the width until the user zooms by hand; then keep their scale.
  const fitWidth = useRef(true);
  const tool = useRef(props.tool);
  tool.current = props.tool;
  const engageCb = useRef(props.onEngage);
  engageCb.current = props.onEngage;
  // 框选翻译: the box being drawn, then the one being translated.
  const [drawing, setDrawing] = useState<Region | null>(null);
  // `saved`: a translation kept earlier, opened from its marker by the page edge.
  const [picked, setPicked] = useState<(Region & { text: string; saved?: Translation }) | null>(null);
  const [kept, setKept] = useState<Translation[]>([]);
  useEffect(() => {
    let live = true;
    setKept([]);
    api.listTranslations(props.sha).then((t) => live && setKept(t), () => {});
    return () => {
      live = false;
    };
  }, [props.sha]);

  // Build the viewer once the document is parsed and the container is laid out (a tab opened
  // in the background has no size yet).
  useEffect(() => {
    const box = scroller.current;
    const inner = pagesEl.current;
    if (!doc || !box || !inner) return;
    let live = true;
    let viewer: Viewer | null = null;
    const report = (patch: Partial<PdfStatus>) =>
      setStatus((s) => {
        const next = { ...s, ...patch };
        statusCb.current(next);
        return next;
      });

    const ro = new ResizeObserver(() => {
      if (!box.clientWidth) return;
      if (!viewer) return void start();
      // keep "fit width" fitting when the window, the thumbnails or the chat change the width
      const v = viewer.currentScaleValue;
      if (v === "page-fit") viewer.currentScaleValue = v;
      else if (fitWidth.current || v === "page-width") viewer.currentScaleValue = "page-width";
    });

    const start = async () => {
      const { viewer: V } = await loadPdfLib();
      if (!live || viewer) return;
      const eventBus = new V.EventBus();
      const linkService = new V.PDFLinkService({ eventBus, externalLinkTarget: V.LinkTarget.BLANK });
      viewer = new V.PDFViewer({ container: box, viewer: inner, eventBus, linkService });
      linkService.setViewer(viewer);
      viewerRef.current = viewer;
      eventBus.on("pagesinit", () => {
        if (!viewer) return;
        viewer.currentScaleValue = "page-width";
        if (wanted.current) viewer.currentPageNumber = Math.min(wanted.current, doc.numPages);
        wanted.current = null;
        report({ pages: doc.numPages, page: viewer.currentPageNumber, scale: viewer.currentScale });
      });
      eventBus.on("pagechanging", (e: { pageNumber: number }) => report({ page: e.pageNumber }));
      eventBus.on("scalechanging", (e: { scale: number; presetValue?: string }) =>
        report({ scale: e.scale, preset: e.presetValue === "page-width" || e.presetValue === "page-fit" ? e.presetValue : null }),
      );
      viewer.setDocument(doc);
      linkService.setDocument(doc);
    };
    ro.observe(box);

    // Links to the web open in the browser; the webview never navigates away.
    const onClick = (e: MouseEvent) => {
      const a = (e.target as HTMLElement).closest?.("a[href]") as HTMLAnchorElement | null;
      if (!a) return;
      const url = a.href;
      if (/^(https?|mailto):/i.test(url)) {
        e.preventDefault();
        e.stopPropagation();
        linkCb.current(url);
      }
    };
    box.addEventListener("click", onClick, true);

    // ⌘/Ctrl + wheel. Small trackpad deltas are accumulated so slow pinches still zoom.
    let acc = 1;
    let frame = 0;
    const onWheel = (e: WheelEvent) => {
      if (!(e.ctrlKey || e.metaKey) || !viewer) return;
      e.preventDefault();
      const unit = e.deltaMode === 1 ? 0.06 : e.deltaMode === 2 ? 0.6 : 0.004;
      acc *= Math.exp(-e.deltaY * unit);
      if (!frame) {
        frame = requestAnimationFrame(() => {
          frame = 0;
          if (!viewer || Math.abs(acc - 1) < 0.01) return;
          fitWidth.current = false;
          zoomCentered(viewer, box, viewer.currentScale * acc);
          acc = 1;
        });
      }
    };
    box.addEventListener("wheel", onWheel, { passive: false });

    // WebKit reports a trackpad pinch as gesture events.
    let pinchStart = 1;
    const onGestureStart = (e: Event) => {
      e.preventDefault();
      pinchStart = viewer?.currentScale ?? 1;
    };
    const onGestureChange = (e: Event) => {
      e.preventDefault();
      fitWidth.current = false;
      if (viewer) zoomCentered(viewer, box, pinchStart * (e as Event & { scale: number }).scale);
    };

    // 框选翻译: a box drawn on one page, kept as fractions of that page.
    let boxing: { page: HTMLElement; n: number; x: number; y: number; id: number } | null = null;
    const frac = (page: HTMLElement, e: PointerEvent) => {
      const r = page.getBoundingClientRect();
      const fx = (e.clientX - r.left - page.clientLeft) / page.clientWidth;
      const fy = (e.clientY - r.top - page.clientTop) / page.clientHeight;
      return [Math.min(1, Math.max(0, fx)), Math.min(1, Math.max(0, fy))];
    };
    const regionOf = (b: NonNullable<typeof boxing>, e: PointerEvent): Region => {
      const [fx, fy] = frac(b.page, e);
      return { page: b.n, l: Math.min(b.x, fx), t: Math.min(b.y, fy), r: Math.max(b.x, fx), b: Math.max(b.y, fy) };
    };

    // The hand: drag the pages around (a click without a drag still follows links).
    let drag: { x: number; y: number; left: number; top: number; id: number } | null = null;
    const onDown = (e: PointerEvent) => {
      if (e.button !== 0 || (e.target as HTMLElement).closest(".tr-pop")) return;
      engageCb.current?.();
      if (tool.current === "translate") {
        const page = (e.target as HTMLElement).closest<HTMLElement>(".page[data-page-number]");
        if (!page) return;
        e.preventDefault();
        const [x, y] = frac(page, e);
        boxing = { page, n: Number(page.dataset.pageNumber), x, y, id: e.pointerId };
        box.setPointerCapture(e.pointerId);
        return;
      }
      if (tool.current !== "hand") return;
      // The hand only pans: no text selection starts (and none left from before survives).
      e.preventDefault();
      window.getSelection()?.removeAllRanges();
      if (document.activeElement !== box) box.focus({ preventScroll: true });
      drag = { x: e.clientX, y: e.clientY, left: box.scrollLeft, top: box.scrollTop, id: e.pointerId };
    };
    const onMove = (e: PointerEvent) => {
      if (boxing && e.pointerId === boxing.id) return void setDrawing(regionOf(boxing, e));
      if (!drag || e.pointerId !== drag.id) return;
      const dx = e.clientX - drag.x;
      const dy = e.clientY - drag.y;
      if (!box.classList.contains("grabbing")) {
        if (Math.hypot(dx, dy) < 4) return;
        box.classList.add("grabbing");
        box.setPointerCapture(e.pointerId);
      }
      box.scrollLeft = drag.left - dx;
      box.scrollTop = drag.top - dy;
    };
    const onUp = (e: PointerEvent) => {
      if (boxing && e.pointerId === boxing.id) {
        const b = boxing;
        const g = regionOf(b, e);
        boxing = null;
        setDrawing(null);
        box.addEventListener("click", (c) => c.stopPropagation(), { capture: true, once: true });
        // a click is not a box
        if ((g.r - g.l) * b.page.clientWidth < 8 || (g.b - g.t) * b.page.clientHeight < 8) return;
        setPicked({ ...g, text: boxText(b.page, g) });
        return;
      }
      if (!drag || e.pointerId !== drag.id) return;
      drag = null;
      if (box.classList.contains("grabbing")) {
        box.classList.remove("grabbing");
        // a drag is not a click on whatever was under the pointer
        box.addEventListener("click", (c) => c.stopPropagation(), { capture: true, once: true });
      }
    };
    const onSelect = (e: Event) => {
      if (tool.current === "hand") e.preventDefault();
    };
    box.addEventListener("selectstart", onSelect);
    box.addEventListener("pointerdown", onDown);
    box.addEventListener("pointermove", onMove);
    box.addEventListener("pointerup", onUp);
    box.addEventListener("pointercancel", onUp);
    box.addEventListener("gesturestart", onGestureStart);
    box.addEventListener("gesturechange", onGestureChange);

    return () => {
      live = false;
      ro.disconnect();
      cancelAnimationFrame(frame);
      box.removeEventListener("click", onClick, true);
      box.removeEventListener("wheel", onWheel);
      box.removeEventListener("gesturestart", onGestureStart);
      box.removeEventListener("gesturechange", onGestureChange);
      box.removeEventListener("selectstart", onSelect);
      box.removeEventListener("pointerdown", onDown);
      box.removeEventListener("pointermove", onMove);
      box.removeEventListener("pointerup", onUp);
      box.removeEventListener("pointercancel", onUp);
      viewer?.cleanup();
      viewerRef.current = null;
      inner.replaceChildren();
      setDrawing(null);
      setPicked(null);
    };
  }, [doc]);

  // Jump requests (agent citations, "open at page").
  useEffect(() => {
    const v = viewerRef.current;
    if (!props.page) return;
    if (v && v.pagesCount) v.currentPageNumber = Math.min(props.page, v.pagesCount);
    else wanted.current = props.page;
  }, [props.page, props.nonce]);

  props.controls.current = {
    zoomBy: (f) => {
      const v = viewerRef.current;
      fitWidth.current = false;
      if (v && scroller.current) zoomCentered(v, scroller.current, v.currentScale * f);
    },
    zoomTo: (z) => {
      const v = viewerRef.current;
      if (!v || !scroller.current) return;
      fitWidth.current = z === "page-width";
      if (typeof z === "number") zoomCentered(v, scroller.current, z);
      else v.currentScaleValue = z;
    },
    goto: (n) => {
      const v = viewerRef.current;
      if (v && v.pagesCount) v.currentPageNumber = Math.min(Math.max(1, n), v.pagesCount);
    },
    pageText: async (n) => {
      if (!doc || n < 1 || n > doc.numPages) return "";
      const content = await (await doc.getPage(n)).getTextContent();
      return content.items.map((it) => ("str" in it ? it.str + (it.hasEOL ? "\n" : "") : "")).join("");
    },
  };

  // Every paper tab stays mounted, and each keeps up to ten drawn pages: with ten tabs open
  // that passed WebKit's canvas memory limit and new pages came out blank. A tab in the
  // background gives its page canvases back; coming to the front draws the visible pages again.
  useEffect(() => {
    const v = viewerRef.current;
    if (!v) return;
    if (props.active) {
      v.update();
      return;
    }
    for (let i = 0; i < v.pagesCount; i++) {
      const pv = v.getPageView(i);
      if (pv && pv.renderingState !== 0) pv.reset();
    }
  }, [props.active]);

  // Drawn pages whose pixels WebKit lost (its GPU process was restarted, src/canvasLoss.ts)
  // are drawn again. Only the tab on screen has drawn pages to check.
  useEffect(() => {
    if (!props.active) return;
    return watchCanvasLoss(() => {
      const v = viewerRef.current;
      if (!v) return;
      let lost = 0;
      for (let i = 0; i < v.pagesCount; i++) {
        const pv = v.getPageView(i) as { renderingState: number; canvas?: HTMLCanvasElement | null; reset: () => void } | undefined;
        // 3: RenderingStates.FINISHED
        if (pv && pv.renderingState === 3 && canvasLost(pv.canvas)) {
          pv.reset();
          lost++;
        }
      }
      if (lost) {
        console.info(`pdf: ${lost} page(s) lost their pixels; drawing them again`);
        v.update();
      }
    });
  }, [props.active]);

  // ⌘= / ⌘- / ⌘0 on the tab that is on screen.
  useEffect(() => {
    if (!props.active) return;
    const onKey = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.altKey) return;
      const c = props.controls.current;
      if (!c) return;
      if (e.key === "=" || e.key === "+") c.zoomBy(1.15);
      else if (e.key === "-") c.zoomBy(1 / 1.15);
      else if (e.key === "0") c.zoomTo("page-width");
      else return;
      e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [props.active, props.controls]);

  const message =
    load === "waiting" && isRemote ? (
      <p className="muted reader-msg">正在从 Mac 上读取这个 PDF…</p>
    ) : load === "waiting" ? (
      <div className="reader-msg">
        <p>正在等 macOS 允许读取这个文件夹。</p>
        <p className="muted small">如果屏幕上有「Paperca 想访问…」的系统弹窗，点「允许」后这里会自动打开。</p>
      </div>
    ) : load === "denied" ? (
      <div className="reader-msg">
        <p>macOS 不允许 Paperca 读取这个文件所在的文件夹。</p>
        <p className="muted small">到系统设置的「文件与文件夹」里打开 Paperca 的开关，或者先{OPEN_DEFAULT}。</p>
        {!isRemote && <p className="row"><button onClick={props.onPrivacy}>打开系统设置</button></p>}
      </div>
    ) : load === "missing" ? (
      <p className="muted reader-msg">这个文件已经不在原位置了，重新扫描后再试。</p>
    ) : load === "broken" ? (
      <div className="reader-msg">
        <p>这个 PDF 打不开。</p>
        <p className="muted small">{error ?? "文件可能损坏或加了密码"}，可以试试{OPEN_DEFAULT}。</p>
      </div>
    ) : load === "checking" ? (
      <div className="reader-msg faint" aria-busy>载入中…</div>
    ) : null;

  return (
    <div className={`pdf${props.thumbs && doc ? " with-thumbs" : ""}`}>
      {props.thumbs && doc && <Thumbnails doc={doc} page={status.page} onPick={(n) => props.controls.current?.goto(n)} />}
      <div className="pdf-stage">
        {message}
        <div ref={scroller} className={`pdf-scroll tool-${props.tool}`} hidden={load !== "ready"} tabIndex={-1}>
          <div ref={pagesEl} className="pdfViewer" />
          {scroller.current && pagesEl.current && (drawing || picked || kept.length > 0) &&
            createPortal(
              <>
                {kept.map((t) => {
                  const at = markAt(scroller.current!, regionOf(t));
                  const on = picked?.saved?.id === t.id;
                  return (
                    at && (
                      <button
                        key={t.id}
                        className={`tr-mark${on ? " on" : ""}`}
                        style={at}
                        title={t.text.length > 60 ? `${t.text.slice(0, 60)}…` : t.text}
                        aria-label="查看这段译文"
                        onClick={() => setPicked(on ? null : { ...regionOf(t), text: t.source, saved: t })}
                      >
                        译
                      </button>
                    )
                  );
                })}
                {drawing && <div className="tr-box" style={place(scroller.current, drawing)} />}
                {picked && !drawing && (
                  <>
                    <div className="tr-box" style={place(scroller.current, picked)} />
                    <TranslatePop
                      key={picked.saved ? `saved:${picked.saved.id}` : `${picked.page}:${picked.l}:${picked.t}`}
                      sha={props.sha}
                      region={picked}
                      text={picked.text}
                      saved={picked.saved}
                      at={popAt(scroller.current, picked)}
                      onSaved={(t) => setKept((k) => [...k, t])}
                      onDelete={(id) => {
                        setKept((k) => k.filter((t) => t.id !== id));
                        setPicked(null);
                      }}
                      onClose={() => setPicked(null)}
                    />
                  </>
                )}
              </>,
              scroller.current,
            )}
        </div>
      </div>
    </div>
  );
}

const THUMB_W = 116;

/** How long the pages must stay put before previews are drawn. */
const THUMB_QUIET_MS = 250;
/** A preview render that takes longer is given up and tried again later, this many times. */
const THUMB_TIMEOUT_MS = 8000;
const THUMB_RETRIES = 2;

/** Page previews, rendered as they scroll into view; the current page is marked and kept visible. */
function Thumbnails(props: { doc: PdfDoc; page: number; onPick: (n: number) => void }) {
  const { doc, page } = props;
  const list = useRef<HTMLOListElement>(null);
  const [ratio, setRatio] = useState(1.294); // A4/Letter until page 1 says otherwise

  useEffect(() => {
    let live = true;
    void doc.getPage(1).then((p) => {
      const v = p.getViewport({ scale: 1 });
      if (live) setRatio(v.height / v.width);
    });
    return () => {
      live = false;
    };
  }, [doc]);

  // Previews are drawn one at a time, and only once the pages have stopped moving for a
  // moment: each is a whole-page render, and drawing them while the reader scrolls takes the
  // main thread from the pages being read.
  const settle = useRef<() => void>(() => {});
  useEffect(() => {
    const root = list.current;
    if (!root) return;
    let live = true;
    const done = new WeakSet<Element>();
    const waiting = new Set<HTMLCanvasElement>();
    // Previews drawn so far, and the ones in (or near) view: checked for lost pixels.
    const drawn = new WeakSet<Element>();
    const near = new Set<HTMLCanvasElement>();
    const redrawIfLost = (canvas: HTMLCanvasElement) => {
      if (!drawn.has(canvas) || !canvasLost(canvas)) return false;
      drawn.delete(canvas);
      waiting.add(canvas);
      return true;
    };
    const tries = new WeakMap<Element, number>();
    let drawing = false;
    let quiet: ReturnType<typeof setTimeout> | null = null;
    const next = async () => {
      if (drawing || quiet) return;
      // In page order, a retry after the ones not tried yet.
      const order = (c: Element) => (tries.get(c) ?? 0) * 1e6 + Number((c as HTMLElement).dataset.page);
      const canvas = [...waiting].sort((a, b) => order(a) - order(b))[0];
      if (!canvas) return;
      waiting.delete(canvas);
      drawing = true;
      try {
        await drawThumb(doc, Number(canvas.dataset.page), canvas);
        drawn.add(canvas);
      } catch {
        // Failed or stuck (a render can wait forever on a page the main view is busy
        // with): it must not hold up the rest. Tried again later, a couple of times.
        const n = (tries.get(canvas) ?? 0) + 1;
        tries.set(canvas, n);
        if (n <= THUMB_RETRIES) waiting.add(canvas);
        else done.delete(canvas);
      }
      drawing = false;
      if (live) void next();
    };
    settle.current = () => {
      if (quiet) clearTimeout(quiet);
      quiet = setTimeout(() => {
        quiet = null;
        void next();
      }, THUMB_QUIET_MS);
    };
    const io = new IntersectionObserver(
      (entries) => {
        for (const en of entries) {
          const canvas = en.target as HTMLCanvasElement;
          // Scrolled away before its turn: drawn when it comes back.
          if (!en.isIntersecting) {
            near.delete(canvas);
            if (waiting.delete(canvas)) done.delete(canvas);
          }
          else {
            near.add(canvas);
            if (!done.has(canvas)) {
              done.add(canvas);
              waiting.add(canvas);
            }
            else redrawIfLost(canvas);
          }
        }
        settle.current();
      },
      { root, rootMargin: "300px 0px" },
    );
    root.querySelectorAll("canvas").forEach((c) => io.observe(c));
    const unwatch = watchCanvasLoss(() => {
      let lost = 0;
      for (const c of near) if (redrawIfLost(c)) lost++;
      if (lost) settle.current();
    });
    return () => {
      live = false;
      if (quiet) clearTimeout(quiet);
      settle.current = () => {};
      io.disconnect();
      unwatch();
    };
  }, [doc]);

  useEffect(() => {
    settle.current();
    list.current?.querySelector(`[data-n="${page}"]`)?.scrollIntoView({ block: "nearest" });
  }, [page]);

  return (
    <ol ref={list} className="thumbs" aria-label="页面">
      {Array.from({ length: doc.numPages }, (_, i) => i + 1).map((n) => (
        <li key={n} data-n={n}>
          <button className={n === page ? "on" : ""} aria-current={n === page ? "page" : undefined} onClick={() => props.onPick(n)} title={`第 ${n} 页`}>
            <canvas data-page={n} style={{ width: THUMB_W, height: Math.round(THUMB_W * ratio) }} />
          </button>
          <span>{n}</span>
        </li>
      ))}
    </ol>
  );
}

/** Draw page `n`'s preview; rejects (and cancels the render) after `THUMB_TIMEOUT_MS`. */
async function drawThumb(doc: PdfDoc, n: number, canvas: HTMLCanvasElement) {
  const page = await doc.getPage(n);
  const base = page.getViewport({ scale: 1 });
  const dpr = window.devicePixelRatio || 1;
  const viewport = page.getViewport({ scale: (THUMB_W / base.width) * dpr });
  canvas.width = Math.floor(viewport.width);
  canvas.height = Math.floor(viewport.height);
  canvas.style.height = `${Math.round(viewport.height / dpr)}px`;
  const task = page.render({ canvas, viewport });
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      task.cancel();
      reject(new Error("preview timed out"));
    }, THUMB_TIMEOUT_MS);
  });
  try {
    await Promise.race([task.promise, late]);
  } finally {
    clearTimeout(timer);
  }
}

/** Page `n`'s drawing area in the scroller's content (re-read on every render, so zoom moves it). */
function pageArea(box: HTMLElement, n: number): { x: number; y: number; w: number; h: number } | undefined {
  const page = box.querySelector<HTMLElement>(`.page[data-page-number="${n}"]`);
  if (!page || !page.clientWidth) return undefined;
  const pr = page.getBoundingClientRect();
  const br = box.getBoundingClientRect();
  return {
    x: pr.left - br.left + box.scrollLeft + page.clientLeft,
    y: pr.top - br.top + box.scrollTop + page.clientTop,
    w: page.clientWidth,
    h: page.clientHeight,
  };
}

/** A kept translation's marker: on the page's right edge, level with the top of its box. */
function markAt(box: HTMLElement, g: Region): { left: number; top: number } | undefined {
  const a = pageArea(box, g.page);
  return a && { left: a.x + a.w - 11, top: a.y + g.t * a.h };
}

/** Where a page region sits in the scroller's content. */
function place(box: HTMLElement, g: Region): { left: number; top: number; width: number; height: number } | undefined {
  const a = pageArea(box, g.page);
  if (!a) return undefined;
  return { left: a.x + g.l * a.w, top: a.y + g.t * a.h, width: (g.r - g.l) * a.w, height: (g.b - g.t) * a.h };
}

/** The translation goes under the box, or above it when the box is low on the page. */
function popAt(box: HTMLElement, g: Region): { left: number; top: number; above: boolean } | undefined {
  const p = place(box, g);
  if (!p) return undefined;
  const left = Math.max(box.scrollLeft + 8, Math.min(p.left, box.scrollLeft + box.clientWidth - 448));
  return g.b > 0.7 ? { left, top: p.top - 8, above: true } : { left, top: p.top + p.height + 8, above: false };
}

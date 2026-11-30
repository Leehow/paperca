// Drawn PDF canvases can lose their pixels behind our back.
//
// WebKit draws 2D canvases in its GPU process. When the machine is short of memory that
// process can stall; WebKit then kills it ("GPUProcess … became unresponsive, terminating it")
// and starts a new one. Every canvas comes back empty (all pixels 0, alpha 0), no
// `contextlost` event is sent, and pdf.js still thinks those pages are drawn: pages and
// thumbnails turn white until they are drawn again. Measured on macOS 27 with a WKWebView whose
// GPU process was killed; the app's own log showed the same kill when the user saw white pages.
//
// pdf.js always paints a page's background (its canvases are opaque), so a drawn page canvas
// with a transparent pixel has lost its contents. The checks below run when the window comes
// back and every few seconds while it is visible; each reads one pixel per drawn canvas.

/** How often drawn canvases are checked while the window is visible. */
const CHECK_MS = 2000;

/** True when `canvas` has been drawn on (has a size) but its pixels are gone. */
export function canvasLost(canvas: HTMLCanvasElement | null | undefined): boolean {
  if (!canvas || !canvas.width || !canvas.height || !canvas.isConnected) return false;
  try {
    const ctx = canvas.getContext("2d");
    if (!ctx) return false;
    return ctx.getImageData(0, 0, 1, 1).data[3] === 0;
  } catch {
    return false;
  }
}

const checks = new Set<() => void>();
let timer: ReturnType<typeof setInterval> | null = null;

const runAll = () => {
  if (document.visibilityState !== "visible") return;
  for (const c of [...checks]) c();
};
const onVisible = () => {
  if (document.visibilityState === "visible") runAll();
};

/** Run `check` when the window comes back and every `CHECK_MS` while it is visible. */
export function watchCanvasLoss(check: () => void): () => void {
  checks.add(check);
  if (!timer) {
    timer = setInterval(runAll, CHECK_MS);
    document.addEventListener("visibilitychange", onVisible);
    window.addEventListener("focus", runAll);
  }
  return () => {
    checks.delete(check);
    if (!checks.size && timer) {
      clearInterval(timer);
      timer = null;
      document.removeEventListener("visibilitychange", onVisible);
      window.removeEventListener("focus", runAll);
    }
  };
}

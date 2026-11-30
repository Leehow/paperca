// pdf.js, loaded on first use (it is large). The viewer module reads the library from
// `globalThis.pdfjsLib`, so the core is imported first. Character maps, standard fonts,
// wasm decoders and ICC profiles are copied to `/pdfjs/` by the Vite config.

import type * as Core from "pdfjs-dist";
import type * as Viewer from "pdfjs-dist/web/pdf_viewer.mjs";
import workerSrc from "pdfjs-dist/build/pdf.worker.min.mjs?url";
import "pdfjs-dist/web/pdf_viewer.css";

export type PdfLib = { core: typeof Core; viewer: typeof Viewer };

let lib: Promise<PdfLib> | null = null;

export function loadPdfLib(): Promise<PdfLib> {
  lib ??= (async () => {
    const core = await import("pdfjs-dist");
    core.GlobalWorkerOptions.workerSrc = workerSrc;
    (globalThis as { pdfjsLib?: unknown }).pdfjsLib = core;
    const viewer = await import("pdfjs-dist/web/pdf_viewer.mjs");
    return { core, viewer };
  })();
  lib.catch(() => (lib = null));
  return lib;
}

const asset = (dir: string) => new URL(`/pdfjs/${dir}/`, location.href).href;

/** Parse PDF bytes (fetched from `paper://` by the caller). Destroy the task to free the document. */
export async function openPdf(data: ArrayBuffer) {
  const { core } = await loadPdfLib();
  return core.getDocument({
    data,
    cMapUrl: asset("cmaps"),
    cMapPacked: true,
    standardFontDataUrl: asset("standard_fonts"),
    wasmUrl: asset("wasm"),
    iccUrl: asset("iccs"),
    // GPU-backed page canvases. Without it pdf.js asks for `willReadFrequently`, which in
    // WebKit keeps every canvas on the CPU and makes scrolling stutter.
    enableHWA: true,
  });
}

export type PdfTask = Awaited<ReturnType<typeof openPdf>>;
export type PdfDoc = Awaited<PdfTask["promise"]>;

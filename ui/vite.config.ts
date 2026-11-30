import { cpSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";

// pdf.js loads character maps, standard fonts, wasm decoders and ICC profiles by URL at
// runtime; copy them from the package into `public/pdfjs/` (git-ignored) before dev/build.
function pdfjsAssets(): Plugin {
  return {
    name: "pdfjs-assets",
    buildStart() {
      const from = fileURLToPath(new URL("./node_modules/pdfjs-dist/", import.meta.url));
      const to = fileURLToPath(new URL("./public/pdfjs/", import.meta.url));
      for (const dir of ["cmaps", "standard_fonts", "wasm", "iccs"]) cpSync(from + dir, to + dir, { recursive: true });
    },
  };
}

// pdf_viewer.css styles generic class names (.sidebar, .error, .loading, .page) that the app
// also uses; nest the whole sheet under the PDF scroller so it only reaches the pages.
function scopePdfViewerCss(): Plugin {
  return {
    name: "pdfjs-scope-css",
    enforce: "pre",
    transform(code, id) {
      if (!id.split("?")[0].endsWith("pdfjs-dist/web/pdf_viewer.css")) return null;
      return { code: `.pdf-scroll {\n${code.replaceAll(":root", "&")}\n}\n`, map: null };
    },
  };
}

// Plain Vite + esbuild JSX (automatic runtime). The Tauri API comes from the global
// `window.__TAURI__` injected by the app (`withGlobalTauri`), so no @tauri-apps/api package.
// `--mode remote` builds the page the relay serves to a paired browser (src/remote.ts,
// docs/remote.md) into `dist-remote/`. The relay only knows the usual web types, so the
// pdf.js worker (`.mjs`, a module worker that needs a JavaScript type) is emitted as `.js`.
export default defineConfig(({ mode }) => ({
  plugins: [pdfjsAssets(), scopePdfViewerCss()],
  esbuild: { jsx: "automatic" },
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  build:
    mode === "remote"
      ? {
          target: ["safari16", "chrome111", "firefox114"],
          outDir: "dist-remote",
          emptyOutDir: true,
          rollupOptions: {
            output: {
              assetFileNames: (a: { names?: string[] }) =>
                a.names?.[0]?.endsWith(".mjs") ? "assets/[name]-[hash].js" : "assets/[name]-[hash][extname]",
            },
          },
        }
      : { target: "safari18", outDir: "dist", emptyOutDir: true },
}));

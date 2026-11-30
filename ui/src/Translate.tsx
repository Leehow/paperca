// 框选翻译 in the reader: the text in a box drawn on a page, translated into Chinese. The text
// comes from the page's text layer; a scan has none, so the backend OCRs the box first. Each
// translation is kept with the file; a marker by the page edge opens it again.

import { useEffect, useState } from "react";
import { api, errText, type Translation } from "./api";

/** A box on page `page`, as fractions of the page (top-left origin). */
export type Region = { page: number; l: number; t: number; r: number; b: number };

export const regionOf = (t: Translation): Region => ({ page: t.page, l: t.region[0], t: t.region[1], r: t.region[2], b: t.region[3] });

/** The text-layer pieces whose middle falls inside the box, a new line where the line changes. */
export function boxText(page: HTMLElement, g: Region): string {
  const pr = page.getBoundingClientRect();
  const x0 = pr.left + page.clientLeft + g.l * page.clientWidth;
  const x1 = pr.left + page.clientLeft + g.r * page.clientWidth;
  const y0 = pr.top + page.clientTop + g.t * page.clientHeight;
  const y1 = pr.top + page.clientTop + g.b * page.clientHeight;
  let out = "";
  let lastMid: number | null = null;
  let lastH = 0;
  for (const s of page.querySelectorAll<HTMLElement>(".textLayer span")) {
    if (s.children.length || !s.textContent) continue;
    const r = s.getBoundingClientRect();
    const cx = r.left + r.width / 2;
    const cy = r.top + r.height / 2;
    if (cx < x0 || cx > x1 || cy < y0 || cy > y1) continue;
    if (lastMid !== null) out += Math.abs(cy - lastMid) > Math.max(lastH, r.height) / 2 ? "\n" : "";
    out += s.textContent;
    lastMid = cy;
    lastH = r.height;
  }
  return out.trim();
}

type Phase = "ocr" | "translating" | "done" | "error";

export function TranslatePop(props: {
  sha: string;
  region: Region;
  /** From the text layer; empty on a scan. */
  text: string;
  /** A translation kept earlier: shown as it is, nothing is asked again. */
  saved?: Translation;
  at: { left: number; top: number; above: boolean } | undefined;
  /** The new translation was kept (also when the box was closed before it finished). */
  onSaved: (t: Translation) => void;
  onDelete: (id: number) => void;
  onClose: () => void;
}) {
  const { sha, region, text, saved, onSaved, onClose } = props;
  const [phase, setPhase] = useState<Phase>(saved ? "done" : text ? "translating" : "ocr");
  const [source, setSource] = useState(saved?.source ?? text);
  const [out, setOut] = useState(saved?.text ?? "");
  const [keptId, setKeptId] = useState<number | null>(saved?.id ?? null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (saved) return;
    let live = true;
    (async () => {
      let src = text;
      if (!src) {
        src = (await api.ocrRegion(sha, region.page, [region.l, region.t, region.r, region.b])).trim();
        if (!live) return;
        if (!src) throw new Error("框里没有认出文字");
        setSource(src);
        setPhase("translating");
      }
      const t = await api.translateBox(sha, region.page, [region.l, region.t, region.r, region.b], src, (m) => {
        if (live && m.kind === "text") setOut((o) => o + m.text);
      });
      onSaved(t);
      if (!live) return;
      setOut(t.text);
      setKeptId(t.id);
      setPhase("done");
    })().catch((e) => {
      if (!live) return;
      setError(errText(e));
      setPhase("error");
    });
    return () => {
      live = false;
    };
    // onSaved is a new function each render; it must not restart the translation
  }, [sha, region, text, saved]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  if (!props.at) return null;
  const copy = () =>
    void navigator.clipboard.writeText(out).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    });

  return (
    <div className={`tr-pop${props.at.above ? " above" : ""}`} style={{ left: props.at.left, top: props.at.top }} role="dialog" aria-label="翻译">
      <div className="tr-head">
        <span className="tr-title">{saved ? `译文 · ${new Date(saved.at).toLocaleDateString()}` : "译文"}</span>
        {phase === "done" && out && (
          <button className="link" onClick={copy}>{copied ? "已复制" : "复制"}</button>
        )}
        {keptId !== null && (
          <button
            className="link"
            onClick={() =>
              void api.deleteTranslation(keptId).then(
                () => props.onDelete(keptId),
                (e) => setError(errText(e)),
              )
            }
          >
            删除
          </button>
        )}
        <button className="tr-close" onClick={onClose} aria-label="关闭" title="关闭 (Esc)">
          <svg viewBox="0 0 16 16" aria-hidden><path d="M4 4l8 8M12 4l-8 8" /></svg>
        </button>
      </div>
      <div className="tr-body" aria-live="polite">
        {phase === "error" ? (
          <p className="error small">{error}</p>
        ) : out ? (
          <p className="tr-out">{out}</p>
        ) : (
          <p className="faint small">{phase === "ocr" ? "正在识别框里的文字…" : "正在翻译…"}</p>
        )}
      </div>
      {source && (
        <details className="tr-src">
          <summary>原文</summary>
          <p>{source}</p>
        </details>
      )}
    </div>
  );
}

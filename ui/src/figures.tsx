// Pictures of papers that were opened, to tell the papers apart at a glance: a strip under the
// title in the list, a grid with a lightbox in the detail panel. The backend cuts them from the
// PDF in the background when a paper is opened (crates/core/src/figures.rs); here they are
// only read. `paper://localhost/fig/<sha>/<n>.jpg` in the app, `figure_image` data URLs in the
// browser build and in dev.

import { useCallback, useEffect, useState, useSyncExternalStore } from "react";
import { api, listen, type FigureMeta, type WorkFigures } from "./api";
import { IS_MAC } from "./format";
import { isRemote } from "./remote";

/** Pictures shown in a list row. */
export const STRIP_MAX = 5;
/** Height of the strip in a list row (px), and the room it takes with its gap. */
export const STRIP_H = 52;
export const STRIP_ROOM = 58;

let byWork = new Map<number, WorkFigures>();
let version = 0;
const subs = new Set<() => void>();
let started = false;
let timer: ReturnType<typeof setTimeout> | undefined;

function reload() {
  api.figureOverview().then(
    (all) => {
      byWork = new Map(all.map((w) => [w.work_id, w]));
      version++;
      subs.forEach((f) => f());
    },
    () => {},
  );
}

/** A burst of events (a scan) costs one reload. */
function reloadSoon() {
  clearTimeout(timer);
  timer = setTimeout(reload, 400);
}

function start() {
  if (started) return;
  started = true;
  reload();
  listen("figures-changed", reloadSoon);
  listen("library-changed", reloadSoon);
}

/** The stored pictures by work id; re-renders when they change. */
export function useFigures() {
  const v = useSyncExternalStore(
    (f) => {
      subs.add(f);
      start();
      return () => void subs.delete(f);
    },
    () => version,
  );
  return { version: v, get: (workId: number): WorkFigures | undefined => byWork.get(workId) };
}

const hasTauri = () => !isRemote && !!(window as unknown as { __TAURI__?: unknown }).__TAURI__;
const src = (sha: string, n: number, small: boolean) =>
  `${IS_MAC ? "paper://localhost" : "http://paper.localhost"}/fig/${sha}/${n}${small ? ".s" : ""}.jpg`;

const dataCache = new Map<string, Promise<string>>();
function dataUrl(sha: string, n: number, small: boolean): Promise<string> {
  const k = `${sha}/${n}/${small}`;
  let p = dataCache.get(k);
  if (!p) {
    p = api.figureImage(sha, n, small);
    p.catch(() => dataCache.delete(k));
    dataCache.set(k, p);
  }
  return p;
}

function FigureImg(props: { sha: string; n: number; small: boolean; width?: number; height?: number; className?: string }) {
  const { sha, n, small } = props;
  const direct = hasTauri();
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    if (direct) return;
    let live = true;
    dataUrl(sha, n, small).then((u) => live && setUrl(u), () => {});
    return () => {
      live = false;
    };
  }, [direct, sha, n, small]);
  const source = direct ? src(sha, n, small) : url;
  if (!source) return <span className={`fig-img pending ${props.className ?? ""}`} style={{ width: props.width, height: props.height }} aria-hidden />;
  return (
    <img
      className={`fig-img ${props.className ?? ""}`}
      src={source}
      width={props.width}
      height={props.height}
      loading="lazy"
      decoding="async"
      draggable={false}
      alt=""
    />
  );
}

/** Row picture width for a picture of this shape: the strip's height, kept between narrow and wide. */
const stripWidth = (f: FigureMeta) => Math.round(Math.min(96, Math.max(40, (STRIP_H * f.sw) / Math.max(1, f.sh))));

/** The row of small pictures under a title in the list. */
export function FigureStrip(props: { figures: WorkFigures }) {
  const { sha256, figures } = props.figures;
  return (
    <div className="work-figs" aria-hidden>
      {figures.slice(0, STRIP_MAX).map((f) => (
        <FigureImg key={f.n} sha={sha256} n={f.n} small width={stripWidth(f)} height={STRIP_H} className="work-fig" />
      ))}
    </div>
  );
}

/** The pictures of a work in the detail panel; a click opens the lightbox. */
export function FigureGrid(props: { workId: number }) {
  const figs = useFigures().get(props.workId);
  const [open, setOpen] = useState<number | null>(null);
  useEffect(() => setOpen(null), [props.workId]);
  if (!figs || figs.figures.length === 0) return null;
  return (
    <section className="detail-section">
      <h3>配图</h3>
      <div className="fig-grid">
        {figs.figures.map((f, i) => (
          <button key={f.n} className="fig-cell" onClick={() => setOpen(i)} title={`第 ${f.page} 页，点击放大`}>
            <FigureImg sha={figs.sha256} n={f.n} small={false} className="fig-thumb" />
          </button>
        ))}
      </div>
      <p className="faint small">打开过这篇时从 PDF 里取的图，只用来认出是哪篇。</p>
      {open !== null && <Lightbox figs={figs} index={open} onIndex={setOpen} onClose={() => setOpen(null)} />}
    </section>
  );
}

function Lightbox(props: { figs: WorkFigures; index: number; onIndex: (i: number) => void; onClose: () => void }) {
  const { figs, index, onIndex, onClose } = props;
  const n = figs.figures.length;
  const step = useCallback((d: number) => onIndex((index + d + n) % n), [index, n, onIndex]);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
      else if (e.key === "ArrowRight") step(1);
      else if (e.key === "ArrowLeft") step(-1);
      else return;
      e.preventDefault();
      e.stopPropagation();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [onClose, step]);
  const f = figs.figures[index];
  return (
    <div className="lightbox" role="dialog" aria-modal="true" aria-label="配图预览" onClick={onClose}>
      <figure onClick={(e) => e.stopPropagation()}>
        <FigureImg key={f.n} sha={figs.sha256} n={f.n} small={false} width={f.w} height={f.h} className="lightbox-img" />
        <figcaption className="small">
          第 {f.page} 页 · {index + 1} / {n}
        </figcaption>
      </figure>
      {n > 1 && (
        <>
          <button className="lightbox-nav prev" aria-label="上一张" onClick={(e) => { e.stopPropagation(); step(-1); }}>‹</button>
          <button className="lightbox-nav next" aria-label="下一张" onClick={(e) => { e.stopPropagation(); step(1); }}>›</button>
        </>
      )}
      <button className="lightbox-close" aria-label="关闭" onClick={onClose}>×</button>
    </div>
  );
}

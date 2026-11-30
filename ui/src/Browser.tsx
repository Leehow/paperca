// The built-in browser tab. The page itself is a native child webview (src-tauri/src/browser.rs)
// laid over this tab's content area; this component draws the toolbar, keeps the webview
// where the area is, and shows what became of downloads (PDFs go straight into the library).
// Sign-ins are kept by the webview's own persistent data store.

import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { api, errText, listen, type BrowserDownload, type BrowserPage, type ImportStep, type Rect } from "./api";
import { STAGE_LABEL } from "./format";
import { RESIZING } from "./resize";
import { navigateWeb, openWeb, openWork, rememberWebUrl, type WebTab } from "./works";

// ── Page addresses and downloads per tab, from the backend's events (one subscription) ──

const pages = new Map<string, BrowserPage>();
const downloads = new Map<string, BrowserDownload[]>();
/** Per tab: the PDF it shows is a file the library already has. */
const known = new Map<string, { url: string; work_id: number; title: string }>();
const subs = new Set<() => void>();
let version = 0;
const bump = () => {
  version++;
  subs.forEach((s) => s());
};
let started = false;
function start() {
  if (started) return;
  started = true;
  listen<BrowserPage>("browser-page", (p) => {
    pages.set(p.key, { ...p, title: p.title ?? (pages.get(p.key)?.url === p.url ? pages.get(p.key)?.title : undefined) });
    if (!p.loading) rememberWebUrl(p.key, p.url);
    bump();
  });
  listen<{ key: string; url: string; work_id: number; title: string }>("browser-known", (k) => {
    known.set(k.key, k);
    bump();
  });
  listen<{ from: string; url: string }>("browser-new-tab", (p) => openWeb(p.url, p.from));
  listen<BrowserDownload>("browser-download", (d) => {
    const list = (downloads.get(d.key) ?? []).filter((x) => x.name !== d.name);
    downloads.set(d.key, [d, ...list].slice(0, 4));
    bump();
    // In the library now: read it in the app's own reader.
    if (d.state === "imported" && d.result.outcome !== "not_recognized") void openWork(d.result.work_id).catch(() => {});
  });
}
const subscribe = (s: () => void) => {
  start();
  subs.add(s);
  return () => void subs.delete(s);
};
const snapshot = () => version;

/** Window event: open the chat window (the round launcher cannot sit over a web page). */
export const OPEN_CHAT = "paperca-open-chat";

/** What a browser tab shows now (for the assistant's context). */
export const webPageOf = (key: string): BrowserPage | null => pages.get(key) ?? null;

export function useWebPage(key: string): BrowserPage | null {
  useSyncExternalStore(subscribe, snapshot);
  return pages.get(key) ?? null;
}

/** A short name for a tab: the site. */
export function siteName(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, "") || url;
  } catch {
    return url;
  }
}

// Places people start from; the address bar takes anything else.
const START = [
  { name: "ChatGPT", url: "https://chatgpt.com/" },
  { name: "Google Scholar", url: "https://scholar.google.com/" },
  { name: "arXiv", url: "https://arxiv.org/" },
  { name: "bioRxiv", url: "https://www.biorxiv.org/" },
  { name: "PubMed", url: "https://pubmed.ncbi.nlm.nih.gov/" },
];

const rectOf = (el: HTMLElement): Rect => {
  const r = el.getBoundingClientRect();
  return { x: r.left, y: r.top, width: r.width, height: r.height };
};

/** A download still on its way into the library. */
const busy = (d: BrowserDownload) => d.state === "started" || d.state === "working";

/** What the import is doing, and how far (null: no count to show). */
function stepText(s: ImportStep): [string, number | null] {
  if (s.step === "waiting") return ["等后台的处理（扫描、语义向量等）告一段落再加入", null];
  if (s.step === "filing") return ["放进论文库", null];
  const frac = s.total > 0 ? s.done / s.total : null;
  return [`${STAGE_LABEL[s.stage]}${s.total > 1 ? ` ${s.done}/${s.total}` : ""}`, frac];
}

function Working(props: { name: string; text: string; frac: number | null }) {
  return (
    <li className="web-working">
      <span className="faint">{props.name}：{props.text}…</span>
      <div className={props.frac === null ? "meter busy" : "meter"} role="progressbar" aria-label={props.text}>
        <i style={props.frac === null ? undefined : { width: `${Math.max(4, Math.min(100, props.frac * 100))}%` }} />
      </div>
    </li>
  );
}

function DownloadLine(props: { d: BrowserDownload }) {
  const { d } = props;
  if (d.state === "started") return <Working name={d.name} text="正在下载" frac={null} />;
  if (d.state === "working") {
    const [text, frac] = stepText(d.step);
    return <Working name={d.name} text={text} frac={frac} />;
  }
  if (d.state === "failed") return <li className="error">{d.name ? `${d.name}：${d.error}` : d.error}</li>;
  if (d.state === "saved") return <li className="faint">{d.name} 存到了下载文件夹（不是 PDF，没有加入论文库）</li>;
  const r = d.result;
  if (r.outcome === "not_recognized") return <li className="faint">{d.name} 没认出是论文，放在了下载文件夹</li>;
  return (
    <li className="ok">
      {r.outcome === "added" ? "已加入论文库：" : "论文库里已经有这篇，没有重复加入，已在论文库里打开："}
      <button className="link" onClick={() => void openWork(r.work_id).catch(() => {})}>{r.title}</button>
    </li>
  );
}

export function WebPane(props: { tab: WebTab; active: boolean }) {
  const { tab, active } = props;
  const area = useRef<HTMLDivElement>(null);
  const page = useWebPage(tab.key);
  useSyncExternalStore(subscribe, snapshot);
  const recent = downloads.get(tab.key) ?? [];
  const saving = recent.some(busy);
  const have = known.get(tab.key);
  const inLibrary = have && page && have.url === page.url ? have : null;
  const [address, setAddress] = useState(tab.url);
  const [editing, setEditing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const opened = useRef(false);
  const [dragging, setDragging] = useState(false);
  useEffect(() => {
    const on = (e: Event) => setDragging((e as CustomEvent<boolean>).detail);
    window.addEventListener(RESIZING, on);
    return () => window.removeEventListener(RESIZING, on);
  }, []);
  const blank = !tab.url;

  // Open (or navigate) the webview whenever the tab is asked to go somewhere.
  useEffect(() => {
    const el = area.current;
    if (!el || !tab.url) return;
    setError(null);
    api.browserOpen(tab.key, tab.url, rectOf(el)).then(
      () => {
        opened.current = true;
      },
      (e) => setError(errText(e)),
    );
  }, [tab.key, tab.url, tab.nonce]);

  // Keep the webview over the content area; hide it when another tab is in front.
  useEffect(() => {
    const el = area.current;
    if (!el || blank) return;
    const place = () => void api.browserPlace(tab.key, rectOf(el), active && !dragging && el.offsetParent !== null).catch(() => {});
    place();
    const ro = new ResizeObserver(place);
    ro.observe(el);
    window.addEventListener("resize", place);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", place);
    };
  }, [tab.key, active, blank, dragging]);

  // Closing the tab closes its webview (the sign-ins stay in the data store).
  useEffect(() => () => void api.browserClose(tab.key).catch(() => {}), [tab.key]);

  useEffect(() => {
    if (!editing && page?.url) setAddress(page.url);
  }, [page?.url, editing]);

  const go = (url: string) => {
    const u = url.trim();
    if (!u) return;
    setEditing(false);
    navigateWeb(tab.key, u);
  };
  const act = (a: "back" | "forward" | "reload" | "stop" | "save") => void api.browserAction(tab.key, a).catch((e) => setError(errText(e)));

  return (
    <section className="web" hidden={!active} aria-label="浏览器">
      <div className="web-bar">
        <button className="icon" title="后退" aria-label="后退" disabled={blank} onClick={() => act("back")}>
          <svg viewBox="0 0 16 16" aria-hidden><path d="M10 3.5L5.5 8l4.5 4.5" /></svg>
        </button>
        <button className="icon" title="前进" aria-label="前进" disabled={blank} onClick={() => act("forward")}>
          <svg viewBox="0 0 16 16" aria-hidden><path d="M6 3.5L10.5 8 6 12.5" /></svg>
        </button>
        <button className="icon" title={page?.loading ? "停止" : "重新载入"} aria-label={page?.loading ? "停止" : "重新载入"} disabled={blank} onClick={() => act(page?.loading ? "stop" : "reload")}>
          {page?.loading ? (
            <svg viewBox="0 0 16 16" aria-hidden><path d="M4.5 4.5l7 7M11.5 4.5l-7 7" /></svg>
          ) : (
            <svg viewBox="0 0 16 16" aria-hidden><path d="M12.5 8a4.5 4.5 0 1 1-1.3-3.2M12.5 3v2.5H10" /></svg>
          )}
        </button>
        <form
          className="web-address"
          onSubmit={(e) => {
            e.preventDefault();
            go(address);
          }}
        >
          <input
            value={address}
            spellCheck={false}
            placeholder="输入网址"
            aria-label="网址"
            autoFocus={blank}
            onFocus={(e) => {
              setEditing(true);
              e.target.select();
            }}
            onBlur={() => setEditing(false)}
            onChange={(e) => setAddress(e.target.value)}
          />
        </form>
        {inLibrary ? (
          <button onClick={() => void openWork(inLibrary.work_id).catch((e) => setError(errText(e)))} title="论文库里已经有这个 PDF，不用再下载">
            在论文库中打开
          </button>
        ) : (
          <button disabled={blank || saving} onClick={() => act("save")} title="把这一页（PDF）下载并加入论文库">
            {saving ? "正在加入…" : "加入论文库"}
          </button>
        )}
        <button className="link small" disabled={blank || !page?.url} onClick={() => page && void api.openUrl(page.url)}>
          用系统浏览器打开
        </button>
        <button className="icon web-chat" title="助手" aria-label="打开助手" onClick={() => window.dispatchEvent(new Event(OPEN_CHAT))}>
          <svg viewBox="0 0 16 16" aria-hidden><path d="M2.5 4.5a2 2 0 0 1 2-2h7a2 2 0 0 1 2 2v5a2 2 0 0 1-2 2H7l-3 2.5v-2.5h0.5a2 2 0 0 1-2-2z" /></svg>
        </button>
      </div>
      {(recent.length > 0 || error || inLibrary) && (
        <ul className="web-downloads small">
          {error && <li className="error">{error}</li>}
          {inLibrary && !recent.length && (
            <li className="ok">
              论文库里已经有这篇：
              <button className="link" onClick={() => void openWork(inLibrary.work_id).catch(() => {})}>{inLibrary.title || "打开"}</button>
            </li>
          )}
          {recent.map((d) => <DownloadLine key={d.name} d={d} />)}
        </ul>
      )}
      <div ref={area} className="web-area">
        {blank && (
          <div className="web-start">
            <p className="muted">在这里登录过的网站会记住登录状态。下载的 PDF 会直接认出来、加入论文库。</p>
            <ul>
              {START.map((s) => (
                <li key={s.url}>
                  <button className="link" onClick={() => go(s.url)}>{s.name}</button>
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>
    </section>
  );
}

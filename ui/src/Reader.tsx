// Tabs across the workspace: the library home tab, then one tab per open paper. Each paper
// tab keeps its own scroll position and zoom; the PDF itself is drawn by PdfView (pdf.js).

import { isRemote } from "./remote";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { api, errText, listen, type FileVerdict, type Progress, type WorkDetail } from "./api";
import { authorLine, baseName, bytes, fileVerdictStatus, OPEN_DEFAULT, REVEAL } from "./format";
import { siteName, useWebPage, WebPane } from "./Browser";
import { DecisionButtons } from "./FileViews";
import { PdfView, type PdfControls, type PdfStatus, type PdfTool } from "./PdfView";
import {
  activateTab,
  closeTab,
  getWork,
  goHome,
  openWeb,
  openWork,
  paperTabs,
  webPage,
  readableFiles,
  setTabPage,
  switchTabFile,
  type FileTab,
  type ReaderState,
  type ReaderTab,
  type Tab,
} from "./works";

const TOOLS: { id: PdfTool; title: string; icon: ReactNode }[] = [
  {
    id: "hand",
    title: "抓手：拖动页面",
    icon: <path d="M5.5 8.5V4a1 1 0 0 1 2 0v3.5V3a1 1 0 0 1 2 0v4.5V4a1 1 0 0 1 2 0v5.5a4.5 4.5 0 0 1-4.5 4.5h-.3a4 4 0 0 1-3.2-1.6L2 10a1 1 0 0 1 1.6-1.2l1.9 1.7" />,
  },
  { id: "text", title: "选择文字", icon: <path d="M6 3h4M6 13h4M8 3v10" /> },
  {
    id: "translate",
    title: "框选翻译：拉一个框，把框里的文字翻译成中文",
    icon: (
      <>
        <rect x="1.5" y="2.5" width="13" height="11" rx="1.5" strokeDasharray="2 1.7" />
        <path d="M5.5 11l2.5-6 2.5 6M6.4 9h3.2" />
      </>
    ),
  },
];

/** The mouse tool for the page view. */
function ToolPick(props: { tool: PdfTool; onPick: (t: PdfTool) => void }) {
  return (
    <div className="tool-pick" role="group" aria-label="鼠标工具">
      {TOOLS.map((t) => (
        <button key={t.id} className={props.tool === t.id ? "on" : ""} aria-pressed={props.tool === t.id} onClick={() => props.onPick(t.id)} title={t.title}>
          <svg viewBox="0 0 16 16" aria-hidden>{t.icon}</svg>
        </button>
      ))}
    </div>
  );
}

/** Tab titles are known once the work is loaded; until then the tab says so. */
function useTitles(tabs: ReaderTab[]) {
  const [titles, setTitles] = useState<Record<number, string>>({});
  useEffect(() => {
    for (const t of tabs) {
      if (titles[t.id]) continue;
      void getWork(t.id).then((w) => setTitles((m) => ({ ...m, [t.id]: w.title })), () => {});
    }
  }, [tabs, titles]);
  return titles;
}

function WebTabName(props: { tab: Extract<Tab, { kind: "web" }> }) {
  const page = useWebPage(props.tab.key);
  const url = page?.url || props.tab.url;
  return <>{url ? siteName(url) : "新网页"}</>;
}

/** The tab row; `extra` sits at its right end (the assistant toggle). */
export function TabStrip(props: { state: ReaderState; extra?: ReactNode }) {
  const { tabs, active } = props.state;
  const titles = useTitles(paperTabs(props.state));
  const name = (t: Tab) =>
    t.kind === "paper" ? (titles[t.id] ?? "载入中…") : t.kind === "file" ? t.name : t.kind === "web" ? <WebTabName tab={t} /> : "助手";

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement;
      const typing = !!t.closest("textarea, input, select, [contenteditable]");
      const order = [null, ...tabs.map((x) => x.key)];
      if (e.key === "Escape" && active && !e.metaKey && !e.ctrlKey && !e.altKey && !typing) {
        e.preventDefault();
        goHome();
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "w" && active) {
        e.preventDefault();
        closeTab(active);
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && ["[", "]", "{", "}"].includes(e.key)) {
        e.preventDefault();
        const i = order.indexOf(active);
        activateTab(order[(i + (e.key === "]" || e.key === "}" ? 1 : order.length - 1)) % order.length]);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [tabs, active]);

  return (
    <div className="tabstrip">
      <div className="tabs" role="tablist" aria-label="标签页">
        <div className={`tab tab-home${active === null ? " on" : ""}`}>
          <button role="tab" aria-selected={active === null} className="tab-name" onClick={() => activateTab(null)} title="论文库 (Esc)">
            论文库
          </button>
        </div>
        {tabs.map((t) => (
          <div key={t.key} className={`tab tab-${t.kind}${t.key === active ? " on" : ""}`} title={t.kind === "paper" ? titles[t.id] : t.kind === "file" ? t.name : undefined}>
            <button role="tab" aria-selected={t.key === active} className="tab-name" onClick={() => activateTab(t.key)}>
              {name(t)}
            </button>
            <button className="tab-close" onClick={() => closeTab(t.key)} aria-label="关闭这个标签页" title="关闭 (⌘W)">
              <svg viewBox="0 0 16 16" aria-hidden><path d="M4.5 4.5l7 7M11.5 4.5l-7 7" /></svg>
            </button>
          </div>
        ))}
        {!isRemote && (
          <button className="tab-new" onClick={() => openWeb("")} title="新的网页标签页" aria-label="新的网页标签页">
            <svg viewBox="0 0 16 16" aria-hidden><path d="M8 3.5v9M3.5 8h9" /></svg>
          </button>
        )}
      </div>
      {props.extra}
    </div>
  );
}

/** All paper and web tabs stay mounted; only the active one is shown (the assistant tab is the panel itself). */
export function ReaderPanes(props: { state: ReaderState; onEngage?: () => void }) {
  const { tabs, active } = props.state;
  const { onEngage } = props;
  return (
    <>
      {tabs.map((t) =>
        t.kind === "paper" ? (
          <PaperTab key={t.key} tab={t} active={t.key === active} onEngage={onEngage} />
        ) : t.kind === "file" ? (
          <FilePane key={t.key} tab={t} active={t.key === active} onEngage={onEngage} />
        ) : t.kind === "web" ? (
          <WebPane key={t.key} tab={t} active={t.key === active} />
        ) : null,
      )}
    </>
  );
}

function PaperTab(props: { tab: ReaderTab; active: boolean; onEngage?: () => void }) {
  const { tab, active } = props;
  const [work, setWork] = useState<WorkDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [flash, setFlash] = useState<string | null>(null);
  const [thumbs, setThumbs] = useState(true);
  const [tool, setTool] = useState<PdfTool>("hand");
  const [status, setStatus] = useState<PdfStatus>({ page: 1, pages: 0, scale: 1, preset: "page-width" });
  const [pageInput, setPageInput] = useState("1");
  const controls = useRef<PdfControls | null>(null);

  useEffect(() => {
    let live = true;
    getWork(tab.id).then(
      (w) => live && setWork(w),
      (e) => live && setError(errText(e)),
    );
    return () => {
      live = false;
    };
  }, [tab.id]);

  useEffect(() => {
    setPageInput(String(status.page));
    setTabPage(tab.key, status.page, status.pages);
  }, [status.page, status.pages, tab.key]);

  useEffect(() => {
    if (!flash) return;
    const t = setTimeout(() => setFlash(null), 3500);
    return () => clearTimeout(t);
  }, [flash]);

  const files = work ? readableFiles(work) : [];
  const file = files.find((f) => f.sha256 === tab.sha);
  const act = (p: Promise<void>) => p.catch((e) => setFlash(errText(e)));
  const name = baseName;
  const byline = work ? [work.year, work.first_author ? authorLine(work) : null].filter(Boolean).join(" · ") : "";
  const percent = Math.round(status.scale * 100);

  return (
    <div className="reader-pane sheet" hidden={!active} role="tabpanel">
      <header className="reader-bar">
        <button className={`tool${thumbs ? " on" : ""}`} onClick={() => setThumbs((v) => !v)} aria-pressed={thumbs} title="页面缩略图">
          <svg viewBox="0 0 16 16" aria-hidden><rect x="2" y="2.5" width="12" height="11" rx="1.5" /><path d="M6 2.5v11" /></svg>
        </button>
        <div className="reader-id">
          <span className="reader-byline" title={work?.title}>{byline || work?.title || " "}</span>
          {files.length > 1 && (
            <select className="reader-files" value={tab.sha} onChange={(e) => switchTabFile(tab.key, e.target.value)} aria-label="切换文件">
              {files.map((f, i) => (
                <option key={f.sha256} value={f.sha256}>
                  {i + 1}/{files.length} {name(f.path)} ({bytes(f.size)})
                </option>
              ))}
            </select>
          )}
        </div>
        {status.pages > 0 && (
          <>
            <form
              className="pager"
              onSubmit={(e) => {
                e.preventDefault();
                const n = Number(pageInput);
                if (Number.isFinite(n)) controls.current?.goto(Math.round(n));
                else setPageInput(String(status.page));
              }}
            >
              <input value={pageInput} onChange={(e) => setPageInput(e.target.value)} onBlur={() => setPageInput(String(status.page))} aria-label="页码" inputMode="numeric" />
              <span className="faint">/ {status.pages}</span>
            </form>
            <ToolPick tool={tool} onPick={setTool} />
            <div className="zoom" role="group" aria-label="缩放">
              <button className="tool" onClick={() => controls.current?.zoomBy(1 / 1.15)} title="缩小 (⌘−)" aria-label="缩小">
                <svg viewBox="0 0 16 16" aria-hidden><path d="M4 8h8" /></svg>
              </button>
              <button className="zoom-value" onClick={() => controls.current?.zoomTo(status.preset === "page-width" ? 1 : "page-width")} title={status.preset === "page-width" ? "实际大小" : "适合宽度 (⌘0)"}>
                {status.preset === "page-width" ? "适合宽度" : `${percent}%`}
              </button>
              <button className="tool" onClick={() => controls.current?.zoomBy(1.15)} title="放大 (⌘+)" aria-label="放大">
                <svg viewBox="0 0 16 16" aria-hidden><path d="M4 8h8M8 4v8" /></svg>
              </button>
            </div>
          </>
        )}
        <div className="reader-actions">
          {work && webPage(work) && (
            <button className="act" onClick={() => openWeb(webPage(work)!, tab.key)} title="在内置浏览器里打开这篇的网页">论文网页</button>
          )}
          {!isRemote && <button className="act" disabled={!file} onClick={() => file && act(api.openPath(file.path))}>{OPEN_DEFAULT}</button>}
          {!isRemote && <button className="act" disabled={!file} onClick={() => file && act(api.revealPath(file.path))}>{REVEAL}</button>}
        </div>
      </header>
      <div className="reader-body">
        {error ? (
          <p className="error reader-msg">{error}</p>
        ) : work && !file ? (
          <p className="muted reader-msg">这篇论文的文件都已不在原位置，重新扫描后再试。</p>
        ) : file ? (
          <PdfView
            sha={file.sha256}
            page={tab.page}
            nonce={tab.nonce}
            thumbs={thumbs}
            active={active}
            controls={controls}
            onStatus={setStatus}
            onLink={(url) => openWeb(url, tab.key)}
            onPrivacy={() => void api.openPrivacySettings()}
            tool={tool}
            onEngage={props.onEngage}
          />
        ) : (
          <div className="reader-msg faint" aria-busy>载入中…</div>
        )}
        <p className={`reader-flash${flash ? " show" : ""}`} role="status">{flash}</p>
      </div>
    </div>
  );
}

/** An unresolved file, same PDF view as a paper. The bar records the user's decision. */
function FilePane(props: { tab: FileTab; active: boolean; onEngage?: () => void }) {
  const { tab, active } = props;
  const [state, setState] = useState<FileVerdict | null>(null);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [flash, setFlash] = useState<string | null>(null);
  const [thumbs, setThumbs] = useState(true);
  const [tool, setTool] = useState<PdfTool>("hand");
  const [pdf, setPdf] = useState<PdfStatus>({ page: 1, pages: 0, scale: 1, preset: "page-width" });
  const [pageInput, setPageInput] = useState("1");
  const controls = useRef<PdfControls | null>(null);
  const path = state?.path || tab.path;

  useEffect(() => {
    let live = true;
    const reload = () => {
      api.fileState(tab.sha).then(
        (s) => live && setState(s),
        () => live && setState(null),
      );
    };
    reload();
    const offChanged = listen<null>("library-changed", reload);
    const offProgress = listen<Progress>("pipeline-progress", (p) => live && setProgress(p));
    return () => {
      live = false;
      offChanged();
      offProgress();
    };
  }, [tab.sha]);

  useEffect(() => {
    setPageInput(String(pdf.page));
    setTabPage(tab.key, pdf.page, pdf.pages);
  }, [pdf.page, pdf.pages, tab.key]);

  useEffect(() => {
    if (!flash) return;
    const t = setTimeout(() => setFlash(null), 3500);
    return () => clearTimeout(t);
  }, [flash]);

  const running = progress !== null && progress.stage !== "done" && progress.stage !== "error";
  const line = state
    ? fileVerdictStatus(
        {
          user_verdict: state.verdict,
          extract_outcome: state.extract_outcome,
          extract_reason: state.extract_reason,
          meta_state: state.meta_state,
          text_quality: state.text_quality,
          work_id: state.work_id,
        },
        running,
        progress?.stage ?? null,
      )
    : null;
  const percent = Math.round(pdf.scale * 100);
  const act = (p: Promise<unknown>) => p.catch((e) => setFlash(errText(e)));
  const choose = (v: "paper" | "book" | "not_paper") => {
    void api.setFileVerdict(tab.sha, v).then(
      (r) => {
        setState(r);
        setFlash(r.verdict === "not_paper" ? "已标为不是论文，以后不再判断" : r.started ? "正在处理这一份" : "已记下，等当前扫描结束再处理");
      },
      (e) => setFlash(errText(e)),
    );
  };
  const undo = () => {
    void api.clearFileVerdict(tab.sha).then(
      (r) => {
        setState(r);
        setFlash("已撤销");
      },
      (e) => setFlash(errText(e)),
    );
  };

  return (
    <div className="reader-pane sheet" hidden={!active} role="tabpanel">
      <header className="reader-bar">
        <button className={`tool${thumbs ? " on" : ""}`} onClick={() => setThumbs((v) => !v)} aria-pressed={thumbs} title="页面缩略图">
          <svg viewBox="0 0 16 16" aria-hidden><rect x="2" y="2.5" width="12" height="11" rx="1.5" /><path d="M6 2.5v11" /></svg>
        </button>
        <div className="reader-id">
          <span className="reader-byline" title={path}>{tab.name}</span>
          {line && <span className="file-status">{line}</span>}
        </div>
        {pdf.pages > 0 && (
          <>
            <form
              className="pager"
              onSubmit={(e) => {
                e.preventDefault();
                const n = Number(pageInput);
                if (Number.isFinite(n)) controls.current?.goto(Math.round(n));
                else setPageInput(String(pdf.page));
              }}
            >
              <input value={pageInput} onChange={(e) => setPageInput(e.target.value)} onBlur={() => setPageInput(String(pdf.page))} aria-label="页码" inputMode="numeric" />
              <span className="faint">/ {pdf.pages}</span>
            </form>
            <ToolPick tool={tool} onPick={setTool} />
            <div className="zoom" role="group" aria-label="缩放">
              <button className="tool" onClick={() => controls.current?.zoomBy(1 / 1.15)} title="缩小 (⌘−)" aria-label="缩小">
                <svg viewBox="0 0 16 16" aria-hidden><path d="M4 8h8" /></svg>
              </button>
              <button className="zoom-value" onClick={() => controls.current?.zoomTo(pdf.preset === "page-width" ? 1 : "page-width")} title={pdf.preset === "page-width" ? "实际大小" : "适合宽度 (⌘0)"}>
                {pdf.preset === "page-width" ? "适合宽度" : `${percent}%`}
              </button>
              <button className="tool" onClick={() => controls.current?.zoomBy(1.15)} title="放大 (⌘+)" aria-label="放大">
                <svg viewBox="0 0 16 16" aria-hidden><path d="M4 8h8M8 4v8" /></svg>
              </button>
            </div>
          </>
        )}
        <div className="reader-actions">
          {state?.work_id ? (
            <button className="act" onClick={() => act(openWork(state.work_id!))}>打开这篇</button>
          ) : (
            <DecisionButtons verdict={state?.verdict ?? null} onChoose={choose} onUndo={undo} />
          )}
          {!isRemote && <button className="act" disabled={!path} onClick={() => path && act(api.openPath(path))}>{OPEN_DEFAULT}</button>}
          {!isRemote && <button className="act" disabled={!path} onClick={() => path && act(api.revealPath(path))}>{REVEAL}</button>}
        </div>
      </header>
      <div className="reader-body">
        <PdfView
          sha={tab.sha}
          page={tab.page}
          nonce={tab.nonce}
          thumbs={thumbs}
          active={active}
          controls={controls}
          onStatus={setPdf}
          onLink={(url) => openWeb(url, tab.key)}
          onPrivacy={() => void api.openPrivacySettings()}
          tool={tool}
          onEngage={props.onEngage}
        />
        <p className={`reader-flash${flash ? " show" : ""}`} role="status">{flash}</p>
      </div>
    </div>
  );
}

// The library sheet: header with scan control, search + sort toolbar, the windowed list of
// works, and keyboard navigation (↑/↓ select, Enter opens the PDF, ⌘F focuses search).
// Typing searches keywords instantly; Enter in the search box finds papers by meaning
// (`find_papers`: the bulk model reads the sentence and picks among the hits).

import { isRemote } from "./remote";
import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, errText, listen, type FindResult, type FoundPaper, type Page, type SearchHit, type SortKey, type WorkSummary } from "./api";
import { droppedInAssistant } from "./images";
import { authorLine, baseName, bookKind, count, MOD, STAGE_LABEL, when } from "./format";
import type { LibraryStatus } from "./status";
import { FigureStrip, STRIP_ROOM, useFigures } from "./figures";
import { usePaged, VirtualList } from "./virtual";

const FOLDER_NAME: Record<string, string> = { Desktop: "桌面", Documents: "文稿", Downloads: "下载" };

/** The browser build: an image from this computer, read here and sent as base64. */
function pickImageHere(run: (src: { name: string; data: string }) => void) {
  const input = document.createElement("input");
  input.type = "file";
  input.accept = "image/png,image/jpeg";
  input.onchange = () => {
    const file = input.files?.[0];
    if (!file) return;
    const r = new FileReader();
    r.onload = () => {
      const url = String(r.result);
      run({ name: file.name, data: url.slice(url.indexOf(",") + 1) });
    };
    r.readAsDataURL(file);
  };
  input.click();
}

/** macOS keeps Desktop/Documents/Downloads private until the user allows access. */
function BlockedFolders(props: { folders: string[] }) {
  const names = props.folders.map((f) => FOLDER_NAME[baseName(f)] ?? f);
  return (
    <div className="access-notice" role="status">
      <p>
        <strong>还读不到「{names.join("」「")}」。</strong>
        macOS 要你先允许 Paperca 访问这些文件夹，里面的论文才会被找到。到系统设置的「文件与文件夹」里打开 Paperca 对应的开关，再扫描一次。
      </p>
      {!isRemote && <button onClick={() => void api.openPrivacySettings()}>打开系统设置</button>}
    </div>
  );
}
import { OnlineAsk, OnlineView, runOnline, type OnlineState } from "./OnlineSearch";
import { openWork, readerShown } from "./works";

type Row = { work: WorkSummary; title_snippet: string | null; body_snippet: string | null };

/** A find-by-meaning request for `text` and where it stands. */
type Found = (
  /** `quick`: the first answer by meaning alone, shown until the explained one arrives. */
  | { text: string; state: "running"; quick?: FoundPaper[] }
  | { text: string; state: "done"; result: FindResult }
  | { text: string; state: "error"; error: string }
) & {
  /** Image search: the image's name (`text` is then ""). */
  image?: string;
};

/** Where an image to search by comes from: pasted bytes (base64) or a file. */
type ImageSource = { name: string; data: string } | { name: string; path: string };
const IMAGE_EXT = /\.(png|jpe?g)$/i;

const FIND_LIMIT = 10;

const SORTS: { key: SortKey; label: string }[] = [
  { key: "added_desc", label: "添加时间" },
  { key: "year_desc", label: "年份" },
  { key: "title_asc", label: "标题" },
];

const asRows = (p: Page<WorkSummary>): Page<Row> => ({
  total: p.total,
  items: p.items.map((work) => ({ work, title_snippet: null, body_snippet: null })),
});
const hitRows = (p: Page<SearchHit>): Page<Row> => ({ total: p.total, items: p.items });

export function Library(props: {
  status: LibraryStatus;
  selectedId: number | null;
  onSelect: (id: number | null) => void;
  /** The search text in effect (debounced), for the assistant's context. */
  onQuery?: (q: string) => void;
  scanRoots: string[];
  onShowUnresolved: () => void;
  /** The sidebar's 「书」: only books and book chapters (search still covers everything). */
  booksOnly?: boolean;
}) {
  const { status, selectedId, onSelect } = props;
  const booksOnly = props.booksOnly ?? false;
  const [input, setInput] = useState("");
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<SortKey>("added_desc");
  const [flash, setFlash] = useState<string | null>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const [found, setFound] = useState<Found | null>(null);
  const findSeq = useRef(0);
  // The online literature search, run only when asked (the 「在网上搜」 action).
  const [online, setOnline] = useState<OnlineState | null>(null);
  const onlineSeq = useRef(0);
  const askOnline = useCallback((text: string) => {
    const seq = ++onlineSeq.current;
    runOnline(text, (s) => seq === onlineSeq.current && setOnline(s));
  }, []);
  // ↑/↓ since the last keystroke: Enter in the search box then opens the selection.
  const navigated = useRef(false);

  const runFind = useCallback((text: string) => {
    const seq = ++findSeq.current;
    setFound({ text, state: "running" });
    api.findQuick(text, FIND_LIMIT).then(
      (quick) => seq === findSeq.current && quick.length > 0 &&
        setFound((f) => (f && f.text === text && f.state === "running" ? { ...f, quick } : f)),
      () => {},
    );
    api.findPapers(text, FIND_LIMIT).then(
      (result) => seq === findSeq.current && setFound({ text, state: "done", result }),
      (e) => seq === findSeq.current && setFound({ text, state: "error", error: errText(e) }),
    );
  }, []);
  const runImageFind = useCallback((src: ImageSource) => {
    const seq = ++findSeq.current;
    setInput("");
    setQuery("");
    setFound({ text: "", image: src.name, state: "running" });
    const call = "data" in src ? api.findByImage(src.data, FIND_LIMIT) : api.findByImageFile(src.path, FIND_LIMIT);
    call.then(
      (items) => seq === findSeq.current && setFound({ text: "", image: src.name, state: "done", result: { items, queries: [], candidates: items.length } }),
      (e) => seq === findSeq.current && setFound({ text: "", image: src.name, state: "error", error: errText(e) }),
    );
  }, []);
  // An image file dropped on the window (Tauri hands over paths, not HTML drop events).
  useEffect(
    () =>
      listen<{ paths: string[]; position?: { x: number; y: number } }>("tauri://drag-drop", (p) => {
        if (readerShown() || droppedInAssistant(p.position)) return;
        const path = p.paths?.find((x) => IMAGE_EXT.test(x));
        if (path) runImageFind({ name: baseName(path), path });
      }),
    [runImageFind],
  );
  const onPaste = (e: React.ClipboardEvent<HTMLInputElement>) => {
    const file = [...e.clipboardData.files].find((f) => f.type === "image/png" || f.type === "image/jpeg");
    if (!file) return;
    e.preventDefault();
    const r = new FileReader();
    r.onload = () => {
      const url = String(r.result);
      runImageFind({ name: file.name || "粘贴的图片", data: url.slice(url.indexOf(",") + 1) });
    };
    r.readAsDataURL(file);
  };
  const pickImage = () => {
    if (isRemote) return pickImageHere(runImageFind);
    api.pickImage().then(
      (path) => path && runImageFind({ name: baseName(path), path }),
      (e) => setFlash(errText(e)),
    );
  };
  // Editing the text leaves the by-meaning results for the instant keyword ones.
  const finding = found !== null && found.text === input.trim() ? found : null;
  const foundItems = finding?.state === "done" ? finding.result.items : finding?.state === "running" ? finding.quick ?? [] : [];

  useEffect(() => {
    const t = setTimeout(() => setQuery(input.trim()), 200);
    return () => clearTimeout(t);
  }, [input]);

  const searching = query !== "";
  const { onQuery } = props;
  useEffect(() => {
    onQuery?.(query);
  }, [query, onQuery]);
  const fetch = useCallback(
    (offset: number, limit: number) =>
      searching ? api.searchWorks(query, offset, limit).then(hitRows) : api.listWorks(offset, limit, sort, booksOnly).then(asRows),
    [searching, query, sort, booksOnly],
  );
  const data = usePaged<Row>(searching ? `s\u0000${query}` : `l\u0000${sort}\u0000${booksOnly}`, fetch);
  const { refresh } = data;

  useEffect(() => {
    if (status.tick) refresh();
  }, [status.tick, refresh]);

  useEffect(() => {
    if (!flash) return;
    const t = setTimeout(() => setFlash(null), 4000);
    return () => clearTimeout(t);
  }, [flash]);

  const open = useCallback((id: number, page?: number | null) => {
    openWork(id, page ?? null).catch((e) => setFlash(errText(e)));
  }, []);

  const total = data.total ?? 0;
  const activeIndex = finding
    ? foundItems.findIndex((f) => f.work.id === selectedId)
    : selectedId === null ? -1 : data.indexWhere((r) => r.work.id === selectedId);

  // Keyboard: window-level so it works from the list and from the search box alike.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (readerShown()) return; // the reader owns the keyboard
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "f") {
        e.preventDefault();
        searchRef.current?.focus();
        searchRef.current?.select();
        return;
      }
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      const t = e.target as HTMLElement;
      const inSearch = t === searchRef.current;
      if (!inSearch && t.closest("input, textarea, select, [contenteditable], details.chat")) return;
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        navigated.current = true;
        const n = finding ? foundItems.length : total;
        if (n === 0) return;
        const next = activeIndex < 0 ? 0 : Math.min(n - 1, Math.max(0, activeIndex + (e.key === "ArrowDown" ? 1 : -1)));
        if (finding) {
          onSelect(foundItems[next].work.id);
          return;
        }
        const row = data.get(next);
        if (row) onSelect(row.work.id);
        else data.ensure(next, next + 1);
      } else if (e.key === "Enter" && inSearch && input.trim() && !navigated.current) {
        e.preventDefault();
        if (!e.isComposing && finding?.state !== "running") runFind(input.trim());
      } else if (e.key === "Enter" && !(t instanceof HTMLButtonElement) && !t.closest("summary, a")) {
        if (selectedId !== null) {
          e.preventDefault();
          open(selectedId, foundItems.find((f) => f.work.id === selectedId)?.page);
        }
      } else if (e.key === "Escape" && inSearch && input) {
        setInput("");
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  // A row with stored pictures is taller by the strip; one without keeps its height.
  const figs = useFigures();
  const baseHeight = searching ? 106 : 64;
  const rowHeight = (i: number) => {
    const r = data.get(i);
    return baseHeight + (r && figs.get(r.work.id) ? STRIP_ROOM : 0);
  };
  const layout = useMemo(() => ({}), [data.pages, figs.version, baseHeight]);
  const workMeta = (w: WorkSummary) => (
    <>
    <div className="work-meta">
      {bookKind(w.work_type) && <span className="work-kind">{bookKind(w.work_type)}</span>}
      <span className="work-author">{authorLine(w)}</span>
      {/* A whole book has a publisher, not a venue (OpenAlex names an ebook platform there). */}
      {(bookKind(w.work_type) === "书" ? w.publisher ?? w.venue : w.venue ?? w.publisher) && (
        <span className="work-venue">{bookKind(w.work_type) === "书" ? w.publisher ?? w.venue : w.venue ?? w.publisher}</span>
      )}
      {w.file_count === 0 && <span className="work-flag">文件不在</span>}
    </div>
    {figs.get(w.id) && <FigureStrip figures={figs.get(w.id)!} />}
    </>
  );
  const workSide = (w: WorkSummary, on: boolean, page?: number | null) => (
    <div className="work-side">
      <div className={`work-year${w.year ? "" : " none"}`}>{w.year ?? "年份不详"}</div>
      {page && <div className="work-page faint small">第 {page} 页</div>}
      {w.file_count > 0 && (
        <button
          className="work-open"
          onClick={(e) => {
            e.stopPropagation();
            open(w.id, page);
          }}
          tabIndex={on ? 0 : -1}
          title={page ? `在应用里打开到第 ${page} 页` : "在应用里打开 (↩)"}
        >
          {page ? `打开 p.${page}` : "打开"}
        </button>
      )}
    </div>
  );
  const renderRow = (i: number) => {
    const row = data.get(i);
    if (!row) return <div className="work loading" aria-hidden><span /><span /></div>;
    const w = row.work;
    const on = w.id === selectedId;
    return (
      <div
        className={`work${on ? " on" : ""}`}
        role="option"
        aria-selected={on}
        onClick={() => onSelect(w.id)}
        onDoubleClick={() => open(w.id)}
        title={w.title}
      >
        <div className="work-main">
          {row.title_snippet ? (
            <div className="work-title" dangerouslySetInnerHTML={{ __html: row.title_snippet }} />
          ) : (
            <div className="work-title">{w.title}</div>
          )}
          {workMeta(w)}
          {searching && row.body_snippet && <div className="work-snippet" dangerouslySetInnerHTML={{ __html: row.body_snippet }} />}
        </div>
        {workSide(w, on)}
      </div>
    );
  };

  const stats = status.stats;
  // Editing the text leaves the online results for the library's own.
  const onlineShown = online !== null && online.query === input.trim() ? online : null;
  const askRow = searching && !onlineShown && !finding ? <OnlineAsk query={query} onAsk={() => askOnline(query)} /> : null;
  let body;
  if (onlineShown) {
    body = (
      <OnlineView
        online={onlineShown}
        onRetry={() => askOnline(onlineShown.query)}
        onBack={() => setOnline(null)}
        onFlash={setFlash}
      />
    );
  } else if (finding) {
    body = (
      <FindView
        found={finding}
        selectedId={selectedId}
        onSelect={onSelect}
        onOpen={open}
        onRetry={() => (finding.image ? pickImage() : runFind(finding.text))}
        onKeywords={() => setFound(null)}
        workMeta={workMeta}
        workSide={workSide}
      />
    );
  } else if (data.total === null) {
    body = <div className="list-pending" />;
  } else if (data.error && total === 0) {
    body = (
      <div className="empty">
        <h2>{searching ? "搜索失败" : "读取论文库失败"}</h2>
        <p className="error">{data.error}</p>
        <div className="row"><button onClick={refresh}>重试</button></div>
      </div>
    );
  } else if (total === 0 && searching) {
    body = (
      <div className="empty">
        <h2>没有找到「{query}」</h2>
        <p className="muted">试试更短的关键词、作者的姓，或者换成英文写法。</p>
        <div className="row">
          <button onClick={() => askOnline(query)}>在网上搜「{query}」</button>
          <button onClick={() => { setInput(""); searchRef.current?.focus(); }}>清除搜索</button>
        </div>
      </div>
    );
  } else if (total === 0 && booksOnly) {
    body = (
      <div className="empty">
        <h2>还没有认出书</h2>
        <p className="muted">扫描时会读长文档的书名页和版权页，按 ISBN 查出版记录；学术书会收进来，规则书、小说、说明书不收。</p>
      </div>
    );
  } else if (total === 0) {
    body = <FirstRun status={status} scanRoots={props.scanRoots} onShowUnresolved={props.onShowUnresolved} />;
  } else {
    body = (
      <VirtualList
        count={total}
        rowHeight={rowHeight}
        layout={layout}
        activeIndex={activeIndex}
        renderRow={renderRow}
        onRange={data.ensure}
        label={searching ? "搜索结果" : "论文列表"}
      />
    );
  }

  // An empty library has nothing to search or sort; the first-run body carries the scan button.
  const bare = !input && !searching && data.total === 0 && !data.error;
  const firstRun = bare && !status.running && !stats?.last_scan_at;

  return (
    <section className="library">
      <header className={`library-head${bare ? " bare" : ""}`}>
        <div className="library-title">
          <h2>{booksOnly ? "书" : "全部论文"}</h2>
          {stats && (booksOnly ? stats.books : stats.papers) > 0 && (
            <span className="faint">{count(booksOnly ? stats.books : stats.papers)} {booksOnly ? "本" : "篇"}</span>
          )}
        </div>
        {!firstRun && <ScanControl status={status} scanRoots={props.scanRoots} />}
      </header>

      {stats && stats.blocked_folders.length > 0 && <BlockedFolders folders={stats.blocked_folders} />}

      {!bare && <div className="toolbar">
        <label className="searchbox">
          <svg viewBox="0 0 16 16" aria-hidden><circle cx="7" cy="7" r="4.6" /><path d="M10.4 10.4 14 14" /></svg>
          <input
            ref={searchRef}
            type="search"
            placeholder="搜索标题、作者、期刊、摘要"
            value={input}
            spellCheck={false}
            onChange={(e) => {
              navigated.current = false;
              setInput(e.target.value);
            }}
            aria-label="搜索论文，回车按意思找；也可以粘贴或拖入一张图按图找"
            onPaste={onPaste}
          />
          {input.trim() ? (
            <span className="find-hint faint small" aria-hidden><kbd>↩</kbd> 按意思找</span>
          ) : (
            <kbd>{MOD}F</kbd>
          )}
        </label>
        <button className="image-find" onClick={pickImage} title="按图找：选一张图（也可以直接粘贴或拖到窗口里），找出有相似图的论文和页">
          <svg viewBox="0 0 16 16" aria-hidden><rect x="2" y="3" width="12" height="10" rx="1.5" /><circle cx="6" cy="6.5" r="1.2" /><path d="M2.5 12l3.5-3.5 2.5 2.5 2-2 3 3" /></svg>
          <span className="sr-only">按图找</span>
        </button>
        <div className="sort" role="radiogroup" aria-label="排序">
          {finding ? (
            <span className="faint small">按符合程度排序</span>
          ) : searching ? (
            <span className="faint small">按相关度排序</span>
          ) : (
            SORTS.map((s) => (
              <button key={s.key} role="radio" aria-checked={sort === s.key} className={sort === s.key ? "on" : ""} onClick={() => setSort(s.key)}>
                {s.label}
              </button>
            ))
          )}
        </div>
      </div>}

      {total > 0 && askRow}
      {body}

      {!onlineShown && (finding ? foundItems.length > 0 : total > 0) && (
        <footer className="library-foot">
          {flash ? (
            <span className="error">{flash}</span>
          ) : finding ? (
            <span className="muted">{finding.image ? "按图找到" : "按意思找到"} {foundItems.length} 篇</span>
          ) : (
            <span className="muted">{searching ? `找到 ${count(total)} 篇` : `${count(total)} ${booksOnly ? "本" : "篇"}`}</span>
          )}
          <span className="keys faint">
            <kbd>↑</kbd><kbd>↓</kbd> 选择 <kbd>↩</kbd> 打开 PDF
          </span>
        </footer>
      )}
    </section>
  );
}

/** Find-by-meaning results: progress, the papers with the model's reason, or why there are none. */
function FindView(props: {
  found: Found;
  selectedId: number | null;
  onSelect: (id: number) => void;
  onOpen: (id: number, page?: number | null) => void;
  onRetry: () => void;
  onKeywords: () => void;
  workMeta: (w: WorkSummary) => ReactNode;
  workSide: (w: WorkSummary, on: boolean, page?: number | null) => ReactNode;
}) {
  const { found } = props;
  if (found.image && found.state === "running") {
    return (
      <div className="find-pending" aria-live="polite">
        <p>正在按图找：{found.image}</p>
        <p className="faint small">把图片和库里每一页的画面比对，找出最像的页。</p>
        <div className="scan-rule indeterminate" aria-hidden><i /></div>
      </div>
    );
  }
  if (found.state === "running" && !found.quick?.length) {
    return (
      <div className="find-pending" aria-live="polite">
        <p>正在读懂「{found.text}」，到库里找符合的论文…</p>
        <p className="faint small">先按意思列出最接近的，再由模型细选、写理由。改一下搜索框里的字就回到关键词结果。</p>
        <div className="scan-rule indeterminate" aria-hidden><i /></div>
      </div>
    );
  }
  if (found.state === "running") {
    return (
      <div className="find-results" role="listbox" aria-label="按意思最接近的论文" aria-busy>
        <div className="find-pending find-pending-inline" aria-live="polite">
          <p className="small">按意思最接近的 {found.quick!.length} 篇。模型正在细选、写理由，好了会替换这里…</p>
          <div className="scan-rule indeterminate" aria-hidden><i /></div>
        </div>
        {found.quick!.map(({ work: w, page }) => {
          const on = w.id === props.selectedId;
          return (
            <div
              key={w.id}
              className={`work found${on ? " on" : ""}`}
              role="option"
              aria-selected={on}
              onClick={() => props.onSelect(w.id)}
              onDoubleClick={() => props.onOpen(w.id, page)}
              title={w.title}
            >
              <div className="work-main">
                <div className="work-title">{w.title}</div>
                {props.workMeta(w)}
              </div>
              {props.workSide(w, on, page)}
            </div>
          );
        })}
      </div>
    );
  }
  if (found.state === "error") {
    return (
      <div className="empty">
        <h2>按意思找没有成功</h2>
        <p className="error">{found.error}</p>
        <div className="row">
          <button onClick={props.onRetry}>重试</button>
          <button onClick={props.onKeywords}>看关键词结果</button>
        </div>
      </div>
    );
  }
  const { items, queries, candidates } = found.result;
  const searched = queries.length > 0 && (
    <p className="find-queries faint small">
      检索词：{queries.join("、")}。读了 {candidates} 篇候选。
    </p>
  );
  if (items.length === 0 && found.image) {
    return (
      <div className="empty">
        <h2>库里没有和「{found.image}」相似的页</h2>
        <div className="row"><button onClick={props.onKeywords}>回到论文列表</button></div>
      </div>
    );
  }
  if (items.length === 0) {
    return (
      <div className="empty">
        <h2>库里没有符合「{found.text}」的论文</h2>
        <p className="muted">可能还没收进来，或者元数据里没有这些信息（比如扫描件、没读出作者的学位论文）。</p>
        {searched}
        <div className="row"><button onClick={props.onKeywords}>看关键词结果</button></div>
      </div>
    );
  }
  return (
    <div className="find-results" role="listbox" aria-label={found.image ? "按图找到的论文" : "按意思找到的论文"}>
      {found.image && <p className="find-queries faint small">和「{found.image}」最像的页，按相似程度排序。</p>}
      {items.map(({ work: w, why, page }) => {
        const on = w.id === props.selectedId;
        return (
          <div
            key={w.id}
            className={`work found${on ? " on" : ""}`}
            role="option"
            aria-selected={on}
            onClick={() => props.onSelect(w.id)}
            onDoubleClick={() => props.onOpen(w.id, page)}
            title={w.title}
          >
            <div className="work-main">
              <div className="work-title">{w.title}</div>
              {props.workMeta(w)}
              {why && <div className="work-why">{why}</div>}
            </div>
            {props.workSide(w, on, page)}
          </div>
        );
      })}
      {searched}
    </div>
  );
}

/** A background run whose last report is older than this is said to have stalled. */
const STALL_NOTE_MS = 2 * 60_000;

function ScanControl(props: { status: LibraryStatus; scanRoots: string[] }) {
  const { status } = props;
  const live = status.progress && status.progress.stage !== "done" && status.progress.stage !== "error" ? status.progress : null;
  // Background runs (the Downloads check) send no progress events: show what the backend says
  // the run last reported, and how long ago when that was a while back.
  const bg = live ? null : status.stats?.activity ?? null;
  const p = live ?? bg;
  if (status.running) {
    const known = p && p.total > 0 && p.stage !== "discover";
    const frac = known ? Math.min(1, p.done / p.total) : null;
    const quiet = bg ? Date.now() - bg.updated_at : 0;
    return (
      <div className="scan live" aria-live="polite">
        <span className="scan-stage" title={bg ? "后台任务（检查下载文件夹、补全信息）" : undefined}>
          {p ? `${bg ? "后台：" : ""}${STAGE_LABEL[p.stage]}` : "后台处理中"}
        </span>
        {quiet >= STALL_NOTE_MS && <span className="scan-count">已 {Math.floor(quiet / 60_000)} 分钟没有进展</span>}
        {p && quiet < STALL_NOTE_MS && (
          <span className="scan-count">
            {p.stage === "discover" ? `已找到 ${count(p.done)} 个` : `${count(p.done)} / ${count(p.total)}`}
          </span>
        )}
        <button className="link" onClick={() => void status.cancelScan()}>取消</button>
        <div className={`scan-rule${frac === null ? " indeterminate" : ""}`} aria-hidden>
          <i style={frac === null ? undefined : { width: `${frac * 100}%` }} />
        </div>
      </div>
    );
  }
  const last = status.stats?.last_scan_at;
  return (
    <div className="scan">
      {status.error ? (
        <span className="error small">{status.error}</span>
      ) : status.progress?.stage === "error" ? (
        <span className="error small">扫描中断{status.progress.message ? `：${status.progress.message}` : ""}</span>
      ) : last ? (
        <span className="faint small">上次扫描 {when(last)}</span>
      ) : null}
      <button className="primary" onClick={() => void status.startScan()} title={`扫描 ${props.scanRoots.join("、")}`}>
        扫描
      </button>
    </div>
  );
}

function FirstRun(props: { status: LibraryStatus; scanRoots: string[]; onShowUnresolved: () => void }) {
  const { status } = props;
  const stats = status.stats;
  const roots = props.scanRoots.length ? props.scanRoots : ["你的主目录"];
  if (status.running) {
    return (
      <div className="empty">
        <h2>正在扫描</h2>
        <p className="muted">识别出来的论文会陆续出现在这里，不用等全部扫完。可以先去做别的事。</p>
      </div>
    );
  }
  if (stats?.last_scan_at) {
    return (
      <div className="empty">
        <h2>扫描完成，但还没有识别出论文</h2>
        <p className="muted">
          找到 {count(stats.pdfs_seen)} 个 PDF，其中 {count(stats.unresolved)} 个没能确定是哪篇论文。看看它们是什么，或者在设置里加上别的扫描目录。
        </p>
        <div className="row">
          {stats.unresolved > 0 && <button onClick={props.onShowUnresolved}>查看未识别的 PDF</button>}
          <button onClick={() => void status.startScan()}>重新扫描</button>
        </div>
      </div>
    );
  }
  return (
    <div className="empty first-run">
      <h2>先扫描一遍你的电脑</h2>
      <p className="muted">
        Paperca 会在 {roots.map((r, i) => <span key={r}>{i > 0 && "、"}<code>{r}</code></span>)} 里找 PDF，认出其中的论文，查好标题、作者和期刊。扫描只读取文件，不会移动、改名或删除任何东西。
      </p>
      <ol>
        <li>找出所有 PDF，跳过系统目录、临时目录和没下载到本机的 iCloud 文件</li>
        <li>按内容算指纹，同一个文件存了几份只处理一次</li>
        <li>从文本里找 DOI、arXiv 编号，到 Crossref 和 OpenAlex 查元数据</li>
        <li>建立索引，之后就能搜索</li>
      </ol>
      <p className="faint small">第一次扫描的时间取决于 PDF 的数量。扫描期间可以照常使用，论文会陆续出现。</p>
      <div className="row">
        <button className="primary" onClick={() => void status.startScan()}>开始扫描</button>
      </div>
    </div>
  );
}

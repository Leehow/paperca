// Main window: a fixed sidebar (library views + the paper tree), and a workspace of tabs —
// the library home tab (list + detail panel), then one tab per open paper. The assistant
// panel sits at the workspace's right edge and is the same conversation on every tab.

import { useCallback, useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { listen, type AgentContext, type OnboardingState, type Provider } from "./api";
import { AgentPanel, type AgentScope } from "./Agent";
import { OPEN_CHAT, webPageOf } from "./Browser";
import { WorkPanel } from "./Detail";
import { DuplicatesView, UnresolvedView } from "./FileViews";
import { IcloudView } from "./IcloudView";
import { OrganizeView } from "./OrganizeView";
import { type GraphFocus, GraphView } from "./GraphView";
import { useIcloudJob } from "./icloud";
import { bytes, count, FILE_MANAGER, IS_MAC, MOD, TRASH } from "./format";
import { Library } from "./Library";
import { PaperTree, type TreeGrouping } from "./PaperTree";
import { Resizer, usePaneWidths } from "./resize";
import { uiGet, uiSet } from "./uistate";
import { ReaderPanes, TabStrip } from "./Reader";
import { useLibraryStatus } from "./status";
import { goHome, openWork, paperTabs, readerState, subscribeReader, tabPage } from "./works";

type View = "all" | "books" | "graph" | "organize" | "unresolved" | "duplicates" | "icloud";

export function Main(props: { state: OnboardingState; providers: Provider[]; onSettings: () => void }) {
  const { state, providers, onSettings } = props;
  const agent = state.roles.agent;
  const providerName = providers.find((p) => p.id === agent?.provider_id)?.name ?? agent?.provider_id;
  const status = useLibraryStatus();
  const icloud = useIcloudJob();
  const stats = status.stats;
  const [view, setView] = useState<View>("all");
  const [graphFocus, setGraphFocus] = useState<GraphFocus | null>(null);
  const showGraph = useCallback((f: GraphFocus) => {
    goHome();
    setGraphFocus(f);
    setView("graph");
  }, []);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [assistant, setAssistant] = useState(false);
  const rs = useSyncExternalStore(subscribeReader, readerState);
  const onHome = rs.active === null;
  const panes = usePaneWidths();
  const [navFolded, setNavFolded] = useState(() => uiGet<boolean>("navFolded") === true);
  const foldNav = () => setNavFolded((v) => (uiSet("navFolded", !v), !v));
  const [treeBy, setTreeBy] = useState<TreeGrouping>(() => (uiGet<TreeGrouping>("treeBy") === "field" ? "field" : "year"));
  const groupTree = (g: TreeGrouping) => {
    uiSet("treeBy", g);
    setTreeBy(g);
  };
  const [sidebarCollapsed, setSidebarCollapsed] = useState(() => uiGet<boolean>("sidebarCollapsed") === true);
  const toggleSidebar = useCallback(() => {
    setSidebarCollapsed((v) => {
      uiSet("sidebarCollapsed", !v);
      return !v;
    });
  }, []);
  // Pressing in the paper itself clears the way: the sidebar folds and the assistant minimises
  // (the conversation stays). Only the press does it, so reopening either one sticks until the
  // next press in the paper.
  const engagePaper = useCallback(() => {
    setSidebarCollapsed((v) => (v ? v : (uiSet("sidebarCollapsed", true), true)));
    setAssistant(false);
  }, []);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // ⌘\ (Ctrl+\ elsewhere). Match the character, not the physical key: Shift+\ is `|`,
      // and the key left of Z on some layouts is not a backslash.
      if (e.repeat || e.altKey || e.shiftKey || !(e.metaKey || e.ctrlKey) || e.key !== "\\") return;
      e.preventDefault();
      toggleSidebar();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [toggleSidebar]);
  // The assistant: a chat window opened from the round button (or the browser bar's).
  const onWeb = rs.tabs.find((t) => t.key === rs.active)?.kind === "web";
  useEffect(() => {
    const open = () => setAssistant(true);
    window.addEventListener(OPEN_CHAT, open);
    return () => window.removeEventListener(OPEN_CHAT, open);
  }, []);
  const model = agent ? `${providerName}，${agent.model}` : "还没有选择模型";
  const home = state.home_dir;
  const query = useRef("");
  const titles = useRef(new Map<number, string>());
  // Each paper keeps its own conversation; everywhere else it is the app-wide one.
  const activePaper = paperTabs(rs).find((t) => t.key === rs.active) ?? null;
  const agentScope: AgentScope = activePaper
    ? { key: `paper:${activePaper.id}`, label: titles.current.get(activePaper.id) ?? `论文 ${activePaper.id}` }
    : { key: "global", label: null };
  const onQuery = useCallback((q: string) => void (query.current = q), []);
  const onTitles = useCallback((m: Map<number, string>) => void (titles.current = m), []);

  // An external assistant (Codex / Grok, through the MCP server) asks to open a paper.
  useEffect(
    () => listen<{ paper_id: number; page: number | null }>("open-paper", (p) => void openWork(p.paper_id, p.page).catch(() => {})),
    [],
  );

  // Read when a message is sent: what the user is looking at right now.
  const context = useCallback((): AgentContext => {
    const r = readerState();
    const tab = paperTabs(r).find((t) => t.key === r.active);
    const where = tab ? tabPage(tab.key) : null;
    const name = (id: number) => titles.current.get(id) ?? "";
    const front = r.tabs.find((t) => t.key === r.active);
    const web = front?.kind === "web" ? webPageOf(front.key) : null;
    return {
      view: tab ? "paper" : web ? "web" : "library",
      web_page: web ? { url: web.url, title: web.title ?? "" } : null,
      paper: tab ? { paper_id: tab.id, title: name(tab.id), page: where?.page ?? 1, page_count: where?.pages ?? 0 } : null,
      selected_paper_id: tab ? null : view === "all" || view === "books" ? selectedId : null,
      search_query: tab || (view !== "all" && view !== "books") ? null : query.current || null,
      open_tabs: paperTabs(r).map((t) => ({ paper_id: t.id, title: name(t.id) })),
    };
  }, [view, selectedId]);

  const nav = (id: View, label: string, extra?: ReactNode) => (
    <li>
      <button className={onHome && view === id ? "on" : ""} aria-current={onHome && view === id ? "page" : undefined} onClick={() => { goHome(); setView(id); }}>
        <span className="nav-label">{label}</span>
        {extra}
      </button>
    </li>
  );

  return (
    <div className={`shell${sidebarCollapsed ? " sidebar-collapsed" : ""}`} style={panes.style}>
      <aside className={`sidebar${sidebarCollapsed ? " collapsed" : ""}`}>
        <Resizer pane="sidebar" edge="right" width={panes.widths.sidebar} onWidth={panes.set} />
        <div className="brand brand-row">
          <span>Paperca</span>
          <button
            className="sidebar-toggle"
            aria-expanded={!sidebarCollapsed}
            aria-label={sidebarCollapsed ? "展开侧栏" : "收起侧栏"}
            title={sidebarCollapsed ? `展开侧栏（${MOD}\\）` : `收起侧栏（${MOD}\\）`}
            onClick={toggleSidebar}
          >
            <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M2.2 3.2h11.6a.8.8 0 0 1 .8.8v8a.8.8 0 0 1-.8.8H2.2a.8.8 0 0 1-.8-.8v-8a.8.8 0 0 1 .8-.8zm4.1 0v9.6" fill="none" stroke="currentColor" strokeWidth="1.3" /></svg>
          </button>
        </div>
        <nav className="nav-group" aria-label="资料库">
          <button className="nav-heading nav-fold" aria-expanded={!navFolded} onClick={foldNav} title={navFolded ? "展开" : "收起"}>
            <svg viewBox="0 0 16 16" aria-hidden><path d="M6 4l4 4-4 4" /></svg>
            资料库
          </button>
          <ul className="nav" hidden={navFolded}>
            {nav("all", "全部论文", stats && <span className="count">{count(stats.papers)}</span>)}
            {stats && stats.books > 0 && nav("books", "书", <span className="count">{count(stats.books)}</span>)}
            {nav("graph", "图谱")}
            {nav("organize", "下载整理", stats && stats.organize_pending > 0 && <span className="count">{count(stats.organize_pending)}</span>)}
            {nav("unresolved", "未识别", stats && stats.unresolved > 0 && <span className="count">{count(stats.unresolved)}</span>)}
            {nav(
              "duplicates",
              "重复文件",
              stats && stats.duplicate_groups > 0 && (
                <>
                  <span className="count">{count(stats.duplicate_groups)}</span>
                  <span className="nav-sub">多占 {bytes(stats.wasted_bytes)}</span>
                </>
              ),
            )}
            {IS_MAC &&
              nav(
                "icloud",
                "iCloud 未下载",
                stats && stats.dataless_skipped > 0 && <span className="count">{count(stats.dataless_skipped)}</span>,
              )}
          </ul>
        </nav>
        <div className="nav-group grow">
          <div className="nav-heading-row">
            <span className="nav-heading">论文</span>
            <div className="seg" role="group" aria-label="论文分组">
              <button className={treeBy === "year" ? "on" : ""} aria-pressed={treeBy === "year"} onClick={() => groupTree("year")}>按时间</button>
              <button className={treeBy === "field" ? "on" : ""} aria-pressed={treeBy === "field"} onClick={() => groupTree("field")}>按类别</button>
            </div>
          </div>
          <PaperTree state={rs} tick={status.tick} by={treeBy} onTitles={onTitles} />
        </div>
        <div className="sidebar-foot">
          <button className="sidebar-toggle" onClick={onSettings} title="设置" aria-label="设置">
            <svg viewBox="0 0 16 16" aria-hidden="true">
              <path d="M12.75 6.43 L14.47 6.69 L14.47 9.31 L12.75 9.57 L12.47 10.24 L13.50 11.65 L11.65 13.50 L10.24 12.47 L9.57 12.75 L9.31 14.47 L6.69 14.47 L6.43 12.75 L5.76 12.47 L4.35 13.50 L2.50 11.65 L3.53 10.24 L3.25 9.57 L1.53 9.31 L1.53 6.69 L3.25 6.43 L3.53 5.76 L2.50 4.35 L4.35 2.50 L5.76 3.53 L6.43 3.25 L6.69 1.53 L9.31 1.53 L9.57 3.25 L10.24 3.53 L11.65 2.50 L13.50 4.35 L12.47 5.76Z" fill="none" stroke="currentColor" strokeWidth="1.2" strokeLinejoin="round" />
              <circle cx="8" cy="8" r="2" fill="none" stroke="currentColor" strokeWidth="1.2" />
            </svg>
          </button>
        </div>
      </aside>

      <div className="workspace">
        <TabStrip state={rs} />
        <div className={`workspace-body${assistant ? " chat-open" : ""}`}>
          <div className="home" hidden={!onHome}>
            {view === "all" || view === "books" ? (
              <Library
                key={view}
                booksOnly={view === "books"}
                status={status}
                selectedId={selectedId}
                onSelect={setSelectedId}
                onQuery={onQuery}
                scanRoots={state.scan_roots}
                onShowUnresolved={() => setView("unresolved")}
              />
            ) : view === "graph" ? (
              <GraphView focus={graphFocus} onFocus={setGraphFocus} selectedId={selectedId} onSelect={setSelectedId} tick={status.tick} />
            ) : view === "organize" ? (
              <OrganizeView status={status} home={home} />
            ) : view === "unresolved" ? (
              <UnresolvedView status={status} home={home} />
            ) : view === "icloud" ? (
              <IcloudView status={status} job={icloud} home={home} libraryRoot={state.library_root} />
            ) : (
              <DuplicatesView status={status} home={home} />
            )}
            <aside className="side">
              <Resizer pane="side" edge="left" width={panes.widths.side} onWidth={panes.set} />
              <div className="side-scroll">
                {(view === "all" || view === "books" || view === "graph") && selectedId !== null ? (
                  <WorkPanel id={selectedId} tick={status.tick} home={home} onSelect={setSelectedId} onGraph={showGraph} onDismissed={() => setSelectedId(null)} />
                ) : (
                  <SideNote view={view} hasPapers={!!stats?.papers} />
                )}
              </div>
            </aside>
          </div>
          <ReaderPanes state={rs} onEngage={engagePaper} />
          <AgentPanel
            scope={agentScope}
            model={model}
            context={context}
            hidden={!assistant}
            onClose={() => setAssistant(false)}
          />
          {/* The launcher. Over a web page it would sit under the native page, so there the
              browser bar has its own button. */}
          {!assistant && !onWeb && (
            <button className="chat-launcher" onClick={() => setAssistant(true)} title="助手" aria-label="打开助手">
              <svg viewBox="0 0 24 24" aria-hidden><path d="M4 6.5A2.5 2.5 0 0 1 6.5 4h11A2.5 2.5 0 0 1 20 6.5v8a2.5 2.5 0 0 1-2.5 2.5H11l-4.5 3.5V17h0A2.5 2.5 0 0 1 4 14.5z" /><path d="M8.5 9.5h7M8.5 12.5h4.5" /></svg>
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

function SideNote(props: { view: View; hasPapers: boolean }) {
  if (props.view === "unresolved") {
    return (
      <div className="side-note">
        <h3>认不出来的原因</h3>
        <dl>
          <dt>没找到 DOI 或 arXiv 编号</dt>
          <dd>首页和前几页文本里都没有编号。很多讲义、学位论文和老文章是这样。</dd>
          <dt>有编号，但查不到元数据</dt>
          <dd>Crossref 和 OpenAlex 都没有这条记录，或者查询时网络出了问题。</dd>
          <dt>查到的标题和首页对不上</dt>
          <dd>文本里的编号可能属于它引用的另一篇论文。为了不张冠李戴，没有采用这条记录。</dd>
          <dt>文件打不开</dt>
          <dd>文件损坏、加密，或者只下载了一半。</dd>
        </dl>
      </div>
    );
  }
  if (props.view === "icloud") {
    return (
      <div className="side-note">
        <h3>怎么判断哪些像论文</h3>
        <p className="muted">
          文件名或下载来源里有 DOI、arXiv 等编号的，直接算像论文，并先查好标题（还没和 PDF 核对）。其余只看文件名、所在文件夹、大小，以及 Spotlight 里已有的标题和作者，由本地小模型给出「像论文 / 不是论文 / 拿不准 / 补充材料」；没有十足把握时宁可说拿不准。这一步不打开文件，也不会触发 iCloud 下载。
        </p>
        <h3>下载之后</h3>
        <p className="muted">
          文件下载到原来的位置，然后照常读取、查元数据、建索引。认出是论文的，会按「年份/作者年份-标题.pdf」复制一份到论文库；iCloud 里的原件不动，也不会被删除。
        </p>
      </div>
    );
  }
  if (props.view === "organize") {
    return (
      <div className="side-note">
        <h3>会怎么动</h3>
        <p className="muted">
          看下载文件夹里的 PDF。已经认出是论文或书、论文库里还没有的，移进论文库；同一块磁盘上是直接改名，不复制。论文库里已有同一份的，可以把下载里的这份移到废纸篓，默认不勾。没认出的、刚下载完 30 秒内的不动。子文件夹先问你一次：逐个整理，还是整个不管。
        </p>
        <h3>撤销</h3>
        <p className="muted">「最近整理过的」里每一条都能撤销：文件没被改过、原位置空着，就放回原处。移到{TRASH}的也能在{FILE_MANAGER}的{TRASH}里「放回原处」。</p>
        <h3>自动模式</h3>
        <p className="muted">标题旁切到「自动」后，每隔几分钟检查一次下载文件夹，认出的论文和学术书直接移进论文库（只靠大模型读出、没有公开记录的也移，都能撤销）；没认出的、不是学术文献的不动；移到废纸篓永远要你自己点。</p>
        <h3>不会重复扫</h3>
        <p className="muted">每个文件的大小、修改时间和每一步的结果都记在库里。每次检查只列一遍下载文件夹，新文件或改过的文件才会读；判过、查过、识别过的不再重做。</p>
      </div>
    );
  }
  if (props.view === "duplicates") {
    return (
      <div className="side-note">
        <h3>怎么算重复</h3>
        <p className="muted">按文件内容比较，逐字节完全相同才算一组。同一篇论文的预印本和正式版内容不同，不在这里出现。</p>
      </div>
    );
  }
  return (
    <div className="side-note">
      {props.hasPapers ? (
        <p className="faint">在列表里选一篇论文，这里会显示它的作者、摘要和文件位置。</p>
      ) : (
        <p className="faint">扫描之后，在列表里选一篇论文，这里会显示它的详细信息。</p>
      )}
    </div>
  );
}
